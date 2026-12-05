use crate::git_cli::{find_repo_root, GitRunner, RepoStatus};
use crate::tokens;
use async_trait::async_trait;
use glyphst_sdk::{
    glyphs, Badge, GutterMarkKind, LineDecorationFetcher, MetadataFetcher, ThemeToken, TokenRef,
    Uri,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// Compact live repository status cached per repo root (powers the modeline branch badge!).
#[derive(Debug, Clone, Default)]
pub struct RepoSummary {
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub detached: bool,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub conflicts: usize,
}

impl RepoSummary {
    pub fn from_status(st: &RepoStatus) -> Self {
        Self {
            branch: st.branch.clone(),
            upstream: st.upstream.clone(),
            ahead: st.ahead,
            behind: st.behind,
            detached: st.detached,
            staged: st.staged.len(),
            unstaged: st.unstaged.len(),
            untracked: st.untracked.len(),
            conflicts: st.conflicts.len(),
        }
    }

    pub fn format_modeline_badge(&self, nerd_icons: bool) -> Badge {
        let icon = glyphs::GIT_BRANCH.resolve(nerd_icons);
        let mut text = format!("{icon} {}", self.branch);
        if self.ahead > 0 {
            text.push_str(&format!(" ↑{}", self.ahead));
        }
        if self.behind > 0 {
            text.push_str(&format!(" ↓{}", self.behind));
        }
        if self.conflicts > 0 {
            text.push_str(&format!(" !{}", self.conflicts));
        } else {
            let mut flags = String::new();
            if self.staged > 0 {
                flags.push_str(&format!("+{}", self.staged));
            }
            if self.unstaged > 0 {
                if !flags.is_empty() {
                    flags.push(' ');
                }
                flags.push_str(&format!("~{}", self.unstaged));
            }
            if self.untracked > 0 {
                if !flags.is_empty() {
                    flags.push(' ');
                }
                flags.push_str(&format!("?{}", self.untracked));
            }
            if !flags.is_empty() {
                text.push(' ');
                text.push_str(&flags);
            }
        }

        let token: TokenRef = if self.conflicts > 0 {
            tokens::CONFLICT.into()
        } else if self.unstaged > 0 {
            tokens::UNSTAGED.into()
        } else if self.staged > 0 {
            tokens::STAGED.into()
        } else if self.untracked > 0 {
            tokens::UNTRACKED.into()
        } else {
            tokens::BRANCH.into()
        };
        Badge::new(text, token)
    }
}

/// Thread-safe repo summary cache shared across `GitMetadataFetcher`, `GitHook`, and `GitView`.
#[derive(Clone, Default)]
pub struct RepoSummaryCache {
    inner: Arc<RwLock<HashMap<PathBuf, RepoSummary>>>,
}

impl RepoSummaryCache {
    pub fn update(&self, repo_root: PathBuf, status: &RepoStatus) {
        self.inner
            .write()
            .unwrap()
            .insert(repo_root, RepoSummary::from_status(status));
    }

    pub fn get_for_path(&self, path: &Path) -> Option<RepoSummary> {
        let root = find_repo_root(path)?;
        self.inner.read().unwrap().get(&root).cloned()
    }
}

/// Async Yazi-style `MetadataFetcher` attaching Git status badges (including recursive folder rollups)
/// to `file://` rows in `FilesView` and keeping `RepoSummaryCache` hot for the modeline.
pub struct GitMetadataFetcher {
    runner: GitRunner,
    summary_cache: RepoSummaryCache,
    dir_rollup: bool,
    show_ignored_badge: bool,
}

impl GitMetadataFetcher {
    pub fn new(
        runner: GitRunner,
        summary_cache: RepoSummaryCache,
        dir_rollup: bool,
        show_ignored_badge: bool,
    ) -> Self {
        Self {
            runner,
            summary_cache,
            dir_rollup,
            show_ignored_badge,
        }
    }
}

#[async_trait]
impl MetadataFetcher for GitMetadataFetcher {
    fn id(&self) -> &'static str {
        "git.status"
    }

    fn target_schemes(&self) -> &[&'static str] {
        &["file"]
    }

    async fn fetch_batch(&self, uris: &[Uri]) -> Vec<(Uri, Vec<Badge>)> {
        if uris.is_empty() {
            return Vec::new();
        }

        // Group incoming file:// URIs by their owning repo root (zero git spawns outside repos!).
        let mut by_repo: HashMap<PathBuf, Vec<(Uri, PathBuf)>> = HashMap::new();
        for uri in uris {
            let Some(path) = uri.as_file_path() else {
                continue;
            };
            if let Some(root) = find_repo_root(&path) {
                by_repo.entry(root).or_default().push((uri.clone(), path));
            }
        }

        if by_repo.is_empty() {
            return Vec::new();
        }

        let mut updates = Vec::with_capacity(uris.len());
        for (repo_root, items) in by_repo {
            let Ok(status) = self
                .runner
                .status(&repo_root, self.show_ignored_badge)
                .await
            else {
                continue;
            };
            self.summary_cache.update(repo_root.clone(), &status);

            let conflict_set: HashSet<&str> =
                status.conflicts.iter().map(|f| f.path.as_str()).collect();
            let staged_map: HashMap<&str, char> = status
                .staged
                .iter()
                .map(|f| (f.path.as_str(), f.index_code))
                .collect();
            let unstaged_map: HashMap<&str, char> = status
                .unstaged
                .iter()
                .map(|f| (f.path.as_str(), f.worktree_code))
                .collect();
            let untracked_set: HashSet<&str> =
                status.untracked.iter().map(|f| f.path.as_str()).collect();
            let ignored_set: HashSet<&str> = status
                .ignored
                .iter()
                .map(|p| p.trim_end_matches('/'))
                .collect();

            for (uri, abs_path) in items {
                let Ok(rel_os) = abs_path.strip_prefix(&repo_root) else {
                    updates.push((uri, Vec::new()));
                    continue;
                };
                let rel = rel_os.to_string_lossy().replace('\\', "/");
                if rel.is_empty() || rel == ".git" {
                    updates.push((uri, Vec::new()));
                    continue;
                }

                let mut badges = Vec::new();
                if conflict_set.contains(rel.as_str()) {
                    badges.push(Badge::new("U", tokens::CONFLICT));
                } else {
                    if let Some(&code) = staged_map.get(rel.as_str()) {
                        badges.push(badge_for_staged_code(code));
                    }
                    if let Some(&code) = unstaged_map.get(rel.as_str()) {
                        badges.push(badge_for_unstaged_code(code));
                    }
                    if badges.is_empty() && untracked_set.contains(rel.as_str()) {
                        badges.push(Badge::new("?", tokens::UNTRACKED));
                    }
                    if badges.is_empty()
                        && self.show_ignored_badge
                        && ignored_set.contains(rel.as_str())
                    {
                        badges.push(Badge::new("!", tokens::IGNORED));
                    }
                }

                // Recursive folder status rollup when the entry is a directory with no direct file match.
                if badges.is_empty() && self.dir_rollup && abs_path.is_dir() {
                    let prefix = format!("{rel}/");
                    let has_conflict = status.conflicts.iter().any(|f| f.path.starts_with(&prefix));
                    let has_staged = status.staged.iter().any(|f| f.path.starts_with(&prefix));
                    let has_unstaged = status.unstaged.iter().any(|f| f.path.starts_with(&prefix));
                    let has_untracked =
                        status.untracked.iter().any(|f| f.path.starts_with(&prefix));

                    if has_conflict {
                        badges.push(Badge::new("U", tokens::CONFLICT));
                    } else {
                        if has_staged {
                            badges.push(Badge::new("+", tokens::STAGED));
                        }
                        if has_unstaged {
                            badges.push(Badge::new("~", tokens::UNSTAGED));
                        }
                        if !has_staged && !has_unstaged && has_untracked {
                            badges.push(Badge::new("?", tokens::UNTRACKED));
                        }
                    }
                }

                // Always emit an entry (even empty) so `FilesView` clears stale badges when files become clean.
                updates.push((uri, badges));
            }
        }

        updates
    }
}

