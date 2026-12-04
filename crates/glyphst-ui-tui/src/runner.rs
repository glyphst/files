use crate::input::map_key_event;
use crate::renderer::render_workspace;
use crate::terminal::TuiTerminal;
use anyhow::Result;
use crossterm::event::{self, Event};
use glyphst_core::GlyphstApp;
use glyphst_sdk::{PaneId, Uri, ViewMessage};
use std::time::Duration;
use tokio::sync::mpsc;

/// Run `GlyphstApp` inside a Ratatui + Crossterm TUI event loop.
pub async fn run_tui(mut app: GlyphstApp, initial_uri: Uri) -> Result<()> {
    let mut tui = TuiTerminal::enter()?;
    let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<(PaneId, ViewMessage)>();
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<Event>();

    // Dedicated blocking reader thread for Crossterm so Tokio VFS tasks stay 100% non-blocking
    std::thread::spawn(move || {
        while let Ok(has_ev) = event::poll(Duration::from_millis(250)) {
            if has_ev
                && let Ok(ev) = event::read()
                    && input_tx.send(ev).is_err() {
                        break;
                    }
        }
    });

    let init_tasks = app.bootstrap(initial_uri);
    app.spawn_tasks(init_tasks, &msg_tx);

    loop {
        let size = tui.terminal.size()?;
        let snap = app.render_snapshot(size.width, size.height);
        let mut cursor_shape = None;
        tui.terminal.draw(|frame| {
            let meta = render_workspace(frame, &snap);
            cursor_shape = meta.cursor_shape;
        })?;
        if let Some(shape) = cursor_shape {
            tui.set_cursor_shape(shape);
        }

        if app.should_quit {
            break;
        }

        tokio::select! {
            Some(ev) = input_rx.recv() => {
                if let Event::Key(key_ev) = ev
                    && let Some(stroke) = map_key_event(key_ev) {
                        let tasks = app.handle_key(stroke);
                        app.spawn_tasks(tasks, &msg_tx);
                    }
            }
            Some((pane_id, msg)) = msg_rx.recv() => {
                let tasks = app.deliver_message(pane_id, msg);
                app.spawn_tasks(tasks, &msg_tx);
            }
        }
    }

    Ok(())
}
