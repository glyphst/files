use anyhow::Result;
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement, EnterAlternateScreen,
    LeaveAlternateScreen,
};
use glyphst_sdk::{CursorShape, TerminalCaps};
use ratatui::backend::CrosstermBackend;
use ratatui::{Frame, Terminal};
use ratatui_image::picker::Picker;
use std::backtrace::Backtrace;
use std::io::{self, Stdout, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, RwLock};
use std::thread::ThreadId;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

static PANIC_HOOK_ONCE: Once = Once::new();
static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);
static MAIN_UI_THREAD: RwLock<Option<ThreadId>> = RwLock::new(None);
static BG_PANIC_TX: RwLock<Option<mpsc::UnboundedSender<BackgroundPanicReport>>> = RwLock::new(None);

#[cfg(unix)]
mod unix_signal {
    use super::TERMINAL_ACTIVE;
    use std::cell::UnsafeCell;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct SyncTermios(UnsafeCell<libc::termios>);
    // Safety: written once on the main thread before enabling raw mode (`SAVED_TERMIOS_VALID`
    // acts as release/acquire fence) and only read in the fatal signal handler after that fence.
    unsafe impl Sync for SyncTermios {}

    static SAVED_TERMIOS_VALID: AtomicBool = AtomicBool::new(false);
    static SAVED_TERMIOS: SyncTermios = SyncTermios(UnsafeCell::new(unsafe { std::mem::zeroed() }));

    pub fn save_current_termios() {
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut t) };
        if rc == 0 {
            unsafe {
                *SAVED_TERMIOS.0.get() = t;
            }
            SAVED_TERMIOS_VALID.store(true, Ordering::Release);
        }
    }

    extern "C" fn fatal_signal_handler(sig: libc::c_int) {
        if TERMINAL_ACTIVE.swap(false, Ordering::AcqRel) {
            // Async-signal-safe terminal restore: end DEC 2026 sync, reset cursor shape,
            // pop Kitty keyboard flags, disable mouse/bracketed paste, leave alt screen, show cursor.
            const RESTORE_SEQ: &[u8] = b"\x1b[?2026l\x1b[0 q\x1b[<u\x1b[?1006l\x1b[?1015l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?2004l\x1b[?1049l\x1b[?25h";
            unsafe {
                let _ = libc::write(
                    libc::STDOUT_FILENO,
                    RESTORE_SEQ.as_ptr().cast(),
                    RESTORE_SEQ.len(),
                );
                if SAVED_TERMIOS_VALID.load(Ordering::Acquire) {
                    let _ = libc::tcsetattr(
                        libc::STDIN_FILENO,
                        libc::TCSANOW,
                        SAVED_TERMIOS.0.get(),
                    );
                }
            }
        }
        let msg: &[u8] = match sig {
            libc::SIGSEGV => {
                b"\nglyphst-files crashed with fatal signal SIGSEGV (segmentation fault)\n"
            }
            libc::SIGABRT => b"\nglyphst-files crashed with fatal signal SIGABRT (aborted)\n",
            libc::SIGBUS => b"\nglyphst-files crashed with fatal signal SIGBUS (bus error)\n",
            libc::SIGILL => {
                b"\nglyphst-files crashed with fatal signal SIGILL (illegal instruction)\n"
            }
            libc::SIGFPE => {
                b"\nglyphst-files crashed with fatal signal SIGFPE (arithmetic exception)\n"
            }
            _ => b"\nglyphst-files crashed with fatal signal\n",
        };
        unsafe {
            let _ = libc::write(libc::STDERR_FILENO, msg.as_ptr().cast(), msg.len());
            libc::raise(sig);
        }
    }

    pub fn install_fatal_signal_handlers() {
        let signals = [
            libc::SIGSEGV,
            libc::SIGABRT,
            libc::SIGBUS,
            libc::SIGILL,
            libc::SIGFPE,
        ];
        for sig in signals {
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = fatal_signal_handler as *const () as usize;
                sa.sa_flags = libc::SA_RESETHAND;
                libc::sigemptyset(&mut sa.sa_mask);
                let _ = libc::sigaction(sig, &sa, std::ptr::null_mut());
            }
        }
    }
}

