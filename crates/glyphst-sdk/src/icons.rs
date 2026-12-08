use crate::theme::ThemeToken;
use crate::vfs::{EntryKind, VfsEntry};
use serde::{Deserialize, Serialize};

/// Modern terminal capability flags (Kitty, Ghostty, WezTerm, Rio, Foot, Alacritty, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalCaps {
    pub term_program: String,
    pub true_color: bool,
    pub kitty_keyboard: bool,
    pub synchronized_output: bool,
    pub kitty_graphics: bool,
    pub hyperlinks_osc8: bool,
    pub nerd_icons: bool,
    /// Optional queried pixel size `(width_px, height_px)` of a single terminal character cell.
    /// Used by adaptive layouts (e.g. `PickerLayout::Adaptive`) to compare true visual width vs height.
    #[serde(default)]
    pub cell_size_px: Option<(u16, u16)>,
}

impl Default for TerminalCaps {
    fn default() -> Self {
        Self {
            term_program: "modern".to_string(),
            true_color: true,
            kitty_keyboard: false,
            synchronized_output: true,
            kitty_graphics: false,
            hyperlinks_osc8: true,
            nerd_icons: true,
            cell_size_px: None,
        }
    }
}

impl TerminalCaps {
    /// Returns `true` when the viewport's visual width strictly exceeds its visual height
    /// (matching Emacs `(> (frame-pixel-width) (frame-pixel-height))`).
    /// Uses queried terminal font cell dimensions when available, else standard `1:2` monospace ratio.
    pub fn is_landscape(&self, cols: u16, rows: u16) -> bool {
        let (cw, ch) = match self.cell_size_px {
            Some((w, h)) if w > 0 && h > 0 => (u32::from(w), u32::from(h)),
            _ => (1, 2),
        };
        u32::from(cols) * cw > u32::from(rows) * ch
    }
}

/// Pair of Nerd Font glyph and clean ASCII fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IconGlyph {
    pub nerd: &'static str,
    pub ascii: &'static str,
}

impl IconGlyph {
    pub const fn new(nerd: &'static str, ascii: &'static str) -> Self {
        Self { nerd, ascii }
    }

    pub fn resolve(self, use_nerd: bool) -> &'static str {
        if use_nerd {
            self.nerd
        } else {
            self.ascii
        }
    }
}

pub mod glyphs {
    use super::IconGlyph;

    pub const FOLDER: IconGlyph = IconGlyph::new("󰉋", "▸");
    pub const FOLDER_OPEN: IconGlyph = IconGlyph::new("󰝰", "▾");
    pub const SYMLINK: IconGlyph = IconGlyph::new("", "↪");
    pub const VIRTUAL: IconGlyph = IconGlyph::new("󰆧", "◈");
    pub const FILE: IconGlyph = IconGlyph::new("󰈔", "·");

    pub const RUST: IconGlyph = IconGlyph::new("", "r");
    pub const MARKDOWN: IconGlyph = IconGlyph::new("", "m");
    pub const JSON: IconGlyph = IconGlyph::new("", "{");
    pub const TOML: IconGlyph = IconGlyph::new("", "t");
    pub const YAML: IconGlyph = IconGlyph::new("", "y");
    pub const NIX: IconGlyph = IconGlyph::new("", "n");
    pub const GIT: IconGlyph = IconGlyph::new("", "g");
    pub const PYTHON: IconGlyph = IconGlyph::new("", "p");
    pub const JS: IconGlyph = IconGlyph::new("", "j");
    pub const TS: IconGlyph = IconGlyph::new("", "t");
    pub const SHELL: IconGlyph = IconGlyph::new("", "$");
    pub const IMAGE: IconGlyph = IconGlyph::new("󰋩", "i");
    pub const ARCHIVE: IconGlyph = IconGlyph::new("", "z");
    pub const PDF: IconGlyph = IconGlyph::new("", "P");
    pub const LOCK: IconGlyph = IconGlyph::new("", "L");
    pub const CONFIG: IconGlyph = IconGlyph::new("", "c");

    pub const JOB_RUNNING: IconGlyph = IconGlyph::new("󰑐", "*");
    pub const JOB_DONE: IconGlyph = IconGlyph::new("󰄬", "✓");
    pub const JOB_FAILED: IconGlyph = IconGlyph::new("󰅖", "✗");
    pub const JOB_CANCELLED: IconGlyph = IconGlyph::new("󰜺", "-");

