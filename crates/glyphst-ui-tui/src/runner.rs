use crate::clipboard::SystemClipboard;
use crate::image_cache::{DecodedImageMsg, ImageManager};
use crate::input::{map_key_event, map_mouse_scroll};
use crate::renderer::{render_workspace_with_images, HitTestMap};
use crate::terminal::{
    append_error_log, default_crash_log_path, install_panic_hook, restore_terminal_once,
    BackgroundPanicGuard, BackgroundPanicReport, TuiTerminal,
};
use anyhow::{bail, Result};
use crossterm::event::{self, Event};
use glyphst_core::{
    default_runtime_dir, run_reload_build, GlyphstApp, IpcRequest, IpcServerHandle,
    ReloadBuildOutcome, ReloadExecRequest, SessionSnapshot,
};
use glyphst_sdk::{BufferId, Uri, ViewMessage};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Shared CLI launch options parsed identically by both the stock `glyphst-files` binary
/// and Pure XMonad-Rust user-compiled custom binaries (`init-config`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchArgs {
    pub resume_path: Option<PathBuf>,
    pub cwd_file: Option<PathBuf>,
    pub start_arg: Option<String>,
}

impl LaunchArgs {
    /// Parse TUI launch CLI arguments (`--resume <path>`, `--cwd-file <path>`, `--cwd-file=<path>`,
    /// launcher flags `--stock`/`--rebuild`/`--no-rebuild`, and optional positional `[PATH|URI]`).
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut out = Self::default();
        let mut i = 0usize;
        let mut positional_only = false;

        while i < args.len() {
            let arg = &args[i];
            if positional_only {
                if out.start_arg.is_none() {
                    out.start_arg = Some(arg.clone());
                }
                i += 1;
                continue;
            }

            if arg == "--" {
                positional_only = true;
                i += 1;
                continue;
            }

            if arg == "--resume" {
                let Some(path) = args.get(i + 1) else {
                    bail!("--resume requires a snapshot file path");
                };
                out.resume_path = Some(PathBuf::from(path));
                i += 2;
                continue;
            }
            if let Some(path) = arg.strip_prefix("--resume=") {
                if path.is_empty() {
                    bail!("--resume= requires a non-empty snapshot file path");
                }
                out.resume_path = Some(PathBuf::from(path));
                i += 1;
                continue;
            }

            if arg == "--cwd-file" {
                let Some(path) = args.get(i + 1) else {
                    bail!("--cwd-file requires a target file path");
                };
                out.cwd_file = Some(PathBuf::from(path));
                i += 2;
                continue;
            }
            if let Some(path) = arg.strip_prefix("--cwd-file=") {
                if path.is_empty() {
                    bail!("--cwd-file= requires a non-empty target file path");
                }
                out.cwd_file = Some(PathBuf::from(path));
                i += 1;
                continue;
            }

            if matches!(arg.as_str(), "--stock" | "--rebuild" | "--no-rebuild") {
                i += 1;
                continue;
            }

            if out.start_arg.is_none() {
                out.start_arg = Some(arg.clone());
            }
            i += 1;
        }

        Ok(out)
    }

    /// Load and clean up the transient XMonad `--resume` session snapshot if specified.
    pub fn load_resume_snapshot(&self) -> Result<Option<SessionSnapshot>> {
        let Some(ref path) = self.resume_path else {
            return Ok(None);
        };
        Ok(Some(SessionSnapshot::load_and_remove(path)?))
    }

    /// Resolve positional `[PATH|URI]` into an initial `Uri` (defaulting to current working directory).
    pub fn resolve_start_uri(&self) -> Result<Uri> {
        match &self.start_arg {
            Some(arg) if arg.contains("://") => Uri::parse(arg).map_err(anyhow::Error::msg),
            Some(arg) => {
                let abs = std::fs::canonicalize(arg).unwrap_or_else(|_| PathBuf::from(arg));
                Ok(Uri::file(abs))
            }
            None => Ok(Uri::file(std::env::current_dir()?)),
        }
    }
}

/// Write `dir` to `cwd_file` in raw UTF-8/OS bytes with NO trailing newline (Yazi `--cwd-file` protocol).
/// Works verbatim with Bash/Zsh `IFS= read -r -d ''`, Fish `read -z`, and Nushell `open`.
pub fn write_cwd_file(cwd_file: &Path, dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    let bytes: &[u8] = {
        use std::os::unix::ffi::OsStrExt;
        dir.as_os_str().as_bytes()
    };
    #[cfg(not(unix))]
    let owned = dir.to_string_lossy().into_owned();
    #[cfg(not(unix))]
    let bytes: &[u8] = owned.as_bytes();

    std::fs::write(cwd_file, bytes)
}

/// Result returned when the TUI exits cleanly (normal quit vs. XMonad `execve` reload).
pub enum TuiExit {
    Quit,
    Reload(ReloadExecRequest),
}

