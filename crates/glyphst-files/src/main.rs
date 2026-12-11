mod config_init;
mod ctl;
mod shell_init;

use anyhow::Result;
use glyphst_core::{GlyphstApp, ReloadConfig};
use glyphst_plugin_consult::ConsultPlugin;
use glyphst_plugin_diskusage::DiskUsagePlugin;
use glyphst_plugin_editor::EditorPlugin;
use glyphst_plugin_files::{formatters, FilesPlugin, SortBy};
use glyphst_plugin_git::GitPlugin;
use glyphst_plugin_orderless::OrderlessPlugin;
use glyphst_plugin_terminal::TerminalPlugin;
use glyphst_plugin_vertico_multiform::VerticoMultiformPlugin;
use glyphst_plugin_which_key::WhichKeyPlugin;
use glyphst_plugin_zoxide::ZoxidePlugin;
use glyphst_sdk::{
    glyphs, themes, ContextMenuItem, ModelineStyle, OpenTarget, ShellChromeConfig, TopBarStyle,
    WindowBorderStyle,
};
use glyphst_ui_tui::{install_panic_hook, run_tui, LaunchArgs, TuiExit};
use std::path::PathBuf;
use std::time::Duration;

/// Pure XMonad-Rust composition entry point for `glyphst-files`.
/// Themes, chrome, edit schemes, plugins (Files, Editor/Pager, Which-Key, Orderless),
/// conditional rules, context menus, reload pipeline, and keybindings are all pure Rust.
fn build_app() -> GlyphstApp {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let reload_bin = workspace_root
        .join("target")
        .join("debug")
        .join("glyphst-files");

    let files = FilesPlugin::default()
        .show_hidden(false)
        .default_open_target(OpenTarget::SameWindow) // Emacs open-on-top! (`o` opens in split)
        .row_formatter(formatters::media_aware_row)
        // Example Emacs-style conditional rules:
        .when(
            |ctx| ctx.uri.path().contains("/Downloads"),
            |cfg| cfg.sort_by(SortBy::ModifiedDesc),
        )
        .when(
            |ctx| ctx.scheme == "state",
            |cfg| cfg.row_formatter(formatters::compact_row),
        )
        // Example customizable Context Menu contribution (`m` or `Alt-Enter`):
        .context_menu(|mctx| {
            let mut extra = Vec::new();
            if mctx
                .entry
                .as_ref()
                .and_then(|e| e.uri.extension())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            {
                extra.push(
                    ContextMenuItem::new(
                        "inspect_state",
                        "Inspect Live App State (state:///)",
                        "state.inspect",
                    )
                    .key('i')
                    .icon(glyphs::VIRTUAL),
                );
            }
            extra
        });

    GlyphstApp::new()
        .theme(themes::catppuccin_mocha())
        .add_theme(themes::tokyo_night())
        // Customize Top Header Bar, Modeline & Window Dividers directly here in pure Rust!
        // Options: TopBarStyle::{Always, TabsOnly, Hidden}, ModelineStyle::{PerWindow, Global, Both}
        .chrome(ShellChromeConfig {
            modeline: ModelineStyle::PerWindow,
            borders: WindowBorderStyle::MinimalDividers,
            top_bar: TopBarStyle::Always,
            show_clock: true,
            show_minibuffer: true,
        })
        .nerd_icons(true)
        .edit_scheme_id("modern") // Built-in: "modern" (CUA/micro), "helix", "emacs", "meow"
        .reload_config(ReloadConfig::new(
            workspace_root,
            vec![
                "build".into(),
                "-p".into(),
                "glyphst-files".into(),
                "--features".into(),
                "dynamic_linking".into(),
            ],
            reload_bin,
        ))
        .add_plugins((
            files,
            EditorPlugin,
            GitPlugin::default(),
            WhichKeyPlugin::default()
                .enabled(true)
                .delay(Duration::from_millis(250))
                .max_columns(4),
            // Emacs-style Orderless completion plugin (loaded by default; omit to use basic substring match).
            OrderlessPlugin::default(),
            // Emacs-style Vertico Multiform plugin (defaults to compact bottom; configure `.prefix("consult.", PickerLayout::adaptive())`).
            VerticoMultiformPlugin::default(),
            // Emacs-style Consult live-preview search & multi-source buffer switcher plugin.
            ConsultPlugin::default(),
            // Pure-Rust Zoxide frecency directory tracking & live-preview quick jump plugin.
            ZoxidePlugin::default(),
            // Reimagined 2-pane Spatial Disk Usage Workbench (`du:///path`).
            DiskUsagePlugin::default(),
            // Embedded `libghostty-vt 1.0.1` PTY terminal buffer & external OS terminal launcher.
            TerminalPlugin::default(),
        ))
        .keymap(|km| {
            // Example user override layer (always beats plugin defaults):
            km.bind("mode == 'normal'", "space f s", "state.inspect");
        })
}

fn print_help() {
    println!(
        "glyphst-files — Pure XMonad-Rust keyboard-first file manager & super-app\n\n\
         USAGE:\n  \
           glyphst-files [OPTIONS] [PATH|URI]\n  \
           glyphst-files init-config [--dir <path>] [--local-workspace <path> | --git <url>] [--no-install] [--force]\n  \
           glyphst-files shell-init <bash|zsh|fish|nushell|elvish|powershell> [--cmd <name>]\n  \
           glyphst-files ctl <ping|query|list|dispatch|open|events|reload>\n\n\
         OPTIONS:\n  \
           --cwd-file <path>     Write active local directory to <path> on clean exit (shell cd-on-quit)\n  \
           --stock               Bypass user-compiled custom binary and run stock defaults\n  \
           --rebuild             Force recompilation of custom config before launching\n  \
           --no-rebuild          Skip auto-rebuild check and launch existing custom binary\n  \
           --resume <snapshot>   Internal flag used by XMonad execve hot-reload\n  \
           -h, --help            Show this help message\n\n\
         ENVIRONMENT:\n  \
           GLYPHST_CONFIG_DIR    Override path to user config crate (default: $XDG_CONFIG_HOME/glyphst-files)\n  \
           GLYPHST_CUSTOM_BIN    Override path to custom compiled binary (default: $XDG_DATA_HOME/glyphst-files/glyphst-files-custom)"
    );
}

