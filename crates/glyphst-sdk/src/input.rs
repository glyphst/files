use serde::{Deserialize, Serialize};
use std::fmt;

/// Frontend-agnostic key code (decoupled from Crossterm and GPUI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyCode {
    Char(char),
    Enter,
    Esc,
    Backspace,
    Delete,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct KeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
}

impl KeyModifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        super_key: false,
    };
    pub const CTRL: Self = Self {
        ctrl: true,
        alt: false,
        shift: false,
        super_key: false,
    };
    pub const ALT: Self = Self {
        ctrl: false,
        alt: true,
        shift: false,
        super_key: false,
    };
    pub const SHIFT: Self = Self {
        ctrl: false,
        alt: false,
        shift: true,
        super_key: false,
    };
    pub const CTRL_SHIFT: Self = Self {
        ctrl: true,
        alt: false,
        shift: true,
        super_key: false,
    };

    pub fn is_empty(&self) -> bool {
        !self.ctrl && !self.alt && !self.shift && !self.super_key
    }
}

/// Normalized keystroke used throughout keymaps, editing schemes, and focus dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyStroke {
    pub code: KeyCode,
    pub mods: KeyModifiers,
}

impl KeyStroke {
    pub const fn new(code: KeyCode, mods: KeyModifiers) -> Self {
        Self { code, mods }
    }

    pub const fn char(c: char) -> Self {
        Self {
            code: KeyCode::Char(c),
            mods: KeyModifiers::NONE,
        }
    }

    pub const fn ctrl(c: char) -> Self {
        Self {
            code: KeyCode::Char(c),
            mods: KeyModifiers::CTRL,
        }
    }

    pub const fn alt(c: char) -> Self {
        Self {
            code: KeyCode::Char(c),
            mods: KeyModifiers::ALT,
        }
    }

    /// Parse notations like `"ctrl-s"`, `"alt-h"`, `"shift-left"`, `"space"`, `"esc"`, `"G"`, `"?"`.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut mods = KeyModifiers::NONE;
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err("empty keystroke".to_string());
        }

        // Single literal character (including `-` itself)
        if trimmed.chars().count() == 1 {
            let c = trimmed.chars().next().unwrap();
            return Ok(Self::normalize_char(c, mods));
        }

        let parts: Vec<&str> = trimmed.split('-').collect();
        let (mod_parts, key_part) = if trimmed.ends_with("--") {
            (&parts[..parts.len() - 2], "-")
        } else {
            (&parts[..parts.len() - 1], *parts.last().unwrap())
        };

        for m in mod_parts {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "c" => mods.ctrl = true,
                "alt" | "m" | "meta" => mods.alt = true,
                "shift" | "s" => mods.shift = true,
                "super" | "cmd" | "win" => mods.super_key = true,
                other => return Err(format!("unknown modifier '{other}' in '{spec}'")),
            }
        }

        let lower = key_part.to_ascii_lowercase();
        let code = match lower.as_str() {
            "space" | "spc" => KeyCode::Char(' '),
            "enter" | "ret" | "return" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Esc,
            "backspace" | "bs" => KeyCode::Backspace,
            "delete" | "del" => KeyCode::Delete,
            "tab" => KeyCode::Tab,
            "backtab" => KeyCode::BackTab,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "pageup" | "pgup" => KeyCode::PageUp,
            "pagedown" | "pgdn" => KeyCode::PageDown,
            "insert" | "ins" => KeyCode::Insert,
            "minus" => KeyCode::Char('-'),
            s if s.starts_with('f') && s.len() > 1 => {
                let n: u8 = s[1..]
                    .parse()
                    .map_err(|_| format!("invalid function key '{key_part}'"))?;
                KeyCode::F(n)
            }
            _ => {
                let mut chars = key_part.chars();
                let c = chars
                    .next()
                    .ok_or_else(|| format!("missing key in '{spec}'"))?;
                if chars.next().is_some() {
                    return Err(format!("unknown key name '{key_part}' in '{spec}'"));
                }
                return Ok(Self::normalize_char(c, mods));
            }
        };

        Ok(Self { code, mods })
    }

    fn normalize_char(c: char, mut mods: KeyModifiers) -> Self {
        if mods.ctrl || mods.alt || mods.super_key {
            if c.is_ascii_uppercase() {
                mods.shift = true;
                Self {
                    code: KeyCode::Char(c.to_ascii_lowercase()),
                    mods,
                }
            } else {
                Self {
                    code: KeyCode::Char(c),
                    mods,
                }
            }
        } else {
            // For plain printable characters, case itself encodes Shift (e.g. 'G' vs 'g')
            mods.shift = false;
            Self {
                code: KeyCode::Char(c),
                mods,
            }
        }
    }
}