/// Structured report forwarded to the live TUI loop when a background thread panics so
/// the error is surfaced cleanly without corrupting the active alternate screen.
#[derive(Debug, Clone)]
pub struct BackgroundPanicReport {
    pub thread: String,
    pub location: String,
    pub message: String,
    pub log_path: Option<PathBuf>,
}

/// RAII guard registering a `run_tui` receiver for background-thread panics.
pub(crate) struct BackgroundPanicGuard;

impl BackgroundPanicGuard {
    pub fn register(tx: mpsc::UnboundedSender<BackgroundPanicReport>) -> Self {
        if let Ok(mut guard) = BG_PANIC_TX.write() {
            *guard = Some(tx);
        }
        Self
    }
}

impl Drop for BackgroundPanicGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = BG_PANIC_TX.write() {
            *guard = None;
        }
    }
}

/// Default crash log path (`$XDG_STATE_HOME/glyphst-files/crash.log`, falling back to
/// `$HOME/.local/state/glyphst-files/crash.log` or system temp dir).
pub fn default_crash_log_path() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("glyphst-files").join("crash.log");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("glyphst-files")
            .join("crash.log");
    }
    std::env::temp_dir().join("glyphst-files-crash.log")
}

/// Format and append a timestamped panic record to `log_path`.
pub fn append_crash_log(
    log_path: &Path,
    location: &str,
    payload: &str,
    backtrace: &str,
) -> io::Result<()> {
    append_crash_log_with_thread(log_path, "<unknown>", location, payload, backtrace)
}

/// Format and append a timestamped panic record (with thread name) to `log_path`.
pub fn append_crash_log_with_thread(
    log_path: &Path,
    thread: &str,
    location: &str,
    payload: &str,
    backtrace: &str,
) -> io::Result<()> {
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    writeln!(f, "================================================================")?;
    writeln!(f, "glyphst-files panic @ unix={secs}")?;
    writeln!(f, "thread:   {thread}")?;
    writeln!(f, "location: {location}")?;
    writeln!(f, "message:  {payload}")?;
    writeln!(f, "backtrace:\n{backtrace}")?;
    f.flush()?;
    Ok(())
}

/// Format and append a timestamped fatal error record (non-panic `Err`) to `log_path`.
pub fn append_error_log(log_path: &Path, context: &str, err: &anyhow::Error) -> io::Result<()> {
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    writeln!(f, "================================================================")?;
    writeln!(f, "glyphst-files fatal error @ unix={secs}")?;
    writeln!(f, "context: {context}")?;
    writeln!(f, "error:   {err:?}")?;
    f.flush()?;
    Ok(())
}

