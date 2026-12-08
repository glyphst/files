use crate::jobs::JobManager;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// Resolve the XDG cache directory for `glyphst-files` (`$XDG_CACHE_HOME/glyphst-files`
/// or `$HOME/.cache/glyphst-files`).
pub fn resolve_cache_dir(xdg_cache_home: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    let base = xdg_cache_home
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| home.map(|h| h.join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("glyphst-files")
}

/// Default cache directory for `glyphst-files` (`$XDG_CACHE_HOME/glyphst-files`).
pub fn default_cache_dir() -> PathBuf {
    resolve_cache_dir(
        std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

/// Shared Cargo `CARGO_TARGET_DIR` for user config builds (`$XDG_CACHE_HOME/glyphst-files/target`).
/// Keeping `target/` in the XDG cache prevents build artifacts from polluting `~/.config/glyphst-files`
/// or a NixOS dotfiles repository.
pub fn default_cache_target_dir() -> PathBuf {
    default_cache_dir().join("target")
}

/// Default build-stamp metadata file (`$XDG_CACHE_HOME/glyphst-files/build-stamp.json`) shared
/// between CLI auto-build-on-launch and in-app `Space r r` reloads.
pub fn default_build_stamp_path() -> PathBuf {
    default_cache_dir().join("build-stamp.json")
}

/// Canonicalize a path for stable stamp comparisons (falls back to parent canonicalization if the
/// leaf does not exist yet, or the original path on error).
fn normalize_stamp_path(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(c_parent) = std::fs::canonicalize(parent)
    {
        return c_parent.join(name);
    }
    path.to_path_buf()
}

/// Persisted fingerprint of the last successful custom config build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigBuildStamp {
    pub config_dir: PathBuf,
    pub binary_path: PathBuf,
    pub fingerprint: String,
}

impl ConfigBuildStamp {
    pub fn new(config_dir: &Path, binary_path: &Path, fingerprint: String) -> Self {
        Self {
            config_dir: normalize_stamp_path(config_dir),
            binary_path: normalize_stamp_path(binary_path),
            fingerprint,
        }
    }
}

/// Deterministic FNV-1a 128-bit hash of the user config crate's source files:
/// `Cargo.toml`, `Cargo.lock` (if present), `.cargo/config.toml` / `.cargo/config` (if present),
/// `build.rs` (if present), and all `.rs` files recursively under `src/`.
///
/// Uses content hashing rather than `mtime` alone so Nix store symlinks (whose `mtime` is epoch
/// `1970-01-01`) reliably trigger rebuilds whenever the underlying store path or content changes.
pub fn compute_config_fingerprint(config_dir: &Path) -> Result<String> {
    let mut files: Vec<(String, PathBuf)> = Vec::new();

    for rel in [
        "Cargo.toml",
        "Cargo.lock",
        ".cargo/config.toml",
        ".cargo/config",
        "build.rs",
    ] {
        let full = config_dir.join(rel);
        if full.is_file() {
            files.push((rel.to_string(), full));
        }
    }

    let src_dir = config_dir.join("src");
    if src_dir.is_dir() {
        let mut visited_dirs = HashSet::new();
        collect_rs_files(&src_dir, "src", &mut visited_dirs, &mut files, 0)?;
    }

    files.sort_by(|a, b| a.0.cmp(&b.0));

    const FNV_OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const FNV_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    let mut hash = FNV_OFFSET_BASIS;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u128::from(b);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };

    for (rel, full) in &files {
        let content = std::fs::read(full)
            .with_context(|| format!("failed to read config source {}", full.display()))?;
        feed(rel.as_bytes());
        feed(&[0xff]);
        feed(&(content.len() as u64).to_le_bytes());
        feed(&content);
        feed(&[0x00]);
    }

    Ok(format!("{hash:032x}"))
}

fn collect_rs_files(
    dir: &Path,
    rel_prefix: &str,
    visited_dirs: &mut HashSet<PathBuf>,
    out: &mut Vec<(String, PathBuf)>,
    depth: usize,
) -> Result<()> {
    if depth > 16 {
        return Ok(());
    }
    let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited_dirs.insert(canonical) {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir)
        .with_context(|| format!("failed to list config directory {}", dir.display()))?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = format!("{rel_prefix}/{name}");
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.is_dir() {
                collect_rs_files(&path, &rel, visited_dirs, out, depth + 1)?;
            } else if meta.is_file() && path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push((rel, path));
            }
        }
    }
    Ok(())
}

pub fn read_build_stamp(path: &Path) -> Option<ConfigBuildStamp> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn write_build_stamp(path: &Path, stamp: &ConfigBuildStamp) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(stamp)?;
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Pure-Rust XMonad-style compile-and-reload configuration.
#[derive(Debug, Clone)]
pub struct ReloadConfig {
    pub manifest_dir: PathBuf,
    pub cargo_args: Vec<String>,
    pub binary_path: PathBuf,
    /// Optional XDG launcher target (e.g., `$XDG_DATA_HOME/glyphst-files/glyphst-files-custom`)
    /// updated atomically on build success so stock binaries & `.desktop` entries run the new build.
    pub install_path: Option<PathBuf>,
    /// Optional `CARGO_TARGET_DIR` passed to `cargo build` (e.g., `$XDG_CACHE_HOME/glyphst-files/target`).
    pub cargo_target_dir: Option<PathBuf>,
    /// Optional build-stamp file updated on successful build so CLI auto-build stays in sync.
    pub build_stamp_path: Option<PathBuf>,
}