fn badge_for_staged_code(code: char) -> Badge {
    match code {
        'D' => Badge::new("D", tokens::DELETED),
        'A' => Badge::new("A", tokens::STAGED),
        'R' => Badge::new("R", tokens::STAGED),
        'C' => Badge::new("C", tokens::STAGED),
        'M' => Badge::new("M", tokens::STAGED),
        other => Badge::new(other.to_string(), ThemeToken::DiffAddedFg),
    }
}

fn badge_for_unstaged_code(code: char) -> Badge {
    match code {
        'D' => Badge::new("D", tokens::DELETED),
        'M' => Badge::new("M", tokens::UNSTAGED),
        other => Badge::new(other.to_string(), ThemeToken::DiffModifiedFg),
    }
}

/// Async per-line gutter decorator feeding live Git diff bars (`▎`/`▁`/`▔`) into `EditorView` & `PagerView`.
pub struct GitGutterFetcher {
    runner: GitRunner,
}

impl GitGutterFetcher {
    pub fn new(runner: GitRunner) -> Self {
        Self { runner }
    }
}

#[async_trait]
impl LineDecorationFetcher for GitGutterFetcher {
    fn id(&self) -> &'static str {
        "git.gutter"
    }

    fn target_schemes(&self) -> &[&'static str] {
        &["file"]
    }

    async fn fetch_lines(&self, uri: &Uri) -> Vec<(usize, GutterMarkKind)> {
        let Some(abs_path) = uri.as_file_path() else {
            return Vec::new();
        };
        let Some(repo_root) = find_repo_root(&abs_path) else {
            return Vec::new();
        };
        let Ok(rel) = abs_path.strip_prefix(&repo_root) else {
            return Vec::new();
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() {
            return Vec::new();
        }
        self.runner.gutter_marks_for_file(&repo_root, &rel_str).await
    }
}
