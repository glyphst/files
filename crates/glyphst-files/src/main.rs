use anyhow::Result;
use glyphst_core::GlyphstApp;
use glyphst_plugin_editor::EditorPlugin;
use glyphst_plugin_miller::MillerPlugin;
use glyphst_sdk::{themes, Uri};
use glyphst_ui_tui::run_tui;
use std::path::PathBuf;

/// Pure XMonad-Rust composition entry point for `glyphst-files`.
/// Themes, edit schemes, plugins, and keybindings are all composed in one consistent language: Rust.
fn build_app() -> GlyphstApp {
    GlyphstApp::new()
        .theme(themes::catppuccin_mocha())
        .add_theme(themes::tokyo_night())
        .edit_scheme_id("modern") // Built-in: "modern" (CUA/micro), "helix", "emacs"
        .add_plugins((
            MillerPlugin::default().show_hidden(false),
            EditorPlugin,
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
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn full_integration_miller_editor_shared_schemes_and_state_vfs() {
        let tmp = std::env::temp_dir().join(format!(
            "glyphst_files_it_{}",
            std::process::id()
        ));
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
            if let Ok(Some((pid, msg))) =
                tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv()).await
            {
                let next = app.deliver_message(pid, msg);
                app.spawn_tasks(next, &tx);
            }
        }

        // Render Miller 3-column UI via Ratatui TestBackend
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let snap = app.render_snapshot(100, 30);
        terminal.draw(|f| {
            render_workspace(f, &snap);
        }).unwrap();
        let buf_text: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(buf_text.contains("notes.md"), "Miller view should list notes.md");

        // Press Enter to open notes.md side-by-side in EditorPlugin!
        let open_tasks = app.handle_key(KeyStroke::parse("enter").unwrap());
        app.spawn_tasks(open_tasks, &tx);
        if let Ok(Some((pid, msg))) =
            tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv()).await
        {
            let next = app.deliver_message(pid, msg);
            app.spawn_tasks(next, &tx);
        }
        assert_eq!(app.workspace().unwrap().panes.len(), 2);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "editor"
        );

        // Toggle Markdown Reader mode with Alt-p!
        app.handle_key(KeyStroke::parse("alt-p").unwrap());
        let snap_md = app.render_snapshot(100, 30);
        assert_eq!(snap_md.status_bar.mode_label, "MD:READ");

        // Switch back to Editor mode, then switch global Edit Scheme to Helix (`space e h` via command palette or leader)
        app.handle_key(KeyStroke::parse("alt-p").unwrap());
        app.handle_key(KeyStroke::parse("alt-h").unwrap()); // Protected Shell focus back to Miller!
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "miller"
        );
        app.handle_key(KeyStroke::parse("space").unwrap());
        app.handle_key(KeyStroke::parse("e").unwrap());
        app.handle_key(KeyStroke::parse("h").unwrap());
        assert_eq!(app.active_edit_scheme_id(), "helix");

        // Focus back to Editor pane and verify its scheme live-switched to Helix!
        app.handle_key(KeyStroke::parse("alt-l").unwrap());
        let snap_hx = app.render_snapshot(100, 30);
        assert_eq!(snap_hx.status_bar.mode_label, "HX:NOR");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
