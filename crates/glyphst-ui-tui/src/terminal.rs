use anyhow::Result;
use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, KeyboardEnhancementFlags,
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
use std::io::{self, Stdout, Write};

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
}

impl TuiTerminal {
    pub fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;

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
        let picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());

        let caps = detect_terminal_caps(kitty_keyboard);
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self {
            terminal,
            caps,
            picker,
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
        let _ = execute!(
            self.terminal.backend_mut(),
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
        let _ = self.terminal.show_cursor();
    }
}
