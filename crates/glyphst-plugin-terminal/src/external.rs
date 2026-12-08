use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Controls what happens to externally spawned OS terminal windows when `glyphst-files` quits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExternalQuitPolicy {
    /// Detach into a new session (`setsid`) so external terminals keep running in the background after quit.
    #[default]
    Detach,
    /// Track spawned child terminal processes and terminate them cleanly when `glyphst-files` quits.
    KillOnQuit,
}

/// Pure-Rust specification for which external OS terminal emulator to launch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ExternalTerminalSpec {
    /// Auto-detect: `$TERMINAL` -> `ghostty` -> `kitty` -> `wezterm` -> `alacritty` -> `foot` -> `rio` -> `konsole` -> `gnome-terminal` -> `xterm`.
    #[default]
    Auto,
    /// Explicit command and arguments (spawned with `.current_dir(cwd)`).
    Command { program: String, args: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedExternalCmd {
    pub program: String,
    pub args: Vec<String>,
}

/// Resolve an external terminal command line for `cwd` (pure testable helper).
pub fn resolve_external_terminal(
    spec: &ExternalTerminalSpec,
    cwd: &Path,
    terminal_env: Option<&str>,
    path_probe: impl Fn(&str) -> bool,
) -> Option<ResolvedExternalCmd> {
    match spec {
        ExternalTerminalSpec::Command { program, args } => Some(ResolvedExternalCmd {
            program: program.clone(),
            args: args
                .iter()
                .map(|a| a.replace("{cwd}", &cwd.to_string_lossy()))
                .collect(),
        }),
        ExternalTerminalSpec::Auto => {
            let mut candidates: Vec<String> = Vec::new();
            if let Some(env_term) = terminal_env
                && !env_term.trim().is_empty()
            {
                candidates.push(env_term.trim().to_string());
            }
            for prog in [
                "ghostty",
                "kitty",
                "wezterm",
                "alacritty",
                "foot",
                "rio",
                "gnome-terminal",
                "konsole",
                "xterm",
            ] {
                if !candidates.iter().any(|c| c == prog) {
                    candidates.push(prog.to_string());
                }
            }

            let chosen = candidates.into_iter().find(|c| path_probe(c))?;
            Some(build_emulator_cmd(&chosen, cwd))
        }
    }
}

fn build_emulator_cmd(program: &str, cwd: &Path) -> ResolvedExternalCmd {
    let base = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    let cwd_str = cwd.to_string_lossy().to_string();
    let args = match base.as_str() {
        "ghostty" => vec![format!("--working-directory={cwd_str}")],
        "kitty" => vec!["--directory".into(), cwd_str],
        "wezterm" => vec!["start".into(), "--cwd".into(), cwd_str],
        "alacritty" => vec!["--working-directory".into(), cwd_str],
        "foot" => vec!["--working-directory".into(), cwd_str],
        "rio" => vec!["--working-dir".into(), cwd_str],
        "konsole" => vec!["--workdir".into(), cwd_str],
        "gnome-terminal" => vec![format!("--working-directory={cwd_str}")],
        _ => Vec::new(),
    };
    ResolvedExternalCmd {
        program: program.to_string(),
        args,
    }
}

pub fn binary_in_path(name: &str) -> bool {
    let p = Path::new(name);
    if p.components().count() > 1 {
        return p.is_file();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_var) {
        if dir.join(name).is_file() {
            return true;
        }
    }
    false
}

/// Spawn an external OS terminal emulator at `cwd` respecting `quit_policy`.
pub fn spawn_external_terminal(
    spec: &ExternalTerminalSpec,
    cwd: &Path,
    quit_policy: ExternalQuitPolicy,
) -> Result<(String, Child), String> {
    let env_term = std::env::var("TERMINAL").ok();
    let resolved = resolve_external_terminal(spec, cwd, env_term.as_deref(), binary_in_path)
        .ok_or_else(|| {
            "No external terminal emulator found (set $TERMINAL or TerminalPlugin::external_terminal)"
                .to_string()
        })?;

    let mut cmd = Command::new(&resolved.program);
    cmd.args(&resolved.args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(unix)]
    if quit_policy == ExternalQuitPolicy::Detach {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                Ok(())
            });
        }
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch `{}`: {e}", resolved.program))?;
    Ok((resolved.program, child))
}

/// Terminate a tracked external child process (best-effort).
pub fn kill_external_child(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as libc::pid_t;
        if pid > 1 {
            unsafe {
                let _ = libc::kill(pid, libc::SIGTERM);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn normalize_dir_or_cwd(p: Option<PathBuf>) -> PathBuf {
    p.filter(|d| d.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/"))
}
