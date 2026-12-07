use crate::git_cli::{find_repo_root, GitRunner};
use async_trait::async_trait;
use glyphst_sdk::{Badge, EntryKind, ThemeToken, Uri, VfsEntry, VfsError, VfsProvider};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

#[derive(Default)]
struct RepoRegistryInner {
    slug_to_path: HashMap<String, PathBuf>,
    path_to_slug: HashMap<PathBuf, String>,
}

/// Maps short human-readable `git://` authority slugs (e.g. `files`, `files~2`, or `cwd`) to repo roots.
#[derive(Clone, Default)]
pub struct RepoRegistry {
    inner: Arc<RwLock<RepoRegistryInner>>,
}

impl RepoRegistry {
    pub fn register(&self, repo_root: &Path) -> String {
        let canonical = std::fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
        let mut guard = self.inner.write().unwrap();
        if let Some(existing) = guard.path_to_slug.get(&canonical) {
            return existing.clone();
        }
        let base_raw = canonical
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo");
        let base: String = base_raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let base = if base.is_empty() || base == "cwd" || base == "diff" || base == "status" {
            format!("repo_{base}")
        } else {
            base
        };

        let mut slug = base.clone();
        let mut counter = 2usize;
        while guard.slug_to_path.contains_key(&slug) {
            slug = format!("{base}~{counter}");
            counter += 1;
        }
        guard.slug_to_path.insert(slug.clone(), canonical.clone());
        guard.path_to_slug.insert(canonical, slug.clone());
        slug
    }

    pub fn resolve(&self, slug: &str) -> Option<PathBuf> {
        if slug == "cwd" {
            let cwd = std::env::current_dir().ok()?;
            return find_repo_root(&cwd);
        }
        if let Some(p) = self.inner.read().unwrap().slug_to_path.get(slug) {
            return Some(p.clone());
        }
        None
    }

    pub fn tree_uri(&self, repo_root: &Path, rev: &str) -> Uri {
        let slug = self.register(repo_root);
        let safe_rev = encode_rev_for_authority(rev);
        Uri::new("git", format!("{slug}@{safe_rev}"), "/")
    }
}

pub fn encode_rev_for_authority(rev: &str) -> String {
    rev.replace('/', "%2F")
}

pub fn decode_rev_from_authority(encoded: &str) -> String {
    encoded.replace("%2F", "/")
}

/// Plan 9 Semantic VFS for Git (`git://`):
/// - `git://diff/<abs-file-path>` — live unified diff of a working-tree file (powers `FilesView` `z d` preview & `ctl`).
/// - `git://<repo-slug>@<rev>/<path>` — read-only time-travel tree of any commit, branch, tag, or stash!
///   Supports `list`, `read`, `read_head`, `stat`, AND `copy` (`y`/`p` copy-out from historical commits to disk!).
pub struct GitVfsProvider {
    runner: GitRunner,
    registry: RepoRegistry,
    diff_context_lines: usize,
}

impl GitVfsProvider {
    pub fn new(runner: GitRunner, registry: RepoRegistry, diff_context_lines: usize) -> Self {
        Self {
            runner,
            registry,
            diff_context_lines,
        }
    }

    fn parse_tree_authority(&self, uri: &Uri) -> Result<(PathBuf, String), VfsError> {
        let Some((slug, raw_rev)) = uri.authority.split_once('@') else {
            return Err(VfsError::NotFound(format!(
                "invalid git:// tree URI (expected git://<repo>@<rev>/...): {uri}"
            )));
        };
        let repo = self
            .registry
            .resolve(slug)
            .ok_or_else(|| VfsError::NotFound(format!("unknown git repository slug: {slug}")))?;
        let rev = decode_rev_from_authority(raw_rev);
        Ok((repo, rev))
    }

    async fn extract_tree_recursive(
        &self,
        repo: &Path,
        rev: &str,
        rel_path: &str,
        dst_dir: &Path,
    ) -> Result<(), VfsError> {
        tokio::fs::create_dir_all(dst_dir).await?;
        let mut stack = vec![(rel_path.to_string(), dst_dir.to_path_buf())];
        while let Some((cur_rel, cur_dst)) = stack.pop() {
            let entries = self
                .runner
                .ls_tree(repo, rev, &cur_rel)
                .await
                .map_err(VfsError::Other)?;
            for entry in entries {
                let target = cur_dst.join(&entry.name);
                if entry.is_dir {
                    tokio::fs::create_dir_all(&target).await?;
                    stack.push((entry.rel_path, target));
                } else {
                    let data = self
                        .runner
                        .show_blob(repo, rev, &entry.rel_path)
                        .await
                        .map_err(VfsError::Other)?;
                    tokio::fs::write(&target, &data).await?;
                }
            }
        }
        Ok(())
    }
}

