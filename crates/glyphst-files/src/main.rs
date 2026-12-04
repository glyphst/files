mod ctl;

use anyhow::Result;
use glyphst_core::{GlyphstApp, ReloadConfig, SessionSnapshot};
use glyphst_plugin_editor::EditorPlugin;
use glyphst_plugin_miller::{formatters, MillerPlugin, SortBy};
use glyphst_plugin_which_key::WhichKeyPlugin;
use glyphst_sdk::{
    glyphs, themes, ContextMenuItem, ModelineStyle, OpenTarget, ShellChromeConfig, Uri,
    WindowBorderStyle,
};
use glyphst_ui_tui::{run_tui, TuiExit};
use std::path::PathBuf;
use std::time::Duration;

/// Pure XMonad-Rust composition entry point for `glyphst-files`.
/// Themes, chrome, edit schemes, plugins, conditional Miller rules, context menus,
/// Which-Key delay, reload pipeline, and keybindings are all composed in one language: Rust.
fn build_app() -> GlyphstApp {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let reload_bin = workspace_root
        .join("target")
        .join("debug")
        .join("glyphst-files");

    let miller = MillerPlugin::default()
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
            miller,
            EditorPlugin,
            WhichKeyPlugin::default()
                .enabled(true)
                .delay(Duration::from_millis(250))
                .max_columns(4),
        ))
        .keymap(|km| {
            // Example user override layer (always beats plugin defaults):
            km.bind("mode == 'normal'", "space f s", "state.inspect");
        })
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.first().map(String::as_str) == Some("ctl") {
        return ctl::run_ctl(&args[1..]).await;
    }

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

    #[tokio::test]
    async fn full_integration_pager_default_vertico_minibuffer_and_modern_shortcuts() {
        let tmp = std::env::temp_dir().join(format!("glyphst_files_it_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let md_path = tmp.join("notes.md");
        std::fs::write(&md_path, "# Hello Glyphst\n\n```rust\nfn main() {}\n```\n").unwrap();

        let mut app = build_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);

        for _ in 0..3 {
            if let Ok(Some((bid, msg))) =
                tokio::time::timeout(Duration::from_secs(2), rx.recv()).await
            {
                let next = app.deliver_message(bid, msg);
                app.spawn_tasks(next, &tx);
            }
        }

        let backend = TestBackend::new(110, 30);
        let mut terminal = Terminal::new(backend).unwrap();

        // 1. Default `Enter` on `notes.md` opens `bat`/`less` PagerView ON TOP of Miller!
        let open_tasks = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(open_tasks, &tx);
        if let Ok(Some((bid, msg))) =
            tokio::time::timeout(Duration::from_secs(2), rx.recv()).await
        {
            let next = app.deliver_message(bid, msg);
            app.spawn_tasks(next, &tx);
        }
        assert_eq!(app.workspace().unwrap().windows.len(), 1);
        assert_eq!(app.workspace().unwrap().buffers.len(), 2);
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

        // 2. Press `e` in PagerView -> transitions seamlessly into `EditorView`!
        let edit_tasks = app.handle_key(KeyStroke::parse("e").unwrap());
        app.spawn_tasks(edit_tasks, &tx);
        if let Ok(Some((bid, msg))) =
            tokio::time::timeout(Duration::from_secs(2), rx.recv()).await
        {
            let next = app.deliver_message(bid, msg);
            app.spawn_tasks(next, &tx);
        }
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "editor"
        );

        // 3. Open bottom Vertico Minibuffer via `Alt-x` EVEN WHILE IN `modern` editor, navigate with C-n / C-p!
        app.handle_key(KeyStroke::parse("alt-x").unwrap());
        app.handle_key(KeyStroke::parse("ctrl-n").unwrap());
        let snap_mini = app.render_snapshot(110, 30);
        match &snap_mini.minibuffer {
            MinibufferRenderData::Vertico { selected, .. } => assert_eq!(*selected, 1),
            other => panic!("expected Vertico minibuffer, got {other:?}"),
        }
        terminal
            .draw(|f| {
                render_workspace(f, &snap_mini);
            })
            .unwrap();
        let mini_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(mini_buf.contains("C-n/C-p select"));
        app.handle_key(KeyStroke::parse("ctrl-g").unwrap());

        // 4. Protected Alt-v / Alt-q work cleanly inside `modern` editor, and Alt-[ pops back!
        app.handle_key(KeyStroke::parse("alt-v").unwrap());
        assert_eq!(app.workspace().unwrap().windows.len(), 2);
        app.handle_key(KeyStroke::parse("alt-q").unwrap());
        assert_eq!(app.workspace().unwrap().windows.len(), 1);
        app.handle_key(KeyStroke::parse("alt-[").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "pager"
        );
        // Smart `h` in Pager pops right back to Miller!
        app.handle_key(KeyStroke::parse("h").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "miller"
        );

        // 5. Decoupled WhichKeyPlugin still respects delay & renders full-width dock!
        let t0 = Instant::now();
        app.handle_key_at(KeyStroke::parse("space").unwrap(), t0);
        assert!(app.render_snapshot(110, 30).dock_overlays.is_empty());
        assert!(app.tick(t0 + Duration::from_millis(300)));
        assert_eq!(app.render_snapshot(110, 30).dock_overlays.len(), 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
