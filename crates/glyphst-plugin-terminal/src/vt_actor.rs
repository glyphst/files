use ghostty_vt::key::{Action as VtKeyAction, Encoder, Event as VtKeyEvent, Key as VtKey, Mods as VtMods};
use ghostty_vt::mouse::{
    Action as VtMouseAction, Button as VtMouseButton, Encoder as VtMouseEncoder,
    EncoderSize as VtMouseEncoderSize, Event as VtMouseEvent, Position as VtMousePosition,
};
use ghostty_vt::render::{CellIterator, CursorVisualStyle, RowIterator};
use ghostty_vt::screen::{CellWide, Screen};
use ghostty_vt::style::Underline;
use ghostty_vt::terminal::{Event as VtEvent, Mode as VtMode, ScrollViewport};
use ghostty_vt::{RenderState, Terminal, TerminalOptions};
use glyphst_sdk::{
    ColorSpec, CursorShape, KeyCode, KeyModifiers, KeyStroke, ScrollDirection, StreamSender,
    TerminalRenderData, TerminalSpan, ViewMessage,
};
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Commands sent from `TerminalView` (main thread) into the dedicated `!Send` `libghostty-vt` actor thread.
pub enum VtCommand {
    PtyOutput(Vec<u8>),
    KeyInput(KeyStroke),
    RawBytes(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Scroll(ScrollViewport),
    MouseScroll {
        direction: ScrollDirection,
        ticks: u16,
        mods: KeyModifiers,
        col: u16,
        row: u16,
        allow_pty_forward: bool,
    },
    CopyViewport,
    ProcessExited(Option<i32>),
    Kill,
}

/// Messages streamed from the `libghostty-vt` actor thread back into `TerminalView::on_message`.
pub enum TermActorMsg {
    Frame {
        generation: u64,
        render: Arc<TerminalRenderData>,
    },
    TitleChanged {
        generation: u64,
        title: String,
    },
    PwdChanged {
        generation: u64,
        cwd: PathBuf,
    },
    ClipboardWrite {
        generation: u64,
        text: String,
    },
    Bell {
        generation: u64,
    },
    Exited {
        generation: u64,
        code: Option<i32>,
    },
    Error {
        generation: u64,
        message: String,
    },
}

/// Options for spawning one embedded `libghostty-vt` PTY terminal session.
#[derive(Debug, Clone)]
pub struct SpawnTermOpts {
    pub generation: u64,
    pub cwd: PathBuf,
    pub shell: Option<String>,
    pub args: Vec<String>,
    pub cols: u16,
    pub rows: u16,
    pub scrollback_bytes: usize,
    pub allow_clipboard_write: bool,
}

/// Thread-safe handle owned by `TerminalView` to drive the `!Send` `libghostty-vt` actor thread.
#[derive(Clone)]
pub struct VtHandle {
    tx: mpsc::Sender<VtCommand>,
}

impl VtHandle {
    pub fn send(&self, cmd: VtCommand) -> bool {
        self.tx.send(cmd).is_ok()
    }