/// Best-effort single-shot restoration of raw mode, alternate screen, DEC 2026 sync, mouse capture,
/// and Kitty keyboard flags.
///
/// Using an atomic guard guarantees `LeaveAlternateScreen` (`\x1b[?1049l`, which executes `DECRC`
/// cursor restore on many terminals) is NEVER emitted a second time during `TuiTerminal::drop()`
/// unwinding after the panic hook has already printed its report to `stderr` — preventing shells
/// like Fish from clearing over the crash message when drawing the prompt.
pub fn restore_terminal_once() -> bool {
    if !TERMINAL_ACTIVE.swap(false, Ordering::AcqRel) {
        return false;
    }
    let mut stdout = io::stdout();
    let _ = stdout.write_all(b"\x1b[?2026l");
    let _ = execute!(
        stdout,
        SetCursorStyle::DefaultUserShape,
        PopKeyboardEnhancementFlags,
        DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    let _ = stdout.flush();
    let _ = disable_raw_mode();
    true
}

/// Format a concise panic summary + top stack frames for immediate terminal visibility.
fn format_concise_backtrace(bt: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = bt.lines().collect();
    if lines.len() <= max_lines {
        return bt.to_string();
    }
    let mut out = lines[..max_lines].join("\n");
    out.push_str(&format!(
        "\n  ... ({} more lines in crash.log)",
        lines.len() - max_lines
    ));
    out
}

/// Install a process-wide panic hook (and Unix fatal signal handlers) once that:
/// - Cleanly exits TUI alternate screen at most ONCE so panic output is never erased on unwind
/// - Persists full backtrace diagnostics to `$XDG_STATE_HOME/glyphst-files/crash.log`
/// - Prints the panic summary + stack excerpt directly to `stderr` on fatal panics
/// - Routes background-thread panics to the live TUI loop when active instead of tearing down raw mode
pub fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        #[cfg(unix)]
        unix_signal::install_fatal_signal_handlers();

        std::panic::set_hook(Box::new(|info| {
            let cur_thread = std::thread::current();
            let thread_name = cur_thread.name().unwrap_or("<unnamed>").to_string();
            let cur_id = cur_thread.id();

            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "<unknown>".into());
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "<non-string panic payload>".into()
            };
            let bt = Backtrace::force_capture().to_string();
            let log_path = default_crash_log_path();
            let log_written =
                append_crash_log_with_thread(&log_path, &thread_name, &location, &payload, &bt)
                    .is_ok();

            let is_bg_while_tui_active = TERMINAL_ACTIVE.load(Ordering::Acquire)
                && MAIN_UI_THREAD
                    .read()
                    .ok()
                    .and_then(|g| *g)
                    .is_some_and(|main_id| main_id != cur_id);

            if is_bg_while_tui_active
                && let Ok(guard) = BG_PANIC_TX.read()
                && let Some(ref tx) = *guard
                && tx
                    .send(BackgroundPanicReport {
                        thread: thread_name.clone(),
                        location: location.clone(),
                        message: payload.clone(),
                        log_path: log_written.then_some(log_path.clone()),
                    })
                    .is_ok()
            {
                return;
            }

            restore_terminal_once();

            let mut stderr = io::stderr();
            let _ = writeln!(
                stderr,
                "\nglyphst-files crashed (panic on thread '{thread_name}' at {location}):"
            );
            let _ = writeln!(stderr, "  {payload}");
            if std::env::var_os("RUST_BACKTRACE").is_some() || !log_written {
                let _ = writeln!(stderr, "\nBacktrace:\n{bt}");
            } else {
                let excerpt = format_concise_backtrace(&bt, 24);
                let _ = writeln!(stderr, "\nBacktrace (excerpt):\n{excerpt}");
            }
            if log_written {
                let _ = writeln!(stderr, "\nFull backtrace written to: {}", log_path.display());
            }
            let _ = stderr.flush();
        }));
    });
}

/// Detect modern terminal emulator capabilities (Kitty, Ghostty, WezTerm, Rio, Foot, Alacritty, etc.).
pub fn detect_terminal_caps(kitty_keyboard: bool) -> TerminalCaps {
    let term = std::env::var("TERM").unwrap_or_default().to_lowercase();
    let term_prog = std::env::var("TERM_PROGRAM").unwrap_or_default().to_lowercase();
    let colorterm = std::env::var("COLORTERM").unwrap_or_default().to_lowercase();

    let detected_name = if std::env::var_os("KITTY_WINDOW_ID").is_some() || term.contains("kitty") {
        "kitty".to_string()
    } else if std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some() || term.contains("ghostty") {
        "ghostty".to_string()
    } else if std::env::var_os("WEZTERM_EXECUTABLE").is_some() || term_prog.contains("wezterm") {
        "wezterm".to_string()
    } else if term_prog.contains("rio") || term.contains("rio") {
        "rio".to_string()
    } else if term.contains("foot") {
        "foot".to_string()
    } else if term.contains("alacritty") || term_prog.contains("alacritty") {
        "alacritty".to_string()
    } else if !term_prog.is_empty() {
        term_prog
    } else if !term.is_empty() {
        term.clone()
    } else {
        "modern".to_string()
    };

    let is_modern_gpu = matches!(
        detected_name.as_str(),
        "kitty" | "ghostty" | "wezterm" | "rio" | "foot" | "alacritty"
    );
    let kitty_graphics = matches!(detected_name.as_str(), "kitty" | "ghostty" | "wezterm");
    let true_color =
        is_modern_gpu || colorterm.contains("truecolor") || colorterm.contains("24bit");

    TerminalCaps {
        term_program: detected_name,
        true_color,
        kitty_keyboard,
        synchronized_output: is_modern_gpu || kitty_keyboard,
        kitty_graphics,
        hyperlinks_osc8: is_modern_gpu || true_color,
        nerd_icons: true,
        cell_size_px: None,
    }
}