impl ReloadConfig {
    pub fn new(
        manifest_dir: impl Into<PathBuf>,
        cargo_args: Vec<String>,
        binary_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            manifest_dir: manifest_dir.into(),
            cargo_args,
            binary_path: binary_path.into(),
            install_path: None,
            cargo_target_dir: None,
            build_stamp_path: None,
        }
    }

    pub fn with_install_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.install_path = Some(path.into());
        self
    }

    pub fn with_target_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.cargo_target_dir = Some(path.into());
        self
    }

    pub fn with_build_stamp(mut self, path: impl Into<PathBuf>) -> Self {
        self.build_stamp_path = Some(path.into());
        self
    }
}

/// Signal emitted by `GlyphstApp` once a background rebuild succeeds and the session snapshot is written.
#[derive(Debug, Clone)]
pub struct ReloadExecRequest {
    pub binary_path: PathBuf,
    pub snapshot_path: PathBuf,
}

#[derive(Debug, Clone)]
pub enum ReloadBuildOutcome {
    Success { binary_path: PathBuf },
    Failed { stderr: String },
}

/// Run `cargo build` asynchronously as a tracked `JobManager` background job.
pub async fn run_reload_build(config: ReloadConfig, jobs: JobManager) -> ReloadBuildOutcome {
    let (job_id, _, _) = jobs.create_job("XMonad Reload: cargo build", "reload", false);
    let mut cmd = Command::new("cargo");
    cmd.args(&config.cargo_args)
        .current_dir(&config.manifest_dir);
    if let Some(ref target_dir) = config.cargo_target_dir {
        cmd.env("CARGO_TARGET_DIR", target_dir);
    }
    let output = cmd.output().await;

    match output {
        Ok(out) if out.status.success() => {
            let mut exec_bin = config.binary_path.clone();
            if let Some(ref dest) = config.install_path {
                if let Some(parent) = dest.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let tmp = dest.with_extension("tmp");
                match std::fs::copy(&config.binary_path, &tmp)
                    .and_then(|_| std::fs::rename(&tmp, dest))
                {
                    Ok(()) => {
                        exec_bin = dest.clone();
                    }
                    Err(e) => {
                        let msg = format!(
                            "Built binary, but failed to install to {}: {e}",
                            dest.display()
                        );
                        jobs.fail(job_id, msg.clone());
                        return ReloadBuildOutcome::Failed { stderr: msg };
                    }
                }
            }
            if let Some(ref stamp_path) = config.build_stamp_path
                && let Ok(fp) = compute_config_fingerprint(&config.manifest_dir)
            {
                let stamp = ConfigBuildStamp::new(&config.manifest_dir, &exec_bin, fp);
                let _ = write_build_stamp(stamp_path, &stamp);
            }
            jobs.complete(job_id, "Build succeeded — execve reloading");
            ReloadBuildOutcome::Success {
                binary_path: exec_bin,
            }
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            jobs.fail(job_id, "Compilation failed (see scratch buffer)");
            ReloadBuildOutcome::Failed { stderr }
        }
        Err(e) => {
            let msg = format!("Failed to spawn cargo: {e}");
            jobs.fail(job_id, msg.clone());
            ReloadBuildOutcome::Failed { stderr: msg }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_fingerprint_detects_content_nested_rs_and_cargo_config_changes() {
        let tmp = std::env::temp_dir().join(format!("glyphst_fp_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("Cargo.toml"), "[package]\nname = \"c\"\n").unwrap();
        std::fs::write(tmp.join("src/main.rs"), "fn main() {}\n").unwrap();

        let fp1 = compute_config_fingerprint(&tmp).unwrap();
        let fp1_again = compute_config_fingerprint(&tmp).unwrap();
        assert_eq!(fp1, fp1_again);
        assert_eq!(fp1.len(), 32);

        // Editing content changes fingerprint deterministically
        std::fs::write(tmp.join("src/main.rs"), "fn main() { /* v2 */ }\n").unwrap();
        let fp2 = compute_config_fingerprint(&tmp).unwrap();
        assert_ne!(fp1, fp2);

        // Adding a nested .rs file changes fingerprint
        std::fs::create_dir_all(tmp.join("src/extra")).unwrap();
        std::fs::write(tmp.join("src/extra/mod.rs"), "pub const X: u8 = 1;\n").unwrap();
        let fp3 = compute_config_fingerprint(&tmp).unwrap();
        assert_ne!(fp2, fp3);

        // Adding local `.cargo/config.toml` (e.g. Cargo [patch] override) changes fingerprint
        std::fs::create_dir_all(tmp.join(".cargo")).unwrap();
        std::fs::write(tmp.join(".cargo/config.toml"), "[patch.crates-io]\n").unwrap();
        let fp4 = compute_config_fingerprint(&tmp).unwrap();
        assert_ne!(fp3, fp4);

        // Stamp roundtrip & cache dir resolution
        let stamp_path = tmp.join("cache/build-stamp.json");
        let bin_path = tmp.join("bin/glyphst-files-custom");
        let stamp = ConfigBuildStamp::new(&tmp, &bin_path, fp4.clone());
        write_build_stamp(&stamp_path, &stamp).unwrap();
        assert_eq!(read_build_stamp(&stamp_path), Some(stamp));

        assert_eq!(
            resolve_cache_dir(Some(PathBuf::from("/xdg/cache")), Some(PathBuf::from("/h"))),
            PathBuf::from("/xdg/cache/glyphst-files")
        );
        assert_eq!(
            resolve_cache_dir(None, Some(PathBuf::from("/h"))),
            PathBuf::from("/h/.cache/glyphst-files")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