    pub const MENU_OPEN: IconGlyph = IconGlyph::new("󰍜", "≡");
    pub const BUFFER: IconGlyph = IconGlyph::new("󰓩", "B");
    pub const SPLIT: IconGlyph = IconGlyph::new("", "│");
    pub const EDIT: IconGlyph = IconGlyph::new("󰏫", "E");
    pub const TRASH: IconGlyph = IconGlyph::new("󰆴", "x");
    pub const COPY: IconGlyph = IconGlyph::new("󰆏", "y");
    pub const PASTE: IconGlyph = IconGlyph::new("󰆒", "p");
    pub const RENAME: IconGlyph = IconGlyph::new("󰑕", "r");
    pub const PLUS: IconGlyph = IconGlyph::new("󰐕", "+");
    pub const SORT: IconGlyph = IconGlyph::new("󰒺", "s");
    pub const INFO: IconGlyph = IconGlyph::new("󰋼", "?");

    pub const GIT_BRANCH: IconGlyph = IconGlyph::new("", "B");
    pub const GIT_COMMIT: IconGlyph = IconGlyph::new("", "*");
    pub const GIT_STASH: IconGlyph = IconGlyph::new("󰀼", "S");
    pub const GIT_TAG: IconGlyph = IconGlyph::new("", "T");
    pub const GIT_DIFF: IconGlyph = IconGlyph::new("", "±");

    pub const TERMINAL: IconGlyph = IconGlyph::new("", ">_");
    pub const DISK: IconGlyph = IconGlyph::new("󰋊", "DU");
    pub const ZOXIDE: IconGlyph = IconGlyph::new("󱐋", "Z");
    pub const PIE_CHART: IconGlyph = IconGlyph::new("󰄨", "%");
}

/// Choose a semantic Nerd Font icon + ThemeToken for any VFS entry.
pub fn icon_for_entry(entry: &VfsEntry) -> (IconGlyph, ThemeToken) {
    match entry.kind {
        EntryKind::Dir => return (glyphs::FOLDER, ThemeToken::AccentPrimary),
        EntryKind::Virtual => return (glyphs::VIRTUAL, ThemeToken::AccentSecondary),
        EntryKind::Symlink => return (glyphs::SYMLINK, ThemeToken::StatusInfo),
        EntryKind::File => {}
    }

    let lower_name = entry.name.to_ascii_lowercase();
    if lower_name == "cargo.lock" || lower_name.ends_with(".lock") {
        return (glyphs::LOCK, ThemeToken::FgMuted);
    }
    if lower_name.starts_with(".git") {
        return (glyphs::GIT, ThemeToken::StatusWarning);
    }

    match entry.uri.extension().map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("rs") => (glyphs::RUST, ThemeToken::StatusWarning),
        Some("md" | "markdown") => (glyphs::MARKDOWN, ThemeToken::SyntaxHeading),
        Some("json" | "jsonc") => (glyphs::JSON, ThemeToken::SyntaxType),
        Some("toml") => (glyphs::TOML, ThemeToken::AccentSecondary),
        Some("yaml" | "yml") => (glyphs::YAML, ThemeToken::AccentSecondary),
        Some("nix") => (glyphs::NIX, ThemeToken::StatusInfo),
        Some("py") => (glyphs::PYTHON, ThemeToken::StatusInfo),
        Some("js" | "mjs" | "cjs") => (glyphs::JS, ThemeToken::StatusWarning),
        Some("ts" | "tsx") => (glyphs::TS, ThemeToken::AccentPrimary),
        Some("sh" | "bash" | "zsh" | "fish") => (glyphs::SHELL, ThemeToken::StatusSuccess),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp") => {
            (glyphs::IMAGE, ThemeToken::SyntaxEmphasis)
        }
        Some("zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar") => {
            (glyphs::ARCHIVE, ThemeToken::StatusError)
        }
        Some("pdf") => (glyphs::PDF, ThemeToken::StatusError),
        Some("conf" | "cfg" | "ini" | "env") => (glyphs::CONFIG, ThemeToken::FgSecondary),
        _ => (glyphs::FILE, ThemeToken::FgPrimary),
    }
}
