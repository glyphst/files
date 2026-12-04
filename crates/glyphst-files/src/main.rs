use anyhow::Result;
use glyphst_core::GlyphstApp;
use glyphst_plugin_editor::EditorPlugin;
use glyphst_plugin_miller::{formatters, MillerPlugin, SortBy};
use glyphst_plugin_which_key::WhichKeyPlugin;
use glyphst_sdk::{
    glyphs, themes, ContextMenuItem, OpenTarget, ShellChromeConfig, Uri,
};
use glyphst_ui_tui::run_tui;
use std::path::PathBuf;
use std::time::Duration;

/// Pure XMonad-Rust composition entry point for `glyphst-files`.
/// Themes, chrome, edit schemes, plugins, conditional Miller rules, context menus,
/// Which-Key delay, and keybindings are all composed in one consistent language: Rust.
fn build_app() -> GlyphstApp {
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
        .chrome(ShellChromeConfig {
            show_global_status_bar: true,
            show_window_borders: true,
            show_window_mode_line: true,
        })
        .nerd_icons(true)
        .edit_scheme_id("modern") // Built-in: "modern" (CUA/micro), "helix", "emacs"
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
    let start_uri = match std::env::args().nth(1) {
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
    run_tui(app, start_uri).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::KeyStroke;
    use glyphst_ui_tui::render_workspace;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::time::Instant;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn full_integration_emacs_buffers_context_menu_which_key_and_modern_shortcuts() {
        let tmp = std::env::temp_dir().join(format!("glyphst_files_it_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let md_path = tmp.join("notes.md");
        std::fs::write(&md_path, "# Hello Glyphst\n\n```rust\nfn main() {}\n```\n").unwrap();

        let mut app = build_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let init_tasks = app.bootstrap(Uri::file(&tmp));
        app.spawn_tasks(init_tasks, &tx);

        // Drain initial async VFS directory list + preview messages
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

        // 1. Trigger WhichKeyPlugin with `space` -> hidden before 250ms delay, visible full-width after!
        let t0 = Instant::now();
        app.handle_key_at(KeyStroke::parse("space").unwrap(), t0);
        assert!(app.render_snapshot(110, 30).dock_overlays.is_empty());
        assert!(app.tick(t0 + Duration::from_millis(300)));
        let snap_wk = app.render_snapshot(110, 30);
        assert_eq!(snap_wk.dock_overlays.len(), 1);
        terminal
            .draw(|f| {
                render_workspace(f, &snap_wk);
            })
            .unwrap();
        let wk_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(wk_buf.contains("Which-Key"));
        // Cancel chord
        app.handle_key_at(KeyStroke::parse("esc").unwrap(), t0 + Duration::from_millis(310));
        assert!(app.render_snapshot(110, 30).dock_overlays.is_empty());

        // 2. Open customizable Context Menu via `m` -> verify custom `.md` item + render!
        app.handle_key(KeyStroke::parse("m").unwrap());
        let snap_menu = app.render_snapshot(110, 30);
        terminal
            .draw(|f| {
                render_workspace(f, &snap_menu);
            })
            .unwrap();
        let menu_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(menu_buf.contains("Actions: notes.md"));
        assert!(menu_buf.contains("Open in Current Window"));
        assert!(menu_buf.contains("Inspect Live App State"));

        // Press 'o' inside Context Menu -> opens notes.md ON TOP of Miller in the SAME window!
        let open_tasks = app.handle_key(KeyStroke::parse("o").unwrap());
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
            "editor"
        );

        // 3. While in `modern` editor mode, Space inserts a space, AND protected Alt-v/Alt-q/Alt-[ STILL WORK!
        app.handle_key(KeyStroke::parse("space").unwrap());
        app.handle_key(KeyStroke::parse("alt-v").unwrap()); // Split while in modern editor!
        assert_eq!(app.workspace().unwrap().windows.len(), 2);
        app.handle_key(KeyStroke::parse("alt-q").unwrap()); // Close split while in modern editor!
        assert_eq!(app.workspace().unwrap().windows.len(), 1);

        // Pop back to original Miller buffer with Alt-[!
        app.handle_key(KeyStroke::parse("alt-[").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "miller"
        );

        // 4. Open Background Job Manager (`space j`) cleanly
        app.handle_key(KeyStroke::parse("space").unwrap());
        app.handle_key(KeyStroke::parse("j").unwrap());
        let snap_jobs = app.render_snapshot(110, 30);
        terminal
            .draw(|f| {
                render_workspace(f, &snap_jobs);
            })
            .unwrap();
        let jobs_buf: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(jobs_buf.contains("Background Jobs"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
