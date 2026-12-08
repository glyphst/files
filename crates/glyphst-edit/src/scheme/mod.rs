pub mod emacs;
pub mod helix;
pub mod meow;
pub mod modern;

use crate::document::TextDocument;
use glyphst_sdk::{CursorShape, ExpandHint, KeyStroke, ThemeToken};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

pub use emacs::EmacsScheme;
pub use helix::HelixScheme;
pub use meow::{MeowCommand, MeowConfig, MeowScheme, ThingSpec};
pub use modern::ModernScheme;

/// Boxed factory creating a fresh [`EditScheme`] instance for either single-line (`true`) or multi-line (`false`) targets.
pub type SchemeFactory = Arc<dyn Fn(bool) -> Box<dyn EditScheme> + Send + Sync>;

fn custom_registry() -> &'static RwLock<HashMap<String, SchemeFactory>> {
    static REGISTRY: OnceLock<RwLock<HashMap<String, SchemeFactory>>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Register a custom [`EditScheme`] factory (or override a built-in scheme ID such as `"meow"`).
pub fn register_scheme(
    id: impl Into<String>,
    factory: impl Fn(bool) -> Box<dyn EditScheme> + Send + Sync + 'static,
) {
    let key = id.into().to_ascii_lowercase();
    if let Ok(mut guard) = custom_registry().write() {
        guard.insert(key, Arc::new(factory));
    }
}

/// Pure XMonad-Rust helper to register a customized [`MeowConfig`] under `id` (e.g., `"meow"` or `"meow-colemak"`).
pub fn register_meow_scheme(id: impl Into<String>, config: MeowConfig) {
    let cfg = Arc::new(config);
    register_scheme(id, move |single_line| {
        Box::new(MeowScheme::with_config(cfg.clone(), single_line))
    });
}

/// Returns `true` if `id` is a built-in scheme (`modern`, `helix`, `emacs`, `meow` or alias)
/// or has been registered via [`register_scheme`] / [`register_meow_scheme`].
pub fn is_valid_scheme(id: &str) -> bool {
    let norm = id.to_ascii_lowercase();
    if matches!(
        norm.as_str(),
        "modern" | "cua" | "micro" | "helix" | "hx" | "emacs" | "meow"
    ) {
        return true;
    }
    custom_registry()
        .read()
        .map(|g| g.contains_key(&norm))
        .unwrap_or(false)
}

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
/// Cleanly supports Modern (CUA/micro), Helix, Emacs, Emacs-Meow, and custom schemes.
pub trait EditScheme: Send + Sync {
    fn id(&self) -> &'static str;
    fn mode_name(&self) -> &str;
    fn mode_token(&self) -> ThemeToken;
    fn cursor_shape(&self) -> CursorShape;
    fn is_insert_like(&self) -> bool;

    fn pending_hud(&self) -> Option<String> {
        None
    }

    /// Hook for visual hint overlays (such as Emacs-Meow `1..9`/`0` expand hints).
    fn active_hints(&self, _doc: &TextDocument) -> Vec<ExpandHint> {
        Vec::new()
    }

    fn handle_key(&mut self, key: KeyStroke, doc: &mut TextDocument) -> EditKeyOutcome;

    fn reset(&mut self) {}
}

pub fn create_scheme(id: &str, single_line: bool) -> Option<Box<dyn EditScheme>> {
    let norm = id.to_ascii_lowercase();
    if let Ok(guard) = custom_registry().read()
        && let Some(factory) = guard.get(&norm)
    {
        return Some(factory(single_line));
    }
    match norm.as_str() {
        "modern" | "cua" | "micro" => Some(Box::new(ModernScheme)),
        "helix" | "hx" => Some(Box::new(HelixScheme::new(single_line))),
        "emacs" => Some(Box::new(EmacsScheme::default())),
        "meow" => Some(Box::new(MeowScheme::new(single_line))),
        _ => None,
    }
}
