use crate::diff::{parse_unified_diff, synthetic_untracked_diff, FileDiff};
use glyphst_sdk::GutterMarkKind;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const MAX_PROCESS_LOG_ENTRIES: usize = 80;

#[derive(Debug, Clone)]
pub struct GitCommandRecord {
    pub seq: u64,
    pub cwd: PathBuf,
    pub args: Vec<String>,
    pub exit_code: i32,
    pub duration_ms: u128,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Default)]
struct ProcessLogInner {
    next_seq: u64,
    records: VecDeque<GitCommandRecord>,
}

/// Transparent Magit-style (`$`) Git command/process log ring buffer.
#[derive(Clone, Default)]
pub struct ProcessLog {
    inner: Arc<RwLock<ProcessLogInner>>,
}

impl ProcessLog {
    pub fn record(
        &self,
        cwd: &Path,
        args: &[String],
        exit_code: i32,
        duration_ms: u128,
        stdout: String,
        stderr: String,
    ) {
        let mut guard = self.inner.write().unwrap();
        guard.next_seq += 1;
        let seq = guard.next_seq;
        guard.records.push_back(GitCommandRecord {
            seq,
            cwd: cwd.to_path_buf(),
            args: args.to_vec(),
            exit_code,
            duration_ms,
            stdout,
            stderr,
        });
        while guard.records.len() > MAX_PROCESS_LOG_ENTRIES {
            guard.records.pop_front();
        }
    }

