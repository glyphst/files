use crate::input::map_key_event;
use crate::renderer::render_workspace;
use crate::terminal::TuiTerminal;
use anyhow::Result;
use crossterm::event::{self, Event};
use glyphst_core::{
    default_runtime_dir, run_reload_build, GlyphstApp, IpcRequest, IpcServerHandle,
    ReloadBuildOutcome, ReloadExecRequest, SessionSnapshot,
};
use glyphst_sdk::{BufferId, Uri, ViewMessage};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Result returned when the TUI exits cleanly (normal quit vs. XMonad `execve` reload).
pub enum TuiExit {
    Quit,
    Reload(ReloadExecRequest),
}

/// Run `GlyphstApp` inside a modern Ratatui + Crossterm TUI with Dual-Socket UNIX IPC,
/// DEC Mode 2026 synchronized rendering, zero-poll plugin wakeups, and XMonad reload support.
pub async fn run_tui(
    mut app: GlyphstApp,
    initial_uri: Uri,
    resume_snapshot: Option<SessionSnapshot>,
) -> Result<TuiExit> {
    let mut tui = TuiTerminal::enter()?;
    app.set_terminal_caps(tui.caps.clone());

    let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<(BufferId, ViewMessage)>();
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<Event>();
    let (ipc_tx, mut ipc_rx) = mpsc::unbounded_channel::<IpcRequest>();
    let (reload_tx, mut reload_rx) = mpsc::unbounded_channel::<ReloadBuildOutcome>();

    // Start Hyprland-style Dual-Socket UNIX IPC (`cmd.sock` + `events.sock`)
    let ipc_server = IpcServerHandle::start(default_runtime_dir(), ipc_tx).ok();
    if let Some(ref srv) = ipc_server {
        app.set_ipc_event_sender(srv.event_sender());
    }

    std::thread::spawn(move || {
        while let Ok(has_ev) = event::poll(Duration::from_millis(250)) {
            if has_ev
                && let Ok(ev) = event::read()
                && input_tx.send(ev).is_err()
            {
                break;
            }
        }
    });

    let init_tasks = if let Some(snap) = resume_snapshot {
        app.restore_snapshot(snap)
    } else {
        app.bootstrap(initial_uri)
    };
    app.spawn_tasks(init_tasks, &msg_tx);

    loop {
        // Trigger background XMonad cargo build if requested via `:app.reload`, `Space r r`, or IPC
        if let Some(cfg) = app.take_reload_build_request() {
            let jobs = app.jobs().clone();
            let tx = reload_tx.clone();
            tokio::spawn(async move {
                let outcome = run_reload_build(cfg, jobs).await;
                let _ = tx.send(outcome);
            });
        }

        let size = tui.terminal.size()?;
        let snap = app.render_snapshot(size.width, size.height);
        let mut cursor_shape = None;
        tui.draw_synchronized(|frame| {
            let meta = render_workspace(frame, &snap);
            cursor_shape = meta.cursor_shape;
        })?;
        if let Some(shape) = cursor_shape {
            tui.set_cursor_shape(shape);
        }

        if app.should_quit {
            break;
        }

        let next_wakeup = app.next_wakeup();
        let sleep_fut = async move {
            if let Some(deadline) = next_wakeup {
                tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };

        tokio::select! {
            Some(ev) = input_rx.recv() => {
                if let Event::Key(key_ev) = ev
                    && let Some(stroke) = map_key_event(key_ev)
                {
                    let tasks = app.handle_key_at(stroke, Instant::now());
                    app.spawn_tasks(tasks, &msg_tx);
                }
            }
            Some((buffer_id, msg)) = msg_rx.recv() => {
                let tasks = app.deliver_message(buffer_id, msg);
                app.spawn_tasks(tasks, &msg_tx);
            }
            Some(req) = ipc_rx.recv() => {
                let tasks = app.handle_ipc_request(req);
                app.spawn_tasks(tasks, &msg_tx);
            }
            Some(outcome) = reload_rx.recv() => {
                let tasks = app.handle_reload_outcome(outcome);
                app.spawn_tasks(tasks, &msg_tx);
            }
            _ = sleep_fut => {
                app.tick(Instant::now());
            }
        }
    }

    // Explicitly restore terminal & remove IPC sockets BEFORE any `execve` reload!
    drop(tui);
    drop(ipc_server);

    if let Some(exec_req) = app.take_pending_reload_exec() {
        Ok(TuiExit::Reload(exec_req))
    } else {
        Ok(TuiExit::Quit)
    }
}