#[tokio::main]
async fn main() -> Result<()> {
    install_panic_hook();
    let args: Vec<String> = std::env::args().skip(1).collect();

    if matches!(args.first().map(String::as_str), Some("-h" | "--help")) {
        print_help();
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("ctl") {
        return ctl::run_ctl(&args[1..]).await;
    }

    if args.first().map(String::as_str) == Some("init-config") {
        return config_init::run_init_config(&args[1..]);
    }

    if args.first().map(String::as_str) == Some("shell-init") {
        return shell_init::run_shell_init(&args[1..]);
    }

    // XMonad Launcher Auto-Dispatch: transparently exec into user's compiled binary if present.
    config_init::maybe_exec_custom_binary(&args)?;

    let launch = LaunchArgs::parse(&args)?;
    let resume_snapshot = launch.load_resume_snapshot()?;
    let start_uri = launch.resolve_start_uri()?;

    let app = build_app().cwd_file(launch.cwd_file.clone());
    match run_tui(app, start_uri, resume_snapshot).await? {
        TuiExit::Quit => Ok(()),
        TuiExit::Reload(exec_req) => {
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                let mut cmd = std::process::Command::new(&exec_req.binary_path);
                cmd.arg("--resume").arg(&exec_req.snapshot_path);
                if let Some(ref cwd_file) = launch.cwd_file {
                    cmd.arg("--cwd-file").arg(cwd_file);
                }
                let err = cmd.exec();
                Err(anyhow::anyhow!(
                    "execve reload into {} failed: {err}",
                    exec_req.binary_path.display()
                ))
            }
            #[cfg(not(unix))]
            {
                anyhow::bail!("XMonad execve reload requires Unix")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_core::MinibufferRenderData;
    use glyphst_sdk::{KeyStroke, Uri};
    use glyphst_ui_tui::render_workspace;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::time::Instant;
    use tokio::sync::mpsc;

    async fn drain_tasks(
        app: &mut GlyphstApp,
        tx: &mpsc::UnboundedSender<(glyphst_sdk::BufferId, glyphst_sdk::ViewMessage)>,
        rx: &mut mpsc::UnboundedReceiver<(glyphst_sdk::BufferId, glyphst_sdk::ViewMessage)>,
        max_msgs: usize,
    ) {
        for _ in 0..max_msgs {
            match tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
                Ok(Some((bid, msg))) => {
                    let next = app.deliver_message(bid, msg);
                    app.spawn_tasks(next, tx);
                }
                _ => break,
            }
        }
    }

    #[tokio::test]
    async fn full_integration_files_independent_splits_tabs_orderless_pager_and_q_quit() {
        let tmp = std::env::temp_dir().join(format!("glyphst_files_it_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sub_dir = tmp.join("sub");
        std::fs::create_dir_all(&sub_dir).unwrap();
        let md_path = tmp.join("notes.md");
        std::fs::write(&md_path, "# Hello Glyphst\n\n```rust\nfn main() {}\n```\n").unwrap();
        std::fs::write(sub_dir.join("nested.txt"), "inside sub\n").unwrap();

        let mut app = build_app();
        assert_eq!(app.completion_matcher_id(), "orderless");

        let (tx, mut rx) = mpsc::unbounded_channel();
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;

        let backend = TestBackend::new(110, 30);
        let mut terminal = Terminal::new(backend).unwrap();

        // 1. Modeline displays `FILES` (never `MILLER`) and tab bar stays hidden with 1 tab!
        let snap_init = app.render_snapshot(110, 30);
        assert_eq!(snap_init.tabs.len(), 1);
        assert_eq!(snap_init.status_bar.mode_label, "FILES");
        terminal
            .draw(|f| {
                render_workspace(f, &snap_init);
            })
            .unwrap();
        let init_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(init_buf.contains("FILES"));
        assert!(!init_buf.contains("MILLER"));

        // 2. Splitting `Files` (`Alt-v`) creates TWO independent Files buffers (zero mirroring!)
        let split_tasks = app.handle_key(KeyStroke::parse("alt-v").unwrap());
        app.spawn_tasks(split_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        assert_eq!(app.workspace().unwrap().active_windows().len(), 2);
        assert_eq!(app.workspace().unwrap().buffers.len(), 2);

        // Navigate Window 2 into `sub` directory; Window 1 MUST stay in `tmp`!
        let enter_sub = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(enter_sub, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri(),
            Uri::file(&sub_dir)
        );
        // Switch focus back to Window 1 -> still in `tmp`, NOT mirrored!
        app.handle_key(KeyStroke::parse("alt-h").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri(),
            Uri::file(&tmp)
        );

        // Close split Window 2 (`alt-l`, `alt-q`)
        app.handle_key(KeyStroke::parse("alt-l").unwrap());
        app.handle_key(KeyStroke::parse("alt-q").unwrap());
        assert_eq!(app.workspace().unwrap().active_windows().len(), 1);

        // 3. Open a 2nd independent Tab (`Alt-t`) -> top Tab Bar appears!
        let tab_tasks = app.handle_key(KeyStroke::parse("alt-t").unwrap());
        app.spawn_tasks(tab_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        let snap_tabs = app.render_snapshot(110, 30);
        assert_eq!(snap_tabs.tabs.len(), 2);
        assert!(snap_tabs.tabs[1].active);
        terminal
            .draw(|f| {
                render_workspace(f, &snap_tabs);
            })
            .unwrap();
        let tab_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(tab_buf.contains("1:") && tab_buf.contains("2:"));

        // Yank `notes.md` in Tab 2 (move down past `sub` dir to `notes.md`), verify shared clipboard pill in Tab 1!
        let down_tasks = app.handle_key(KeyStroke::char('j'));
        app.spawn_tasks(down_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        app.handle_key(KeyStroke::char('y'));
        assert_eq!(app.clipboard().len(), 1);

        // Switch back to Tab 1 (`Alt-1`) -> clipboard badge visible across tabs!
        app.handle_key(KeyStroke::parse("alt-1").unwrap());
        let snap_t1 = app.render_snapshot(110, 30);
        assert!(snap_t1.tabs[0].active);
        assert!(snap_t1.status_bar.clipboard_summary.is_some());

        // 4. Move to `notes.md` and press `Enter` -> opens `PagerView` ON TOP of `Files`!
        let mv_tasks = app.handle_key(KeyStroke::char('j'));
        app.spawn_tasks(mv_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        let open_tasks = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(open_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );

        let snap_pager = app.render_snapshot(110, 30);
        terminal
            .draw(|f| {
                render_workspace(f, &snap_pager);
            })
            .unwrap();
        let pager_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(pager_buf.contains("PAGER"));
        assert!(pager_buf.contains("Hello Glyphst"));

        // `h` / `Left` does NOT quit Pager; `q` cleanly pops back to `Files`!
        app.handle_key(KeyStroke::char('h'));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );
        app.handle_key(KeyStroke::char('q'));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );

        // 5. Command Palette (`Alt-x`) powered by `OrderlessPlugin` + keybinding shortcut hints!
        app.handle_key(KeyStroke::parse("alt-x").unwrap());
        for ch in "split pane".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        let snap_orderless = app.render_snapshot(110, 30);
        match &snap_orderless.minibuffer {
            MinibufferRenderData::Vertico { title, rows, .. } => {
                assert!(title.contains("orderless"));
                assert!(!rows.is_empty());
                assert!(rows.iter().any(|r| r.primary == "pane.split_h"
                    && r.shortcut.as_deref() == Some("M-v")
                    && !r.primary_highlights.is_empty()));
            }
            other => panic!("expected Vertico, got {other:?}"),
        }
        terminal
            .draw(|f| {
                render_workspace(f, &snap_orderless);
            })
            .unwrap();
        let pal_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(pal_buf.contains("[M-v]"));
        app.handle_key(KeyStroke::parse("ctrl-g").unwrap());

        // 6. Searchable Key Inspector (`?`) filtered by Orderless (`"new tab"`) executes on `Enter`!
        app.handle_key(KeyStroke::char('?'));
        for ch in "new tab".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        match &app.render_snapshot(110, 30).minibuffer {
            MinibufferRenderData::Vertico { title, rows, .. } => {
                assert!(title.contains("Keys [orderless]"));
                assert!(!rows.is_empty());
                assert!(rows[0].primary.contains("tab.new"));
            }
            other => panic!("expected Vertico Key Inspector, got {other:?}"),
        }
        let new_tab_tasks = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(new_tab_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        assert_eq!(app.render_snapshot(110, 30).tabs.len(), 3);

        // 7. Decoupled WhichKeyPlugin respects delay & renders full-width dock!
        let t0 = Instant::now();
        app.handle_key_at(KeyStroke::parse("space").unwrap(), t0);
        assert!(app.render_snapshot(110, 30).dock_overlays.is_empty());
        assert!(app.tick(t0 + Duration::from_millis(300)).0);
        assert_eq!(app.render_snapshot(110, 30).dock_overlays.len(), 1);
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // 8. Unified `q` (`view.quit`) unwinds extra tabs (3 -> 2 -> 1) before quitting on the sole local `Files` floor!
        assert!(!app.should_quit);
        assert_eq!(app.render_snapshot(110, 30).tabs.len(), 3);
        app.handle_key(KeyStroke::char('q'));
        assert!(!app.should_quit);
        assert_eq!(app.render_snapshot(110, 30).tabs.len(), 2);
        app.handle_key(KeyStroke::char('q'));
        assert!(!app.should_quit);
        assert_eq!(app.render_snapshot(110, 30).tabs.len(), 1);
        app.handle_key(KeyStroke::char('q'));
        assert!(app.should_quit);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn init_config_scaffolds_valid_xmonad_rust_user_crate() {
        let tmp = std::env::temp_dir().join(format!("glyphst_init_cfg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");
        let res = config_init::scaffold_user_config(&tmp, Some(&ws), false).unwrap();
        assert!(res.cargo_toml.exists());
        assert!(res.main_rs.exists());
        let cargo = std::fs::read_to_string(&res.cargo_toml).unwrap();
        let main = std::fs::read_to_string(&res.main_rs).unwrap();
        assert!(cargo.contains("glyphst-plugin-files"));
        assert!(cargo.contains("glyphst-plugin-git"));
        assert!(cargo.contains("glyphst-plugin-orderless"));
        assert!(cargo.contains("glyphst-plugin-vertico-multiform"));
        assert!(cargo.contains("glyphst-plugin-consult"));
        assert!(cargo.contains("glyphst-plugin-zoxide"));
        assert!(cargo.contains("glyphst-plugin-diskusage"));
        assert!(cargo.contains("glyphst-plugin-terminal"));
        assert!(main.contains("GitPlugin::default()"));
        assert!(main.contains("OrderlessPlugin::default()"));
        assert!(main.contains("VerticoMultiformPlugin::default()"));
        assert!(main.contains("ConsultPlugin::default()"));
        assert!(main.contains("ZoxidePlugin::default()"));
        assert!(main.contains("DiskUsagePlugin::default()"));
        assert!(main.contains("TerminalPlugin::default()"));
        assert!(main.contains("with_install_path"));
        assert!(tmp.join(".gitignore").exists());
        // Refuses accidental overwrite without `--force`
        assert!(config_init::scaffold_user_config(&tmp, Some(&ws), false).is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn init_config_supports_git_deps_no_install_and_custom_bin_override() {
        let custom = config_init::resolve_custom_binary_path(
            Some(PathBuf::from("/tmp/alt-glyphst-custom")),
            Some(PathBuf::from("/xdg/data")),
            Some(PathBuf::from("/home/u")),
        );
        assert_eq!(custom, PathBuf::from("/tmp/alt-glyphst-custom"));

        let fallback = config_init::resolve_custom_binary_path(
            Some(PathBuf::new()),
            Some(PathBuf::from("/xdg/data")),
            Some(PathBuf::from("/home/u")),
        );
        assert_eq!(
            fallback,
            PathBuf::from("/xdg/data/glyphst-files/glyphst-files-custom")
        );

        let tmp = std::env::temp_dir().join(format!("glyphst_init_git_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let res = config_init::scaffold_user_config_with_options(
            &tmp,
            &config_init::ScaffoldOptions {
                dep_source: config_init::DepSource::Git(
                    "ssh://git@github.com/glyphst/files.git".into(),
                ),
                install_on_reload: false,
                force: false,
            },
        )
        .unwrap();
        assert!(res.custom_bin.is_none());
        let cargo = std::fs::read_to_string(&res.cargo_toml).unwrap();
        let main = std::fs::read_to_string(&res.main_rs).unwrap();
        assert!(cargo.contains("glyphst-sdk = { git = \"ssh://git@github.com/glyphst/files.git\" }"));
        assert!(cargo.contains("glyphst-plugin-git = { git = \"ssh://git@github.com/glyphst/files.git\" }"));
        assert!(!main.contains("with_install_path"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn auto_rebuild_tracks_config_dir_stamp_and_launcher_flags() {
        use glyphst_core::{compute_config_fingerprint, write_build_stamp, ConfigBuildStamp};

        assert_eq!(
            config_init::resolve_config_dir(
                Some(PathBuf::from("/custom/cfg")),
                Some(PathBuf::from("/xdg/cfg")),
                Some(PathBuf::from("/home/u")),
            ),
            PathBuf::from("/custom/cfg")
        );
        assert_eq!(
            config_init::resolve_config_dir(
                None,
                Some(PathBuf::from("/xdg/cfg")),
                Some(PathBuf::from("/home/u")),
            ),
            PathBuf::from("/xdg/cfg/glyphst-files")
        );
        assert_eq!(
            config_init::strip_launcher_flags(&[
                "--rebuild".into(),
                "README.md".into(),
                "--no-rebuild".into()
            ]),
            vec!["README.md".to_string()]
        );

        let tmp = std::env::temp_dir().join(format!("glyphst_autobuild_t_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let cfg_dir = tmp.join("cfg");
        let bin_path = tmp.join("bin/glyphst-files-custom");
        let stamp_path = tmp.join("cache/build-stamp.json");
        std::fs::create_dir_all(cfg_dir.join("src")).unwrap();
        std::fs::create_dir_all(bin_path.parent().unwrap()).unwrap();
        std::fs::write(cfg_dir.join("Cargo.toml"), "[package]\nname = \"c\"\n").unwrap();
        std::fs::write(cfg_dir.join("src/main.rs"), "fn main() {}\n").unwrap();

        // Missing binary -> needs rebuild
        assert!(config_init::needs_auto_rebuild(&cfg_dir, &bin_path, &stamp_path, false).unwrap());

        // Create executable binary, still missing stamp -> needs rebuild
        std::fs::write(&bin_path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(config_init::needs_auto_rebuild(&cfg_dir, &bin_path, &stamp_path, false).unwrap());

        // Write matching stamp -> fast path (no rebuild!)
        let fp = compute_config_fingerprint(&cfg_dir).unwrap();
        write_build_stamp(&stamp_path, &ConfigBuildStamp::new(&cfg_dir, &bin_path, fp)).unwrap();
        assert!(!config_init::needs_auto_rebuild(&cfg_dir, &bin_path, &stamp_path, false).unwrap());

        // --rebuild forces rebuild even when stamp matches
        assert!(config_init::needs_auto_rebuild(&cfg_dir, &bin_path, &stamp_path, true).unwrap());

        // Editing src/main.rs invalidates stamp -> triggers rebuild
        std::fs::write(cfg_dir.join("src/main.rs"), "fn main() { let _ = 1; }\n").unwrap();
        assert!(config_init::needs_auto_rebuild(&cfg_dir, &bin_path, &stamp_path, false).unwrap());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_view_quit_visual_bulk_rename_context_menu_copy_path_and_image_preview() {
        use glyphst_ui_tui::{render_workspace_with_images, ImageManager};

        let tmp = std::env::temp_dir().join(format!("glyphst_files_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join(".secret"), "hidden\n").unwrap();
        std::fs::write(tmp.join("alpha.txt"), "content-alpha\n").unwrap();
        std::fs::write(tmp.join("beta.txt"), "content-beta\n").unwrap();
        std::fs::write(
            tmp.join("icon.svg"),
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><circle cx="12" cy="12" r="10" fill="#a6e3a1"/></svg>"##,
        )
        .unwrap();

        let mut app = build_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;

        // 1. `.` opens Context Menu (replacing `m`), `Esc` closes it
        app.handle_key(KeyStroke::char('.'));
        assert!(app.render_snapshot(110, 30).overlay.is_some());
        app.handle_key(KeyStroke::parse("esc").unwrap());
        assert!(app.render_snapshot(110, 30).overlay.is_none());

        // 2. `z h` toggles hidden files (showing `.secret`), `ctrl-h` hides it back
        let t = app.handle_key(KeyStroke::char('z'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('h'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        assert!(app
            .render_snapshot(110, 30)
            .status_bar
            .status_right
            .as_deref()
            .unwrap_or("")
            .contains("1/4"));
        let t = app.handle_key(KeyStroke::parse("ctrl-h").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        assert!(app
            .render_snapshot(110, 30)
            .status_bar
            .status_right
            .as_deref()
            .unwrap_or("")
            .contains("1/3"));

        // 3. Copy path chords (`c c`, `c f`, `c n`, `c d`) on `alpha.txt`
        app.handle_key(KeyStroke::char('c'));
        app.handle_key(KeyStroke::char('c'));
        assert_eq!(
            app.last_system_clipboard(),
            Some(tmp.join("alpha.txt").to_string_lossy().as_ref())
        );
        app.handle_key(KeyStroke::char('c'));
        app.handle_key(KeyStroke::char('f'));
        assert_eq!(app.last_system_clipboard(), Some("alpha.txt"));
        app.handle_key(KeyStroke::char('c'));
        app.handle_key(KeyStroke::char('n'));
        assert_eq!(app.last_system_clipboard(), Some("alpha"));
        app.handle_key(KeyStroke::char('c'));
        app.handle_key(KeyStroke::char('d'));
        assert_eq!(
            app.last_system_clipboard(),
            Some(tmp.to_string_lossy().as_ref())
        );

        // 4. Yank + Paste (`y` then `p`) clears shared clipboard immediately (copy mark bug fix!)
        let y_tasks = app.handle_key(KeyStroke::char('y'));
        app.spawn_tasks(y_tasks, &tx);
        assert_eq!(app.clipboard().len(), 1);
        let p_tasks = app.handle_key(KeyStroke::char('p'));
        app.spawn_tasks(p_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        assert!(app.clipboard().is_empty());
        // Remove the copy so dir returns cleanly to 3 files
        let _ = std::fs::remove_file(tmp.join("alpha.txt.copy"));
        let r_tasks = app.handle_key(KeyStroke::char('R'));
        app.spawn_tasks(r_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;

        // 5. Open `alpha.txt` in `EditorView` (`e`) -> `Ctrl-q` quits cleanly back to `FilesView`!
        let e_tasks = app.handle_key(KeyStroke::char('e'));
        app.spawn_tasks(e_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "editor"
        );
        // Dirty guard: typing a char prevents `Ctrl-q` from losing edits
        app.handle_key(KeyStroke::char('X'));
        app.handle_key(KeyStroke::parse("ctrl-q").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "editor"
        );
        // `Alt-Q` (`view.force_quit`) forces dismissal back to `FilesView`!
        app.handle_key(KeyStroke::parse("alt-Q").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );

        // 6. Open `alpha.txt` in a horizontal split (`o` -> PagerView) -> `q` (`view.quit`) closes split!
        let o_tasks = app.handle_key(KeyStroke::char('o'));
        app.spawn_tasks(o_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        assert_eq!(app.workspace().unwrap().active_windows().len(), 2);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );
        app.handle_key(KeyStroke::char('q'));
        assert_eq!(app.workspace().unwrap().active_windows().len(), 1);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );

        // 7. Visual Select `alpha.txt` + `beta.txt` (`v`, `j`), press `r` -> opens `EditorView` batch rename!
        app.handle_key(KeyStroke::char('v'));
        assert_eq!(app.render_snapshot(110, 30).status_bar.mode_label, "VISUAL");
        let j_tasks = app.handle_key(KeyStroke::char('j'));
        app.spawn_tasks(j_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;

        let br_tasks = app.handle_key(KeyStroke::char('r'));
        app.spawn_tasks(br_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "editor"
        );
        assert!(app
            .workspace()
            .unwrap()
            .active_view()
            .unwrap()
            .uri()
            .to_string()
            .starts_with("scratch:///bulk-rename-"));

        // Replace editor content to perform a cyclic swap (`alpha.txt` <-> `beta.txt`)!
        app.handle_key(KeyStroke::parse("ctrl-a").unwrap());
        for ch in "beta.txt\nalpha.txt".chars() {
            if ch == '\n' {
                app.handle_key(KeyStroke::parse("enter").unwrap());
            } else {
                app.handle_key(KeyStroke::char(ch));
            }
        }
        let save_tasks = app.handle_key(KeyStroke::parse("ctrl-s").unwrap());
        app.spawn_tasks(save_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;

        // Ephemeral batch-rename buffer auto-closed back to `FilesView` and files were swapped on disk!
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );
        assert_eq!(
            std::fs::read_to_string(tmp.join("alpha.txt")).unwrap(),
            "content-beta\n"
        );
        assert_eq!(
            std::fs::read_to_string(tmp.join("beta.txt")).unwrap(),
            "content-alpha\n"
        );

        // 8. Hover `icon.svg` -> renders `UiNode::Image` via `ImageManager` on Ratatui `TestBackend`!
        let down_svg = app.handle_key(KeyStroke::char('G'));
        app.spawn_tasks(down_svg, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;

        let snap_svg = app.render_snapshot(110, 30);
        let mut mgr = ImageManager::halfblocks_for_test();
        let backend = TestBackend::new(110, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                render_workspace_with_images(f, &snap_svg, Some(&mut mgr));
            })
            .unwrap();
        let svg_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(svg_buf.contains("24×24 · SVG"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_git_badges_diff_preview_spatial_magit_commits_branches_and_vfs() {
        use glyphst_core::OverlayRenderData;
        use std::process::Command;

        fn git(dir: &std::path::Path, args: &[&str]) -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .expect("git installed");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        }

        let tmp = std::env::temp_dir().join(format!("glyphst_git_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        git(&tmp, &["init", "-b", "main"]);
        git(&tmp, &["config", "user.name", "Glyphst E2E"]);
        git(&tmp, &["config", "user.email", "e2e@glyphst.dev"]);
        std::fs::write(tmp.join("README.md"), "# Initial\nline2\n").unwrap();
        std::fs::write(tmp.join("src").join("lib.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
        git(&tmp, &["add", "."]);
        git(&tmp, &["commit", "-m", "initial commit"]);
        git(&tmp, &["branch", "feature-ui"]);

        // Make unstaged edits + untracked file
        std::fs::write(tmp.join("README.md"), "# Updated\nline2\n").unwrap();
        std::fs::write(
            tmp.join("src").join("lib.rs"),
            "fn a() {}\nfn b_one() {}\nfn b_two() {}\nfn c() {}\n",
        )
        .unwrap();
        std::fs::write(tmp.join("notes.txt"), "brand new\n").unwrap();

        let mut app = build_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;

        let backend = TestBackend::new(120, 32);
        let mut terminal = Terminal::new(backend).unwrap();

        // 0. Zero keybinding conflicts across all registered plugins!
        let snap0 = app.render_snapshot(120, 32);
        assert_eq!(snap0.status_bar.conflict_count, 0);

        // 1. FilesView displays recursive folder rollup badge (`~` on `src`), file badges (`M`/`?`),
        //    AND modeline displays the live branch indicator (`main`)!
        assert!(
            snap0
                .status_bar
                .plugin_badges
                .iter()
                .any(|b| b.text.contains("main")),
            "expected modeline git branch badge, got: {:?}",
            snap0.status_bar.plugin_badges
        );
        terminal.draw(|f| { render_workspace(f, &snap0); }).unwrap();
        let files_screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(files_screen.contains("main"));

        // 2. Move down from `src` to `README.md` (or `notes.txt`) and toggle `z d` Git diff preview in col 3!
        let t = app.handle_key(KeyStroke::char('j'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        // Move to `README.md` (entries sorted dirs first: `src`, `notes.txt`, `README.md`)
        let t = app.handle_key(KeyStroke::char('j'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        let t = app.handle_key(KeyStroke::char('z'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('d'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;

        let snap_diff = app.render_snapshot(120, 32);
        terminal.draw(|f| { render_workspace(f, &snap_diff); }).unwrap();
        let diff_screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            diff_screen.contains("Git Diff: README.md") && diff_screen.contains("+# Updated"),
            "expected column 3 git diff preview"
        );

        // 3. Press `Space g g` -> opens Hybrid Spatial Magit `GitView`!
        let t = app.handle_key(KeyStroke::parse("space").unwrap());
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git"
        );

        // 4. Move to `README.md` in Unstaged section (row 0 = section header, row 1 = README.md),
        //    step right (`l`) into live diff pane, toggle stage hunk (`Tab`), verify index updated!
        let t = app.handle_key(KeyStroke::char('j'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        let t = app.handle_key(KeyStroke::char('l'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::parse("tab").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 14).await;
        let cached = git(&tmp, &["diff", "--cached", "--name-only"]);
        assert!(cached.contains("README.md"), "expected README.md staged via hunk `Tab`, got: {cached}");

        // 4b. Step left (`h`), navigate to `src/lib.rs`, step right (`l`), jump to hunk, visually select
        //     ONLY `fn b_one() {}` (`v` + `Tab`), verify surgical line-level staging, and test DWIM `e` jump-to-line!
        app.handle_key(KeyStroke::char('h'));
        // After README.md moved to Staged, move down to `src/lib.rs` under Unstaged:
        // Rows: [0] Staged hdr, [1] README.md, [2] Unstaged hdr, [3] src/lib.rs
        app.handle_key(KeyStroke::char('g'));
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        for _ in 0..3 {
            let t = app.handle_key(KeyStroke::char('j'));
            app.spawn_tasks(t, &tx);
            drain_tasks(&mut app, &tx, &mut rx, 6).await;
        }
        // Step into right diff pane (`l` auto-lands on hunk header), move down past context & deletion to `+fn b_one() {}`
        app.handle_key(KeyStroke::char('l'));
        app.handle_key(KeyStroke::char('j')); // context `fn a() {}`
        app.handle_key(KeyStroke::char('j')); // deleted `-fn b() {}`
        app.handle_key(KeyStroke::char('j')); // added `+fn b_one() {}`
        app.handle_key(KeyStroke::char('v')); // start visual line selection on `fn b_one()`
        let t = app.handle_key(KeyStroke::parse("tab").unwrap()); // toggle stage ONLY that line!
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 14).await;
        let cached_lib = git(&tmp, &["diff", "--cached", "--", "src/lib.rs"]);
        assert!(cached_lib.contains("+fn b_one() {}"));
        assert!(!cached_lib.contains("+fn b_two() {}"));

        // Test DWIM `e` on diff line -> opens `src/lib.rs` in `EditorView`, `Ctrl-q` returns to `GitView`!
        let t = app.handle_key(KeyStroke::char('e'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "editor"
        );
        app.handle_key(KeyStroke::parse("ctrl-q").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git"
        );
        app.handle_key(KeyStroke::char('h'));

        // Test `Enter` section collapse/expand on `Staged Changes` header
        app.handle_key(KeyStroke::char('g'));
        app.handle_key(KeyStroke::char('g'));
        app.handle_key(KeyStroke::parse("enter").unwrap());
        app.handle_key(KeyStroke::parse("enter").unwrap());

        // 5. Lazygit 1-keystroke `c` opens Quick Minibuffer Commit prompt immediately!
        app.handle_key(KeyStroke::char('c'));
        for ch in "docs: update readme".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        let t = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 14).await;
        let log_after_quick = git(&tmp, &["log", "-1", "--pretty=%s"]);
        assert_eq!(log_after_quick.trim(), "docs: update readme");

        // 6. Lazygit `a` toggles stage all remaining, then `C` opens Split EditorView commit beside live staged diff!
        let t = app.handle_key(KeyStroke::char('a'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 14).await;

        let t = app.handle_key(KeyStroke::char('C'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "editor"
        );
        assert_eq!(app.workspace().unwrap().active_windows().len(), 2);

        for ch in "feat: split editor commit".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        let t = app.handle_key(KeyStroke::parse("ctrl-s").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 14).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git"
        );
        assert_eq!(app.workspace().unwrap().active_windows().len(), 1);
        let log_after_editor = git(&tmp, &["log", "-1", "--pretty=%s"]);
        assert_eq!(log_after_editor.trim(), "feat: split editor commit");

        // 6b. Test Lazygit Stash workflow (`S` options menu + `s` stash push + Lens `4` Stashes + `p` pop)!
        std::fs::write(tmp.join("README.md"), "# Stash test\n").unwrap();
        let t = app.handle_key(KeyStroke::char('r'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        // `S` opens bottom-docked Stash Options menu
        app.handle_key(KeyStroke::char('S'));
        assert!(matches!(
            app.render_snapshot(120, 32).overlay,
            Some(OverlayRenderData::Transient { .. })
        ));
        let snap_st = app.render_snapshot(120, 32);
        terminal.draw(|f| { render_workspace(f, &snap_st); }).unwrap();
        let st_screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(st_screen.contains("Git Stash Options") && st_screen.contains("keep index"));
        // Press `a` ("Stash all changes") inside Stash Options menu -> prompt for stash message
        app.handle_key(KeyStroke::char('a'));
        for ch in "wip-e2e".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        let t = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 14).await;
        assert!(git(&tmp, &["stash", "list"]).contains("wip-e2e"));

        // Switch to Lens `4` (Stashes) and pop with `p` + `y`!
        let t = app.handle_key(KeyStroke::char('4'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        app.handle_key(KeyStroke::char('p'));
        app.handle_key(KeyStroke::char('y'));
        let t = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 14).await;
        assert!(git(&tmp, &["stash", "list"]).trim().is_empty());
        // Restore clean README so branch checkout succeeds cleanly
        git(&tmp, &["checkout", "--", "README.md"]);
        let t = app.handle_key(KeyStroke::char('1'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;

        // 7. Lazygit `b` -> Orderless Vertico Branch Picker -> checkout `feature-ui`!
        let t = app.handle_key(KeyStroke::char('b'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        for ch in "feat ui".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        let t = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 14).await;
        assert_eq!(
            git(&tmp, &["branch", "--show-current"]).trim(),
            "feature-ui"
        );

        // 8. Switch to Log lens (`2`) and press `T` -> Time-Travel browse `git://...@<sha>/` in `FilesView`!
        let t = app.handle_key(KeyStroke::char('2'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        let t = app.handle_key(KeyStroke::char('T'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri().scheme(),
            "git"
        );

        // Pressing `q` in `git://` time-travel `FilesView` pops back to `GitView` without quitting!
        let q_tasks = app.handle_key(KeyStroke::char('q'));
        app.spawn_tasks(q_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        assert!(!app.should_quit);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git"
        );

        // 9. Press `$` -> opens transparent Git Process Log in PagerView!
        let t = app.handle_key(KeyStroke::char('$'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );
        app.handle_key(KeyStroke::char('q'));

        // 10. Press `z` -> Orderless Reflog Undo picker opens!
        let t = app.handle_key(KeyStroke::char('z'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        match &app.render_snapshot(120, 32).minibuffer {
            MinibufferRenderData::Vertico { title, rows, .. } => {
                assert!(title.contains("Reflog Undo"));
                assert!(!rows.is_empty());
            }
            other => panic!("expected Vertico reflog undo picker, got {other:?}"),
        }
        app.handle_key(KeyStroke::parse("ctrl-g").unwrap());

        // 11. Press `q` in GitView -> pops cleanly back to `FilesView`!
        app.handle_key(KeyStroke::char('q'));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_phase2_files_floor_q_cascade_graph_history_blame_and_editor_git() {
        use std::process::Command;

        fn git(dir: &std::path::Path, args: &[&str]) -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "Glyphst Phase2")
                .env("GIT_AUTHOR_EMAIL", "p2@glyphst.dev")
                .env("GIT_COMMITTER_NAME", "Glyphst Phase2")
                .env("GIT_COMMITTER_EMAIL", "p2@glyphst.dev")
                .output()
                .expect("git installed");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        }

        fn render_text(app: &GlyphstApp, terminal: &mut Terminal<TestBackend>) -> String {
            let snap = app.render_snapshot(120, 34);
            terminal
                .draw(|f| {
                    render_workspace(f, &snap);
                })
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect()
        }

        let tmp = std::env::temp_dir().join(format!("glyphst_git_p2_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        git(&tmp, &["init", "-b", "main"]);
        let app_rs = tmp.join("src").join("app.rs");
        std::fs::write(
            &app_rs,
            "fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}\nfn five() {}\nfn six() {}\nfn seven() {}\nfn eight() {}\nfn nine() {}\nfn ten() {}\n",
        )
        .unwrap();
        git(&tmp, &["add", "."]);
        git(&tmp, &["commit", "-m", "initial app"]);

        // Create a real branch + merge commit so Git Graph has DAG lanes + connectors
        git(&tmp, &["checkout", "-b", "feat/blame"]);
        std::fs::write(
            &app_rs,
            "fn one() {}\nfn two_v2() {}\nfn three() {}\nfn four() {}\nfn five() {}\nfn six() {}\nfn seven() {}\nfn eight() {}\nfn nine() {}\nfn ten() {}\n",
        )
        .unwrap();
        git(&tmp, &["add", "."]);
        git(&tmp, &["commit", "-m", "feat: update two"]);

        git(&tmp, &["checkout", "main"]);
        std::fs::write(tmp.join("README.md"), "# Phase 2\n").unwrap();
        git(&tmp, &["add", "."]);
        git(&tmp, &["commit", "-m", "docs: readme"]);
        git(&tmp, &["merge", "--no-ff", "feat/blame", "-m", "merge feat/blame"]);

        // Now add a third commit modifying line 2 again so `blame` parent (`p`) jumps cleanly!
        std::fs::write(
            &app_rs,
            "fn one() {}\nfn two_v3() {}\nfn three() {}\nfn four() {}\nfn five() {}\nfn six() {}\nfn seven() {}\nfn eight() {}\nfn nine() {}\nfn ten() {}\n",
        )
        .unwrap();
        git(&tmp, &["add", "."]);
        git(&tmp, &["commit", "-m", "refactor: two_v3"]);

        // Leave TWO separate unstaged hunks in `src/app.rs` (line 0 + line 9) for gutter + hunk staging tests!
        std::fs::write(
            &app_rs,
            "fn one_dirty() {}\nfn two_v3() {}\nfn three() {}\nfn four() {}\nfn five() {}\nfn six() {}\nfn seven() {}\nfn eight() {}\nfn nine() {}\nfn ten_dirty() {}\n",
        )
        .unwrap();

        let mut app = build_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;

        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();

        // 0. Zero keybinding conflicts!
        assert_eq!(app.render_snapshot(120, 34).status_bar.conflict_count, 0);

        // 0b. `Space g` Which-Key in `FilesView` shows clean `s → Git status` (NOT split),
        //     `v → Git status (split)`, `z → Git stash options`, and HIDES hunk operations!
        let t0 = Instant::now();
        app.handle_key_at(KeyStroke::parse("space").unwrap(), t0);
        app.handle_key_at(KeyStroke::char('g'), t0);
        assert!(app.tick(t0 + Duration::from_millis(300)).0);
        let wk_files = render_text(&app, &mut terminal);
        assert!(wk_files.contains("Git status") && wk_files.contains("Git stash options"));
        assert!(
            !wk_files.contains("Preview hunk")
                && !wk_files.contains("Stage hunk")
                && !wk_files.contains("Revert hunk"),
            "hunk actions must NOT appear in FilesView Space g menu"
        );
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // 1. `Space g s` defaults to `SameWindow` (replaces active view, NOT split)!
        let t = app.handle_key(KeyStroke::parse("space").unwrap());
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('s'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        assert_eq!(app.workspace().unwrap().active_windows().len(), 1);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git"
        );

        // 2. From GitView Log lens -> `T` browses `git://...@<sha>/` -> `q` unwinds to GitView -> `q` unwinds to local FilesView (NEVER quits!)
        let t = app.handle_key(KeyStroke::char('2'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        let t = app.handle_key(KeyStroke::char('T'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri().scheme(),
            "git"
        );
        let t = app.handle_key(KeyStroke::char('q'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        assert!(!app.should_quit);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git"
        );
        let t = app.handle_key(KeyStroke::char('q'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        assert!(!app.should_quit);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri().scheme(),
            "file"
        );

        // 3. `Space g v` opens split GitView -> close left FilesView (`Alt-h`, `Alt-q`) leaving lone GitView with empty stack
        //    -> `q` restores the live bottom-most local `FilesView` floor instead of quitting!
        let t = app.handle_key(KeyStroke::parse("space").unwrap());
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('v'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        assert_eq!(app.workspace().unwrap().active_windows().len(), 2);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git"
        );
        app.handle_key(KeyStroke::parse("alt-h").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );
        app.handle_key(KeyStroke::parse("alt-q").unwrap());
        assert_eq!(app.workspace().unwrap().active_windows().len(), 1);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git"
        );
        // Pressing `q` on this lone GitView (empty back_stack) restores local FilesView floor!
        let t = app.handle_key(KeyStroke::char('q'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        assert!(!app.should_quit);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri().scheme(),
            "file"
        );

        // 4. Ported Lazygit Single-Row Rounded Commit Graph (`Space g l`, `t`, `a`)
        let t = app.handle_key(KeyStroke::parse("space").unwrap());
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('l'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        let graph_screen = render_text(&app, &mut terminal);
        assert!(
            graph_screen.contains('○') && graph_screen.contains('◎') && graph_screen.contains('╮'),
            "expected Lazygit rounded commit/merge graph nodes (`○`/`◎`/`╮`) in Log lens"
        );
        assert!(graph_screen.contains("graph:on"));
        let t = app.handle_key(KeyStroke::char('a'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert!(render_text(&app, &mut terminal).contains("[graph:on all]"));
        let t = app.handle_key(KeyStroke::char('t'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert!(render_text(&app, &mut terminal).contains("[graph:off all]"));
        let t = app.handle_key(KeyStroke::char('q'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;

        // 5. Navigate into `src/` -> open `app.rs` in `PagerView` -> verify:
        //    - live `▎` diff gutter
        //    - `Space g` Which-Key NOW includes hunk actions (`Preview hunk`, `Stage hunk`, `Revert hunk`)
        //    - exact gutter column parity (`   1 ▎ fn one_dirty()`) with `EditorView`!
        let t = app.handle_key(KeyStroke::char('l')); // enter `src/` (dirs sorted first)
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        let t = app.handle_key(KeyStroke::parse("enter").unwrap()); // open `app.rs` in PagerView
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );
        let pager_screen = render_text(&app, &mut terminal);
        assert!(
            pager_screen.contains("   1 ▎ fn one_dirty()"),
            "expected canonical `digits + 4` gutter with live `▎` in PagerView"
        );
        // Verify `Space g` Which-Key in dirty `PagerView` DOES show hunk actions!
        let t1 = Instant::now();
        app.handle_key_at(KeyStroke::parse("space").unwrap(), t1);
        app.handle_key_at(KeyStroke::char('g'), t1);
        assert!(app.tick(t1 + Duration::from_millis(300)).0);
        let wk_pager = render_text(&app, &mut terminal);
        assert!(
            wk_pager.contains("Preview hunk") && wk_pager.contains("Stage hunk"),
            "hunk actions must appear in dirty PagerView Space g menu"
        );
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // `] h` jumps to second hunk (line 9), then `[ h` jumps back to line 0!
        app.handle_key(KeyStroke::char(']'));
        app.handle_key(KeyStroke::char('h'));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(9)
        );
        app.handle_key(KeyStroke::char('['));
        app.handle_key(KeyStroke::char('h'));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(0)
        );

        // `Space g p` opens split hunk preview (`scratch:///git-hunk-preview.diff`)
        let t = app.handle_key(KeyStroke::parse("space").unwrap());
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('p'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(app.workspace().unwrap().active_windows().len(), 2);
        assert!(render_text(&app, &mut terminal).contains("+fn one_dirty() {}"));
        app.handle_key(KeyStroke::char('q'));
        assert_eq!(app.workspace().unwrap().active_windows().len(), 1);

        // `Space g d` opens `git://diff/...` colored diff view, then `q` pops back
        let t = app.handle_key(KeyStroke::parse("space").unwrap());
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('d'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri().scheme(),
            "git"
        );
        app.handle_key(KeyStroke::char('q'));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );

        // 6. Hand off to `EditorView` (`e`) -> verify IDENTICAL canonical gutter (`   1 ▎ fn one_dirty()`)
        //    AND `Alt-Enter` Context Menu works even in `modern` mode!
        let t = app.handle_key(KeyStroke::char('e'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "editor"
        );
        let ed_screen = render_text(&app, &mut terminal);
        assert!(
            ed_screen.contains("   1 ▎ fn one_dirty()"),
            "EditorView gutter width must match PagerView identically (`   1 ▎ fn one_dirty()`)"
        );
        // Open Context Menu via `Alt-Enter` -> press `s` ("Stage hunk at cursor")!
        app.handle_key(KeyStroke::parse("alt-enter").unwrap());
        let menu_screen = render_text(&app, &mut terminal);
        assert!(
            menu_screen.contains("Stage Hunk at Cursor") && menu_screen.contains("Interactive Blame"),
            "expected Git actions in EditorView Alt-Enter context menu"
        );
        let t = app.handle_key(KeyStroke::char('s'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 14).await;
        let cached_app = git(&tmp, &["diff", "--cached", "--", "src/app.rs"]);
        assert!(
            cached_app.contains("+fn one_dirty() {}"),
            "expected first hunk staged from EditorView cursor: {cached_app}"
        );
        assert!(
            !cached_app.contains("+fn ten_dirty() {}"),
            "second hunk should remain unstaged: {cached_app}"
        );
        // Quit EditorView (`Ctrl-q`) back to PagerView
        let t = app.handle_key(KeyStroke::parse("ctrl-q").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );

        // 7. File Git History (`Space g h`) -> lists commits, `Enter` opens historical `git://` blob in PagerView!
        let t = app.handle_key(KeyStroke::parse("space").unwrap());
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('h'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git-history"
        );
        let hist_screen = render_text(&app, &mut terminal);
        assert!(hist_screen.contains("refactor: two_v3") && hist_screen.contains("initial app"));
        let t = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri().scheme(),
            "git"
        );
        app.handle_key(KeyStroke::char('q')); // pop historical pager -> git-history
        app.handle_key(KeyStroke::char('q')); // pop git-history -> pager
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );

        // 8. 2-Pane Spatial Interactive Git Blame (`Space g a`) auto-jumps to line 1 (`fn two_v3`),
        //    `p` re-blames parent commit (`feat: update two`), `u` pops back, `i` toggles inspector!
        app.handle_key(KeyStroke::char('j')); // move pager to line 1 (`fn two_v3`)
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(1)
        );
        let t = app.handle_key(KeyStroke::parse("space").unwrap());
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('g'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('a'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git-blame"
        );
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(1)
        );
        let blame_screen = render_text(&app, &mut terminal);
        assert!(blame_screen.contains("refactor: two_v3") && blame_screen.contains("Commit"));

        // Press `p` -> re-blames parent commit!
        let t = app.handle_key(KeyStroke::char('p'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        let parent_blame_screen = render_text(&app, &mut terminal);
        assert!(
            parent_blame_screen.contains("feat: update two") && parent_blame_screen.contains("←"),
            "expected parent commit blame and breadcrumb indicator"
        );
        // Press `u` -> pops blame history back to latest!
        let t = app.handle_key(KeyStroke::char('u'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        assert!(render_text(&app, &mut terminal).contains("refactor: two_v3"));

        // Press `i` -> toggles inspector panel cleanly
        app.handle_key(KeyStroke::char('i'));
        app.handle_key(KeyStroke::char('i'));

        // Unwind: `q` (blame -> pager) -> `q` (pager -> local files) -> `q` (sole local files -> quit!)
        app.handle_key(KeyStroke::char('q'));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );
        app.handle_key(KeyStroke::char('q'));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );
        assert!(!app.should_quit);
        app.handle_key(KeyStroke::char('q'));
        assert!(app.should_quit);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_superapp_top_bar_bento_home_reusable_tab_mark_and_git_portal() {
        let tmp = std::env::temp_dir().join(format!(
            "glyphst_e2e_superapp_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("README.md"), "# SuperApp Test\n").unwrap();

        // Initialize a real Git repo so `.git` portal preview & jump can be tested end-to-end!
        let run_git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&tmp)
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .expect("git command");
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "-q"]);
        run_git(&["add", "README.md"]);
        run_git(&["commit", "-q", "-m", "Initial superapp commit"]);

        let mut app = GlyphstApp::new()
            .theme(themes::catppuccin_mocha())
            .edit_scheme_id("modern")
            .add_plugins((
                FilesPlugin::default(),
                EditorPlugin,
                GitPlugin::default(),
                WhichKeyPlugin::default(),
                OrderlessPlugin::default(),
            ));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let boot = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(boot, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;

        let backend = TestBackend::new(130, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        let render_screen = |a: &GlyphstApp, term: &mut Terminal<TestBackend>| -> String {
            let snap = a.render_snapshot(130, 36);
            term.draw(|f| {
                glyphst_ui_tui::render_workspace(f, &snap);
            })
            .unwrap();
            let buf = term.backend().buffer();
            let mut out = String::new();
            for y in 0..36 {
                for x in 0..130 {
                    out.push_str(buf[(x, y)].symbol());
                }
                out.push('\n');
            }
            out
        };

        // 1. Zero keybinding conflicts + persistent Top Header Bar renders Files & Git pills!
        let snap = app.render_snapshot(130, 36);
        assert_eq!(snap.status_bar.conflict_count, 0);
        let screen = render_screen(&app, &mut terminal);
        let top_row = screen.lines().next().unwrap_or("");
        assert!(
            top_row.contains("Files") && top_row.contains("Git"),
            "Top Header Bar must display Files and Git pills; got: {top_row:?}"
        );

        // 2. Open Git (`Space g s`), then press `Alt-t` (New Tab):
        //    MUST mirror reusable `GitView`, NOT fall back to `FilesView` on `git://`!
        for k in ["space", "g", "s"] {
            let t = app.handle_key(KeyStroke::parse(k).unwrap());
            app.spawn_tasks(t, &tx);
        }
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git"
        );
        let t = app.handle_key(KeyStroke::parse("alt-t").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        assert_eq!(app.render_snapshot(130, 36).tabs.len(), 2);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git",
            "M-t in reusable GitView must stay in GitView"
        );
        app.handle_key(KeyStroke::char('q')); // close extra tab
        assert_eq!(app.render_snapshot(130, 36).tabs.len(), 1);
        app.handle_key(KeyStroke::char('q')); // return to FilesView
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );

        // 3. `Space h` opens the Superfile-inspired Live Bento Card Grid (`home:///`)
        //    showing Files [1], Git [2], and Places & System [3] simultaneously!
        let t = app.handle_key(KeyStroke::parse("space").unwrap());
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('h'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "home"
        );
        let home_screen = render_screen(&app, &mut terminal);
        assert!(
            home_screen.contains("[1]")
                && home_screen.contains("[2]")
                && home_screen.contains("[3]")
                && home_screen.contains("Files")
                && home_screen.contains("Git")
                && home_screen.contains("Places & System"),
            "home:/// Bento Grid must render all live rounded cards simultaneously:\n{home_screen}"
        );
        // 2D Bento Grid navigation (`l`, `j`, `k`) + direct `2` launch to Git!
        app.handle_key(KeyStroke::char('l'));
        app.handle_key(KeyStroke::char('j'));
        app.handle_key(KeyStroke::char('k'));
        let t = app.handle_key(KeyStroke::char('2'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git",
            "Pressing `2` inside home:/// Bento Grid must launch Git directly"
        );
        while app.workspace().unwrap().active_view().unwrap().view_type() != "files" {
            app.handle_key(KeyStroke::char('q'));
        }
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );

        // Verify unified `m` key marks the hovered file in `FilesView`!
        app.handle_key(KeyStroke::char('m'));
        assert_eq!(
            app.workspace()
                .unwrap()
                .active_view()
                .unwrap()
                .selected_item_uris()
                .len(),
            1,
            "Unified `m` key must mark hovered entry in FilesView"
        );
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // 4. Contextual `.git` Portal in `FilesView`: show hidden (`z h`), hover `.git`,
        //    verify live Git Summary preview & context menu, and press `Enter` -> opens `GitView`!
        let t = app.handle_key(KeyStroke::char('z'));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('h'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;

        let hovered = app
            .workspace()
            .unwrap()
            .active_view()
            .unwrap()
            .focused_item_uri()
            .map(|u| u.to_string())
            .unwrap_or_default();
        assert!(
            hovered.ends_with("/.git"),
            "expected `.git` directory to be focused first, got {hovered}"
        );
        let git_portal_screen = render_screen(&app, &mut terminal);
        assert!(
            git_portal_screen.contains("Git Repository:")
                && git_portal_screen.contains("Initial superapp commit")
                && git_portal_screen.contains("Enter / l: open Git client"),
            "Hovering `.git` must render live Git Portal preview in right column:\n{git_portal_screen}"
        );

        // Context menu `.` on `.git` shows Open Git Client + Browse raw .git/ directory!
        app.handle_key(KeyStroke::char('.'));
        let dotgit_menu = render_screen(&app, &mut terminal);
        assert!(
            dotgit_menu.contains("Open Git Client")
                && dotgit_menu.contains("Browse raw .git/ directory"),
            "Context menu on `.git` must offer Open Git Client and Browse raw .git/:\n{dotgit_menu}"
        );
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // Pressing `Enter` on `.git` launches `GitView` directly!
        let t = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "git",
            "Enter on `.git` must open GitView"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_consult_live_preview_ripgrep_fd_line_outline_goto_buffer_and_export() {
        let tmp = std::env::temp_dir().join(format!("glyphst_consult_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("Cargo.toml"), "[package]\nname = \"consult_demo\"\n").unwrap();
        std::fs::write(
            tmp.join("src/alpha.rs"),
            "pub struct AlphaEngine {}\n\
             \n\
             impl AlphaEngine {\n\
                 pub fn init() {}\n\
                 pub fn beacon_token_alpha() {}\n\
                 pub fn skip_beacon_token() {}\n\
                 pub fn finish() {}\n\
             }\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("src/beta.rs"),
            "// line 1\n\
             // line 2\n\
             // line 3\n\
             // line 4\n\
             pub fn beacon_token_beta() {\n\
                 let value = 42;\n\
             }\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("notes.md"),
            "# Top Heading\n\nSome text\n\n## Second Section\n\nMore text\n\n### Deep Dive\n",
        )
        .unwrap();

        let mut app = build_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;

        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();

        let render_screen = |app: &GlyphstApp, term: &mut Terminal<TestBackend>| -> String {
            let snap = app.render_snapshot(120, 34);
            term.draw(|f| {
                render_workspace(f, &snap);
            })
            .unwrap();
            term.backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect()
        };

        // 0. Zero keybinding conflicts across all loaded plugins (including ConsultPlugin!)
        assert_eq!(app.render_snapshot(120, 34).status_bar.conflict_count, 0);

        // 1. `FilesView` keeps its own `/` local highlight search completely intact!
        app.handle_key(KeyStroke::char('/'));
        assert!(
            matches!(
                app.render_snapshot(120, 34).minibuffer,
                MinibufferRenderData::InlinePrompt(_)
            ),
            "FilesView `/` must stay an inline highlight prompt"
        );
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // 2. `consult-ripgrep` (`Space /`) with `#query#orderless` two-part filtering,
        //    debounced live active-window preview, and full cleanup on `C-g`!
        let initial_buf_count = app.workspace().unwrap().buffers.len();
        let t0 = Instant::now();
        app.handle_key_at(KeyStroke::parse("space").unwrap(), t0);
        let t = app.handle_key_at(KeyStroke::char('/'), t0);
        app.spawn_tasks(t, &tx);

        // Input is pre-filled with `#` (classic Consult Perl async style)
        match &app.render_snapshot(120, 34).minibuffer {
            MinibufferRenderData::Vertico { title, editor, .. } => {
                assert!(title.contains("Consult Ripgrep"), "got {title}");
                assert_eq!(editor.lines[0], "#");
            }
            other => panic!("expected Consult Ripgrep Vertico, got {other:?}"),
        }

        for ch in "beacon_token".chars() {
            let t = app.handle_key_at(KeyStroke::char(ch), t0);
            app.spawn_tasks(t, &tx);
        }
        // Advance past async_debounce to spawn ripgrep (or fallback)
        let (_, search_tasks) = app.tick(t0 + Duration::from_millis(120));
        app.spawn_tasks(search_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;

        // Multi-file ripgrep groups matches contiguously by filename (Emacs `consult-ripgrep` / Vertico style)
        // with ONE file header per file and compact `<line>: <snippet>` rows underneath!
        let rg_screen_all = render_screen(&app, &mut terminal);
        assert_eq!(
            rg_screen_all.matches("── src/alpha.rs ").count(),
            1,
            "src/alpha.rs must appear once as a grouped header:\n{rg_screen_all}"
        );
        assert_eq!(
            rg_screen_all.matches("── src/beta.rs ").count(),
            1,
            "src/beta.rs must appear once as a grouped header:\n{rg_screen_all}"
        );
        assert!(
            !rg_screen_all.contains("src/alpha.rs:") && !rg_screen_all.contains("src/beta.rs:"),
            "Candidate lines must strip filename prefix when grouped:\n{rg_screen_all}"
        );

        // Verify `M-}` / `M-{` jumps directly between file groups!
        let initial_group = match &app.render_snapshot(120, 34).minibuffer {
            MinibufferRenderData::Vertico { rows, selected, .. } => {
                rows[*selected].group.clone()
            }
            other => panic!("expected Vertico, got {other:?}"),
        };
        app.handle_key_at(
            KeyStroke::new(
                glyphst_sdk::KeyCode::Char('}'),
                glyphst_sdk::KeyModifiers {
                    alt: true,
                    shift: true,
                    ..Default::default()
                },
            ),
            t0 + Duration::from_millis(130),
        );
        let jumped_group = match &app.render_snapshot(120, 34).minibuffer {
            MinibufferRenderData::Vertico { rows, selected, .. } => {
                rows[*selected].group.clone()
            }
            other => panic!("expected Vertico, got {other:?}"),
        };
        assert_ne!(initial_group, jumped_group, "M-}} must jump to next file group");
        app.handle_key_at(
            KeyStroke::new(
                glyphst_sdk::KeyCode::Char('{'),
                glyphst_sdk::KeyModifiers {
                    alt: true,
                    shift: true,
                    ..Default::default()
                },
            ),
            t0 + Duration::from_millis(140),
        );

        // Refine locally with Orderless `#beta` (zero re-spawn!)
        for ch in "#beta".chars() {
            let t = app.handle_key_at(KeyStroke::char(ch), t0 + Duration::from_millis(150));
            app.spawn_tasks(t, &tx);
        }
        // Advance past preview_debounce so active window live-previews `src/beta.rs` at line 5 (0-based 4)!
        let (_, prev_tasks) = app.tick(Instant::now() + Duration::from_millis(200));
        app.spawn_tasks(prev_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;

        let rg_screen = render_screen(&app, &mut terminal);
        assert!(
            rg_screen.contains("Consult Ripgrep")
                && rg_screen.contains("── src/beta.rs ")
                && rg_screen.contains("5: pub fn beacon_token_beta()"),
            "Ripgrep Vertico must show grouped file header + compact line:snippet:\n{rg_screen}"
        );
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager",
            "Active window must live-preview matched file in PagerView"
        );
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(4),
            "Live preview must jump to exact 0-based matched line 4"
        );

        // Press `C-g` -> restores `FilesView` AND cleans up temporary preview buffers!
        app.handle_key(KeyStroke::parse("ctrl-g").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );
        assert_eq!(
            app.workspace().unwrap().buffers.len(),
            initial_buf_count,
            "Temporary preview buffers must be completely removed on cancel"
        );

        // 3. Re-open `Space /`, search `#beacon_token#beta`, preview, and press `Enter` -> zero-flicker promote!
        let t1 = Instant::now();
        app.handle_key_at(KeyStroke::parse("space").unwrap(), t1);
        app.handle_key_at(KeyStroke::char('/'), t1);
        for ch in "beacon_token".chars() {
            let t = app.handle_key_at(KeyStroke::char(ch), t1);
            app.spawn_tasks(t, &tx);
        }
        let (_, st) = app.tick(t1 + Duration::from_millis(120));
        app.spawn_tasks(st, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        for ch in "#beta".chars() {
            let t = app.handle_key_at(KeyStroke::char(ch), t1 + Duration::from_millis(140));
            app.spawn_tasks(t, &tx);
        }
        let (_, pt) = app.tick(Instant::now() + Duration::from_millis(200));
        app.spawn_tasks(pt, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;

        let commit_tasks = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(commit_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );
        assert!(app
            .workspace()
            .unwrap()
            .active_view()
            .unwrap()
            .uri()
            .to_string()
            .ends_with("/src/beta.rs"));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(4)
        );

        // 4. Embark-style Export (`M-E`) from `consult-ripgrep` creates a split scratch buffer with results!
        let t2 = Instant::now();
        app.handle_key_at(KeyStroke::parse("space").unwrap(), t2);
        app.handle_key_at(KeyStroke::char('/'), t2);
        for ch in "beacon_token".chars() {
            let t = app.handle_key_at(KeyStroke::char(ch), t2);
            app.spawn_tasks(t, &tx);
        }
        let (_, st) = app.tick(t2 + Duration::from_millis(120));
        app.spawn_tasks(st, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;

        let exp_tasks = app.handle_key(KeyStroke::parse("alt-E").unwrap());
        app.spawn_tasks(exp_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        assert_eq!(app.workspace().unwrap().active_windows().len(), 2);
        let export_text = app
            .workspace()
            .unwrap()
            .active_view()
            .unwrap()
            .export_buffer_text()
            .unwrap_or_default();
        assert!(
            export_text.contains("src/alpha.rs") && export_text.contains("src/beta.rs"),
            "Embark export buffer must contain all ripgrep hits:\n{export_text}"
        );
        // Close split export buffer (`q`) back to `src/beta.rs`
        app.handle_key(KeyStroke::char('q'));
        assert_eq!(app.workspace().unwrap().active_windows().len(), 1);

        // 5. `consult-fd` (`Space s f`) finds files immediately, Orderless-filters, and `M-e` opens in EditorView!
        app.handle_key(KeyStroke::parse("space").unwrap());
        app.handle_key(KeyStroke::char('s'));
        let fd_tasks = app.handle_key(KeyStroke::char('f'));
        app.spawn_tasks(fd_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        for ch in "alpha rs".chars() {
            let t = app.handle_key(KeyStroke::char(ch));
            app.spawn_tasks(t, &tx);
        }
        let edit_tasks = app.handle_key(KeyStroke::parse("alt-e").unwrap());
        app.spawn_tasks(edit_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "editor"
        );
        assert!(app
            .workspace()
            .unwrap()
            .active_view()
            .unwrap()
            .uri()
            .to_string()
            .ends_with("/src/alpha.rs"));

        // 6. `consult-line` via `Alt-/` works INSIDE `EditorView` (`modern` insert-like mode!)
        //    with instant 0ms live preview, Orderless `!skip` negation, restore on `C-g`, and commit on `Enter`!
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(0)
        );
        app.handle_key(KeyStroke::parse("alt-/").unwrap());
        for ch in "beacon !skip".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        // Live preview immediately jumped to line 5 (0-based 4: `beacon_token_alpha`)!
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(4)
        );
        // Cancel restores line 0!
        app.handle_key(KeyStroke::parse("ctrl-g").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(0)
        );
        // Re-open `Alt-/`, filter, commit with `Enter`!
        app.handle_key(KeyStroke::parse("alt-/").unwrap());
        for ch in "beacon !skip".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        app.handle_key(KeyStroke::parse("enter").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(4)
        );

        // 7. `consult-outline` (`M-g o`) jumps to symbols with live preview!
        app.handle_key(KeyStroke::parse("alt-g").unwrap());
        app.handle_key(KeyStroke::char('o'));
        for ch in "finish".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(6)
        );
        app.handle_key(KeyStroke::parse("enter").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(6)
        );

        // 8. `consult-goto-line` (`M-g g`) with relative offset `-3` + manual preview toggle (`M-p` / `M-.`)!
        app.handle_key(KeyStroke::parse("alt-g").unwrap());
        app.handle_key(KeyStroke::char('g'));
        for ch in "-3".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(3)
        );
        // Toggle preview to Manual (`M-p`) -> badge shows `preview:M-.`, moving `C-n` does NOT jump until `M-.`!
        app.handle_key(KeyStroke::parse("alt-p").unwrap());
        let manual_screen = render_screen(&app, &mut terminal);
        assert!(manual_screen.contains("preview:M-."), "expected manual badge:\n{manual_screen}");
        app.handle_key(KeyStroke::parse("ctrl-n").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(3),
            "Manual preview must not jump automatically on C-n"
        );
        app.handle_key(KeyStroke::parse("alt-.").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(4),
            "M-. must trigger immediate manual preview"
        );
        app.handle_key(KeyStroke::parse("ctrl-g").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().cursor_line(),
            Some(6),
            "C-g must restore original line 6"
        );

        // 9. `consult-buffer` (`Alt-b` upgrading `buffer.switch`) with multi-source groups & narrowing (`v `, `b `)!
        let cb_tasks = app.handle_key(KeyStroke::parse("alt-b").unwrap());
        app.spawn_tasks(cb_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        let cb_screen = render_screen(&app, &mut terminal);
        assert!(
            cb_screen.contains("Consult Buffer") && cb_screen.contains("── Buffers "),
            "Alt-b must open multi-source Consult Buffer with group headers:\n{cb_screen}"
        );
        // Narrow to Virtual (`v `)
        app.handle_key(KeyStroke::char('v'));
        app.handle_key(KeyStroke::char(' '));
        let v_screen = render_screen(&app, &mut terminal);
        assert!(
            v_screen.contains("[narrow: Virtual]") && v_screen.contains("Home Hub"),
            "Narrowing `v ` must show only Virtual source:\n{v_screen}"
        );
        // Backspace widens back to all sources; narrow to `b ` and close with `C-g`
        app.handle_key(KeyStroke::parse("backspace").unwrap());
        app.handle_key(KeyStroke::parse("backspace").unwrap());
        app.handle_key(KeyStroke::char('b'));
        app.handle_key(KeyStroke::char(' '));
        let b_screen = render_screen(&app, &mut terminal);
        assert!(b_screen.contains("[narrow: Buffers]"), "got:\n{b_screen}");
        app.handle_key(KeyStroke::parse("ctrl-g").unwrap());

        // 10. `PagerView` `/` opens `consult-line` directly!
        // Switch back from `EditorView` (`Ctrl-q`) -> lands on `PagerView` (`src/beta.rs`)
        app.handle_key(KeyStroke::parse("ctrl-q").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );
        app.handle_key(KeyStroke::char('/'));
        match &app.render_snapshot(120, 34).minibuffer {
            MinibufferRenderData::Vertico { title, .. } => {
                assert!(title.contains("Consult Line"), "Pager `/` must open Consult Line, got {title}");
            }
            other => panic!("expected Consult Line in Pager, got {other:?}"),
        }
        app.handle_key(KeyStroke::parse("ctrl-g").unwrap());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_zoxide_diskusage_and_libghostty_terminal_plugins_zero_conflicts() {
        use glyphst_plugin_terminal::TerminalClosePolicy;
        use glyphst_plugin_zoxide::ZoxideDatabase;

        // 1. Verify full stock `build_app()` has ZERO keybinding conflicts across all 9 plugins!
        let mut stock_app = build_app();
        let stock_dir = std::env::temp_dir().join(format!("glyphst_qol_stock_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&stock_dir);
        std::fs::create_dir_all(&stock_dir).unwrap();
        let _ = stock_app.bootstrap(Uri::file(&stock_dir));
        let stock_snap = stock_app.render_snapshot(120, 34);
        assert_eq!(
            stock_snap.status_bar.conflict_count, 0,
            "stock build_app() must have 0 keybinding conflicts across all plugins"
        );
        assert!(stock_snap.header_bar.apps.iter().any(|a| a.id == "diskusage"));
        assert!(stock_snap.header_bar.apps.iter().any(|a| a.id == "terminal"));
        stock_app.shutdown();

        // 2. Build isolated workspace testing Zoxide + DiskUsage + libghostty-vt Terminal end-to-end!
        let tmp = std::env::temp_dir().join(format!("glyphst_qol_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let proj_a = tmp.join("alpha-service");
        let proj_b = tmp.join("beta-assets");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        std::fs::write(proj_a.join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(proj_b.join("blob.bin"), vec![b'Z'; 16_384]).unwrap();
        let test_db = tmp.join("managed-db.zo");

        let mut app = GlyphstApp::new().add_plugins((
            FilesPlugin::default(),
            EditorPlugin,
            OrderlessPlugin::default(),
            ZoxidePlugin::default()
                .database(ZoxideDatabase::Custom(test_db.clone()))
                .exclude_dirs(Vec::new()),
            DiskUsagePlugin::default(),
            TerminalPlugin::default()
                .shell("/bin/sh")
                .on_close(TerminalClosePolicy::Background),
        ));

        let (tx, mut rx) = mpsc::unbounded_channel();
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;

        // Flush pending zoxide visit and navigate into `alpha-service` via Enter
        let (_, t_tasks) = app.tick(Instant::now());
        app.spawn_tasks(t_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;

        let enter_a = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(enter_a, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri(),
            Uri::file(&proj_a)
        );
        // Back out to `tmp` (`h`), move down to `beta-assets`, enter it too
        let h_tasks = app.handle_key(KeyStroke::char('h'));
        app.spawn_tasks(h_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 6).await;
        let j_tasks = app.handle_key(KeyStroke::char('j'));
        app.spawn_tasks(j_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 4).await;
        let enter_b = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(enter_b, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri(),
            Uri::file(&proj_b)
        );

        // Press `z z` -> opens Zoxide Jump Vertico picker containing `alpha-service`, type "alpha", Enter jumps!
        let t1 = app.handle_key(KeyStroke::char('z'));
        app.spawn_tasks(t1, &tx);
        let t2 = app.handle_key(KeyStroke::char('z'));
        app.spawn_tasks(t2, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;

        for ch in "alpha".chars() {
            let kt = app.handle_key(KeyStroke::char(ch));
            app.spawn_tasks(kt, &tx);
        }
        match &app.render_snapshot(120, 34).minibuffer {
            MinibufferRenderData::Vertico { title, rows, .. } => {
                assert!(title.contains("Zoxide Jump"), "expected Zoxide Jump, got {title}");
                assert!(
                    rows.iter().any(|r| r.primary.contains("alpha-service")),
                    "expected alpha-service in Zoxide Jump rows: {rows:?}"
                );
            }
            other => panic!("expected Vertico Zoxide Jump, got {other:?}"),
        }
        let jump_tasks = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(jump_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 10).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri(),
            Uri::file(&proj_a)
        );

        // 3. Press `z u` -> opens Spatial Disk Usage Workbench (`du:///...`), streams results, switches lenses, renders!
        let du1 = app.handle_key(KeyStroke::char('z'));
        app.spawn_tasks(du1, &tx);
        let du2 = app.handle_key(KeyStroke::char('u'));
        app.spawn_tasks(du2, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 16).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "diskusage"
        );

        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();
        let du_snap = app.render_snapshot(120, 34);
        terminal.draw(|f| { render_workspace(f, &du_snap); }).unwrap();
        let du_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(du_buf.contains("1:Tree") && du_buf.contains("2:Largest") && du_buf.contains("3:Types"));
        assert!(du_buf.contains("main.rs"));

        // Switch to Largest (`2`) and Types (`3`), then quit back to Files (`q`)
        app.handle_key(KeyStroke::char('2'));
        assert_eq!(app.render_snapshot(120, 34).status_bar.mode_label, "DISK·LARGEST");
        app.handle_key(KeyStroke::char('3'));
        assert_eq!(app.render_snapshot(120, 34).status_bar.mode_label, "DISK·TYPES");
        app.handle_key(KeyStroke::char('q'));
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );

        // 4. Press `Space '` -> opens embedded `libghostty-vt 1.0.1` Terminal split!
        app.handle_key(KeyStroke::parse("space").unwrap());
        let term_tasks = app.handle_key(KeyStroke::char('\''));
        app.spawn_tasks(term_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "terminal"
        );
        assert_eq!(app.workspace().unwrap().active_windows().len(), 2);

        // Render embedded `UiNode::Terminal` onto Ratatui `TestBackend`!
        let term_snap = app.render_snapshot(120, 34);
        assert_eq!(term_snap.status_bar.mode_label, "TERMINAL");
        terminal.draw(|f| { render_workspace(f, &term_snap); }).unwrap();

        // Press `Alt-`` -> hides terminal split while keeping PTY running in the background (`1 live` badge)!
        let hide_tasks = app.handle_key(KeyStroke::parse("alt-`").unwrap());
        app.spawn_tasks(hide_tasks, &tx);
        assert_eq!(app.workspace().unwrap().active_windows().len(), 1);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "files"
        );
        let bg_snap = app.render_snapshot(120, 34);
        assert!(
            bg_snap
                .header_bar
                .apps
                .iter()
                .any(|a| a.id == "terminal" && a.badge.as_ref().is_some_and(|b| b.text == "1 live")),
            "expected live background terminal badge in top header bar"
        );

        // Attempting `Space q` while terminal is alive in background triggers quit guard!
        app.handle_key(KeyStroke::parse("space").unwrap());
        app.handle_key(KeyStroke::char('q'));
        assert!(!app.should_quit, "running background terminal must guard Space q");

        // Pressing `Space '` re-attaches the SAME background terminal!
        app.handle_key(KeyStroke::parse("space").unwrap());
        let reattach_tasks = app.handle_key(KeyStroke::char('\''));
        app.spawn_tasks(reattach_tasks, &tx);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "terminal"
        );

        // Enter Normal mode (`Ctrl-\`) and force-kill (`Q`) -> terminates PTY cleanly!
        app.handle_key(KeyStroke::ctrl('\\'));
        assert_eq!(app.render_snapshot(120, 34).status_bar.mode_label, "TERM-NORM");
        app.handle_key(KeyStroke::char('Q'));
        assert_eq!(app.workspace().unwrap().active_windows().len(), 1);
        assert!(
            app.render_snapshot(120, 34)
                .header_bar
                .apps
                .iter()
                .all(|a| a.id != "terminal" || a.badge.is_none()),
            "killed terminal must clear top bar live badge"
        );

        app.shutdown();
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_dir_all(&stock_dir);
    }

    #[tokio::test]
    async fn e2e_dead_terminal_auto_closes_pane_by_default_and_respects_keep_open_option() {
        use glyphst_plugin_terminal::TerminalExitPolicy;

        let tmp = std::env::temp_dir().join(format!("glyphst_term_auto_exit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();

        // 1. Default (`TerminalExitPolicy::Close`): short-lived shell exits -> pane closes automatically!
        let mut app_auto = GlyphstApp::new().add_plugins((
            FilesPlugin::default(),
            TerminalPlugin::default()
                .shell("/bin/sh")
                .shell_args(vec!["-c".into(), "exit 0".into()]),
        ));
        let init_tasks = app_auto.bootstrap(Uri::file(&tmp));
        app_auto.spawn_tasks(init_tasks, &tx);
        drain_tasks(&mut app_auto, &tx, &mut rx, 8).await;

        app_auto.handle_key(KeyStroke::parse("space").unwrap());
        let open_tasks = app_auto.handle_key(KeyStroke::char('\''));
        app_auto.spawn_tasks(open_tasks, &tx);

        // Wait up to 3s for the spawned `/bin/sh -c "exit 0"` to exit and auto-close its split pane
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some((bid, msg))) =
                tokio::time::timeout(Duration::from_millis(50), rx.recv()).await
            {
                let more = app_auto.deliver_message(bid, msg);
                app_auto.spawn_tasks(more, &tx);
                if app_auto.workspace().unwrap().active_windows().len() == 1
                    && app_auto
                        .workspace()
                        .unwrap()
                        .active_view()
                        .unwrap()
                        .view_type()
                        == "files"
                    && app_auto.workspace().unwrap().buffers.len() == 1
                {
                    break;
                }
            }
        }
        assert_eq!(
            app_auto.workspace().unwrap().active_windows().len(),
            1,
            "dead terminal split pane must close automatically by default"
        );
        assert_eq!(
            app_auto
                .workspace()
                .unwrap()
                .active_view()
                .unwrap()
                .view_type(),
            "files"
        );
        assert_eq!(
            app_auto.workspace().unwrap().buffers.len(),
            1,
            "dead terminal buffer must be removed automatically by default"
        );
        app_auto.shutdown();

        // 2. Custom `TerminalExitPolicy::KeepOpen`: dead shell stays open in Normal mode (`TERM EXITED(0)`).
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let mut app_keep = GlyphstApp::new().add_plugins((
            FilesPlugin::default(),
            TerminalPlugin::default()
                .shell("/bin/sh")
                .shell_args(vec!["-c".into(), "exit 0".into()])
                .on_exit(TerminalExitPolicy::KeepOpen),
        ));
        let init2 = app_keep.bootstrap(Uri::file(&tmp));
        app_keep.spawn_tasks(init2, &tx2);
        drain_tasks(&mut app_keep, &tx2, &mut rx2, 8).await;

        app_keep.handle_key(KeyStroke::parse("space").unwrap());
        let open2 = app_keep.handle_key(KeyStroke::char('\''));
        app_keep.spawn_tasks(open2, &tx2);

        let deadline2 = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline2 {
            if let Ok(Some((bid, msg))) =
                tokio::time::timeout(Duration::from_millis(50), rx2.recv()).await
            {
                let more = app_keep.deliver_message(bid, msg);
                app_keep.spawn_tasks(more, &tx2);
                if app_keep.render_snapshot(120, 34).status_bar.mode_label == "TERM EXITED(0)" {
                    break;
                }
            }
        }
        assert_eq!(
            app_keep.workspace().unwrap().active_windows().len(),
            2,
            "KeepOpen policy must keep dead terminal split pane open"
        );
        assert_eq!(
            app_keep.render_snapshot(120, 34).status_bar.mode_label,
            "TERM EXITED(0)"
        );
        app_keep.shutdown();

        // 3. Unfocused split pane exiting in the background closes ONLY its dedicated pane without disturbing FilesView!
        let (tx3, mut rx3) = mpsc::unbounded_channel();
        let mut app_unfocused = GlyphstApp::new().add_plugins((
            FilesPlugin::default(),
            TerminalPlugin::default()
                .shell("/bin/sh")
                .shell_args(vec!["-c".into(), "sleep 0.15; exit 0".into()]),
        ));
        let init3 = app_unfocused.bootstrap(Uri::file(&tmp));
        app_unfocused.spawn_tasks(init3, &tx3);
        drain_tasks(&mut app_unfocused, &tx3, &mut rx3, 8).await;

        app_unfocused.handle_key(KeyStroke::parse("space").unwrap());
        let open3 = app_unfocused.handle_key(KeyStroke::char('\''));
        app_unfocused.spawn_tasks(open3, &tx3);
        assert_eq!(app_unfocused.workspace().unwrap().active_windows().len(), 2);

        // Leave Terminal Input mode and move focus back up to FilesView (`Alt-k`)
        app_unfocused.handle_key(KeyStroke::ctrl('\\'));
        app_unfocused.handle_key(KeyStroke::parse("alt-k").unwrap());
        assert_eq!(
            app_unfocused
                .workspace()
                .unwrap()
                .active_view()
                .unwrap()
                .view_type(),
            "files"
        );

        let deadline3 = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline3 {
            if let Ok(Some((bid, msg))) =
                tokio::time::timeout(Duration::from_millis(50), rx3.recv()).await
            {
                let more = app_unfocused.deliver_message(bid, msg);
                app_unfocused.spawn_tasks(more, &tx3);
                if app_unfocused.workspace().unwrap().active_windows().len() == 1
                    && app_unfocused.workspace().unwrap().buffers.len() == 1
                {
                    break;
                }
            }
        }
        assert_eq!(
            app_unfocused.workspace().unwrap().active_windows().len(),
            1,
            "unfocused dead terminal split must auto-close its own pane"
        );
        assert_eq!(
            app_unfocused
                .workspace()
                .unwrap()
                .active_view()
                .unwrap()
                .view_type(),
            "files"
        );
        assert_eq!(app_unfocused.workspace().unwrap().buffers.len(), 1);
        app_unfocused.shutdown();

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_side_by_side_terminal_soft_wraps_long_input_without_clipping() {
        let tmp = std::env::temp_dir().join(format!("glyphst_term_wrap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut app = GlyphstApp::new().add_plugins((
            FilesPlugin::default(),
            TerminalPlugin::default()
                .shell("/bin/sh")
                .shell_args(vec!["-i".into()])
                .default_open_target(OpenTarget::SplitHorizontal),
        ));
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 8).await;

        // Render initial 90x24 frame so `last_main_area` is populated BEFORE opening the split terminal!
        let _ = app.render_snapshot(90, 24);

        // Open side-by-side terminal split inside a 90x24 screen:
        // Left FilesView = 44 cols, divider = 1 col, Right Terminal = 45 cols (height = 21).
        // Because `predict_target_pane_size` passes `viewport_hint(45, 21)`, the PTY opens directly at 45x21!
        app.handle_key(KeyStroke::parse("space").unwrap());
        let open_tasks = app.handle_key(KeyStroke::char('\''));
        app.spawn_tasks(open_tasks, &tx);
        let snap_initial = app.render_snapshot(90, 24);
        let active_wid = snap_initial.active_window;
        if let glyphst_sdk::UiNode::Terminal(ref td) = snap_initial.windows[&active_wid].ui {
            assert_eq!(td.cols, 45, "new side-by-side terminal must start at exact 45-col pane width");
            assert_eq!(td.rows, 21, "new side-by-side terminal must start at exact 21-row pane height");
        } else {
            panic!("expected Terminal UiNode in active right split");
        }
        drain_tasks(&mut app, &tx, &mut rx, 10).await;

        // Type a 56-char command (> 45 cols!) straight into the terminal
        let cmd_text = "echo 1111111111222222222233333333334444444444_WRAP_END_OK";
        for ch in cmd_text.chars() {
            let kt = app.handle_key(KeyStroke::char(ch));
            app.spawn_tasks(kt, &tx);
        }

        let backend = TestBackend::new(90, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut found_wrapped_tail = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some((bid, msg))) =
                tokio::time::timeout(Duration::from_millis(60), rx.recv()).await
            {
                let more = app.deliver_message(bid, msg);
                app.spawn_tasks(more, &tx);
            }
            let snap = app.render_snapshot(90, 24);
            terminal.draw(|f| { render_workspace(f, &snap); }).unwrap();
            let rendered: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            if rendered.contains("WRAP_END_OK") {
                found_wrapped_tail = true;
                break;
            }
        }
        assert!(
            found_wrapped_tail,
            "input exceeding the 45-col side-by-side terminal pane must soft-wrap and remain visible"
        );

        // Press Backspace 35 times -> must cross back from wrapped line 2 onto line 1!
        for _ in 0..35 {
            let kt = app.handle_key(KeyStroke::parse("backspace").unwrap());
            app.spawn_tasks(kt, &tx);
        }
        let mut deleted_onto_line1 = false;
        let bs_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < bs_deadline {
            if let Ok(Some((bid, msg))) =
                tokio::time::timeout(Duration::from_millis(60), rx.recv()).await
            {
                let more = app.deliver_message(bid, msg);
                app.spawn_tasks(more, &tx);
            }
            let snap = app.render_snapshot(90, 24);
            terminal.draw(|f| { render_workspace(f, &snap); }).unwrap();
            let rendered: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            if !rendered.contains("3333333333") && rendered.contains("1111111111") {
                deleted_onto_line1 = true;
                break;
            }
        }
        assert!(
            deleted_onto_line1,
            "backward delete across soft-wrap must delete cleanly back onto the first line"
        );

        app.shutdown();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_universal_mouse_scroll_across_views_unfocused_splits_overlays_and_tabs() {
        use glyphst_core::ScrollTarget;
        use glyphst_sdk::{KeyModifiers, ScrollDirection, ScrollEvent};
        use glyphst_ui_tui::RenderFrameMeta;

        let tmp = std::env::temp_dir().join(format!(
            "glyphst_scroll_e2e_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let sub_a = tmp.join("alpha_dir");
        let sub_b = tmp.join("beta_dir");
        std::fs::create_dir_all(&sub_a).unwrap();
        std::fs::create_dir_all(&sub_b).unwrap();
        let long_text: String = (1..=80)
            .map(|i| format!("line_{i:03}_abcdefghijklmnopqrstuvwxyz_0123456789_extra_tail"))
            .collect::<Vec<_>>()
            .join("\n");
        let long_file = tmp.join("01_long.txt");
        std::fs::write(&long_file, &long_text).unwrap();
        std::fs::write(tmp.join("02_second.txt"), "second\n").unwrap();
        std::fs::write(tmp.join("03_third.txt"), "third\n").unwrap();

        let mut app = build_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let init = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 24).await;

        let backend = TestBackend::new(120, 24);
        let mut terminal = Terminal::new(backend).unwrap();

        let render_and_hit = |app: &GlyphstApp, terminal: &mut Terminal<TestBackend>| -> RenderFrameMeta {
            let snap = app.render_snapshot(120, 24);
            let mut meta = RenderFrameMeta::default();
            terminal.draw(|f| { meta = render_workspace(f, &snap); }).unwrap();
            meta
        };

        // 1. FilesView: hover Column 2 ("current") and scroll down -> advances selection to `01_long.txt`
        let meta = render_and_hit(&app, &mut terminal);
        let current_target = meta.hit_map.resolve(40, 5).expect("current column hit");
        assert!(matches!(
            current_target,
            ScrollTarget::Window { ref region_id, .. } if region_id.as_deref() == Some("current")
        ));
        // Move past alpha_dir & beta_dir onto 01_long.txt
        let tasks = app.handle_scroll(
            current_target.clone(),
            ScrollEvent::new(ScrollDirection::Down, KeyModifiers::NONE).with_ticks(2),
        );
        app.spawn_tasks(tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 20).await;

        // 2. FilesView: hover Column 3 ("preview") and scroll down -> scrolls file preview without moving cursor!
        let meta = render_and_hit(&app, &mut terminal);
        let preview_target = meta.hit_map.resolve(100, 5).expect("preview column hit");
        assert!(matches!(
            preview_target,
            ScrollTarget::Window { ref region_id, .. } if region_id.as_deref() == Some("preview")
        ));
        let tasks = app.handle_scroll(
            preview_target,
            ScrollEvent::new(ScrollDirection::Down, KeyModifiers::NONE).with_ticks(4),
        );
        app.spawn_tasks(tasks, &tx);
        let snap_after_preview = app.render_snapshot(120, 24);
        let active_wid = snap_after_preview.active_window;
        if let glyphst_sdk::UiNode::Split { children, .. } = &snap_after_preview.windows[&active_wid].ui {
            match children[2].unwrap_scroll_region() {
                glyphst_sdk::UiNode::RichText { scroll_offset, .. } => {
                    assert_eq!(*scroll_offset, 12, "4 ticks * 3 lines must scroll Files preview to line 12");
                }
                other => panic!("expected RichText preview, got {other:?}"),
            }
        }

        // 3. Open `01_long.txt` in a split Pager (`o`), focus back left (`Alt-h`), then mouse-scroll
        //    the UNFOCUSED right Pager window without stealing keyboard focus!
        let t = app.handle_key(KeyStroke::char('o'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 20).await;
        let t = app.handle_key(KeyStroke::parse("alt-h").unwrap());
        app.spawn_tasks(t, &tx);
        let snap_split = app.render_snapshot(120, 24);
        let focused_left_wid = snap_split.active_window;
        assert_eq!(
            snap_split.windows[&focused_left_wid].uri,
            Uri::file(&tmp).to_string()
        );

        let meta_split = render_and_hit(&app, &mut terminal);
        let unfocused_right = meta_split.hit_map.resolve(100, 5).expect("right split window hit");
        let right_wid = match unfocused_right {
            ScrollTarget::Window { window_id, .. } => window_id,
            other => panic!("expected Window hit, got {other:?}"),
        };
        assert_ne!(right_wid, focused_left_wid);
        let t = app.handle_scroll(
            unfocused_right,
            ScrollEvent::new(ScrollDirection::Down, KeyModifiers::NONE).with_ticks(3),
        );
        app.spawn_tasks(t, &tx);
        let snap_after_unfocused = app.render_snapshot(120, 24);
        assert_eq!(
            snap_after_unfocused.active_window, focused_left_wid,
            "scrolling an unfocused split window must not steal keyboard focus"
        );
        let right_status = snap_after_unfocused.windows[&right_wid]
            .status_right
            .clone()
            .unwrap_or_default();
        assert!(
            right_status.contains("Ln 10/"),
            "3 ticks * 3 lines should move unfocused Pager viewport/cursor from Ln 1 to Ln 10; got {right_status}"
        );

        // 4. Focus right Pager -> switch to Editor (`e`) -> test vertical & horizontal scroll!
        app.handle_key(KeyStroke::parse("alt-l").unwrap());
        let t = app.handle_key(KeyStroke::char('e'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 20).await;
        let meta_ed = render_and_hit(&app, &mut terminal);
        let ed_target = meta_ed.hit_map.resolve(100, 5).expect("editor hit");
        app.handle_scroll(
            ed_target.clone(),
            ScrollEvent::new(ScrollDirection::Down, KeyModifiers::NONE).with_ticks(2),
        );
        // Disable soft-wrap (`Alt-r`) and Shift+Scroll Down to scroll horizontally!
        app.handle_key(KeyStroke::parse("alt-r").unwrap());
        app.handle_scroll(
            ed_target,
            ScrollEvent::new(ScrollDirection::Down, KeyModifiers::SHIFT).with_ticks(2),
        );
        let snap_ed = app.render_snapshot(120, 24);
        if let glyphst_sdk::UiNode::TextEditor(ref ed) = snap_ed.windows[&snap_ed.active_window].ui {
            assert!(ed.scroll_row >= 6, "Editor vertical scroll expected >= 6, got {}", ed.scroll_row);
            assert_eq!(ed.scroll_col, 8, "Shift+Scroll Down in unwrapped Editor should scroll right by 8 cols");
        } else {
            panic!("expected TextEditor node");
        }

        // 5. Open a second tab (`Alt-t`) and scroll over TopBar -> switches active tab!
        let t = app.handle_key(KeyStroke::parse("alt-t").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;
        let snap_t2 = app.render_snapshot(120, 24);
        assert_eq!(snap_t2.tabs.len(), 2);
        assert!(snap_t2.tabs[1].active);
        let meta_tabs = render_and_hit(&app, &mut terminal);
        let top_hit = meta_tabs.hit_map.resolve(20, 0).expect("top bar hit");
        assert_eq!(top_hit, ScrollTarget::TopBar);
        app.handle_scroll(top_hit, ScrollEvent::new(ScrollDirection::Up, KeyModifiers::NONE));
        let snap_t1 = app.render_snapshot(120, 24);
        assert!(snap_t1.tabs[0].active, "scrolling Up on TopBar must switch back to Tab 1");

        // 6. Open Vertico Command Palette (`Alt-x`) and scroll down -> advances selection!
        app.handle_key(KeyStroke::parse("alt-x").unwrap());
        let meta_pal = render_and_hit(&app, &mut terminal);
        let pal_hit = meta_pal.hit_map.resolve(20, 20).expect("vertico hit");
        assert_eq!(pal_hit, ScrollTarget::Vertico);
        app.handle_scroll(
            pal_hit,
            ScrollEvent::new(ScrollDirection::Down, KeyModifiers::NONE).with_ticks(3),
        );
        let snap_pal = app.render_snapshot(120, 24);
        match snap_pal.minibuffer {
            MinibufferRenderData::Vertico { selected, .. } => assert_eq!(selected, 3),
            other => panic!("expected Vertico minibuffer, got {other:?}"),
        }
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // 7. Open Home Bento Grid (`Alt-0`) in the active right split -> scroll cycles selected card!
        app.handle_key(KeyStroke::parse("alt-0").unwrap());
        let meta_home = render_and_hit(&app, &mut terminal);
        let home_hit = meta_home.hit_map.resolve(90, 5).expect("home hit");
        app.handle_scroll(home_hit, ScrollEvent::new(ScrollDirection::Down, KeyModifiers::NONE));
        let snap_home = app.render_snapshot(120, 24);
        let home_status = snap_home.windows[&snap_home.active_window]
            .status_right
            .clone()
            .unwrap_or_default();
        assert!(home_status.contains("card 2/"), "scrolling HomeHub should move to card 2, got {home_status}");

        app.shutdown();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_shell_integration_cwd_file_resolution_quit_no_cwd_and_reload_persistence() {
        let tmp = std::env::temp_dir().join(format!(
            "glyphst_cwd_e2e_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let nested = tmp.join("a_nested");
        std::fs::create_dir_all(&nested).unwrap();
        let nested_file = nested.join("hello.txt");
        std::fs::write(&nested_file, "hello cwd\n").unwrap();
        let cwd_out = tmp.join("cwd-out.txt");

        let mut app = build_app().cwd_file(Some(cwd_out.clone()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let init = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 20).await;

        // 1. Navigate into `a_nested` (`l`) -> active_local_dir updates to `nested`!
        let t = app.handle_key(KeyStroke::char('l'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 20).await;
        assert_eq!(app.active_local_dir(), Some(nested.clone()));

        // 2. Open `hello.txt` in Pager (`Enter`) -> active_local_dir resolves to its parent dir (`nested`)!
        let t = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 20).await;
        assert_eq!(app.active_local_dir(), Some(nested.clone()));

        // 3. Switch to virtual `state:///` -> active_local_dir falls back to MRU local FilesView (`nested`)!
        let t = app.handle_key(KeyStroke::char(' '));
        app.spawn_tasks(t, &tx);
        let t = app.handle_key(KeyStroke::char('S'));
        app.spawn_tasks(t, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 20).await;
        assert_eq!(app.active_local_dir(), Some(nested.clone()));

        // 4. Snapshot & restore (XMonad `--resume` hot-reload) preserves `cwd_file`!
        let snap = app.snapshot().expect("snapshot");
        assert_eq!(snap.cwd_file, Some(cwd_out.clone()));
        let mut resumed = build_app();
        let rt = resumed.restore_snapshot(snap);
        resumed.spawn_tasks(rt, &tx);
        drain_tasks(&mut resumed, &tx, &mut rx, 20).await;
        assert_eq!(resumed.cwd_file_path(), Some(cwd_out.as_path()));
        assert_eq!(resumed.active_local_dir(), Some(nested.clone()));

        // 5. Normal quit (`Space q`) allows writing cwd file (raw bytes, no trailing newline)
        resumed.handle_key(KeyStroke::char(' '));
        resumed.handle_key(KeyStroke::char('q'));
        assert!(resumed.should_quit);
        assert!(resumed.should_write_cwd());
        glyphst_ui_tui::write_cwd_file(&cwd_out, &resumed.active_local_dir().unwrap()).unwrap();
        assert_eq!(
            std::fs::read_to_string(&cwd_out).unwrap(),
            nested.to_string_lossy()
        );

        // 6. `Space Ctrl-q` (`app.quit_no_cwd`) quits WITHOUT writing cwd file!
        app.handle_key(KeyStroke::char(' '));
        app.handle_key(KeyStroke::parse("ctrl-q").unwrap());
        assert!(app.should_quit);
        assert!(!app.should_write_cwd());

        // 7. Verify `init-config` scaffold includes `LaunchArgs` + `--cwd-file` support!
        let cfg_dir = tmp.join("user_cfg");
        let scaffold = config_init::scaffold_user_config(&cfg_dir, None, true).unwrap();
        let gen_main = std::fs::read_to_string(&scaffold.main_rs).unwrap();
        assert!(gen_main.contains("LaunchArgs::parse"));
        assert!(gen_main.contains("--cwd-file"));

        app.shutdown();
        resumed.shutdown();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn e2e_diskusage_permanent_directory_delete_with_meow_scheme_reclaims_bytes_and_renders() {
        let tmp = std::env::temp_dir().join(format!("glyphst_du_del_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let heavy_dir = tmp.join("heavy_dir");
        std::fs::create_dir_all(heavy_dir.join("nested")).unwrap();
        std::fs::write(heavy_dir.join("nested/payload.bin"), vec![b'P'; 32_768]).unwrap();
        std::fs::write(tmp.join("keep.txt"), "stay safe\n").unwrap();

        let mut app = GlyphstApp::new()
            .edit_scheme_id("meow")
            .add_plugins((
                FilesPlugin::default(),
                EditorPlugin,
                DiskUsagePlugin::default(),
            ));

        let (tx, mut rx) = mpsc::unbounded_channel();
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 12).await;

        // Open DiskUsage workbench (`Space d u`)
        app.handle_key(KeyStroke::parse("space").unwrap());
        app.handle_key(KeyStroke::char('d'));
        let open_tasks = app.handle_key(KeyStroke::char('u'));
        app.spawn_tasks(open_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 16).await;
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "diskusage"
        );

        // Press `D` (`item.delete`) on `heavy_dir/` -> type `y` + `Enter` in meow single-line prompt
        let t = app.handle_key(KeyStroke::char('D'));
        app.spawn_tasks(t, &tx);
        assert!(matches!(
            app.render_snapshot(120, 34).minibuffer,
            MinibufferRenderData::InlinePrompt(_)
        ));
        let t = app.handle_key(KeyStroke::char('y'));
        app.spawn_tasks(t, &tx);
        let del_tasks = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(del_tasks, &tx);
        drain_tasks(&mut app, &tx, &mut rx, 16).await;

        // Directory is permanently removed from disk while sibling file stays intact!
        assert!(!heavy_dir.exists(), "heavy_dir must be permanently deleted");
        assert!(tmp.join("keep.txt").exists(), "keep.txt must remain intact");

        // Render cleanly onto Ratatui `TestBackend` and verify `heavy_dir` is gone and `keep.txt` remains
        let snap = app.render_snapshot(120, 34);
        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| { render_workspace(f, &snap); }).unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(!screen.contains("heavy_dir/"), "deleted dir must be gone from UI:\n{screen}");
        assert!(screen.contains("keep.txt"), "remaining file must stay visible:\n{screen}");

        app.shutdown();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
