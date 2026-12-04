use crate::jobs::JobManager;
use std::path::PathBuf;
use tokio::process::Command;

/// Pure-Rust XMonad-style compile-and-reload configuration.
#[derive(Debug, Clone)]
pub struct ReloadConfig {
    pub manifest_dir: PathBuf,
    pub cargo_args: Vec<String>,
    pub binary_path: PathBuf,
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
        }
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
    let output = Command::new("cargo")
        .args(&config.cargo_args)
        .current_dir(&config.manifest_dir)
        .output()
        .await;

    match output {
        Ok(out) if out.status.success() => {
            jobs.complete(job_id, "Build succeeded — execve reloading");
            ReloadBuildOutcome::Success {
                binary_path: config.binary_path,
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
