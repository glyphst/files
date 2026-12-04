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
use glyphst_sdk::CursorShape;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::io::{self, Stdout};

/// RAII terminal guard managing raw mode, alternate screen, bracketed paste,
/// and Kitty Keyboard Enhancement Protocol (with safe fallback on legacy terminals).
pub struct TuiTerminal {
    pub terminal: Terminal<CrosstermBackend<Stdout>>,
    kitty_enhanced: bool,
}

impl TuiTerminal {
    pub fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;

        let kitty_enhanced = supports_keyboard_enhancement().unwrap_or(false);
        if kitty_enhanced {
            let _ = execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            );
        }

        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self {
            terminal,
            kitty_enhanced,
        })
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
        let _ = execute!(self.terminal.backend_mut(), SetCursorStyle::DefaultUserShape);
        if self.kitty_enhanced {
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