    pub fn kill(&self) {
        let _ = self.tx.send(VtCommand::Kill);
    }
}

/// Spawn a real OS PTY paired with a dedicated `!Send` `libghostty-vt 1.0.1` actor thread.
pub fn spawn_vt_session(opts: SpawnTermOpts, stream_tx: StreamSender) -> Result<VtHandle, String> {
    let cols = opts.cols.max(8);
    let rows = opts.rows.max(3);

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: cols.saturating_mul(8),
            pixel_height: rows.saturating_mul(16),
        })
        .map_err(|e| format!("failed to allocate PTY: {e}"))?;

    let shell_prog = opts
        .shell
        .clone()
        .or_else(|| std::env::var("SHELL").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "/bin/sh".to_string());

    let mut cmd = CommandBuilder::new(&shell_prog);
    for a in &opts.args {
        cmd.arg(a);
    }
    if opts.cwd.is_dir() {
        cmd.cwd(&opts.cwd);
    }
    cmd.env_remove("COLUMNS");
    cmd.env_remove("LINES");
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("GLYPHST_TERMINAL", "1");

    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("failed to spawn `{shell_prog}` in PTY: {e}"))?;
    drop(pair.slave);

    let child_pid = child.process_id();
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("failed to clone PTY reader: {e}"))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("failed to take PTY writer: {e}"))?;

    let (cmd_tx, cmd_rx) = mpsc::channel::<VtCommand>();
    let pty_reader_tx = cmd_tx.clone();
    let child_shared = Arc::new(Mutex::new(child));
    let child_for_reader = child_shared.clone();

    // Thread 1: Blocking PTY stdout reader -> pushes byte chunks into VT actor channel.
    std::thread::Builder::new()
        .name(format!("glyphst-pty-rd-{}", opts.generation))
        .spawn(move || {
            let mut r = reader;
            let mut buf = [0u8; 16 * 1024];
            loop {
                match r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if pty_reader_tx
                            .send(VtCommand::PtyOutput(buf[..n].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let exit_code = child_for_reader
                .lock()
                .ok()
                .and_then(|mut ch| ch.wait().ok())
                .map(|st| st.exit_code() as i32);
            let _ = pty_reader_tx.send(VtCommand::ProcessExited(exit_code));
        })
        .map_err(|e| format!("failed to spawn PTY reader thread: {e}"))?;

    // Thread 2: Dedicated `!Send` `libghostty-vt 1.0.1` VT actor thread.
    let master: Box<dyn MasterPty + Send> = pair.master;
    std::thread::Builder::new()
        .name(format!("glyphst-vt-{}", opts.generation))
        .spawn(move || {
            run_vt_actor(
                opts,
                cols,
                rows,
                master,
                writer,
                child_shared,
                child_pid,
                cmd_rx,
                stream_tx,
            );
        })
        .map_err(|e| format!("failed to spawn libghostty-vt actor thread: {e}"))?;

    Ok(VtHandle { tx: cmd_tx })
}

#[allow(clippy::too_many_arguments)]
fn run_vt_actor(
    opts: SpawnTermOpts,
    initial_cols: u16,
    initial_rows: u16,
    master: Box<dyn MasterPty + Send>,
    mut writer: Box<dyn Write + Send>,
    child: Arc<Mutex<Box<dyn portable_pty::Child + Send + Sync>>>,
    child_pid: Option<u32>,
    rx: mpsc::Receiver<VtCommand>,
    stream_tx: StreamSender,
) {
    let gen_id = opts.generation;
    let mut terminal = match Terminal::new(TerminalOptions {
        cols: initial_cols,
        rows: initial_rows,
        max_scrollback: opts.scrollback_bytes,
    }) {
        Ok(mut t) => {
            // Enable VT100 auto-wraparound (DECAWM, mode 7) and soft-wrap reverse wraparound
            // (mode 45) so long input lines soft-wrap, reflow on pane resize, and Backspace
            // (`\x08`) deletes cleanly across soft-wrapped continuation rows in every shell/TTY.
            let _ = t.set_mode_default(VtMode::WRAPAROUND, true);
            let _ = t.set_mode(VtMode::WRAPAROUND, true);
            let _ = t.set_mode_default(VtMode::REVERSE_WRAP, true);
            let _ = t.set_mode(VtMode::REVERSE_WRAP, true);
            let _ = t.set_mode_default(VtMode::ALT_SCROLL, true);
            let _ = t.set_mode(VtMode::ALT_SCROLL, true);
            // Populate ghostty-vt's cached `SizeReportSize` immediately so CSI 14/16/18 t queries
            // return exact pane dimensions even before the first subsequent resize.
            let _ = t.resize(initial_cols, initial_rows, 8, 16);
            t
        }
        Err(e) => {
            let _ = stream_tx.send(ViewMessage::Custom(Box::new(TermActorMsg::Error {
                generation: gen_id,
                message: format!("libghostty-vt Terminal::new failed: {e}"),
            })));
            return;
        }
    };
    let mut render_state = match RenderState::new() {
        Ok(rs) => rs,
        Err(e) => {
            let _ = stream_tx.send(ViewMessage::Custom(Box::new(TermActorMsg::Error {
                generation: gen_id,
                message: format!("libghostty-vt RenderState::new failed: {e}"),
            })));
            return;
        }
    };
    let mut row_iter = match RowIterator::new() {
        Ok(r) => r,
        Err(_) => return,
    };
    let mut cell_iter = match CellIterator::new() {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut encoder = match Encoder::new() {
        Ok(e) => e,
        Err(_) => return,
    };
    let mut mouse_encoder = VtMouseEncoder::new().ok();

    let mut cur_cols = initial_cols;
    let mut cur_rows = initial_rows;
    let mut render_held_since: Option<Instant> = None;
    let mut dirty = true;

    // Emit initial clean frame immediately so viewport renders before first shell prompt arrives.
    if let Some(frame) = build_render_data(&terminal, &mut render_state, &mut row_iter, &mut cell_iter) {
        let _ = stream_tx.send(ViewMessage::Custom(Box::new(TermActorMsg::Frame {
            generation: gen_id,
            render: Arc::new(frame),
        })));
        dirty = false;
    }

    loop {
        let wait_timeout = if render_held_since.is_some() {
            Duration::from_millis(50)
        } else {
            Duration::from_secs(60)
        };

        let first = match rx.recv_timeout(wait_timeout) {
            Ok(cmd) => Some(cmd),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };

        let mut should_exit = false;
        let mut batch: Vec<VtCommand> = Vec::with_capacity(8);
        if let Some(c) = first {
            batch.push(c);
        }
        while let Ok(more) = rx.try_recv() {
            let is_kill = matches!(more, VtCommand::Kill);
            batch.push(more);
            if is_kill || batch.len() >= 128 {
                break;
            }
        }

        for cmd in batch {
            match cmd {
                VtCommand::PtyOutput(bytes) => {
                    terminal.vt_write(&bytes);
                    for ev in terminal.events() {
                        match ev {
                            VtEvent::PtyWrite(reply) => {
                                let _ = writer.write_all(&reply);
                                let _ = writer.flush();
                            }
                            VtEvent::TitleChanged(title) => {
                                let _ = stream_tx.send(ViewMessage::Custom(Box::new(
                                    TermActorMsg::TitleChanged {
                                        generation: gen_id,
                                        title,
                                    },
                                )));
                            }
                            VtEvent::PwdChanged(pwd) => {
                                if let Some(path) = parse_osc7_pwd(&pwd) {
                                    let _ = stream_tx.send(ViewMessage::Custom(Box::new(
                                        TermActorMsg::PwdChanged {
                                            generation: gen_id,
                                            cwd: path,
                                        },
                                    )));
                                }
                            }
                            VtEvent::ClipboardWrite(cw) => {
                                if opts.allow_clipboard_write
                                    && let Some(c) = cw.contents.first()
                                {
                                    let text = String::from_utf8_lossy(&c.data).to_string();
                                    let _ = stream_tx.send(ViewMessage::Custom(Box::new(
                                        TermActorMsg::ClipboardWrite {
                                            generation: gen_id,
                                            text,
                                        },
                                    )));
                                }
                            }
                            VtEvent::Bell => {
                                let _ = stream_tx.send(ViewMessage::Custom(Box::new(
                                    TermActorMsg::Bell { generation: gen_id },
                                )));
                            }
                            VtEvent::RenderHold(held) => {
                                render_held_since = held.then(Instant::now);
                            }
                            _ => {}
                        }
                    }
                    dirty = true;
                }
                VtCommand::KeyInput(stroke) => {
                    let encoded = encode_keystroke(&terminal, &mut encoder, stroke);
                    if !encoded.is_empty() {
                        // Snap back to live bottom when typing into scrollback
                        terminal.scroll_viewport(ScrollViewport::Bottom);
                        let _ = writer.write_all(&encoded);
                        let _ = writer.flush();
                        dirty = true;
                    }
                }
                VtCommand::RawBytes(bytes) => {
                    if !bytes.is_empty() {
                        terminal.scroll_viewport(ScrollViewport::Bottom);
                        let _ = writer.write_all(&bytes);
                        let _ = writer.flush();
                    }
                }
                VtCommand::Resize { cols, rows } => {
                    let cols = cols.max(8);
                    let rows = rows.max(3);
                    if cols != cur_cols || rows != cur_rows {
                        cur_cols = cols;
                        cur_rows = rows;
                        let _ = master.resize(PtySize {
                            rows,
                            cols,
                            pixel_width: cols.saturating_mul(8),
                            pixel_height: rows.saturating_mul(16),
                        });
                        let _ = terminal.resize(cols, rows, 8, 16);
                        // Flush any Mode 2048 in-band size report queued by `terminal.resize`.
                        for ev in terminal.events() {
                            if let VtEvent::PtyWrite(reply) = ev {
                                let _ = writer.write_all(&reply);
                                let _ = writer.flush();
                            }
                        }
                        render_held_since = None;
                        dirty = true;
                    }
                }
                VtCommand::Scroll(scroll) => {
                    terminal.scroll_viewport(scroll);
                    dirty = true;
                }
                VtCommand::MouseScroll {
                    direction,
                    ticks,
                    mods,
                    col,
                    row,
                    allow_pty_forward,
                } => {
                    match resolve_terminal_mouse_scroll(
                        &terminal,
                        &mut encoder,
                        mouse_encoder.as_mut(),
                        direction,
                        ticks,
                        mods,
                        col,
                        row,
                        cur_cols,
                        cur_rows,
                        allow_pty_forward,
                    ) {
                        TerminalScrollAction::WritePty(bytes) if !bytes.is_empty() => {
                            let _ = writer.write_all(&bytes);
                            let _ = writer.flush();
                        }
                        TerminalScrollAction::ScrollViewport(delta) => {
                            terminal.scroll_viewport(ScrollViewport::Delta(delta));
                            dirty = true;
                        }
                        TerminalScrollAction::WritePty(_) | TerminalScrollAction::None => {}
                    }
                }
                VtCommand::CopyViewport => {
                    if let Some(frame) =
                        build_render_data(&terminal, &mut render_state, &mut row_iter, &mut cell_iter)
                    {
                        let text = extract_plain_text(&frame);
                        let _ = stream_tx.send(ViewMessage::Custom(Box::new(
                            TermActorMsg::ClipboardWrite {
                                generation: gen_id,
                                text,
                            },
                        )));
                    }
                }
                VtCommand::ProcessExited(code) => {
                    if dirty
                        && let Some(frame) = build_render_data(
                            &terminal,
                            &mut render_state,
                            &mut row_iter,
                            &mut cell_iter,
                        )
                    {
                        let _ = stream_tx.send(ViewMessage::Custom(Box::new(
                            TermActorMsg::Frame {
                                generation: gen_id,
                                render: Arc::new(frame),
                            },
                        )));
                        dirty = false;
                    }
                    let _ = stream_tx.send(ViewMessage::Custom(Box::new(TermActorMsg::Exited {
                        generation: gen_id,
                        code,
                    })));
                }
                VtCommand::Kill => {
                    terminate_pty_child(&child, child_pid);
                    should_exit = true;
                    break;
                }
            }
        }

        if should_exit {
            break;
        }

        // Release DEC 2026 synchronized-output hold if program stalls > 200ms
        if let Some(since) = render_held_since
            && since.elapsed() >= Duration::from_millis(200)
        {
            render_held_since = None;
        }

        if dirty && render_held_since.is_none() {
            if let Some(frame) =
                build_render_data(&terminal, &mut render_state, &mut row_iter, &mut cell_iter)
                && !stream_tx.send(ViewMessage::Custom(Box::new(TermActorMsg::Frame {
                    generation: gen_id,
                    render: Arc::new(frame),
                })))
            {
                // Receiver dropped -> clean up child and exit
                terminate_pty_child(&child, child_pid);
                break;
            }
            dirty = false;
        }
    }

    terminate_pty_child(&child, child_pid);
}

fn terminate_pty_child(
    child: &Arc<Mutex<Box<dyn portable_pty::Child + Send + Sync>>>,
    pid: Option<u32>,
) {
    #[cfg(unix)]
    if let Some(p) = pid
        && p > 1
    {
        unsafe {
            let pgid = -(p as libc::pid_t);
            let _ = libc::kill(pgid, libc::SIGHUP);
            let _ = libc::kill(p as libc::pid_t, libc::SIGHUP);
        }
    }
    if let Ok(mut ch) = child.lock() {
        let _ = ch.kill();
    }
}

fn build_render_data(
    terminal: &Terminal,
    render_state: &mut RenderState,
    row_iter: &mut RowIterator,
    cell_iter: &mut CellIterator,
) -> Option<TerminalRenderData> {
    let snapshot = render_state.update(terminal).ok()?;
    let cols = snapshot.cols().unwrap_or(80);
    let rows = snapshot.rows().unwrap_or(24);
    let cursor_info = snapshot.cursor().ok();
    let colors = snapshot.colors().ok();
    let is_alt_screen = matches!(terminal.active_screen(), Ok(Screen::Alternate));
    let scrollback_offset = terminal
        .scrollbar()
        .map(|sb| sb.total.saturating_sub(sb.offset.saturating_add(sb.len)) as usize)
        .unwrap_or(0);

    let mut lines: Vec<Vec<TerminalSpan>> = Vec::with_capacity(rows as usize);
    let mut cell_buf = String::with_capacity(16);

    if let Ok(mut r_it) = row_iter.update(&snapshot) {
        while let Some(row) = r_it.next() {
            let mut row_spans: Vec<TerminalSpan> = Vec::new();
            if let Ok(mut c_it) = cell_iter.update(row) {
                while let Some(cell) = c_it.next() {
                    if let Ok(raw) = cell.raw_cell()
                        && matches!(raw.wide(), Ok(CellWide::SpacerTail))
                    {
                        continue;
                    }

                    let style = cell.style().unwrap_or_default();
                    let fg = cell.fg_color().ok().flatten().map(|c| ColorSpec::Rgb(c.r, c.g, c.b));
                    let bg = cell.bg_color().ok().flatten().map(|c| ColorSpec::Rgb(c.r, c.g, c.b));

                    cell_buf.clear();
                    if !style.invisible {
                        let _ = cell.graphemes_utf8(&mut cell_buf);
                    }
                    let text_piece: &str = if cell_buf.is_empty() { " " } else { &cell_buf };

                    let bold = style.bold;
                    let italic = style.italic;
                    let dim = style.faint;
                    let underline = style.underline != Underline::None;
                    let strikethrough = style.strikethrough;
                    let inverse = style.inverse;

                    if let Some(last) = row_spans.last_mut()
                        && last.fg == fg
                        && last.bg == bg
                        && last.bold == bold
                        && last.italic == italic
                        && last.dim == dim
                        && last.underline == underline
                        && last.strikethrough == strikethrough
                        && last.inverse == inverse
                    {
                        last.text.push_str(text_piece);
                    } else {
                        row_spans.push(TerminalSpan {
                            text: text_piece.to_string(),
                            fg,
                            bg,
                            bold,
                            italic,
                            dim,
                            underline,
                            strikethrough,
                            inverse,
                        });
                    }
                }
            }
            lines.push(row_spans);
        }
    }

    let (cursor, cursor_shape) = if let Some(ci) = cursor_info {
        let pos = if ci.visible {
            ci.viewport.map(|vp| (vp.y, vp.x))
        } else {
            None
        };
        let shape = match ci.visual_style {
            CursorVisualStyle::Bar => CursorShape::Bar,
            CursorVisualStyle::Underline => CursorShape::Underline,
            CursorVisualStyle::Block | CursorVisualStyle::BlockHollow => CursorShape::Block,
            _ => CursorShape::Block,
        };
        (pos, shape)
    } else {
        (None, CursorShape::Block)
    };

    let _ = snapshot.clean();
    let _ = colors;

    Some(TerminalRenderData {
        cols,
        rows,
        lines,
        cursor,
        cursor_shape,
        scrollback_offset,
        is_alt_screen,
        focused: true,
        default_fg: None,
        default_bg: None,
        bg: None,
        border: None,
        title: None,
    })
}

pub fn extract_plain_text(render: &TerminalRenderData) -> String {
    let mut out_lines: Vec<String> = render
        .lines
        .iter()
        .map(|spans| {
            let mut s = String::new();
            for sp in spans {
                s.push_str(&sp.text);
            }
            s.trim_end().to_string()
        })
        .collect();
    while out_lines.last().is_some_and(String::is_empty) {
        out_lines.pop();
    }
    out_lines.join("\n")
}

/// Encode a `glyphst_sdk::KeyStroke` into VT bytes using Ghostty's `key::Encoder` synced with `terminal`.
pub fn encode_keystroke(terminal: &Terminal, encoder: &mut Encoder, stroke: KeyStroke) -> Vec<u8> {
    encoder.set_options_from_terminal(terminal);

    let Ok(mut ev) = VtKeyEvent::new() else {
        return Vec::new();
    };
    ev.set_action(VtKeyAction::Press);

    let mut mods = VtMods::empty();
    if stroke.mods.ctrl {
        mods |= VtMods::CTRL;
    }
    if stroke.mods.alt {
        mods |= VtMods::ALT;
    }
    if stroke.mods.shift {
        mods |= VtMods::SHIFT;
    }
    if stroke.mods.super_key {
        mods |= VtMods::SUPER;
    }

    match stroke.code {
        KeyCode::Char(c) => {
            if !stroke.mods.ctrl && !stroke.mods.alt && !stroke.mods.super_key {
                if c.is_ascii_uppercase() {
                    mods |= VtMods::SHIFT;
                }
                if let Some((vt_key, unshifted)) = char_to_vt_key(c) {
                    ev.set_key(vt_key);
                    ev.set_unshifted_codepoint(unshifted);
                }
                ev.set_mods(mods);
                let mut s = [0u8; 4];
                ev.set_utf8(Some(c.encode_utf8(&mut s)));
            } else {
                if let Some((vt_key, unshifted)) = char_to_vt_key(c) {
                    ev.set_key(vt_key);
                    ev.set_unshifted_codepoint(unshifted);
                } else {
                    ev.set_unshifted_codepoint(c);
                }
                ev.set_mods(mods);
                let mut s = [0u8; 4];
                if !c.is_control() {
                    ev.set_utf8(Some(c.encode_utf8(&mut s)));
                }
            }
        }
        KeyCode::Enter => {
            ev.set_key(VtKey::Enter);
            ev.set_mods(mods);
        }
        KeyCode::Esc => {
            ev.set_key(VtKey::Escape);
            ev.set_mods(mods);
        }
        KeyCode::Backspace => {
            ev.set_key(VtKey::Backspace);
            ev.set_mods(mods);
        }
        KeyCode::Delete => {
            ev.set_key(VtKey::Delete);
            ev.set_mods(mods);
        }
        KeyCode::Tab => {
            ev.set_key(VtKey::Tab);
            ev.set_mods(mods);
        }
        KeyCode::BackTab => {
            ev.set_key(VtKey::Tab);
            ev.set_mods(mods | VtMods::SHIFT);
        }
        KeyCode::Up => {
            ev.set_key(VtKey::ArrowUp);
            ev.set_mods(mods);
        }
        KeyCode::Down => {
            ev.set_key(VtKey::ArrowDown);
            ev.set_mods(mods);
        }
        KeyCode::Left => {
            ev.set_key(VtKey::ArrowLeft);
            ev.set_mods(mods);
        }
        KeyCode::Right => {
            ev.set_key(VtKey::ArrowRight);
            ev.set_mods(mods);
        }
        KeyCode::Home => {
            ev.set_key(VtKey::Home);
            ev.set_mods(mods);
        }
        KeyCode::End => {
            ev.set_key(VtKey::End);
            ev.set_mods(mods);
        }
        KeyCode::PageUp => {
            ev.set_key(VtKey::PageUp);
            ev.set_mods(mods);
        }
        KeyCode::PageDown => {
            ev.set_key(VtKey::PageDown);
            ev.set_mods(mods);
        }
        KeyCode::Insert => {
            ev.set_key(VtKey::Insert);
            ev.set_mods(mods);
        }
        KeyCode::F(n) => {
            let fk = match n {
                1 => VtKey::F1,
                2 => VtKey::F2,
                3 => VtKey::F3,
                4 => VtKey::F4,
                5 => VtKey::F5,
                6 => VtKey::F6,
                7 => VtKey::F7,
                8 => VtKey::F8,
                9 => VtKey::F9,
                10 => VtKey::F10,
                11 => VtKey::F11,
                12 => VtKey::F12,
                _ => VtKey::Unidentified,
            };
            ev.set_key(fk);
            ev.set_mods(mods);
        }
    }

    let mut out = Vec::with_capacity(16);
    if encoder.encode_to_vec(&ev, &mut out).is_ok() && !out.is_empty() {
        return out;
    }

    // Fallback for non-ASCII UTF-8 input if physical key was unidentified
    if let KeyCode::Char(c) = stroke.code
        && !stroke.mods.ctrl
        && !stroke.mods.super_key
    {
        if stroke.mods.alt {
            out.push(0x1b);
        }
        let mut s = [0u8; 4];
        out.extend_from_slice(c.encode_utf8(&mut s).as_bytes());
    }
    out
}

fn char_to_vt_key(c: char) -> Option<(VtKey, char)> {
    let lower = c.to_ascii_lowercase();
    let mapped = match lower {
        'a' => (VtKey::A, 'a'),
        'b' => (VtKey::B, 'b'),
        'c' => (VtKey::C, 'c'),
        'd' => (VtKey::D, 'd'),
        'e' => (VtKey::E, 'e'),
        'f' => (VtKey::F, 'f'),
        'g' => (VtKey::G, 'g'),
        'h' => (VtKey::H, 'h'),
        'i' => (VtKey::I, 'i'),
        'j' => (VtKey::J, 'j'),
        'k' => (VtKey::K, 'k'),
        'l' => (VtKey::L, 'l'),
        'm' => (VtKey::M, 'm'),
        'n' => (VtKey::N, 'n'),
        'o' => (VtKey::O, 'o'),
        'p' => (VtKey::P, 'p'),
        'q' => (VtKey::Q, 'q'),
        'r' => (VtKey::R, 'r'),
        's' => (VtKey::S, 's'),
        't' => (VtKey::T, 't'),
        'u' => (VtKey::U, 'u'),
        'v' => (VtKey::V, 'v'),
        'w' => (VtKey::W, 'w'),
        'x' => (VtKey::X, 'x'),
        'y' => (VtKey::Y, 'y'),
        'z' => (VtKey::Z, 'z'),
        '0' | ')' => (VtKey::Digit0, '0'),
        '1' | '!' => (VtKey::Digit1, '1'),
        '2' | '@' => (VtKey::Digit2, '2'),
        '3' | '#' => (VtKey::Digit3, '3'),
        '4' | '$' => (VtKey::Digit4, '4'),
        '5' | '%' => (VtKey::Digit5, '5'),
        '6' | '^' => (VtKey::Digit6, '6'),
        '7' | '&' => (VtKey::Digit7, '7'),
        '8' | '*' => (VtKey::Digit8, '8'),
        '9' | '(' => (VtKey::Digit9, '9'),
        ' ' => (VtKey::Space, ' '),
        '-' | '_' => (VtKey::Minus, '-'),
        '=' | '+' => (VtKey::Equal, '='),
        '[' | '{' => (VtKey::BracketLeft, '['),
        ']' | '}' => (VtKey::BracketRight, ']'),
        '\\' | '|' => (VtKey::Backslash, '\\'),
        ';' | ':' => (VtKey::Semicolon, ';'),
        '\'' | '"' => (VtKey::Quote, '\''),
        '`' | '~' => (VtKey::Backquote, '`'),
        ',' | '<' => (VtKey::Comma, ','),
        '.' | '>' => (VtKey::Period, '.'),
        '/' | '?' => (VtKey::Slash, '/'),
        _ => return None,
    };
    Some(mapped)
}

/// Parse an OSC 7 `file://host/path` or plain path string emitted by shells into a local `PathBuf`.
pub fn parse_osc7_pwd(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_str = if let Some(rest) = trimmed.strip_prefix("file://") {
        // Strip authority/hostname before the first '/'
        let slash = rest.find('/')?;
        percent_decode(&rest[slash..])
    } else {
        trimmed.to_string()
    };
    let pb = PathBuf::from(path_str);
    pb.is_absolute().then_some(pb)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Outcome of resolving a mouse scroll gesture against a `libghostty-vt` terminal state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalScrollAction {
    /// Forward encoded escape bytes (SGR/X10/UTF-8 mouse wheel or alt-screen arrow keys) to PTY stdin.
    WritePty(Vec<u8>),
    /// Scroll the primary Ghostty VT viewport by `delta` lines (negative = up, positive = down).
    ScrollViewport(isize),
    /// No-op (e.g., horizontal wheel on primary screen without mouse tracking).
    None,
}

/// Encode a single mouse wheel tick using Ghostty's `mouse::Encoder` synced with `terminal`.
#[allow(clippy::too_many_arguments)]
pub fn encode_mouse_scroll(
    terminal: &Terminal,
    mouse_encoder: &mut VtMouseEncoder,
    direction: ScrollDirection,
    mods: KeyModifiers,
    col: u16,
    row: u16,
    cols: u16,
    rows: u16,
) -> Vec<u8> {
    const CELL_W: u32 = 8;
    const CELL_H: u32 = 16;

    mouse_encoder.set_options_from_terminal(terminal);
    mouse_encoder.set_size(VtMouseEncoderSize {
        screen_width: u32::from(cols.max(1)).saturating_mul(CELL_W),
        screen_height: u32::from(rows.max(1)).saturating_mul(CELL_H),
        cell_width: CELL_W,
        cell_height: CELL_H,
        padding_top: 0,
        padding_bottom: 0,
        padding_right: 0,
        padding_left: 0,
    });
    mouse_encoder.set_any_button_pressed(false);
    mouse_encoder.set_track_last_cell(false);

    let Ok(mut ev) = VtMouseEvent::new() else {
        return Vec::new();
    };
    let button = match direction {
        ScrollDirection::Up => VtMouseButton::Four,
        ScrollDirection::Down => VtMouseButton::Five,
        ScrollDirection::Left => VtMouseButton::Six,
        ScrollDirection::Right => VtMouseButton::Seven,
    };
    let mut vt_mods = VtMods::empty();
    if mods.ctrl {
        vt_mods |= VtMods::CTRL;
    }
    if mods.alt {
        vt_mods |= VtMods::ALT;
    }
    if mods.shift {
        vt_mods |= VtMods::SHIFT;
    }
    if mods.super_key {
        vt_mods |= VtMods::SUPER;
    }

    let clamped_col = col.min(cols.saturating_sub(1));
    let clamped_row = row.min(rows.saturating_sub(1));
    ev.set_action(VtMouseAction::Press);
    ev.set_button(Some(button));
    ev.set_mods(vt_mods);
    ev.set_position(VtMousePosition {
        x: (f32::from(clamped_col) * CELL_W as f32) + (CELL_W as f32 * 0.5),
        y: (f32::from(clamped_row) * CELL_H as f32) + (CELL_H as f32 * 0.5),
    });

    let mut out = Vec::with_capacity(24);
    let _ = mouse_encoder.encode_to_vec(&ev, &mut out);
    out
}

/// Resolve a mouse wheel gesture using 3-tier Ghostty-native terminal semantics:
/// 1. Inner TUI mouse tracking (`nvim`, `htop`, `tmux`, `lazygit`) -> SGR/X10/UTF-8 mouse wheel bytes
///    (unless `Shift` is held or user is already scrolled into history).
/// 2. Alternate screen without mouse tracking (`less`, `man`, `git log`) with DEC Mode 1007 (`ALT_SCROLL`)
///    -> DECCKM-aware Up/Down arrow sequences.
/// 3. Primary screen / scrollback / Normal mode / `Shift+Scroll` override -> Ghostty `ScrollViewport::Delta`.
#[allow(clippy::too_many_arguments)]
pub fn resolve_terminal_mouse_scroll(
    terminal: &Terminal,
    key_encoder: &mut Encoder,
    mouse_encoder: Option<&mut VtMouseEncoder>,
    direction: ScrollDirection,
    ticks: u16,
    mods: KeyModifiers,
    col: u16,
    row: u16,
    cols: u16,
    rows: u16,
    allow_pty_forward: bool,
) -> TerminalScrollAction {
    let ticks = ticks.max(1);
    let in_scrollback = terminal
        .scrollbar()
        .map(|sb| sb.total > sb.offset.saturating_add(sb.len))
        .unwrap_or(false);
    let is_alt_screen = matches!(terminal.active_screen(), Ok(Screen::Alternate));
    let mouse_tracking = terminal.is_mouse_tracking().unwrap_or(false);

    // Tier 1: Forward wheel to mouse-tracking inner TUI app (Shift bypasses to scrollback on primary screen)
    if allow_pty_forward
        && mouse_tracking
        && !mods.shift
        && !in_scrollback
        && let Some(me) = mouse_encoder
    {
        let single = encode_mouse_scroll(terminal, me, direction, mods, col, row, cols, rows);
        if !single.is_empty() {
            let repeat = usize::from(ticks.min(5));
            let mut out = Vec::with_capacity(single.len() * repeat);
            for _ in 0..repeat {
                out.extend_from_slice(&single);
            }
            return TerminalScrollAction::WritePty(out);
        }
    }

    // Tier 2: Alternate screen without mouse tracking (`less`, `man`, `git log`) -> arrow keys (DEC 1007)
    if allow_pty_forward
        && is_alt_screen
        && terminal.mode(VtMode::ALT_SCROLL).unwrap_or(true)
        && matches!(direction, ScrollDirection::Up | ScrollDirection::Down)
    {
        let arrow = match direction {
            ScrollDirection::Up => KeyStroke::new(KeyCode::Up, KeyModifiers::NONE),
            ScrollDirection::Down => KeyStroke::new(KeyCode::Down, KeyModifiers::NONE),
            _ => unreachable!(),
        };
        let single = encode_keystroke(terminal, key_encoder, arrow);
        if !single.is_empty() {
            let lines = usize::from(ticks.saturating_mul(3).min(15));
            let mut out = Vec::with_capacity(single.len() * lines);
            for _ in 0..lines {
                out.extend_from_slice(&single);
            }
            return TerminalScrollAction::WritePty(out);
        }
    }

    // Tier 3: Direct Ghostty VT scrollback viewport
    let lines = (ticks.saturating_mul(3) as isize).max(1);
    match direction {
        ScrollDirection::Up => TerminalScrollAction::ScrollViewport(-lines),
        ScrollDirection::Down => TerminalScrollAction::ScrollViewport(lines),
        ScrollDirection::Left | ScrollDirection::Right => TerminalScrollAction::None,
    }
}

/// Resolve a friendly path fallback when `cwd` doesn't exist.
pub fn sanitize_cwd(cwd: &Path) -> PathBuf {
    if cwd.is_dir() {
        cwd.to_path_buf()
    } else if let Some(p) = cwd.parent()
        && p.is_dir()
    {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
    }
}
