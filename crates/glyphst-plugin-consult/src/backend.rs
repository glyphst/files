use glyphst_sdk::CancelFlag;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// Single line hit returned by `consult-ripgrep` (either `rg` or pure-Rust fallback).
#[derive(Debug, Clone)]
pub struct RipgrepHit {
    pub path: PathBuf,
    pub rel_path: String,
    /// 0-based line number.
    pub line: usize,
    /// 0-based column number.
    pub col: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct RipgrepResult {
    pub hits: Vec<RipgrepHit>,
    pub truncated: bool,
    pub used_fallback: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RipgrepRunOpts {
    pub bin: String,
    pub max_results: usize,
    pub include_hidden: bool,
}

/// Single file or directory entry returned by `consult-fd` (either `fd` or pure-Rust fallback).
#[derive(Debug, Clone)]
pub struct FdEntry {
    pub path: PathBuf,
    pub rel_path: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone)]
pub struct FdResult {
    pub entries: Vec<FdEntry>,
    pub truncated: bool,
    pub used_fallback: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FdRunOpts {
    pub bin: String,
    pub max_results: usize,
    pub include_hidden: bool,
}

/// Resolve the nearest project root by walking upward for `.git` first, then project markers
/// (`Cargo.toml`, `flake.nix`, `package.json`, `pyproject.toml`, `go.mod`). Falls back to `start`.
pub fn find_project_root(start: &Path) -> PathBuf {
    let base = if start.is_file() {
        start.parent().unwrap_or(start)
    } else {
        start
    };
    let mut cur = Some(base);
    let mut fallback_marker: Option<PathBuf> = None;
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        if fallback_marker.is_none()
            && [
                "Cargo.toml",
                "flake.nix",
                "package.json",
                "pyproject.toml",
                "go.mod",
            ]
            .iter()
            .any(|m| dir.join(m).exists())
        {
            fallback_marker = Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    fallback_marker.unwrap_or_else(|| base.to_path_buf())
}

/// Run async `rg` (or automatic pure-Rust fallback if `rg` is unavailable) with cooperative cancellation.
pub async fn run_ripgrep(
    root: PathBuf,
    term: String,
    extra_args: Vec<String>,
    opts: RipgrepRunOpts,
    cancel: CancelFlag,
) -> RipgrepResult {
    if cancel.is_cancelled() || term.trim().is_empty() {
        return RipgrepResult {
            hits: Vec::new(),
            truncated: false,
            used_fallback: false,
            error: None,
        };
    }

    let mut cmd = Command::new(&opts.bin);
    cmd.current_dir(&root)
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args([
            "--vimgrep",
            "--no-heading",
            "--color=never",
            "--smart-case",
            "--max-columns=400",
            "--max-columns-preview",
        ]);
    if opts.include_hidden {
        cmd.arg("--hidden");
    }
    cmd.args(&extra_args).arg("--").arg(&term).arg(".");

    match cmd.spawn() {
        Ok(mut child) => {
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let mut hits = Vec::new();
            let mut truncated = false;

            if let Some(out) = stdout {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if cancel.is_cancelled() {
                        let _ = child.kill().await;
                        return RipgrepResult {
                            hits: Vec::new(),
                            truncated: false,
                            used_fallback: false,
                            error: None,
                        };
                    }
                    if let Some(hit) = parse_vimgrep_line(&root, &line) {
                        hits.push(hit);
                        if hits.len() >= opts.max_results {
                            truncated = true;
                            let _ = child.kill().await;
                            break;
                        }
                    }
                }
            }

            let status = child.wait().await.ok();
            let mut err_msg = None;
            // Exit code 2 in ripgrep indicates invalid regex/flag syntax (exit 1 simply means 0 matches).
            if !truncated
                && hits.is_empty()
                && status.is_some_and(|s| s.code() == Some(2))
                && let Some(err) = stderr
            {
                let mut reader = BufReader::new(err).lines();
                if let Ok(Some(first)) = reader.next_line().await {
                    let trimmed = first.trim().to_string();
                    if !trimmed.is_empty() {
                        err_msg = Some(trimmed);
                    }
                }
            }

            RipgrepResult {
                hits,
                truncated,
                used_fallback: false,
                error: err_msg,
            }
        }
        Err(_) => run_ripgrep_fallback(root, term, opts, cancel).await,
    }
}

/// Parse a `rg --vimgrep` line: `<path>:<line>:<col>:<text>` (handles Windows/colon paths gracefully).
pub fn parse_vimgrep_line(root: &Path, raw: &str) -> Option<RipgrepHit> {
    let mut iter = raw.splitn(4, ':');
    let raw_path = iter.next()?;
    let line_1 = iter.next()?.parse::<usize>().ok()?;
    let col_1 = iter.next()?.parse::<usize>().ok()?;
    let text = iter.next()?.to_string();

    let clean_rel = raw_path
        .strip_prefix("./")
        .or_else(|| raw_path.strip_prefix(".\\"))
        .unwrap_or(raw_path)
        .to_string();
    let full_path = root.join(&clean_rel);

    Some(RipgrepHit {
        path: full_path,
        rel_path: clean_rel,
        line: line_1.saturating_sub(1),
        col: col_1.saturating_sub(1),
        text,
    })
}

async fn run_ripgrep_fallback(
    root: PathBuf,
    term: String,
    opts: RipgrepRunOpts,
    cancel: CancelFlag,
) -> RipgrepResult {
    tokio::task::spawn_blocking(move || {
        let case_sensitive = term.chars().any(char::is_uppercase);
        let needle = if case_sensitive {
            term.clone()
        } else {
            term.to_lowercase()
        };
        let mut hits = Vec::new();
        let mut truncated = false;
        let mut stack = vec![root.clone()];

        while let Some(dir) = stack.pop() {
            if cancel.is_cancelled() {
                return RipgrepResult {
                    hits: Vec::new(),
                    truncated: false,
                    used_fallback: true,
                    error: None,
                };
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
            entries.sort();

            for path in entries {
                if cancel.is_cancelled() {
                    return RipgrepResult {
                        hits: Vec::new(),
                        truncated: false,
                        used_fallback: true,
                        error: None,
                    };
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !opts.include_hidden && name.starts_with('.') {
                    continue;
                }
                if path.is_dir() {
                    if matches!(name, ".git" | "target" | "node_modules" | ".hg" | ".svn") {
                        continue;
                    }
                    stack.push(path);
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                if meta.len() > 2 * 1024 * 1024 {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
                };
                let sample = &bytes[..bytes.len().min(4096)];
                if sample.contains(&0) {
                    continue;
                }
                let text = String::from_utf8_lossy(&bytes);
                let rel_path = path
                    .strip_prefix(&root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");

                for (line_idx, line) in text.lines().enumerate() {
                    let found_col = if case_sensitive {
                        line.find(&needle)
                    } else {
                        line.to_lowercase().find(&needle)
                    };
                    if let Some(byte_col) = found_col {
                        let col = line[..byte_col.min(line.len())].chars().count();
                        hits.push(RipgrepHit {
                            path: path.clone(),
                            rel_path: rel_path.clone(),
                            line: line_idx,
                            col,
                            text: line.chars().take(400).collect(),
                        });
                        if hits.len() >= opts.max_results {
                            truncated = true;
                            return RipgrepResult {
                                hits,
                                truncated,
                                used_fallback: true,
                                error: None,
                            };
                        }
                    }
                }
            }
        }

        RipgrepResult {
            hits,
            truncated,
            used_fallback: true,
            error: None,
        }
    })
    .await
    .unwrap_or(RipgrepResult {
        hits: Vec::new(),
        truncated: false,
        used_fallback: true,
        error: Some("Search task panicked".into()),
    })
}

/// Run async `fd` (or automatic pure-Rust recursive walker if `fd` is unavailable) with cancellation.
pub async fn run_fd(
    root: PathBuf,
    term: String,
    extra_args: Vec<String>,
    opts: FdRunOpts,
    cancel: CancelFlag,
) -> FdResult {
    if cancel.is_cancelled() {
        return FdResult {
            entries: Vec::new(),
            truncated: false,
            used_fallback: false,
            error: None,
        };
    }

    let mut cmd = Command::new(&opts.bin);
    cmd.current_dir(&root)
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(["--color=never", "--strip-cwd-prefix"]);
    if opts.include_hidden {
        cmd.arg("--hidden");
    }
    cmd.args(&extra_args);
    if !term.trim().is_empty() {
        cmd.arg(&term);
    }

    match cmd.spawn() {
        Ok(mut child) => {
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let mut entries = Vec::new();
            let mut truncated = false;

            if let Some(out) = stdout {
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if cancel.is_cancelled() {
                        let _ = child.kill().await;
                        return FdResult {
                            entries: Vec::new(),
                            truncated: false,
                            used_fallback: false,
                            error: None,
                        };
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let clean = trimmed
                        .strip_prefix("./")
                        .or_else(|| trimmed.strip_prefix(".\\"))
                        .unwrap_or(trimmed);
                    let without_slash = clean.trim_end_matches(['/', '\\']);
                    if without_slash.is_empty() {
                        continue;
                    }
                    let full_path = root.join(without_slash);
                    let is_dir = clean.ends_with('/') || clean.ends_with('\\') || full_path.is_dir();
                    entries.push(FdEntry {
                        path: full_path,
                        rel_path: without_slash.replace('\\', "/"),
                        is_dir,
                    });
                    if entries.len() >= opts.max_results {
                        truncated = true;
                        let _ = child.kill().await;
                        break;
                    }
                }
            }

            let status = child.wait().await.ok();
            let mut err_msg = None;
            if !truncated
                && entries.is_empty()
                && status.is_some_and(|s| !s.success())
                && let Some(err) = stderr
            {
                let mut reader = BufReader::new(err).lines();
                if let Ok(Some(first)) = reader.next_line().await {
                    let trimmed = first.trim().to_string();
                    if !trimmed.is_empty() {
                        err_msg = Some(trimmed);
                    }
                }
            }

            FdResult {
                entries,
                truncated,
                used_fallback: false,
                error: err_msg,
            }
        }
        Err(_) => run_fd_fallback(root, term, extra_args, opts, cancel).await,
    }
}

async fn run_fd_fallback(
    root: PathBuf,
    term: String,
    extra_args: Vec<String>,
    opts: FdRunOpts,
    cancel: CancelFlag,
) -> FdResult {
    tokio::task::spawn_blocking(move || {
        let include_hidden = opts.include_hidden
            || extra_args.iter().any(|a| a == "-H" || a == "--hidden");
        let ext_filter: Option<String> = extra_args
            .windows(2)
            .find_map(|w| (w[0] == "-e" || w[0] == "--extension").then(|| w[1].to_lowercase()));
        let only_dirs = extra_args
            .windows(2)
            .any(|w| (w[0] == "-t" || w[0] == "--type") && matches!(w[1].as_str(), "d" | "directory"));
        let only_files = extra_args
            .windows(2)
            .any(|w| (w[0] == "-t" || w[0] == "--type") && matches!(w[1].as_str(), "f" | "file"));

        let term_lower = term.trim().to_lowercase();
        let mut entries = Vec::new();
        let mut truncated = false;
        let mut queue = std::collections::VecDeque::from([root.clone()]);

        while let Some(dir) = queue.pop_front() {
            if cancel.is_cancelled() {
                return FdResult {
                    entries: Vec::new(),
                    truncated: false,
                    used_fallback: true,
                    error: None,
                };
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut children: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
            children.sort();

            for path in children {
                if cancel.is_cancelled() {
                    return FdResult {
                        entries: Vec::new(),
                        truncated: false,
                        used_fallback: true,
                        error: None,
                    };
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !include_hidden && name.starts_with('.') {
                    continue;
                }
                let is_dir = path.is_dir();
                if is_dir && matches!(name, ".git" | "target" | "node_modules" | ".hg" | ".svn") {
                    continue;
                }
                if is_dir {
                    queue.push_back(path.clone());
                }
                if only_dirs && !is_dir {
                    continue;
                }
                if only_files && is_dir {
                    continue;
                }
                if let Some(ref ext) = ext_filter {
                    let actual = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(str::to_lowercase);
                    if actual.as_deref() != Some(ext.as_str()) {
                        continue;
                    }
                }
                let rel_path = path
                    .strip_prefix(&root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                if !term_lower.is_empty() && !rel_path.to_lowercase().contains(&term_lower) {
                    continue;
                }
                entries.push(FdEntry {
                    path,
                    rel_path,
                    is_dir,
                });
                if entries.len() >= opts.max_results {
                    truncated = true;
                    return FdResult {
                        entries,
                        truncated,
                        used_fallback: true,
                        error: None,
                    };
                }
            }
        }

        FdResult {
            entries,
            truncated,
            used_fallback: true,
            error: None,
        }
    })
    .await
    .unwrap_or(FdResult {
        entries: Vec::new(),
        truncated: false,
        used_fallback: true,
        error: Some("Walk task panicked".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vimgrep_output_line() {
        let root = Path::new("/tmp/repo");
        let hit = parse_vimgrep_line(root, "./src/main.rs:42:5:fn main() { let x = a:b; }")
            .expect("must parse");
        assert_eq!(hit.rel_path, "src/main.rs");
        assert_eq!(hit.path, PathBuf::from("/tmp/repo/src/main.rs"));
        assert_eq!(hit.line, 41);
        assert_eq!(hit.col, 4);
        assert_eq!(hit.text, "fn main() { let x = a:b; }");
    }

    #[tokio::test]
    async fn fallback_ripgrep_and_fd_work_without_external_binaries() {
        let tmp = std::env::temp_dir().join(format!("glyphst_consult_be_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("src/lib.rs"), "pub fn alpha_beacon() {}\npub fn beta() {}\n")
            .unwrap();
        std::fs::write(tmp.join("README.md"), "# Consult Test\nalpha_beacon docs\n").unwrap();

        let rg_res = run_ripgrep(
            tmp.clone(),
            "alpha_beacon".into(),
            Vec::new(),
            RipgrepRunOpts {
                bin: "__nonexistent_rg_bin__".into(),
                max_results: 100,
                include_hidden: false,
            },
            CancelFlag::new(),
        )
        .await;
        assert!(rg_res.used_fallback);
        assert_eq!(rg_res.hits.len(), 2);

        let fd_res = run_fd(
            tmp.clone(),
            String::new(),
            vec!["-e".into(), "rs".into()],
            FdRunOpts {
                bin: "__nonexistent_fd_bin__".into(),
                max_results: 100,
                include_hidden: false,
            },
            CancelFlag::new(),
        )
        .await;
        assert!(fd_res.used_fallback);
        assert_eq!(fd_res.entries.len(), 1);
        assert_eq!(fd_res.entries[0].rel_path, "src/lib.rs");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