#[async_trait]
impl VfsProvider for GitVfsProvider {
    fn scheme(&self) -> &'static str {
        "git"
    }

    async fn list(&self, uri: &Uri) -> Result<Vec<VfsEntry>, VfsError> {
        let (repo, rev) = self.parse_tree_authority(uri)?;
        let rel = uri.path().trim_matches('/');
        let entries = self
            .runner
            .ls_tree(&repo, &rev, rel)
            .await
            .map_err(VfsError::Other)?;
        let short_rev: String = rev.chars().take(10).collect();

        Ok(entries
            .into_iter()
            .map(|e| VfsEntry {
                uri: uri.join(&e.name),
                is_hidden: e.name.starts_with('.'),
                name: e.name,
                kind: if e.is_dir {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                },
                size: e.size,
                modified_secs: None,
                badges: vec![Badge::new(short_rev.clone(), ThemeToken::AccentSecondary)],
                columns: Vec::new(),
                readonly: true,
            })
            .collect())
    }

    async fn read(&self, uri: &Uri) -> Result<Vec<u8>, VfsError> {
        if uri.authority == "diff" {
            let abs = PathBuf::from(uri.path());
            let Some(repo) = find_repo_root(&abs) else {
                return Ok(Vec::new());
            };
            let Ok(rel) = abs.strip_prefix(&repo) else {
                return Ok(Vec::new());
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if rel_str.is_empty() {
                return Ok(Vec::new());
            }
            return self
                .runner
                .diff_file_combined(&repo, &rel_str, self.diff_context_lines)
                .await
                .map_err(VfsError::Other);
        }

        if uri.authority == "summary" {
            let abs = PathBuf::from(uri.path());
            let Some(repo) = find_repo_root(&abs) else {
                return Ok(Vec::new());
            };
            let st = self
                .runner
                .status(&repo, false)
                .await
                .map_err(VfsError::Other)?;
            let commits = self.runner.log_commits(&repo, 6).await.unwrap_or_default();
            let mut out = String::new();
            let name = repo
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| repo.display().to_string());
            out.push_str(&format!("REPO {name}\n"));
            out.push_str(&format!(
                "BRANCH {} (↑{} ↓{})\n",
                st.branch, st.ahead, st.behind
            ));
            out.push_str(&format!(
                "COUNTS staged={} unstaged={} untracked={} conflicts={}\n",
                st.staged.len(),
                st.unstaged.len(),
                st.untracked.len(),
                st.conflicts.len()
            ));
            for f in st.staged.iter().take(6) {
                out.push_str(&format!("STAGED {}\n", f.path));
            }
            for f in st.unstaged.iter().take(6) {
                out.push_str(&format!("UNSTAGED {}\n", f.path));
            }
            for f in st.untracked.iter().take(6) {
                out.push_str(&format!("UNTRACKED {}\n", f.path));
            }
            for c in commits {
                out.push_str(&format!("COMMIT {} {}\n", c.short_sha, c.subject));
            }
            return Ok(out.into_bytes());
        }

        if uri.authority == "status" {
            let repo = PathBuf::from(uri.path());
            let st = self
                .runner
                .status(&repo, false)
                .await
                .map_err(VfsError::Other)?;
            let summary = format!(
                "branch: {}\nupstream: {}\nahead: {} behind: {}\nstaged: {}\nunstaged: {}\nuntracked: {}\nconflicts: {}\n",
                st.branch,
                st.upstream.as_deref().unwrap_or("(none)"),
                st.ahead,
                st.behind,
                st.staged.len(),
                st.unstaged.len(),
                st.untracked.len(),
                st.conflicts.len(),
            );
            return Ok(summary.into_bytes());
        }

        let (repo, rev) = self.parse_tree_authority(uri)?;
        let rel = uri.path().trim_matches('/');
        if rel.is_empty() {
            return Err(VfsError::Unsupported(format!(
                "cannot read directory tree as file: {uri}"
            )));
        }
        self.runner
            .show_blob(&repo, &rev, rel)
            .await
            .map_err(VfsError::Other)
    }

    async fn stat(&self, uri: &Uri) -> Result<VfsEntry, VfsError> {
        if uri.authority == "diff" {
            return Ok(VfsEntry {
                uri: uri.clone(),
                name: uri.file_name().unwrap_or("diff").to_string(),
                kind: EntryKind::File,
                size: None,
                modified_secs: None,
                badges: vec![Badge::new("diff", ThemeToken::StatusInfo)],
                columns: Vec::new(),
                is_hidden: false,
                readonly: true,
            });
        }

        let (repo, rev) = self.parse_tree_authority(uri)?;
        let rel = uri.path().trim_matches('/');
        let entry = self
            .runner
            .stat_tree_entry(&repo, &rev, rel)
            .await
            .map_err(VfsError::NotFound)?;
        let short_rev: String = rev.chars().take(10).collect();
        Ok(VfsEntry {
            uri: uri.clone(),
            is_hidden: entry.name.starts_with('.'),
            name: entry.name,
            kind: if entry.is_dir {
                EntryKind::Dir
            } else {
                EntryKind::File
            },
            size: entry.size,
            modified_secs: None,
            badges: vec![Badge::new(short_rev, ThemeToken::AccentSecondary)],
            columns: Vec::new(),
            readonly: true,
        })
    }

    async fn copy(&self, from: &Uri, to: &Uri) -> Result<(), VfsError> {
        let dst = to.as_file_path().ok_or_else(|| {
            VfsError::Unsupported(format!("can only copy git:// items to file:// (got {to})"))
        })?;
        let (repo, rev) = self.parse_tree_authority(from)?;
        let rel = from.path().trim_matches('/');
        let entry = self
            .runner
            .stat_tree_entry(&repo, &rev, rel)
            .await
            .map_err(VfsError::NotFound)?;
        if entry.is_dir {
            self.extract_tree_recursive(&repo, &rev, rel, &dst).await
        } else {
            let bytes = self
                .runner
                .show_blob(&repo, &rev, rel)
                .await
                .map_err(VfsError::Other)?;
            if let Some(parent) = dst.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&dst, &bytes).await?;
            Ok(())
        }
    }
}