/// Run `GlyphstApp` inside a modern Ratatui + Crossterm TUI with Dual-Socket UNIX IPC,
/// DEC Mode 2026 synchronized rendering, zero-poll plugin wakeups, SGR mouse scroll support,
/// off-thread debounced image previews, persistent OS/OSC 52 clipboard, Yazi-compatible `--cwd-file`,
/// and XMonad reload support.
pub async fn run_tui(
    app: GlyphstApp,
    initial_uri: Uri,
    resume_snapshot: Option<SessionSnapshot>,
) -> Result<TuiExit> {
    install_panic_hook();
    match run_tui_inner(app, initial_uri, resume_snapshot).await {
        Ok(exit) => Ok(exit),
        Err(err) => {
            // `TuiTerminal` has already dropped inside `run_tui_inner`; ensure terminal is restored
            // before returning `Err` so `stderr` diagnostics are always visible on the normal screen.
            restore_terminal_once();
            let log_path = default_crash_log_path();
            if append_error_log(&log_path, "run_tui", &err).is_ok() {
                Err(err.context(format!(
                    "glyphst-files exited with fatal error (details written to {})",
                    log_path.display()
                )))
            } else {
                Err(err)
            }
        }
    }
}

async fn run_tui_inner(
    mut app: GlyphstApp,
    initial_uri: Uri,
    resume_snapshot: Option<SessionSnapshot>,
) -> Result<TuiExit> {
    // Own persistent clipboard OUTSIDE `TuiTerminal` so `TuiTerminal` is ALWAYS restored first on exit!
    let system_clipboard = SystemClipboard::new();
    let mut tui = TuiTerminal::enter_with_mouse(app.mouse_enabled())?;
    app.set_terminal_caps(tui.caps.clone());

    let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<(BufferId, ViewMessage)>();
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<Result<Event, String>>();
    let (ipc_tx, mut ipc_rx) = mpsc::unbounded_channel::<IpcRequest>();
    let (reload_tx, mut reload_rx) = mpsc::unbounded_channel::<ReloadBuildOutcome>();
    let (img_tx, mut img_rx) = mpsc::unbounded_channel::<DecodedImageMsg>();
    let (bg_panic_tx, mut bg_panic_rx) = mpsc::unbounded_channel::<BackgroundPanicReport>();
    let _bg_panic_guard = BackgroundPanicGuard::register(bg_panic_tx);

    let mut image_mgr = ImageManager::new(tui.picker.clone(), Some(img_tx));

    // Start Hyprland-style Dual-Socket UNIX IPC (`cmd.sock` + `events.sock`)
    let ipc_server = IpcServerHandle::start(default_runtime_dir(), ipc_tx).ok();
    if let Some(ref srv) = ipc_server {
        app.set_ipc_event_sender(srv.event_sender());
    }

    std::thread::Builder::new()
        .name("glyphst-tui-input".into())
        .spawn(move || loop {
            match event::poll(Duration::from_millis(250)) {
                Ok(true) => match event::read() {
                    Ok(ev) => {
                        if input_tx.send(Ok(ev)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = input_tx.send(Err(e.to_string()));
                        break;
                    }
                },
                Ok(false) => {
                    if input_tx.is_closed() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = input_tx.send(Err(e.to_string()));
                    break;
                }
            }
        })?;

    let init_tasks = if let Some(snap) = resume_snapshot {
        app.restore_snapshot(snap)
    } else {
        app.bootstrap(initial_uri)
    };
    app.spawn_tasks(init_tasks, &msg_tx);

    let mut last_hit_map = HitTestMap::default();
    let mut needs_redraw = true;
    let mut queued_ev: Option<Event> = None;

    loop {
        // Flush any queued system clipboard copy (`c c`/`c d`/`c f`/`c n`) via persistent arboard + OSC 52
        if let Some(clip_text) = app.take_pending_system_clipboard() {
            system_clipboard.copy(&clip_text, tui.terminal.backend_mut());
        }

        // Trigger background XMonad cargo build if requested via `:app.reload`, `Space r r`, or IPC
        if let Some(cfg) = app.take_reload_build_request() {
            let jobs = app.jobs().clone();
            let tx = reload_tx.clone();
            tokio::spawn(async move {
                let outcome = run_reload_build(cfg, jobs).await;
                let _ = tx.send(outcome);
            });
        }

        if needs_redraw {
            let size = tui.terminal.size()?;
            let snap = app.render_snapshot(size.width, size.height);
            let mut cursor_shape = None;
            tui.draw_synchronized(|frame| {
                let meta = render_workspace_with_images(frame, &snap, Some(&mut image_mgr));
                cursor_shape = meta.cursor_shape;
                last_hit_map = meta.hit_map;
            })?;
            // Dispatch immediately if a scheduled image request's debounce window is already elapsed.
            image_mgr.poll_dispatch(Instant::now());

            if let Some(shape) = cursor_shape {
                tui.set_cursor_shape(shape);
            }
            needs_redraw = false;
        }

        if app.should_quit {
            break;
        }

        let next_ev = if let Some(ev) = queued_ev.take() {
            Some(ev)
        } else {
            let next_wakeup = [app.next_wakeup(), image_mgr.next_wakeup()]
                .into_iter()
                .flatten()
                .min();
            let sleep_fut = async move {
                if let Some(deadline) = next_wakeup {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };

            tokio::select! {
                ev_opt = input_rx.recv() => match ev_opt {
                    Some(Ok(ev)) => Some(ev),
                    Some(Err(e)) => bail!("terminal input read error: {e}"),
                    None => bail!("terminal input reader stopped unexpectedly"),
                },
                Some(bg_panic) = bg_panic_rx.recv() => {
                    let log_hint = bg_panic
                        .log_path
                        .as_ref()
                        .map(|p| format!(" (log: {})", p.display()))
                        .unwrap_or_default();
                    app.report_error(format!(
                        "Panic on '{}' at {}: {}{}",
                        bg_panic.thread, bg_panic.location, bg_panic.message, log_hint
                    ));
                    needs_redraw = true;
                    None
                }
                Some((buffer_id, msg)) = msg_rx.recv() => {
                    let tasks = app.deliver_message(buffer_id, msg);
                    app.spawn_tasks(tasks, &msg_tx);
                    // Drain a bounded batch of immediately queued messages before redrawing so
                    // bursts (e.g. streaming disk scans, git badges, PTY output) coalesce smoothly.
                    for _ in 0..16 {
                        if app.should_quit {
                            break;
                        }
                        match msg_rx.try_recv() {
                            Ok((bid, next_msg)) => {
                                let next_tasks = app.deliver_message(bid, next_msg);
                                app.spawn_tasks(next_tasks, &msg_tx);
                            }
                            Err(_) => break,
                        }
                    }
                    needs_redraw = true;
                    None
                }
                Some(decoded) = img_rx.recv() => {
                    image_mgr.insert_decoded(decoded, Instant::now());
                    needs_redraw = true;
                    None
                }
                Some(req) = ipc_rx.recv() => {
                    let tasks = app.handle_ipc_request(req);
                    app.spawn_tasks(tasks, &msg_tx);
                    needs_redraw = true;
                    None
                }
                Some(outcome) = reload_rx.recv() => {
                    let tasks = app.handle_reload_outcome(outcome);
                    app.spawn_tasks(tasks, &msg_tx);
                    needs_redraw = true;
                    None
                }
                _ = sleep_fut => {
                    let now = Instant::now();
                    let (changed, tasks) = app.tick(now);
                    let has_tasks = !tasks.is_empty();
                    app.spawn_tasks(tasks, &msg_tx);
                    image_mgr.poll_dispatch(now);
                    if changed || has_tasks {
                        needs_redraw = true;
                    }
                    None
                }
            }
        };

        if let Some(ev) = next_ev {
            match ev {
                Event::Key(key_ev) => {
                    if let Some(stroke) = map_key_event(key_ev) {
                        let tasks = app.handle_key_at(stroke, Instant::now());
                        app.spawn_tasks(tasks, &msg_tx);
                        needs_redraw = true;
                    }
                }
                Event::Mouse(mouse_ev) => {
                    if let Some((col, row, mut scroll_ev)) = map_mouse_scroll(mouse_ev) {
                        // Coalesce immediately buffered identical scroll events for smooth trackpad/wheel feel.
                        while scroll_ev.ticks < 8 {
                            match input_rx.try_recv() {
                                Ok(Ok(Event::Mouse(next_m))) => {
                                    if let Some((nc, nr, next_s)) = map_mouse_scroll(next_m)
                                        && nc == col
                                        && nr == row
                                        && next_s.direction == scroll_ev.direction
                                        && next_s.mods == scroll_ev.mods
                                    {
                                        scroll_ev.ticks = scroll_ev.ticks.saturating_add(1);
                                        continue;
                                    }
                                    queued_ev = Some(Event::Mouse(next_m));
                                    break;
                                }
                                Ok(Ok(other)) => {
                                    queued_ev = Some(other);
                                    break;
                                }
                                Ok(Err(e)) => bail!("terminal input read error: {e}"),
                                Err(_) => break,
                            }
                        }
                        if let Some(target) = last_hit_map.resolve(col, row) {
                            let tasks = app.handle_scroll_at(target, scroll_ev, Instant::now());
                            app.spawn_tasks(tasks, &msg_tx);
                            needs_redraw = true;
                        }
                    }
                }
                Event::Resize(_, _) => {
                    needs_redraw = true;
                }
                _ => {}
            }
        }
    }

    // Capture live active local directory BEFORE shutdown tears down views (e.g., TerminalView OSC 7 CWD).
    let pending_cwd_write = if app.should_write_cwd() {
        app.cwd_file_path()
            .map(Path::to_path_buf)
            .zip(app.active_local_dir())
    } else {
        None
    };

    // Notify plugins to clean up background resources & PTYs before restoring terminal.
    app.shutdown();

    // Explicitly restore terminal & remove IPC sockets BEFORE dropping persistent clipboard or `execve` reload!
    drop(tui);
    drop(ipc_server);
    drop(system_clipboard);

    if let Some(exec_req) = app.take_pending_reload_exec() {
        Ok(TuiExit::Reload(exec_req))
    } else {
        if let Some((cwd_file, dir)) = pending_cwd_write {
            let _ = write_cwd_file(&cwd_file, &dir);
        }
        Ok(TuiExit::Quit)
    }
}
