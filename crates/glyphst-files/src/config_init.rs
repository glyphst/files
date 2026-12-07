use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// XDG data path where user-compiled XMonad-Rust binaries are installed:
/// `$XDG_DATA_HOME/glyphst-files/glyphst-files-custom` (or `~/.local/share/glyphst-files/glyphst-files-custom`).
pub fn custom_binary_path() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("glyphst-files").join("glyphst-files-custom")
}

/// Default XDG config directory for Pure XMonad-Rust user configuration:
/// `$XDG_CONFIG_HOME/glyphst-files` (or `~/.config/glyphst-files`).
pub fn default_config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("glyphst-files")
}

/// XMonad-style launcher auto-dispatch:
/// When a prebuilt stock `glyphst-files` binary (from CLI or a future GUI `.desktop` file)
/// starts up and detects `$XDG_DATA_HOME/glyphst-files/glyphst-files-custom`, it immediately
/// `execve`s into the user's compiled binary with exact arguments preserved.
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

    let custom = custom_binary_path();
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
        let err = std::process::Command::new(&custom)
            .args(args)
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

pub struct ScaffoldResult {
    pub config_dir: PathBuf,
    pub main_rs: PathBuf,
    pub cargo_toml: PathBuf,
    pub custom_bin: PathBuf,
}

/// Scaffold a standalone Pure XMonad-Rust user config crate at `config_dir`.
pub fn scaffold_user_config(
    config_dir: &Path,
    local_workspace: Option<&Path>,
    force: bool,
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

    if main_rs.exists() && !force {
        anyhow::bail!(
            "{} already exists (pass --force to overwrite)",
            main_rs.display()
        );
    }

    let dep_spec = |crate_name: &str| -> String {
        if let Some(ws) = local_workspace {
            let p = ws.join("crates").join(crate_name);
            format!("{crate_name} = {{ path = \"{}\" }}", p.display())
        } else {
            format!("{crate_name} = \"0.1\"")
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
    );

    let cargo_config_content = r#"# Fast Linux linking (uncomment if `clang` and `mold` are installed):
# [target.x86_64-unknown-linux-gnu]
# linker = "clang"
# rustflags = ["-C", "link-arg=-fuse-ld=mold"]
"#;

    let custom_bin = custom_binary_path();
    let main_rs_content = format!(
        r#"use anyhow::Result;
use glyphst_core::{{GlyphstApp, ReloadConfig, SessionSnapshot}};
use glyphst_plugin_editor::EditorPlugin;
use glyphst_plugin_files::{{formatters, FilesPlugin, SortBy}};
use glyphst_plugin_git::GitPlugin;
use glyphst_plugin_orderless::OrderlessPlugin;
use glyphst_plugin_which_key::WhichKeyPlugin;
use glyphst_sdk::{{
    themes, ModelineStyle, OpenTarget, ShellChromeConfig, TopBarStyle, Uri, WindowBorderStyle,
}};
use glyphst_ui_tui::{{run_tui, TuiExit}};
use std::path::PathBuf;
use std::time::Duration;

fn build_app() -> GlyphstApp {{
    let config_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let built_bin = config_dir.join("target").join("debug").join("glyphst-files-custom");
    let install_bin = PathBuf::from(r"{install_bin}");

    let files = FilesPlugin::default()
        .show_hidden(false)
        .default_open_target(OpenTarget::SameWindow)
        .row_formatter(formatters::media_aware_row)
        .when(
            |ctx| ctx.uri.path().contains("/Downloads"),
            |cfg| cfg.sort_by(SortBy::ModifiedDesc),
        );

    GlyphstApp::new()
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
        .edit_scheme_id("modern") // "modern", "helix", or "emacs"
        .reload_config(
            ReloadConfig::new(config_dir, vec!["build".into()], built_bin)
                .with_install_path(install_bin),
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
        install_bin = custom_bin.display()
    );

    std::fs::write(&cargo_toml, cargo_toml_content)?;
    if !cargo_config.exists() || force {
        std::fs::write(&cargo_config, cargo_config_content)?;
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
               glyphst-files init-config [--dir <path>] [--local-workspace <path>] [--force]"
        );
        return Ok(());
    }

    let mut target_dir = default_config_dir();
    let mut local_workspace: Option<PathBuf> = None;
    let mut force = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                if let Some(p) = args.get(i + 1) {
                    target_dir = PathBuf::from(p);
                    i += 1;
                }
            }
            "--local-workspace" => {
                if let Some(p) = args.get(i + 1) {
                    local_workspace = Some(PathBuf::from(p));
                    i += 1;
                }
            }
            "--force" => force = true,
            _ => {}
        }
        i += 1;
    }

    // If running from a local git checkout and user didn't pass `--local-workspace`, detect it automatically.
    if local_workspace.is_none() {
        let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");
        if checkout.join("crates").join("glyphst-sdk").exists()
            && let Ok(abs) = std::fs::canonicalize(checkout)
        {
            local_workspace = Some(abs);
        }
    }

    let res = scaffold_user_config(&target_dir, local_workspace.as_deref(), force)?;
    println!("Scaffolded Pure XMonad-Rust config crate:");
    println!("  Config dir : {}", res.config_dir.display());
    println!("  Entry point: {}", res.main_rs.display());
    println!("  Manifest   : {}", res.cargo_toml.display());
    println!("\nNext steps:");
    println!("  1. Edit {}", res.main_rs.display());
    println!(
        "  2. Build & install:\n       cargo build --manifest-path {}\n       mkdir -p {} && cp {}/target/debug/glyphst-files-custom {}",
        res.cargo_toml.display(),
        res.custom_bin.parent().unwrap_or(Path::new(".")).display(),
        res.config_dir.display(),
        res.custom_bin.display()
    );
    println!("  3. Launch `glyphst-files` normally — it will auto-dispatch to your custom binary!");
    println!("     (Use `glyphst-files --stock` anytime to bypass your custom build.)");
    println!("  4. Press `Space r r` inside the app to recompile & hot-reload with `--resume`!");
    Ok(())
}