    pub fn format_log(&self) -> String {
        let guard = self.inner.read().unwrap();
        if guard.records.is_empty() {
            return "No Git commands executed yet.\n\nMutating Git commands (stage, unstage, commit, checkout, fetch, pull, push, stash, reset) are logged here for full transparency.\n".to_string();
        }
        let mut out = String::new();
        for rec in guard.records.iter().rev() {
            let status_tag = if rec.exit_code == 0 { "OK" } else { "ERR" };
            out.push_str(&format!(
                "#{} [{} | exit {} | {}ms]  $ git {}\n  cwd: {}\n",
                rec.seq,
                status_tag,
                rec.exit_code,
                rec.duration_ms,
                rec.args.join(" "),
                rec.cwd.display()
            ));
            if !rec.stdout.trim().is_empty() {
                for line in rec.stdout.lines().take(30) {
                    out.push_str("  out> ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            if !rec.stderr.trim().is_empty() {
                for line in rec.stderr.lines().take(30) {
                    out.push_str("  err> ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
            out.push('\n');
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusFile {
    pub path: String,
    pub orig_path: Option<String>,
    pub index_code: char,
    pub worktree_code: char,
}

#[derive(Debug, Clone, Default)]
pub struct RepoStatus {
    pub repo_root: PathBuf,
    pub branch: String,
    pub head_oid: String,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub detached: bool,
    pub conflicts: Vec<StatusFile>,
    pub staged: Vec<StatusFile>,
    pub unstaged: Vec<StatusFile>,
    pub untracked: Vec<StatusFile>,
    pub ignored: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CommitEntry {
    pub sha: String,
    pub parents: Vec<String>,
    pub short_sha: String,
    pub author: String,
    pub relative_time: String,
    pub refs: String,
    pub subject: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StashMode {
    All,
    KeepIndex,
    IncludeUntracked,
    Staged,
    Unstaged,
}

#[derive(Debug, Clone)]
pub struct FileHistoryEntry {
    pub commit: CommitEntry,
    pub path_at_commit: String,
}

#[derive(Debug, Clone)]
pub struct BlameLine {
    pub sha: String,
    pub short_sha: String,
    pub is_uncommitted: bool,
    pub author: String,
    pub author_time: i64,
    pub summary: String,
    pub previous: Option<(String, String)>,
    pub orig_line: usize,
    pub final_line: usize,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct BranchEntry {
    pub name: String,
    pub is_current: bool,
    pub is_remote: bool,
    pub upstream: String,
    pub track: String,
    pub subject: String,
}

#[derive(Debug, Clone)]
pub struct TagEntry {
    pub name: String,
    pub short_sha: String,
    pub subject: String,
}

#[derive(Debug, Clone)]
pub struct StashEntry {
    pub reference: String, // e.g. `stash@{0}`
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct ReflogEntry {
    pub selector: String, // e.g. `HEAD@{0}`
    pub short_sha: String,
    pub action: String,
    pub subject: String,
}

#[derive(Debug, Clone)]
pub struct TreeEntry {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub oid: String,
}

/// Fast upward filesystem walk to locate the owning Git repository root without spawning a process.
pub fn find_repo_root(path: &Path) -> Option<PathBuf> {
    let mut cur = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    loop {
        if cur.join(".git").exists() {
            return Some(cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

/// Async Git CLI runner (never blocks the UI thread; uses `GIT_OPTIONAL_LOCKS=0` for read-only calls).
#[derive(Clone, Default)]
pub struct GitRunner {
    pub process_log: ProcessLog,
}

impl GitRunner {
    pub fn new(process_log: ProcessLog) -> Self {
        Self { process_log }
    }

    pub async fn run_read(&self, repo: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .map_err(|e| format!("failed to run git: {e}"))?;

        if output.status.success() {
            Ok(output.stdout)
        } else {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let out = String::from_utf8_lossy(&output.stdout).trim().to_string();
            Err(if !err.is_empty() {
                err
            } else if !out.is_empty() {
                out
            } else {
                format!("git {} failed ({})", args.join(" "), output.status)
            })
        }
    }

    pub async fn run_mutate(
        &self,
        repo: &Path,
        args: &[String],
        stdin_bytes: Option<&[u8]>,
    ) -> Result<String, String> {
        let started = Instant::now();
        let mut cmd = Command::new("git");
        cmd.args(args)
            .current_dir(repo)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if stdin_bytes.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        let mut child = cmd.spawn().map_err(|e| format!("failed to run git: {e}"))?;
        if let Some(input) = stdin_bytes
            && let Some(mut stdin) = child.stdin.take()
        {
            stdin
                .write_all(input)
                .await
                .map_err(|e| format!("failed writing stdin to git: {e}"))?;
            drop(stdin);
        }

        let output = child
            .wait_with_output()
            .await
            .map_err(|e| format!("git wait failed: {e}"))?;
        let elapsed = started.elapsed().as_millis();
        let code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        self.process_log
            .record(repo, args, code, elapsed, stdout.clone(), stderr.clone());

        if output.status.success() {
            let summary = stdout
                .lines()
                .next()
                .or_else(|| stderr.lines().next())
                .unwrap_or("")
                .trim()
                .to_string();
            Ok(summary)
        } else {
            let msg = if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else if !stdout.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                format!("git {} exited with code {code}", args.join(" "))
            };
            Err(msg)
        }
    }

    pub async fn status(&self, repo: &Path, include_ignored: bool) -> Result<RepoStatus, String> {
        let mut args = vec![
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ];
        if include_ignored {
            args.push("--ignored=matching");
        }
        let bytes = self.run_read(repo, &args).await?;
        Ok(parse_porcelain_v2(repo, &bytes))
    }

    pub async fn diff_file(
        &self,
        repo: &Path,
        rel_path: &str,
        staged: bool,
        context_lines: usize,
    ) -> Result<Vec<FileDiff>, String> {
        let u_arg = format!("-U{context_lines}");
        let mut args = vec!["diff", "--no-color", "--no-ext-diff", &u_arg];
        if staged {
            args.push("--cached");
        }
        args.push("--");
        args.push(rel_path);
        let bytes = self.run_read(repo, &args).await?;
        let text = String::from_utf8_lossy(&bytes);
        Ok(parse_unified_diff(&text))
    }

    pub async fn diff_untracked(&self, repo: &Path, rel_path: &str) -> Result<Vec<FileDiff>, String> {
        let full = repo.join(rel_path);
        let bytes = tokio::fs::read(&full)
            .await
            .map_err(|e| format!("cannot read {rel_path}: {e}"))?;
        Ok(vec![synthetic_untracked_diff(rel_path, &bytes)])
    }

    /// Combined diff for `git://diff/<abs-file-path>` (unstaged + staged, or synthetic untracked diff).
    pub async fn diff_file_combined(
        &self,
        repo: &Path,
        rel_path: &str,
        context_lines: usize,
    ) -> Result<Vec<u8>, String> {
        let u_arg = format!("-U{context_lines}");
        let head_diff = self
            .run_read(
                repo,
                &["diff", "--no-color", "--no-ext-diff", &u_arg, "HEAD", "--", rel_path],
            )
            .await;
        if let Ok(bytes) = head_diff
            && !bytes.is_empty()
        {
            return Ok(bytes);
        }
        // Fallback for unborn HEAD (no commits yet) or staged-only changes:
        let cached = self
            .run_read(
                repo,
                &["diff", "--no-color", "--no-ext-diff", &u_arg, "--cached", "--", rel_path],
            )
            .await
            .unwrap_or_default();
        if !cached.is_empty() {
            return Ok(cached);
        }
        let unstaged = self
            .run_read(
                repo,
                &["diff", "--no-color", "--no-ext-diff", &u_arg, "--", rel_path],
            )
            .await
            .unwrap_or_default();
        if !unstaged.is_empty() {
            return Ok(unstaged);
        }
        // Check if file is untracked:
        let untracked_out = self
            .run_read(
                repo,
                &["ls-files", "--others", "--exclude-standard", "--", rel_path],
            )
            .await
            .unwrap_or_default();
        if !untracked_out.is_empty() {
            let diffs = self.diff_untracked(repo, rel_path).await?;
            if let Some(first) = diffs.first() {
                return Ok(crate::diff::format_file_diff_as_unified(first).into_bytes());
            }
        }
        Ok(Vec::new())
    }

    pub async fn show_commit(
        &self,
        repo: &Path,
        sha: &str,
        context_lines: usize,
    ) -> Result<(Vec<String>, Vec<FileDiff>), String> {
        let u_arg = format!("-U{context_lines}");
        let bytes = self
            .run_read(
                repo,
                &[
                    "show",
                    "--no-color",
                    "--no-ext-diff",
                    "--stat",
                    "--patch",
                    &u_arg,
                    "--format=Commit: %H%nAuthor: %an <%ae>%nDate:   %ad (%ar)%nRefs:   %D%n%n%B",
                    sha,
                ],
            )
            .await?;
        let text = String::from_utf8_lossy(&bytes);
        let mut preamble = Vec::new();
        for line in text.lines() {
            if line.starts_with("diff --git ") {
                break;
            }
            preamble.push(line.to_string());
        }
        let diffs = parse_unified_diff(&text);
        Ok((preamble, diffs))
    }

    pub async fn show_stash(
        &self,
        repo: &Path,
        reference: &str,
        context_lines: usize,
    ) -> Result<(Vec<String>, Vec<FileDiff>), String> {
        let u_arg = format!("-U{context_lines}");
        let bytes = self
            .run_read(
                repo,
                &[
                    "stash",
                    "show",
                    "--include-untracked",
                    "--no-color",
                    "--no-ext-diff",
                    "-p",
                    &u_arg,
                    reference,
                ],
            )
            .await?;
        let text = String::from_utf8_lossy(&bytes);
        let diffs = parse_unified_diff(&text);
        Ok((vec![format!("Stash: {reference}")], diffs))
    }

    pub async fn log_commits(&self, repo: &Path, limit: usize) -> Result<Vec<CommitEntry>, String> {
        self.log_commits_graph(repo, limit, false).await
    }

    /// Fetch topologically ordered commits with parent SHAs (`%P`) for the ported lazygit graph engine.
    pub async fn log_commits_graph(
        &self,
        repo: &Path,
        limit: usize,
        all_branches: bool,
    ) -> Result<Vec<CommitEntry>, String> {
        let n_arg = format!("-n{limit}");
        let mut args = vec![
            "log",
            "--topo-order",
            &n_arg,
            "--format=%H%x1f%P%x1f%h%x1f%an%x1f%ar%x1f%D%x1f%s%x1e",
        ];
        if all_branches {
            args.insert(1, "--all");
        }
        let Ok(bytes) = self.run_read(repo, &args).await else {
            return Ok(Vec::new()); // unborn branch with zero commits
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut commits = Vec::new();
        for rec in text.split('\x1e') {
            let trimmed = rec.trim();
            if trimmed.is_empty() {
                continue;
            }
            let parts: Vec<&str> = trimmed.split('\x1f').collect();
            if parts.len() >= 7 {
                let parents = parts[1]
                    .split_whitespace()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                commits.push(CommitEntry {
                    sha: parts[0].to_string(),
                    parents,
                    short_sha: parts[2].to_string(),
                    author: parts[3].to_string(),
                    relative_time: parts[4].to_string(),
                    refs: parts[5].to_string(),
                    subject: parts[6].to_string(),
                });
            }
        }
        Ok(commits)
    }

    /// Fetch rename-following commit history (`git log --follow --name-only`) for a single file.
    pub async fn file_history(
        &self,
        repo: &Path,
        rel_path: &str,
        limit: usize,
    ) -> Result<Vec<FileHistoryEntry>, String> {
        let n_arg = format!("-n{limit}");
        let Ok(bytes) = self
            .run_read(
                repo,
                &[
                    "log",
                    "--follow",
                    &n_arg,
                    "--name-only",
                    "--format=%x1e%H%x1f%h%x1f%an%x1f%ar%x1f%D%x1f%s",
                    "--",
                    rel_path,
                ],
            )
            .await
        else {
            return Ok(Vec::new());
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut out = Vec::new();
        let mut pending_commit: Option<CommitEntry> = None;

        for line in text.lines() {
            if let Some(rest) = line.strip_prefix('\x1e') {
                if let Some(prev) = pending_commit.take() {
                    out.push(FileHistoryEntry {
                        commit: prev,
                        path_at_commit: rel_path.to_string(),
                    });
                }
                let parts: Vec<&str> = rest.split('\x1f').collect();
                if parts.len() >= 6 {
                    pending_commit = Some(CommitEntry {
                        sha: parts[0].to_string(),
                        parents: Vec::new(),
                        short_sha: parts[1].to_string(),
                        author: parts[2].to_string(),
                        relative_time: parts[3].to_string(),
                        refs: parts[4].to_string(),
                        subject: parts[5].to_string(),
                    });
                }
            } else if !line.trim().is_empty()
                && let Some(commit) = pending_commit.take()
            {
                out.push(FileHistoryEntry {
                    commit,
                    path_at_commit: line.trim().to_string(),
                });
            }
        }
        if let Some(prev) = pending_commit.take() {
            out.push(FileHistoryEntry {
                commit: prev,
                path_at_commit: rel_path.to_string(),
            });
        }
        Ok(out)
    }

    /// Show commit metadata + file-scoped diff for a single file at `sha`.
    pub async fn show_commit_file(
        &self,
        repo: &Path,
        sha: &str,
        rel_path: &str,
        context_lines: usize,
    ) -> Result<(Vec<String>, Vec<FileDiff>), String> {
        let u_arg = format!("-U{context_lines}");
        let bytes = self
            .run_read(
                repo,
                &[
                    "show",
                    "--no-color",
                    "--no-ext-diff",
                    "--stat",
                    "--patch",
                    &u_arg,
                    "--format=Commit: %H%nAuthor: %an <%ae>%nDate:   %ad (%ar)%nRefs:   %D%n%n%B",
                    sha,
                    "--",
                    rel_path,
                ],
            )
            .await?;
        let text = String::from_utf8_lossy(&bytes);
        let mut preamble = Vec::new();
        for line in text.lines() {
            if line.starts_with("diff --git ") {
                break;
            }
            preamble.push(line.to_string());
        }
        let diffs = parse_unified_diff(&text);
        Ok((preamble, diffs))
    }

    /// Run `git blame --porcelain [rev] -- <rel_path>` and parse line-by-line blame metadata + parent pointers.
    pub async fn blame_file(
        &self,
        repo: &Path,
        rev: Option<&str>,
        rel_path: &str,
    ) -> Result<Vec<BlameLine>, String> {
        let mut args = vec!["blame", "--porcelain"];
        if let Some(r) = rev {
            args.push(r);
        }
        args.push("--");
        args.push(rel_path);
        let bytes = self.run_read(repo, &args).await?;
        let text = String::from_utf8_lossy(&bytes);
        Ok(parse_blame_porcelain(&text))
    }

    /// Compute 0-based line gutter diff marks (`Added` / `Modified` / `DeletedAbove` / `DeletedBelow`)
    /// via `git diff -U0 HEAD -- <rel_path>` (with unborn-HEAD and untracked fallback).
    pub async fn gutter_marks_for_file(
        &self,
        repo: &Path,
        rel_path: &str,
    ) -> Vec<(usize, GutterMarkKind)> {
        let diff_bytes = match self
            .run_read(
                repo,
                &["diff", "--no-color", "--no-ext-diff", "-U0", "HEAD", "--", rel_path],
            )
            .await
        {
            Ok(b) => b,
            Err(_) => {
                // Unborn HEAD fallback
                self.run_read(
                    repo,
                    &["diff", "--no-color", "--no-ext-diff", "-U0", "--cached", "--", rel_path],
                )
                .await
                .unwrap_or_default()
            }
        };

        if !diff_bytes.is_empty() {
            let text = String::from_utf8_lossy(&diff_bytes);
            return parse_u0_gutter_marks(&text);
        }

        // Check if file is untracked -> mark all lines as Added
        if let Ok(untracked) = self
            .run_read(
                repo,
                &["ls-files", "--others", "--exclude-standard", "--", rel_path],
            )
            .await
            && !untracked.is_empty()
            && let Ok(content) = tokio::fs::read_to_string(repo.join(rel_path)).await
        {
            return content
                .lines()
                .take(10_000)
                .enumerate()
                .map(|(i, _)| (i, GutterMarkKind::Added))
                .collect();
        }
        Vec::new()
    }

    pub async fn list_branches(&self, repo: &Path) -> Result<Vec<BranchEntry>, String> {
        let bytes = self
            .run_read(
                repo,
                &[
                    "for-each-ref",
                    "--sort=-committerdate",
                    "--format=%(HEAD)%09%(refname)%09%(refname:short)%09%(upstream:short)%09%(upstream:track)%09%(contents:subject)",
                    "refs/heads",
                    "refs/remotes",
                ],
            )
            .await?;
        let text = String::from_utf8_lossy(&bytes);
        let mut out = Vec::new();
        for line in text.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 6 {
                let is_remote = parts[1].starts_with("refs/remotes/");
                if parts[2].ends_with("/HEAD") {
                    continue;
                }
                out.push(BranchEntry {
                    is_current: parts[0].trim() == "*",
                    is_remote,
                    name: parts[2].to_string(),
                    upstream: parts[3].to_string(),
                    track: parts[4].to_string(),
                    subject: parts[5].to_string(),
                });
            }
        }
        Ok(out)
    }

    pub async fn list_tags(&self, repo: &Path) -> Result<Vec<TagEntry>, String> {
        let bytes = self
            .run_read(
                repo,
                &[
                    "for-each-ref",
                    "--sort=-creatordate",
                    "--format=%(refname:short)%09%(objectname:short)%09%(contents:subject)",
                    "refs/tags",
                ],
            )
            .await?;
        let text = String::from_utf8_lossy(&bytes);
        let mut out = Vec::new();
        for line in text.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 3 {
                out.push(TagEntry {
                    name: parts[0].to_string(),
                    short_sha: parts[1].to_string(),
                    subject: parts[2].to_string(),
                });
            }
        }
        Ok(out)
    }

    pub async fn list_stashes(&self, repo: &Path) -> Result<Vec<StashEntry>, String> {
        let Ok(bytes) = self
            .run_read(repo, &["stash", "list", "--format=%gd%x1f%gs"])
            .await
        else {
            return Ok(Vec::new());
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut out = Vec::new();
        for line in text.lines() {
            if let Some((r, msg)) = line.split_once('\x1f') {
                out.push(StashEntry {
                    reference: r.to_string(),
                    message: msg.to_string(),
                });
            }
        }
        Ok(out)
    }

    pub async fn list_reflog(&self, repo: &Path, limit: usize) -> Result<Vec<ReflogEntry>, String> {
        let n_arg = format!("-n{limit}");
        let Ok(bytes) = self
            .run_read(
                repo,
                &["reflog", &n_arg, "--format=%gd%x1f%h%x1f%gs%x1f%s"],
            )
            .await
        else {
            return Ok(Vec::new());
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut out = Vec::new();
        for line in text.lines() {
            let parts: Vec<&str> = line.split('\x1f').collect();
            if parts.len() >= 4 {
                out.push(ReflogEntry {
                    selector: parts[0].to_string(),
                    short_sha: parts[1].to_string(),
                    action: parts[2].to_string(),
                    subject: parts[3].to_string(),
                });
            }
        }
        Ok(out)
    }

    pub async fn head_commit_message(&self, repo: &Path) -> Result<String, String> {
        let bytes = self.run_read(repo, &["log", "-1", "--pretty=%B"]).await?;
        Ok(String::from_utf8_lossy(&bytes).trim_end().to_string())
    }

    pub async fn stage_paths(&self, repo: &Path, paths: &[String]) -> Result<String, String> {
        if paths.is_empty() {
            return Ok("Nothing to stage".into());
        }
        let mut args = vec!["add".to_string(), "--".to_string()];
        args.extend(paths.iter().cloned());
        self.run_mutate(repo, &args, None).await?;
        Ok(format!("Staged {} path(s)", paths.len()))
    }

    pub async fn unstage_paths(&self, repo: &Path, paths: &[String]) -> Result<String, String> {
        if paths.is_empty() {
            return Ok("Nothing to unstage".into());
        }
        // Check if HEAD exists; on unborn HEAD use `git rm --cached`.
        let has_head = self
            .run_read(repo, &["rev-parse", "--verify", "HEAD"])
            .await
            .is_ok();
        let mut args = if has_head {
            vec!["reset".to_string(), "HEAD".to_string(), "--".to_string()]
        } else {
            vec!["rm".to_string(), "--cached".to_string(), "-r".to_string(), "--".to_string()]
        };
        args.extend(paths.iter().cloned());
        self.run_mutate(repo, &args, None).await?;
        Ok(format!("Unstaged {} path(s)", paths.len()))
    }

    pub async fn stage_all(&self, repo: &Path) -> Result<String, String> {
        self.run_mutate(repo, &["add".into(), "-A".into()], None)
            .await?;
        Ok("Staged all changes".into())
    }

    pub async fn unstage_all(&self, repo: &Path) -> Result<String, String> {
        let has_head = self
            .run_read(repo, &["rev-parse", "--verify", "HEAD"])
            .await
            .is_ok();
        let args = if has_head {
            vec!["reset".into(), "HEAD".into()]
        } else {
            vec!["rm".into(), "--cached".into(), "-r".into(), ".".into()]
        };
        self.run_mutate(repo, &args, None).await?;
        Ok("Unstaged all changes".into())
    }

    pub async fn apply_patch(
        &self,
        repo: &Path,
        patch: &str,
        cached: bool,
        reverse: bool,
    ) -> Result<String, String> {
        let mut args = vec!["apply".to_string(), "--recount".to_string()];
        if cached {
            args.push("--cached".to_string());
        }
        if reverse {
            args.push("--reverse".to_string());
        }
        args.push("-".to_string());
        self.run_mutate(repo, &args, Some(patch.as_bytes())).await?;
        Ok(match (cached, reverse) {
            (true, false) => "Staged patch".into(),
            (true, true) => "Unstaged patch".into(),
            (false, true) => "Discarded patch".into(),
            (false, false) => "Applied patch".into(),
        })
    }

    pub async fn discard_paths(
        &self,
        repo: &Path,
        tracked: &[String],
        untracked: &[String],
    ) -> Result<String, String> {
        if !tracked.is_empty() {
            let mut args = vec!["checkout".to_string(), "--".to_string()];
            args.extend(tracked.iter().cloned());
            self.run_mutate(repo, &args, None).await?;
        }
        for rel in untracked {
            let full = repo.join(rel);
            let meta = tokio::fs::symlink_metadata(&full).await.ok();
            if let Some(m) = meta {
                if m.is_dir() {
                    tokio::fs::remove_dir_all(&full)
                        .await
                        .map_err(|e| format!("failed to remove {rel}: {e}"))?;
                } else {
                    tokio::fs::remove_file(&full)
                        .await
                        .map_err(|e| format!("failed to remove {rel}: {e}"))?;
                }
            }
        }
        Ok(format!(
            "Discarded {} item(s)",
            tracked.len() + untracked.len()
        ))
    }

    pub async fn commit(
        &self,
        repo: &Path,
        message: Option<&str>,
        flags: &[String],
    ) -> Result<String, String> {
        let mut args = vec!["commit".to_string()];
        for f in flags {
            args.push(f.clone());
        }
        if let Some(msg) = message {
            args.push("-m".to_string());
            args.push(msg.to_string());
        }
        let out = self.run_mutate(repo, &args, None).await?;
        if out.is_empty() {
            Ok("Committed changes".into())
        } else {
            Ok(out)
        }
    }

    pub async fn stash_push(
        &self,
        repo: &Path,
        message: &str,
        mode: StashMode,
    ) -> Result<String, String> {
        let msg = message.trim();
        match mode {
            StashMode::All => {
                let mut args = vec!["stash".into(), "push".into()];
                if !msg.is_empty() {
                    args.push("-m".into());
                    args.push(msg.into());
                }
                self.run_mutate(repo, &args, None).await?;
                Ok("Stashed all changes".into())
            }
            StashMode::KeepIndex => {
                let mut args = vec!["stash".into(), "push".into(), "--keep-index".into()];
                if !msg.is_empty() {
                    args.push("-m".into());
                    args.push(msg.into());
                }
                self.run_mutate(repo, &args, None).await?;
                Ok("Stashed changes (kept index)".into())
            }
            StashMode::IncludeUntracked => {
                let mut args = vec!["stash".into(), "push".into(), "--include-untracked".into()];
                if !msg.is_empty() {
                    args.push("-m".into());
                    args.push(msg.into());
                }
                self.run_mutate(repo, &args, None).await?;
                Ok("Stashed changes (including untracked)".into())
            }
            StashMode::Staged => {
                let mut args = vec!["stash".into(), "push".into(), "--staged".into()];
                if !msg.is_empty() {
                    args.push("-m".into());
                    args.push(msg.into());
                }
                self.run_mutate(repo, &args, None).await?;
                Ok("Stashed staged changes".into())
            }
            StashMode::Unstaged => {
                let st = self.status(repo, false).await?;
                if st.staged.is_empty() {
                    let mut args = vec!["stash".into(), "push".into()];
                    if !msg.is_empty() {
                        args.push("-m".into());
                        args.push(msg.into());
                    }
                    self.run_mutate(repo, &args, None).await?;
                    return Ok("Stashed unstaged changes".into());
                }
                self.run_mutate(
                    repo,
                    &[
                        "commit".into(),
                        "--no-verify".into(),
                        "-m".into(),
                        "[glyphst] temp staged commit for stash".into(),
                    ],
                    None,
                )
                .await?;
                let mut args = vec!["stash".into(), "push".into()];
                if !msg.is_empty() {
                    args.push("-m".into());
                    args.push(msg.into());
                }
                let push_res = self.run_mutate(repo, &args, None).await;
                let reset_res = self
                    .run_mutate(repo, &["reset".into(), "--soft".into(), "HEAD^".into()], None)
                    .await;
                push_res?;
                reset_res?;
                Ok("Stashed unstaged changes".into())
            }
        }
    }

    pub async fn stash_apply(&self, repo: &Path, reference: &str) -> Result<String, String> {
        self.run_mutate(repo, &["stash".into(), "apply".into(), reference.into()], None)
            .await?;
        Ok(format!("Applied {reference}"))
    }

    pub async fn stash_pop(&self, repo: &Path, reference: &str) -> Result<String, String> {
        self.run_mutate(repo, &["stash".into(), "pop".into(), reference.into()], None)
            .await?;
        Ok(format!("Popped {reference}"))
    }

    pub async fn stash_drop(&self, repo: &Path, reference: &str) -> Result<String, String> {
        self.run_mutate(repo, &["stash".into(), "drop".into(), reference.into()], None)
            .await?;
        Ok(format!("Dropped {reference}"))
    }

    pub async fn stash_rename(
        &self,
        repo: &Path,
        reference: &str,
        new_message: &str,
    ) -> Result<String, String> {
        let sha_bytes = self.run_read(repo, &["rev-parse", reference]).await?;
        let sha = String::from_utf8_lossy(&sha_bytes).trim().to_string();
        if sha.is_empty() {
            return Err(format!("Could not resolve {reference}"));
        }
        self.run_mutate(repo, &["stash".into(), "drop".into(), reference.into()], None)
            .await?;
        let mut store_args = vec!["stash".into(), "store".into()];
        let trimmed = new_message.trim();
        if !trimmed.is_empty() {
            store_args.push("-m".into());
            store_args.push(trimmed.into());
        }
        store_args.push(sha);
        self.run_mutate(repo, &store_args, None).await?;
        Ok(format!("Renamed {reference}"))
    }

    pub async fn stash_branch(
        &self,
        repo: &Path,
        branch_name: &str,
        reference: &str,
    ) -> Result<String, String> {
        self.run_mutate(
            repo,
            &[
                "stash".into(),
                "branch".into(),
                branch_name.into(),
                reference.into(),
            ],
            None,
        )
        .await?;
        Ok(format!("Created branch '{branch_name}' from {reference}"))
    }

    pub async fn reset_to(
        &self,
        repo: &Path,
        target: &str,
        mode: &str,
    ) -> Result<String, String> {
        self.run_mutate(
            repo,
            &["reset".into(), mode.into(), target.into()],
            None,
        )
        .await?;
        Ok(format!("Reset {mode} to {target}"))
    }

    pub async fn cherry_pick(&self, repo: &Path, sha: &str) -> Result<String, String> {
        self.run_mutate(repo, &["cherry-pick".into(), sha.into()], None)
            .await?;
        Ok(format!("Cherry-picked {sha}"))
    }

    pub async fn revert_commit(&self, repo: &Path, sha: &str) -> Result<String, String> {
        self.run_mutate(
            repo,
            &["revert".into(), "--no-edit".into(), sha.into()],
            None,
        )
        .await?;
        Ok(format!("Reverted {sha}"))
    }

    pub async fn rebase_onto(&self, repo: &Path, branch: &str) -> Result<String, String> {
        self.run_mutate(repo, &["rebase".into(), branch.into()], None)
            .await?;
        Ok(format!("Rebased onto {branch}"))
    }

    pub async fn merge_branch(&self, repo: &Path, branch: &str) -> Result<String, String> {
        self.run_mutate(repo, &["merge".into(), branch.into()], None)
            .await?;
        Ok(format!("Merged {branch}"))
    }

    pub async fn ls_tree(
        &self,
        repo: &Path,
        rev: &str,
        rel_path: &str,
    ) -> Result<Vec<TreeEntry>, String> {
        let target = if rel_path.is_empty() || rel_path == "/" {
            rev.to_string()
        } else {
            format!("{rev}:{}", rel_path.trim_matches('/'))
        };
        let bytes = self.run_read(repo, &["ls-tree", "-l", "-z", &target]).await?;
        let mut out = Vec::new();
        let prefix = rel_path.trim_matches('/');
        for rec in bytes.split(|&b| b == 0) {
            if rec.is_empty() {
                continue;
            }
            let s = String::from_utf8_lossy(rec);
            let Some((meta, name)) = s.split_once('\t') else {
                continue;
            };
            let cols: Vec<&str> = meta.split_whitespace().collect();
            if cols.len() < 4 {
                continue;
            }
            let is_dir = cols[1] == "tree";
            let oid = cols[2].to_string();
            let size = cols[3].parse::<u64>().ok();
            let full_rel = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}/{name}")
            };
            out.push(TreeEntry {
                name: name.to_string(),
                rel_path: full_rel,
                is_dir,
                size,
                oid,
            });
        }
        out.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(out)
    }

    pub async fn show_blob(&self, repo: &Path, rev: &str, rel_path: &str) -> Result<Vec<u8>, String> {
        let spec = format!("{rev}:{}", rel_path.trim_matches('/'));
        self.run_read(repo, &["show", &spec]).await
    }

    pub async fn stat_tree_entry(
        &self,
        repo: &Path,
        rev: &str,
        rel_path: &str,
    ) -> Result<TreeEntry, String> {
        let trimmed = rel_path.trim_matches('/');
        if trimmed.is_empty() {
            return Ok(TreeEntry {
                name: rev.to_string(),
                rel_path: String::new(),
                is_dir: true,
                size: None,
                oid: rev.to_string(),
            });
        }
        let parent = match trimmed.rfind('/') {
            Some(idx) => &trimmed[..idx],
            None => "",
        };
        let target_name = trimmed.rsplit('/').next().unwrap_or(trimmed);
        let entries = self.ls_tree(repo, rev, parent).await?;
        entries
            .into_iter()
            .find(|e| e.name == target_name)
            .ok_or_else(|| format!("not found in {rev}: {trimmed}"))
    }
}

/// Parse `git status --porcelain=v2 --branch -z` output into structured `RepoStatus`.
pub fn parse_porcelain_v2(repo_root: &Path, bytes: &[u8]) -> RepoStatus {
    let mut st = RepoStatus {
        repo_root: repo_root.to_path_buf(),
        ..Default::default()
    };

    let parts: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
    let mut i = 0usize;
    while i < parts.len() {
        let raw = parts[i];
        i += 1;
        if raw.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(raw);
        if let Some(rest) = s.strip_prefix("# ") {
            if let Some(oid) = rest.strip_prefix("branch.oid ") {
                st.head_oid = oid.trim().to_string();
            } else if let Some(head) = rest.strip_prefix("branch.head ") {
                let h = head.trim();
                if h == "(detached)" {
                    st.detached = true;
                    st.branch = if st.head_oid.len() >= 7 {
                        format!("@{}", &st.head_oid[..7])
                    } else {
                        "DETACHED".into()
                    };
                } else {
                    st.branch = h.to_string();
                }
            } else if let Some(up) = rest.strip_prefix("branch.upstream ") {
                st.upstream = Some(up.trim().to_string());
            } else if let Some(ab) = rest.strip_prefix("branch.ab ") {
                let nums: Vec<&str> = ab.split_whitespace().collect();
                if let Some(a) = nums.first().and_then(|v| v.strip_prefix('+')) {
                    st.ahead = a.parse().unwrap_or(0);
                }
                if let Some(b) = nums.get(1).and_then(|v| v.strip_prefix('-')) {
                    st.behind = b.parse().unwrap_or(0);
                }
            }
        } else if let Some(rest) = s.strip_prefix("1 ") {
            // `1 XY sub mH mI mW hH hI path`
            if let Some((xy, path)) = split_porcelain_fields(rest, 7) {
                push_xy_entry(&mut st, xy, path.to_string(), None);
            }
        } else if let Some(rest) = s.strip_prefix("2 ") {
            // `2 XY sub mH mI mW hH hI Xscore path\0origPath`
            let orig = parts
                .get(i)
                .map(|b| String::from_utf8_lossy(b).to_string());
            if orig.is_some() {
                i += 1;
            }
            if let Some((xy, path)) = split_porcelain_fields(rest, 8) {
                push_xy_entry(&mut st, xy, path.to_string(), orig);
            }
        } else if let Some(rest) = s.strip_prefix("u ") {
            // `u XY sub m1 m2 m3 mW h1 h2 h3 path`
            if let Some((xy, path)) = split_porcelain_fields(rest, 9) {
                let mut ch = xy.chars();
                let x = ch.next().unwrap_or('U');
                let y = ch.next().unwrap_or('U');
                st.conflicts.push(StatusFile {
                    path: path.to_string(),
                    orig_path: None,
                    index_code: x,
                    worktree_code: y,
                });
            }
        } else if let Some(path) = s.strip_prefix("? ") {
            st.untracked.push(StatusFile {
                path: path.to_string(),
                orig_path: None,
                index_code: '?',
                worktree_code: '?',
            });
        } else if let Some(path) = s.strip_prefix("! ") {
            st.ignored.push(path.to_string());
        }
    }

    if st.branch.is_empty() {
        st.branch = "HEAD".into();
    }
    st
}

fn split_porcelain_fields(rest: &str, spaces_before_path: usize) -> Option<(&str, &str)> {
    let mut count = 0usize;
    let mut xy_end = None;
    for (idx, ch) in rest.char_indices() {
        if ch == ' ' {
            if count == 0 {
                xy_end = Some(idx);
            }
            count += 1;
            if count == spaces_before_path {
                let xy = &rest[..xy_end?];
                let path = &rest[(idx + 1)..];
                return Some((xy, path));
            }
        }
    }
    None
}

fn push_xy_entry(st: &mut RepoStatus, xy: &str, path: String, orig_path: Option<String>) {
    let mut chars = xy.chars();
    let x = chars.next().unwrap_or('.');
    let y = chars.next().unwrap_or('.');
    if x != '.' {
        st.staged.push(StatusFile {
            path: path.clone(),
            orig_path: orig_path.clone(),
            index_code: x,
            worktree_code: y,
        });
    }
    if y != '.' {
        st.unstaged.push(StatusFile {
            path,
            orig_path,
            index_code: x,
            worktree_code: y,
        });
    }
}

/// Strip `#` comment lines from an Emacs/Magit-style commit buffer and trim outer whitespace.
pub fn strip_commit_comments(raw: &str) -> String {
    let kept: Vec<&str> = raw
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect();
    kept.join("\n").trim().to_string()
}

#[derive(Default, Clone)]
struct BlameCommitMeta {
    author: String,
    author_time: i64,
    summary: String,
    previous: Option<(String, String)>,
}

/// Parse `git blame --porcelain` output into structured per-line `BlameLine` records.
pub fn parse_blame_porcelain(raw: &str) -> Vec<BlameLine> {
    let mut meta_cache: HashMap<String, BlameCommitMeta> = HashMap::new();
    let mut out = Vec::new();

    let mut cur_sha: Option<String> = None;
    let mut cur_orig: usize = 0;
    let mut cur_final: usize = 0;
    let mut cur_meta = BlameCommitMeta::default();

    for line in raw.lines() {
        if let Some(content) = line.strip_prefix('\t') {
            if let Some(sha) = cur_sha.take() {
                let entry = meta_cache
                    .entry(sha.clone())
                    .or_insert_with(|| cur_meta.clone());
                if !cur_meta.author.is_empty() {
                    *entry = cur_meta.clone();
                }
                let meta = entry.clone();
                let is_uncommitted = sha.chars().all(|c| c == '0');
                let short_sha = if is_uncommitted {
                    "0000000".to_string()
                } else {
                    sha.chars().take(7).collect()
                };
                out.push(BlameLine {
                    sha,
                    short_sha,
                    is_uncommitted,
                    author: if is_uncommitted {
                        "Not Committed".into()
                    } else {
                        meta.author
                    },
                    author_time: meta.author_time,
                    summary: if is_uncommitted {
                        "Uncommitted working-tree changes".into()
                    } else {
                        meta.summary
                    },
                    previous: meta.previous,
                    orig_line: cur_orig,
                    final_line: cur_final,
                    content: content.to_string(),
                });
            }
            cur_meta = BlameCommitMeta::default();
            continue;
        }

        if cur_sha.is_none() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 && parts[0].len() >= 40 {
                let sha = parts[0].to_string();
                cur_orig = parts[1].parse().unwrap_or(0);
                cur_final = parts[2].parse().unwrap_or(0);
                cur_meta = meta_cache.get(&sha).cloned().unwrap_or_default();
                cur_sha = Some(sha);
            }
            continue;
        }

        if let Some(v) = line.strip_prefix("author ") {
            cur_meta.author = v.to_string();
        } else if let Some(v) = line.strip_prefix("author-time ") {
            cur_meta.author_time = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("summary ") {
            cur_meta.summary = v.to_string();
        } else if let Some(v) = line.strip_prefix("previous ")
            && let Some((p_sha, p_path)) = v.split_once(' ')
        {
            cur_meta.previous = Some((p_sha.to_string(), p_path.to_string()));
        }
    }

    out
}

/// Parse `-U0` unified diff hunk headers into exact 0-based `GutterMarkKind` line marks.
pub fn parse_u0_gutter_marks(diff_text: &str) -> Vec<(usize, GutterMarkKind)> {
    let mut marks = Vec::new();
    for line in diff_text.lines() {
        let Some(rest) = line.strip_prefix("@@ ") else {
            continue;
        };
        let Some(end) = rest.find(" @@") else {
            continue;
        };
        let mut parts = rest[..end].split_whitespace();
        let Some(old_s) = parts.next().and_then(|s| s.strip_prefix('-')) else {
            continue;
        };
        let Some(new_s) = parts.next().and_then(|s| s.strip_prefix('+')) else {
            continue;
        };
        let (_, old_count) = parse_u0_pair(old_s);
        let (new_start, new_count) = parse_u0_pair(new_s);

        if old_count == 0 && new_count > 0 {
            let base = new_start.saturating_sub(1);
            for offset in 0..new_count {
                marks.push((base + offset, GutterMarkKind::Added));
            }
        } else if old_count > 0 && new_count == 0 {
            if new_start == 0 {
                marks.push((0, GutterMarkKind::DeletedAbove));
            } else {
                marks.push((new_start - 1, GutterMarkKind::DeletedBelow));
            }
        } else if old_count > 0 && new_count > 0 {
            let base = new_start.saturating_sub(1);
            let mod_count = old_count.min(new_count);
            for offset in 0..mod_count {
                marks.push((base + offset, GutterMarkKind::Modified));
            }
            for offset in mod_count..new_count {
                marks.push((base + offset, GutterMarkKind::Added));
            }
        }
    }
    marks
}

fn parse_u0_pair(s: &str) -> (usize, usize) {
    if let Some((a, b)) = s.split_once(',') {
        (a.parse().unwrap_or(0), b.parse().unwrap_or(0))
    } else {
        (s.parse().unwrap_or(0), 1)
    }
}