/// RAII terminal guard treating modern terminals (Kitty, Ghostty, WezTerm, Rio, Foot) as first-class:
/// - Kitty Keyboard Enhancement Protocol (with safe fallback)
/// - DEC Mode 2026 synchronized output for zero-flicker rendering
/// - Bracketed paste & hardware cursor shape switching
pub struct TuiTerminal {
    pub terminal: Terminal<CrosstermBackend<Stdout>>,
    pub caps: TerminalCaps,
    pub picker: Picker,
    mouse_enabled: bool,
}

impl TuiTerminal {
    pub fn enter() -> Result<Self> {
        Self::enter_with_mouse(true)
    }

    pub fn enter_with_mouse(mouse_enabled: bool) -> Result<Self> {
        install_panic_hook();
        #[cfg(unix)]
        unix_signal::save_current_termios();

        if let Ok(mut guard) = MAIN_UI_THREAD.write() {
            *guard = Some(std::thread::current().id());
        }
        enable_raw_mode()?;
        TERMINAL_ACTIVE.store(true, Ordering::Release);

        let mut stdout = io::stdout();
        if let Err(e) = execute!(stdout, EnterAlternateScreen, EnableBracketedPaste) {
            restore_terminal_once();
            return Err(e.into());
        }
        if mouse_enabled {
            // Enable Normal button/wheel reporting (?1000h) + SGR extended coordinates (?1006h).
            // Deliberately omits ?1003h (any-motion) so cursor movement causes zero TTY wakeups.
            let _ = stdout.write_all(b"\x1b[?1000h\x1b[?1006h");
            let _ = stdout.flush();
        }

        let kitty_keyboard = supports_keyboard_enhancement().unwrap_or(false);
        if kitty_keyboard {
            let _ = execute!(
                stdout,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                )
            );
        }

        // Query terminal image graphics protocol & font cell size BEFORE spawning the input thread!
        let (picker, queried_font) = match Picker::from_query_stdio() {
            Ok(p) => {
                let fs = p.font_size();
                let px = (fs.width > 0 && fs.height > 0).then_some((fs.width, fs.height));
                (p, px)
            }
            Err(_) => (Picker::halfblocks(), None),
        };
        let cell_size_px = queried_font.or_else(|| {
            crossterm::terminal::window_size().ok().and_then(|ws| {
                if ws.width > 0 && ws.height > 0 && ws.columns > 0 && ws.rows > 0 {
                    Some((
                        (ws.width / ws.columns).max(1),
                        (ws.height / ws.rows).max(1),
                    ))
                } else {
                    None
                }
            })
        });

