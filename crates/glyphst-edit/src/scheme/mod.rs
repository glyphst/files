pub mod emacs;
pub mod helix;
pub mod modern;

use crate::document::TextDocument;
use glyphst_sdk::{CursorShape, ExpandHint, KeyStroke, ThemeToken};

pub use emacs::EmacsScheme;
pub use helix::HelixScheme;
pub use modern::ModernScheme;

/// Outcome of routing a keystroke through an active `EditScheme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKeyOutcome {
    /// Key was consumed (edit, motion, or entered a pending multi-key state).
    Consumed,
    /// Single-line input confirmed (e.g., Enter in rename/filter prompt).
    Submitted,
    /// Single-line input cancelled (e.g., Esc in prompt).
    Cancelled,
    /// Key was not handled by this scheme; bubble up to the enclosing PluginView / Shell.
    Unhandled,
}

/// Pluggable editing paradigm trait shared across ALL inputs and code editors.
/// Cleanly supports Modern (CUA/micro), Helix, Emacs, and future Emacs-Meow / Vim schemes.
pub trait EditScheme: Send + Sync {
    fn id(&self) -> &'static str;
    fn mode_name(&self) -> &str;
    fn mode_token(&self) -> ThemeToken;
    fn cursor_shape(&self) -> CursorShape;
    fn is_insert_like(&self) -> bool;

    fn pending_hud(&self) -> Option<String> {
        None
    }

    /// Hook reserved for visual hint overlays (such as Emacs-Meow `1..9` expand hints).
    fn active_hints(&self, _doc: &TextDocument) -> Vec<ExpandHint> {
        Vec::new()
    }

    fn handle_key(&mut self, key: KeyStroke, doc: &mut TextDocument) -> EditKeyOutcome;

    fn reset(&mut self) {}
}

pub fn create_scheme(id: &str, single_line: bool) -> Option<Box<dyn EditScheme>> {
    match id.to_ascii_lowercase().as_str() {
        "modern" | "cua" | "micro" => Some(Box::new(ModernScheme)),
        "helix" | "hx" => Some(Box::new(HelixScheme::new(single_line))),
        "emacs" => Some(Box::new(EmacsScheme::default())),
        _ => None,
    }
}
