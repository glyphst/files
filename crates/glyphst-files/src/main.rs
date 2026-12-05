mod config_init;
mod ctl;

use anyhow::Result;
use glyphst_core::{GlyphstApp, ReloadConfig, SessionSnapshot};
use glyphst_plugin_editor::EditorPlugin;
use glyphst_plugin_files::{formatters, FilesPlugin, SortBy};
use glyphst_plugin_orderless::OrderlessPlugin;
use glyphst_plugin_which_key::WhichKeyPlugin;
use glyphst_sdk::{
    glyphs, themes, ContextMenuItem, ModelineStyle, OpenTarget, ShellChromeConfig, Uri,
    WindowBorderStyle,
};
use glyphst_ui_tui::{run_tui, TuiExit};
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
        // Customize Modeline & Window Dividers directly here in pure Rust!
        // Options: ModelineStyle::{PerWindow, Global, Both}, WindowBorderStyle::{MinimalDividers, RoundedBorders}
        .chrome(ShellChromeConfig {
            modeline: ModelineStyle::PerWindow,
            borders: WindowBorderStyle::MinimalDividers,
            show_minibuffer: true,
        })
        .nerd_icons(true)
        .edit_scheme_id("modern") // Built-in: "modern" (CUA/micro), "helix", "emacs"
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
            WhichKeyPlugin::default()
                .enabled(true)
                .delay(Duration::from_millis(250))
                .max_columns(4),
            // Emacs-style Orderless completion plugin (loaded by default; omit to use basic substring match).
            OrderlessPlugin::default(),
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
           glyphst-files init-config [--dir <path>] [--local-workspace <path>] [--force]\n  \
           glyphst-files ctl <ping|query|list|dispatch|open|events|reload>\n\n\
         OPTIONS:\n  \
           --stock               Bypass user-compiled custom binary and run stock defaults\n  \
           --resume <snapshot>   Internal flag used by XMonad execve hot-reload\n  \
           -h, --help            Show this help message"
    );
}

#[tokio::main]
async fn main() -> Result<()> {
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

    // XMonad Launcher Auto-Dispatch: transparently exec into user's compiled binary if present.
    config_init::maybe_exec_custom_binary(&args)?;

    let mut resume_snapshot: Option<SessionSnapshot> = None;
    let mut start_arg: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--resume" {
            if let Some(path) = args.get(i + 1) {
                let raw = std::fs::read_to_string(path)?;
                resume_snapshot = Some(serde_json::from_str(&raw)?);
                let _ = std::fs::remove_file(path);
                i += 2;
                continue;
            }
        } else if args[i] == "--stock" {
            i += 1;
            continue;
        } else if start_arg.is_none() {
            start_arg = Some(args[i].clone());
        }
        i += 1;
    }

    let start_uri = match start_arg {
        Some(arg) if arg.contains("://") => Uri::parse(&arg).map_err(anyhow::Error::msg)?,
        Some(arg) => {
            let abs = std::fs::canonicalize(&arg).unwrap_or_else(|_| PathBuf::from(arg));
            Uri::file(abs)
        }
        None => {
            let cwd = std::env::current_dir()?;
            Uri::file(cwd)
        }
    };

    let app = build_app();
    match run_tui(app, start_uri, resume_snapshot).await? {
        TuiExit::Quit => Ok(()),
        TuiExit::Reload(exec_req) => {
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                let err = std::process::Command::new(&exec_req.binary_path)
                    .arg("--resume")
                    .arg(&exec_req.snapshot_path)
                    .exec();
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
    use glyphst_sdk::KeyStroke;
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
        assert!(app.tick(t0 + Duration::from_millis(300)));
        assert_eq!(app.render_snapshot(110, 30).dock_overlays.len(), 1);
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // 8. Pressing `q` in `Files` normal mode quits cleanly!
        assert!(!app.should_quit);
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
        assert!(cargo.contains("glyphst-plugin-orderless"));
        assert!(main.contains("OrderlessPlugin::default()"));
        assert!(main.contains("with_install_path"));
        // Refuses accidental overwrite without `--force`
        assert!(config_init::scaffold_user_config(&tmp, Some(&ws), false).is_err());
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
}