        let mut caps = detect_terminal_caps(kitty_keyboard);
        caps.cell_size_px = cell_size_px;
        let backend = CrosstermBackend::new(stdout);
        let terminal = match Terminal::new(backend) {
            Ok(t) => t,
            Err(e) => {
                restore_terminal_once();
                return Err(e.into());
            }
        };
        Ok(Self {
            terminal,
            caps,
            picker,
            mouse_enabled,
        })
    }

    /// Render a frame wrapped in DEC Mode 2026 synchronized update sequences on supporting terminals.
    pub fn draw_synchronized<F>(&mut self, render: F) -> Result<()>
    where
        F: FnOnce(&mut Frame),
    {
        if self.caps.synchronized_output {
            let _ = self.terminal.backend_mut().write_all(b"\x1b[?2026h");
        }
        let draw_res = self.terminal.draw(render).map(|_| ());
        if self.caps.synchronized_output {
            let _ = self.terminal.backend_mut().write_all(b"\x1b[?2026l");
            let _ = self.terminal.backend_mut().flush();
        }
        draw_res?;
        Ok(())
    }

    pub fn set_cursor_shape(&mut self, shape: CursorShape) {
        let style = match shape {
            CursorShape::Block => SetCursorStyle::SteadyBlock,
            CursorShape::Bar => SetCursorStyle::SteadyBar,
            CursorShape::Underline => SetCursorStyle::SteadyUnderScore,
        };
        let _ = execute!(self.terminal.backend_mut(), style);
    }
}

impl Drop for TuiTerminal {
    fn drop(&mut self) {
        if let Ok(mut guard) = MAIN_UI_THREAD.write()
            && *guard == Some(std::thread::current().id())
        {
            *guard = None;
        }
        // Only emit cleanup sequences if the panic/signal handler has not already restored
        // the terminal — prevents redundant `LeaveAlternateScreen` (`DECRC`) from jumping
        // the cursor back above printed crash diagnostics.
        if !TERMINAL_ACTIVE.swap(false, Ordering::AcqRel) {
            return;
        }
        if self.caps.synchronized_output {
            let _ = self.terminal.backend_mut().write_all(b"\x1b[?2026l");
        }
        let _ = execute!(self.terminal.backend_mut(), SetCursorStyle::DefaultUserShape);
        if self.caps.kitty_keyboard {
            let _ = execute!(self.terminal.backend_mut(), PopKeyboardEnhancementFlags);
        }
        if self.mouse_enabled {
            let _ = execute!(self.terminal.backend_mut(), DisableMouseCapture);
        }
        let _ = execute!(
            self.terminal.backend_mut(),
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
        let _ = self.terminal.show_cursor();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_crash_log_persists_location_message_and_backtrace() {
        let tmp = std::env::temp_dir().join(format!(
            "glyphst_crash_log_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let log_path = tmp.join("state").join("crash.log");

        append_crash_log(
            &log_path,
            "crates/glyphst-ui-tui/src/renderer.rs:42:12",
            "byte index 10 is not a char boundary",
            "0: test_frame",
        )
        .unwrap();

        let contents = std::fs::read_to_string(&log_path).unwrap();
        assert!(contents.contains("glyphst-files panic @ unix="));
        assert!(contents.contains("renderer.rs:42:12"));
        assert!(contents.contains("byte index 10 is not a char boundary"));
        assert!(contents.contains("0: test_frame"));

        let err = anyhow::anyhow!("disk write failed").context("failed while saving");
        append_error_log(&log_path, "run_tui", &err).unwrap();
        let contents2 = std::fs::read_to_string(&log_path).unwrap();
        assert!(contents2.contains("glyphst-files fatal error @ unix="));
        assert!(contents2.contains("failed while saving"));
        assert!(contents2.contains("disk write failed"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn restore_terminal_once_is_idempotent_and_concise_backtrace_truncates() {
        // When TERMINAL_ACTIVE is false, restore_terminal_once must be a strict no-op.
        TERMINAL_ACTIVE.store(false, Ordering::Release);
        assert!(!restore_terminal_once());

        let long_bt = (0..40)
            .map(|i| format!("  {i}: frame_{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let excerpt = format_concise_backtrace(&long_bt, 10);
        assert!(excerpt.contains("0: frame_0"));
        assert!(excerpt.contains("9: frame_9"));
        assert!(!excerpt.contains("10: frame_10"));
        assert!(excerpt.contains("30 more lines in crash.log"));
    }
}