impl fmt::Display for KeyStroke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.mods.ctrl {
            write!(f, "C-")?;
        }
        if self.mods.alt {
            write!(f, "M-")?;
        }
        if self.mods.super_key {
            write!(f, "Super-")?;
        }
        if self.mods.shift
            && (!matches!(self.code, KeyCode::Char(_))
                || self.mods.ctrl
                || self.mods.alt
                || self.mods.super_key)
        {
            write!(f, "S-")?;
        }
        match self.code {
            KeyCode::Char(' ') => write!(f, "SPC"),
            KeyCode::Char(c) => write!(f, "{c}"),
            KeyCode::Enter => write!(f, "RET"),
            KeyCode::Esc => write!(f, "ESC"),
            KeyCode::Backspace => write!(f, "BS"),
            KeyCode::Delete => write!(f, "DEL"),
            KeyCode::Tab => write!(f, "TAB"),
            KeyCode::BackTab => write!(f, "S-TAB"),
            KeyCode::Up => write!(f, "Up"),
            KeyCode::Down => write!(f, "Down"),
            KeyCode::Left => write!(f, "Left"),
            KeyCode::Right => write!(f, "Right"),
            KeyCode::Home => write!(f, "Home"),
            KeyCode::End => write!(f, "End"),
            KeyCode::PageUp => write!(f, "PgUp"),
            KeyCode::PageDown => write!(f, "PgDn"),
            KeyCode::Insert => write!(f, "Ins"),
            KeyCode::F(n) => write!(f, "F{n}"),
        }
    }
}

/// Multi-stroke key sequence (e.g., `space f e`, `g g`, `ctrl-w l`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyChord(pub Vec<KeyStroke>);

/// Frontend-agnostic pointer scroll direction (decoupled from Crossterm and GPUI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

/// Frontend-agnostic pointer scroll gesture delivered to a view or tagged `UiNode::ScrollRegion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrollEvent {
    pub direction: ScrollDirection,
    /// Number of wheel ticks / logical scroll steps (minimum 1; views scale to lines/items).
    pub ticks: u16,
    pub mods: KeyModifiers,
    /// Optional semantic `UiNode::ScrollRegion` identifier under the pointer (e.g., `"preview"`, `"inspector"`).
    pub region_id: Option<String>,
    /// Optional 0-based `(col, row)` pointer position relative to the target window's content area.
    pub local_pos: Option<(u16, u16)>,
}

impl ScrollEvent {
    pub fn new(direction: ScrollDirection, mods: KeyModifiers) -> Self {
        Self {
            direction,
            ticks: 1,
            mods,
            region_id: None,
            local_pos: None,
        }
    }

    pub fn with_ticks(mut self, ticks: u16) -> Self {
        self.ticks = ticks.max(1);
        self
    }

    pub fn with_region(mut self, region_id: Option<String>) -> Self {
        self.region_id = region_id;
        self
    }

    pub fn with_local_pos(mut self, local_pos: Option<(u16, u16)>) -> Self {
        self.local_pos = local_pos;
        self
    }

    pub fn region(&self) -> Option<&str> {
        self.region_id.as_deref()
    }
}

impl KeyChord {
    pub fn parse(spec: &str) -> Result<Self, String> {
        let strokes: Result<Vec<_>, _> = spec
            .split_whitespace()
            .map(KeyStroke::parse)
            .collect();
        let strokes = strokes?;
        if strokes.is_empty() {
            return Err("empty key chord".to_string());
        }
        Ok(Self(strokes))
    }

    pub fn single(stroke: KeyStroke) -> Self {
        Self(vec![stroke])
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (idx, stroke) in self.0.iter().enumerate() {
            if idx > 0 {
                write!(f, " ")?;
            }
            write!(f, "{stroke}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chords_and_modifiers() {
        let c = KeyChord::parse("space g s").unwrap();
        assert_eq!(c.0.len(), 3);
        assert_eq!(c.0[0], KeyStroke::char(' '));
        assert_eq!(c.to_string(), "SPC g s");

        let s = KeyStroke::parse("ctrl-shift-z").unwrap();
        assert_eq!(s.code, KeyCode::Char('z'));
        assert!(s.mods.ctrl && s.mods.shift);

        let upper = KeyStroke::parse("G").unwrap();
        assert_eq!(upper.code, KeyCode::Char('G'));
        assert!(!upper.mods.shift);
    }
}
