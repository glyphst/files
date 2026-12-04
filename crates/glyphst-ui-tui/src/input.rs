use crossterm::event::{KeyCode as CtKeyCode, KeyEvent, KeyEventKind, KeyModifiers as CtMods};
use glyphst_sdk::{KeyCode, KeyModifiers, KeyStroke};

/// Translate Crossterm `KeyEvent` into frontend-agnostic `glyphst_sdk::KeyStroke`.
/// Ignores KeyRelease events emitted under Kitty Keyboard Protocol.
pub fn map_key_event(ev: KeyEvent) -> Option<KeyStroke> {
    if !matches!(ev.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
        return None;
    }

    let mut mods = KeyModifiers {
        ctrl: ev.modifiers.contains(CtMods::CONTROL),
        alt: ev.modifiers.contains(CtMods::ALT),
        shift: ev.modifiers.contains(CtMods::SHIFT),
        super_key: ev.modifiers.contains(CtMods::SUPER),
    };

    let code = match ev.code {
        CtKeyCode::Char(c) => {
            if mods.ctrl || mods.alt || mods.super_key {
                if c.is_ascii_uppercase() {
                    mods.shift = true;
                    KeyCode::Char(c.to_ascii_lowercase())
                } else {
                    KeyCode::Char(c)
                }
            } else {
                // Plain character case encodes Shift already (e.g., 'G' vs 'g')
                mods.shift = false;
                KeyCode::Char(c)
            }
        }
        CtKeyCode::Enter => KeyCode::Enter,
        CtKeyCode::Esc => KeyCode::Esc,
        CtKeyCode::Backspace => KeyCode::Backspace,
        CtKeyCode::Delete => KeyCode::Delete,
        CtKeyCode::Tab => KeyCode::Tab,
        CtKeyCode::BackTab => KeyCode::BackTab,
        CtKeyCode::Up => KeyCode::Up,
        CtKeyCode::Down => KeyCode::Down,
        CtKeyCode::Left => KeyCode::Left,
        CtKeyCode::Right => KeyCode::Right,
        CtKeyCode::Home => KeyCode::Home,
        CtKeyCode::End => KeyCode::End,
        CtKeyCode::PageUp => KeyCode::PageUp,
        CtKeyCode::PageDown => KeyCode::PageDown,
        CtKeyCode::Insert => KeyCode::Insert,
        CtKeyCode::F(n) => KeyCode::F(n),
        _ => return None,
    };

    Some(KeyStroke::new(code, mods))
}
