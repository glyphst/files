use anyhow::{Context, Result};
use glyphst_core::{
    compute_config_fingerprint, default_build_stamp_path, default_cache_target_dir,
    read_build_stamp, write_build_stamp, ConfigBuildStamp,
};
use std::path::{Path, PathBuf};

/// Resolve the custom XMonad-Rust binary path from environment inputs.
/// Precedence: `GLYPHST_CUSTOM_BIN` → `$XDG_DATA_HOME/glyphst-files/glyphst-files-custom`
/// → `$HOME/.local/share/glyphst-files/glyphst-files-custom` → `<temp_dir>/glyphst-files/glyphst-files-custom`.
pub fn resolve_custom_binary_path(
    custom_bin_env: Option<PathBuf>,
    xdg_data_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> PathBuf {
    if let Some(override_bin) = custom_bin_env.filter(|p| !p.as_os_str().is_empty()) {
        return override_bin;
    }
    let base = xdg_data_home
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| home.map(|h| h.join(".local").join("share")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("glyphst-files").join("glyphst-files-custom")
}

/// XDG data path where user-compiled XMonad-Rust binaries are installed:
/// `$GLYPHST_CUSTOM_BIN`, or `$XDG_DATA_HOME/glyphst-files/glyphst-files-custom`
/// (default `~/.local/share/glyphst-files/glyphst-files-custom`).
pub fn custom_binary_path() -> PathBuf {
    resolve_custom_binary_path(
        std::env::var_os("GLYPHST_CUSTOM_BIN").map(PathBuf::from),
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

/// Resolve the Pure XMonad-Rust user config crate directory from environment inputs.
/// Precedence: `GLYPHST_CONFIG_DIR` → `$XDG_CONFIG_HOME/glyphst-files` → `$HOME/.config/glyphst-files`.
pub fn resolve_config_dir(
    config_dir_env: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> PathBuf {
    if let Some(override_dir) = config_dir_env.filter(|p| !p.as_os_str().is_empty()) {
        return override_dir;
    }
    let base = xdg_config_home
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| home.map(|h| h.join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("glyphst-files")
}

/// Default XDG config directory for Pure XMonad-Rust user configuration:
/// `$GLYPHST_CONFIG_DIR`, or `$XDG_CONFIG_HOME/glyphst-files` (default `~/.config/glyphst-files`).
pub fn default_config_dir() -> PathBuf {
    resolve_config_dir(
        std::env::var_os("GLYPHST_CONFIG_DIR").map(PathBuf::from),
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

/// Strip launcher-only flags (`--rebuild`, `--no-rebuild`) before forwarding CLI args to the custom binary.
pub fn strip_launcher_flags(args: &[String]) -> Vec<String> {
    args.iter()
        .filter(|a| !matches!(a.as_str(), "--rebuild" | "--no-rebuild"))
        .cloned()
        .collect()
}

/// Determine whether a config crate at `config_dir` needs a rebuild before launching `custom_bin`.
pub fn needs_auto_rebuild(
    config_dir: &Path,
    custom_bin: &Path,
    stamp_path: &Path,
    force_rebuild: bool,
) -> Result<bool> {
    if force_rebuild || !is_executable_file(custom_bin) {
        return Ok(true);
    }
    let fp = compute_config_fingerprint(config_dir)?;
    let expected = ConfigBuildStamp::new(config_dir, custom_bin, fp);
    Ok(read_build_stamp(stamp_path).as_ref() != Some(&expected))
}

/// Detect `(package_name, bin_name)` from `Cargo.toml`, defaulting to `("glyphst-files-custom", "glyphst-files-custom")`.
fn detect_config_names(config_dir: &Path) -> (String, String) {
    let Ok(raw) = std::fs::read_to_string(config_dir.join("Cargo.toml")) else {
        return (
            "glyphst-files-custom".to_string(),
            "glyphst-files-custom".to_string(),
        );
    };
    let mut section = "";
    let mut bin_name: Option<String> = None;
    let mut pkg_name: Option<String> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("name")
            && let Some(rhs) = rest.trim_start().strip_prefix('=')
        {
            let val = rhs.trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                if section == "[[bin]]" && bin_name.is_none() {
                    bin_name = Some(val.to_string());
                } else if section == "[package]" && pkg_name.is_none() {
                    pkg_name = Some(val.to_string());
                }
            }
        }
    }
    let pkg = pkg_name
        .clone()
        .unwrap_or_else(|| "glyphst-files-custom".to_string());
    let bin = bin_name.or(pkg_name).unwrap_or_else(|| pkg.clone());
    (pkg, bin)
}

/// Compile the user's Pure XMonad-Rust config crate into `target_dir`, atomically install to `custom_bin`,
/// and persist the post-build fingerprint stamp so subsequent launches skip Cargo in < 1ms.
fn build_and_install_config(
    config_dir: &Path,
    custom_bin: &Path,
    target_dir: &Path,
    stamp_path: &Path,
) -> Result<()> {
    eprintln!(
        "glyphst-files: compiling custom config in {} ...",
        config_dir.display()
    );
    let (pkg_name, bin_name) = detect_config_names(config_dir);
    // Clear only the leaf config crate's cached artifact (keeps all dependencies cached!) so Cargo
    // always recompiles even when Nix store symlinks have `mtime = 1970-01-01`.
    let _ = std::process::Command::new("cargo")
        .args(["clean", "-p", &pkg_name])
        .current_dir(config_dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .output();

    let output = std::process::Command::new("cargo")
        .arg("build")
        .current_dir(config_dir)
        .env("CARGO_TARGET_DIR", target_dir)
        .output()
        .with_context(|| {
            format!(
                "failed to run `cargo build` in {} (pass --stock to run stock defaults)",
                config_dir.display()
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !stderr.is_empty() {
            eprint!("{stderr}");
        }
        let hint = if is_executable_file(custom_bin) {
            "fix the config error, or pass `--no-rebuild` (previous custom build) or `--stock` (stock defaults)"
        } else {
            "fix the config error, or pass `--stock` to run stock defaults"
        };
        anyhow::bail!(
            "failed to compile custom config in {} ({hint})",
            config_dir.display()
        );
    }

    let built_bin = target_dir.join("debug").join(&bin_name);
    if !built_bin.is_file() {
        anyhow::bail!(
            "cargo build succeeded, but expected binary {} was not found",
            built_bin.display()
        );
    }

    if let Some(parent) = custom_bin.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let tmp = custom_bin.with_extension("tmp");
    std::fs::copy(&built_bin, &tmp)
        .and_then(|_| std::fs::rename(&tmp, custom_bin))
        .with_context(|| format!("failed to install custom binary to {}", custom_bin.display()))?;

    // Recompute fingerprint AFTER build so newly generated/updated `Cargo.lock` matches on next launch.
    let post_fp = compute_config_fingerprint(config_dir)?;
    let stamp = ConfigBuildStamp::new(config_dir, custom_bin, post_fp);
    let _ = write_build_stamp(stamp_path, &stamp);
    Ok(())
}

/// XMonad-style launcher auto-build & auto-dispatch:
/// 1. If a Pure XMonad-Rust config crate exists at `$GLYPHST_CONFIG_DIR` (default `~/.config/glyphst-files`),
///    checks its content fingerprint against `$XDG_CACHE_HOME/glyphst-files/build-stamp.json` and
///    automatically compiles + installs it when missing, changed, or `--rebuild` is passed.
/// 2. If the compiled custom binary exists at `$GLYPHST_CUSTOM_BIN` (default `~/.local/share/glyphst-files/glyphst-files-custom`),
///    immediately `execve`s into it with arguments preserved.
pub fn maybe_exec_custom_binary(args: &[String]) -> Result<()> {
    if std::env::var_os("GLYPHST_CUSTOM").is_some() {
        return Ok(());
    }
    if args.iter().any(|a| a == "--stock") {
        return Ok(());
    }
    if matches!(
        args.first().map(String::as_str),
        Some("ctl" | "init-config" | "-h" | "--help" | "-V" | "--version")
    ) {
        return Ok(());
    }

    let force_rebuild = args.iter().any(|a| a == "--rebuild");
    let no_rebuild = args.iter().any(|a| a == "--no-rebuild");
    let config_dir = default_config_dir();
    let custom = custom_binary_path();

    if config_dir.join("Cargo.toml").is_file() && !no_rebuild {
        let target_dir = default_cache_target_dir();
        let stamp_path = default_build_stamp_path();
        if needs_auto_rebuild(&config_dir, &custom, &stamp_path, force_rebuild)? {
            build_and_install_config(&config_dir, &custom, &target_dir, &stamp_path)?;
        }
    }

    if !is_executable_file(&custom) {
        return Ok(());
    }

    // Never exec into ourselves if the user invoked the custom binary directly.
    if let (Ok(cur), Ok(target)) = (std::env::current_exe(), std::fs::canonicalize(&custom))
        && std::fs::canonicalize(cur).ok().as_ref() == Some(&target)
    {
        return Ok(());
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let forward_args = strip_launcher_flags(args);
        let err = std::process::Command::new(&custom)
            .args(&forward_args)
            .env("GLYPHST_CUSTOM", "1")
            .exec();
        anyhow::bail!(
            "failed to launch custom binary {} (pass --stock to bypass): {err}",
            custom.display()
        );
    }

    #[cfg(not(unix))]
    {
        Ok(())
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// How a scaffolded user config crate resolves `glyphst-*` dependencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepSource {
    /// Local workspace path dependencies (picks up uncommitted local changes immediately).
    LocalWorkspace(PathBuf),
    /// Git repository dependencies (portable across NixOS / multi-host setups).
    Git(String),
    /// Published crates.io registry dependencies.
    Registry,
}

#[derive(Debug, Clone)]
pub struct ScaffoldOptions {
    pub dep_source: DepSource,
    /// When `true`, `Space r r` atomically copies the rebuilt binary to `custom_binary_path()`.
    /// When `false` (`--no-install`), `Space r r` reloads directly from `target/debug/glyphst-files-custom`.
    pub install_on_reload: bool,
    pub force: bool,
}

pub struct ScaffoldResult {
    pub config_dir: PathBuf,
    pub main_rs: PathBuf,
    pub cargo_toml: PathBuf,
    pub custom_bin: Option<PathBuf>,
}

/// Scaffold a standalone Pure XMonad-Rust user config crate at `config_dir` (backwards-compatible wrapper).
#[cfg(test)]
pub fn scaffold_user_config(
    config_dir: &Path,
    local_workspace: Option<&Path>,
    force: bool,
) -> Result<ScaffoldResult> {
    let dep_source = match local_workspace {
        Some(ws) => DepSource::LocalWorkspace(ws.to_path_buf()),
        None => DepSource::Registry,
    };
    scaffold_user_config_with_options(
        config_dir,
        &ScaffoldOptions {
            dep_source,
            install_on_reload: true,
            force,
        },
    )
}

/// Scaffold a standalone Pure XMonad-Rust user config crate at `config_dir` using `opts`.
pub fn scaffold_user_config_with_options(
    config_dir: &Path,
    opts: &ScaffoldOptions,
) -> Result<ScaffoldResult> {
    let src_dir = config_dir.join("src");
    let cargo_cfg_dir = config_dir.join(".cargo");
    std::fs::create_dir_all(&src_dir)
        .with_context(|| format!("failed to create {}", src_dir.display()))?;
    std::fs::create_dir_all(&cargo_cfg_dir)
        .with_context(|| format!("failed to create {}", cargo_cfg_dir.display()))?;

    let main_rs = src_dir.join("main.rs");
    let cargo_toml = config_dir.join("Cargo.toml");
    let cargo_config = cargo_cfg_dir.join("config.toml");
    let gitignore = config_dir.join(".gitignore");

    if main_rs.exists() && !opts.force {
        anyhow::bail!(
            "{} already exists (pass --force to overwrite)",
            main_rs.display()
        );
    }

    let dep_spec = |crate_name: &str| -> String {
        match &opts.dep_source {
            DepSource::LocalWorkspace(ws) => {
                let p = ws.join("crates").join(crate_name);
                format!("{crate_name} = {{ path = \"{}\" }}", p.display())
            }
            DepSource::Git(url) => format!("{crate_name} = {{ git = \"{url}\" }}"),
            DepSource::Registry => format!("{crate_name} = \"0.1\""),
        }
    };

    let cargo_toml_content = format!(
        r#"[package]
name = "glyphst-files-custom"
version = "0.1.0"
edition = "2024"

[[bin]]
name = "glyphst-files-custom"
path = "src/main.rs"

[dependencies]
anyhow = "1.0"
tokio = {{ version = "1.48", features = ["rt-multi-thread", "macros"] }}
serde_json = "1.0"
{sdk}
{core}
{tui}
{files}
{editor}
{git}
{which_key}
{orderless}
{vertico_multiform}
{consult}
{zoxide}
{diskusage}
{terminal}

[profile.dev]
opt-level = 1
debug = "line-tables-only"

[profile.dev.package."*"]
opt-level = 2
debug = false
"#,
        sdk = dep_spec("glyphst-sdk"),
        core = dep_spec("glyphst-core"),
        tui = dep_spec("glyphst-ui-tui"),
        files = dep_spec("glyphst-plugin-files"),
        editor = dep_spec("glyphst-plugin-editor"),
        git = dep_spec("glyphst-plugin-git"),
        which_key = dep_spec("glyphst-plugin-which-key"),
        orderless = dep_spec("glyphst-plugin-orderless"),
        vertico_multiform = dep_spec("glyphst-plugin-vertico-multiform"),
        consult = dep_spec("glyphst-plugin-consult"),
        zoxide = dep_spec("glyphst-plugin-zoxide"),
        diskusage = dep_spec("glyphst-plugin-diskusage"),
        terminal = dep_spec("glyphst-plugin-terminal"),
    );

    let cargo_config_content = r#"# Fast Linux linking (uncomment if `clang` and `mold` are installed and not set globally):
# [target.x86_64-unknown-linux-gnu]
# linker = "clang"
# rustflags = ["-C", "link-arg=-fuse-ld=mold"]
"#;

    let custom_bin = opts.install_on_reload.then(custom_binary_path);
    let (core_imports, install_helper, target_expr, reload_expr) = if custom_bin.is_some() {
        (
            "default_build_stamp_path, default_cache_target_dir, GlyphstApp, ReloadConfig, SessionSnapshot",
            r#"fn default_install_bin() -> PathBuf {
    if let Some(override_bin) = std::env::var_os("GLYPHST_CUSTOM_BIN").filter(|v| !v.is_empty()) {
        return PathBuf::from(override_bin);
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("glyphst-files").join("glyphst-files-custom")
}

"#,
            "let target_dir = default_cache_target_dir();\n    let built_bin = target_dir.join(\"debug\").join(\"glyphst-files-custom\");\n    let install_bin = default_install_bin();",
            "ReloadConfig::new(config_dir, vec![\"build\".into()], built_bin)\n                .with_target_dir(target_dir)\n                .with_install_path(install_bin)\n                .with_build_stamp(default_build_stamp_path())",
        )
    } else {
        (
            "GlyphstApp, ReloadConfig, SessionSnapshot",
            "",
            "let built_bin = config_dir.join(\"target\").join(\"debug\").join(\"glyphst-files-custom\");",
            "ReloadConfig::new(config_dir, vec![\"build\".into()], built_bin)",
        )
    };

    let main_rs_content = format!(
        r#"use anyhow::Result;
use glyphst_core::{{{core_imports}}};
use glyphst_plugin_consult::ConsultPlugin;
use glyphst_plugin_diskusage::DiskUsagePlugin;
use glyphst_plugin_editor::EditorPlugin;
use glyphst_plugin_files::{{formatters, FilesPlugin, SortBy}};
use glyphst_plugin_git::GitPlugin;
use glyphst_plugin_orderless::OrderlessPlugin;
use glyphst_plugin_terminal::TerminalPlugin;
use glyphst_plugin_vertico_multiform::VerticoMultiformPlugin;
use glyphst_plugin_which_key::WhichKeyPlugin;
use glyphst_plugin_zoxide::ZoxidePlugin;
use glyphst_sdk::{{
    themes, ModelineStyle, OpenTarget, ShellChromeConfig, TopBarStyle, Uri, WindowBorderStyle,
}};
use glyphst_ui_tui::{{run_tui, TuiExit}};
use std::path::PathBuf;
use std::time::Duration;

{install_helper}fn build_app() -> GlyphstApp {{
    let config_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    {target_expr}

    let files = FilesPlugin::default()
        .show_hidden(false)
        .default_open_target(OpenTarget::SameWindow)
        .row_formatter(formatters::media_aware_row)
        .when(
            |ctx| ctx.uri.path().contains("/Downloads"),
            |cfg| cfg.sort_by(SortBy::ModifiedDesc),
        );

    GlyphstApp::new()
        // Built-in themes inherit terminal transparency by default (append `.transparent(false)` for opaque canvas).
        .theme(themes::catppuccin_mocha())
        .add_theme(themes::tokyo_night())
        .chrome(ShellChromeConfig {{
            modeline: ModelineStyle::PerWindow,
            borders: WindowBorderStyle::MinimalDividers,
            top_bar: TopBarStyle::Always,
            show_clock: true,
            show_minibuffer: true,
        }})
        .nerd_icons(true)
        .edit_scheme_id("modern") // "modern", "helix", "emacs", or "meow" (customize via `.meow_config(...)`)
        .reload_config(
            {reload_expr},
        )
        .add_plugins((
            files,
            EditorPlugin,
            GitPlugin::default(),
            WhichKeyPlugin::default()
                .enabled(true)
                .delay(Duration::from_millis(250)),
            // Unload OrderlessPlugin by simply commenting out the next line!
            OrderlessPlugin::default(),
            // Emacs vertico-multiform layout rules (try `VerticoMultiformPlugin::adaptive_consult()`!).
            VerticoMultiformPlugin::default(),
            // Emacs Consult live-preview search (ripgrep, fd, line, outline, multi-source buffer).
            ConsultPlugin::default(),
            // Pure-Rust Zoxide frecency jump (Auto prioritizes managed DB if present, else reuses system db.zo).
            ZoxidePlugin::default(),
            // Spatial Disk Usage Workbench (Tree / Largest Files / By Type lenses).
            DiskUsagePlugin::default(),
            // Embedded libghostty-vt 1.0.1 PTY terminal (Background by default on close) & external launcher.
            TerminalPlugin::default(),
        ))
        .keymap(|km| {{
            // Your custom overrides (always beat plugin defaults):
            km.bind("mode == 'normal'", "space f s", "state.inspect");
        }})
}}

#[tokio::main]
async fn main() -> Result<()> {{
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut resume_snapshot: Option<SessionSnapshot> = None;
    let mut start_arg: Option<String> = None;
    let mut i = 0;
    while i < args.len() {{
        if args[i] == "--resume" {{
            if let Some(path) = args.get(i + 1) {{
                let raw = std::fs::read_to_string(path)?;
                resume_snapshot = Some(serde_json::from_str(&raw)?);
                let _ = std::fs::remove_file(path);
                i += 2;
                continue;
            }}
        }} else if !args[i].starts_with("--") && start_arg.is_none() {{
            start_arg = Some(args[i].clone());
        }}
        i += 1;
    }}

    let start_uri = match start_arg {{
        Some(arg) if arg.contains("://") => Uri::parse(&arg).map_err(anyhow::Error::msg)?,
        Some(arg) => Uri::file(std::fs::canonicalize(&arg).unwrap_or_else(|_| PathBuf::from(arg))),
        None => Uri::file(std::env::current_dir()?),
    }};

    match run_tui(build_app(), start_uri, resume_snapshot).await? {{
        TuiExit::Quit => Ok(()),
        TuiExit::Reload(exec_req) => {{
            #[cfg(unix)]
            {{
                use std::os::unix::process::CommandExt;
                let err = std::process::Command::new(&exec_req.binary_path)
                    .arg("--resume")
                    .arg(&exec_req.snapshot_path)
                    .env("GLYPHST_CUSTOM", "1")
                    .exec();
                Err(anyhow::anyhow!("execve reload failed: {{err}}"))
            }}
            #[cfg(not(unix))]
            {{
                anyhow::bail!("XMonad execve reload requires Unix")
            }}
        }}
    }}
}}
"#,
    );

    std::fs::write(&cargo_toml, cargo_toml_content)?;
    if !cargo_config.exists() || opts.force {
        std::fs::write(&cargo_config, cargo_config_content)?;
    }
    if !gitignore.exists() || opts.force {
        std::fs::write(&gitignore, "/target\n")?;
    }
    std::fs::write(&main_rs, main_rs_content)?;

    Ok(ScaffoldResult {
        config_dir: config_dir.to_path_buf(),
        main_rs,
        cargo_toml,
        custom_bin,
    })
}

pub fn run_init_config(args: &[String]) -> Result<()> {
    if args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        println!(
            "glyphst-files init-config — scaffold a Pure XMonad-Rust user config crate\n\n\
             USAGE:\n  \
               glyphst-files init-config [OPTIONS]\n\n\
             OPTIONS:\n  \
               --dir <path>              Target config crate directory (default: $XDG_CONFIG_HOME/glyphst-files)\n  \
               --local-workspace <path>  Use local path dependencies from a glyphst-files checkout\n  \
               --git <url>               Use git repository dependencies (e.g. ssh://git@github.com/glyphst/files.git)\n  \
               --no-install              Do not install into $XDG_DATA_HOME/glyphst-files/glyphst-files-custom on reload\n  \
               --force                   Overwrite existing files in the target directory\n  \
               -h, --help                Show this help message"
        );
        return Ok(());
    }

    let mut target_dir = default_config_dir();
    let mut local_workspace: Option<PathBuf> = None;
    let mut git_url: Option<String> = None;
    let mut install_on_reload = true;
    let mut force = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                let p = args
                    .get(i + 1)
                    .context("--dir requires a path argument")?;
                target_dir = PathBuf::from(p);
                i += 1;
            }
            "--local-workspace" => {
                let p = args
                    .get(i + 1)
                    .context("--local-workspace requires a path argument")?;
                local_workspace = Some(PathBuf::from(p));
                i += 1;
            }
            "--git" => {
                let u = args
                    .get(i + 1)
                    .context("--git requires a repository URL argument")?;
                git_url = Some(u.clone());
                i += 1;
            }
            "--no-install" => install_on_reload = false,
            "--force" => force = true,
            other => anyhow::bail!(
                "unknown init-config option '{other}'. Run `glyphst-files init-config --help`."
            ),
        }
        i += 1;
    }

    if local_workspace.is_some() && git_url.is_some() {
        anyhow::bail!("--local-workspace and --git are mutually exclusive");
    }

    let dep_source = if let Some(ws) = local_workspace {
        DepSource::LocalWorkspace(ws)
    } else if let Some(url) = git_url {
        DepSource::Git(url)
    } else {
        // If running from a local git checkout and neither `--local-workspace` nor `--git` was passed,
        // auto-detect it so dev builds work out of the box.
        let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");
        if checkout.join("crates").join("glyphst-sdk").exists()
            && let Ok(abs) = std::fs::canonicalize(checkout)
        {
            DepSource::LocalWorkspace(abs)
        } else {
            DepSource::Registry
        }
    };

    let res = scaffold_user_config_with_options(
        &target_dir,
        &ScaffoldOptions {
            dep_source,
            install_on_reload,
            force,
        },
    )?;
    println!("Scaffolded Pure XMonad-Rust config crate:");
    println!("  Config dir : {}", res.config_dir.display());
    println!("  Entry point: {}", res.main_rs.display());
    println!("  Manifest   : {}", res.cargo_toml.display());
    println!("\nNext steps:");
    println!("  1. Edit {}", res.main_rs.display());
    if res.custom_bin.is_some() {
        println!("  2. Launch `glyphst-files` — it will automatically compile & launch your config crate!");
        println!("     (Subsequent launches start in <1ms; any config edit triggers an automatic rebuild.)");
        println!("     Flags: `--rebuild` (force rebuild), `--no-rebuild` (skip check), `--stock` (run stock defaults).");
        println!("  3. Press `Space r r` inside the app to recompile & hot-reload with `--resume`!");
    } else {
        println!(
            "  2. Build & run in isolation (without overwriting your default custom binary):\n       cd {} && cargo run\n       # or via launcher:\n       GLYPHST_CONFIG_DIR={} GLYPHST_CUSTOM_BIN={}/target/debug/glyphst-files-custom glyphst-files",
            res.config_dir.display(),
            res.config_dir.display(),
            res.config_dir.display()
        );
        println!("  3. Press `Space r r` inside the app to recompile & hot-reload with `--resume`!");
    }
    Ok(())
}
