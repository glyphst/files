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
use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};

static PANIC_HOOK_ONCE: Once = Once::new();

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

/// Format and append a timestamped crash record to `log_path`.
pub fn append_crash_log(
    log_path: &Path,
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
    writeln!(f, "location: {location}")?;
    writeln!(f, "message:  {payload}")?;
    writeln!(f, "backtrace:\n{backtrace}")?;
    f.flush()?;
    Ok(())
}

/// Best-effort restoration of raw mode, alternate screen, DEC 2026 sync, and Kitty keyboard
/// before printing a panic so crash messages are never erased by `LeaveAlternateScreen`.
fn restore_terminal_on_panic() {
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
}

/// Install a process-wide panic hook once that cleanly exits TUI alternate screen,
/// persists full backtrace diagnostics to `crash.log`, and prints the panic summary to `stderr`.
pub fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            restore_terminal_on_panic();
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
            let log_written = append_crash_log(&log_path, &location, &payload, &bt).is_ok();

            let mut stderr = io::stderr();
            let _ = writeln!(stderr, "\nglyphst-files crashed (panic at {location}):");
            let _ = writeln!(stderr, "  {payload}");
            if log_written {
                let _ = writeln!(stderr, "Full backtrace written to: {}", log_path.display());
            } else {
                let _ = writeln!(stderr, "{bt}");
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
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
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
        let terminal = Terminal::new(backend)?;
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

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
