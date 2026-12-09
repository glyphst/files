use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Base surface tokens that resolve to `ColorSpec::Reset` (terminal default/transparent background)
/// when [`Theme::transparent`] is enabled, allowing transparent terminals (Kitty, Ghostty, WezTerm,
/// Alacritty, Foot) to show the desktop wallpaper through while preserving elevated/selection contrast.
pub const TRANSPARENT_SURFACE_TOKENS: [ThemeToken; 4] = [
    ThemeToken::BgCanvas,
    ThemeToken::BgPanel,
    ThemeToken::BgHeader,
    ThemeToken::BgStatusBar,
];

/// Renderer-agnostic color specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorSpec {
    Rgb(u8, u8, u8),
    Reset,
}

pub const fn rgb(r: u8, g: u8, b: u8) -> ColorSpec {
    ColorSpec::Rgb(r, g, b)
}

/// Core semantic design tokens shared across every plugin and frontend.
/// Plugins never hardcode raw RGB values; they bind exclusively to semantic tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThemeToken {
    // Surfaces & elevation
    BgCanvas,
    BgPanel,
    BgElevated,
    BgSelection,
    BgSelectionInactive,
    BgHeader,
    BgStatusBar,

    // Borders & focus language
    BorderSubtle,
    BorderFocusActive,
    BorderFocusInactive,

    // Text hierarchy
    FgPrimary,
    FgSecondary,
    FgMuted,
    FgOnAccent,

    // Accents & status
    AccentPrimary,
    AccentSecondary,
    StatusInfo,
    StatusSuccess,
    StatusWarning,
    StatusError,

    // Diff tokens (shared across Git, Editor, File badges)
    DiffAddedFg,
    DiffAddedBg,
    DiffDeletedFg,
    DiffDeletedBg,
    DiffModifiedFg,

    // Syntax tokens (Tree-sitter capture mapping)
    SyntaxKeyword,
    SyntaxString,
    SyntaxFunction,
    SyntaxType,
    SyntaxComment,
    SyntaxNumber,
    SyntaxOperator,
    SyntaxVariable,
    SyntaxConstant,
    SyntaxAttribute,
    SyntaxPunctuation,
    SyntaxHeading,
    SyntaxLink,
    SyntaxEmphasis,

    // Mode indicators
    ModeNormal,
    ModeInsert,
    ModeVisual,
    ModeSelect,
    ModeModern,
    ModeEmacs,
    ModeLeader,
}

/// Domain-specific plugin token with a mandatory fallback core token.
/// Guarantees every theme styles every plugin cohesively out of the box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PluginToken {
    pub name: &'static str,
    pub fallback: ThemeToken,
}

impl PluginToken {
    pub const fn new(name: &'static str, fallback: ThemeToken) -> Self {
        Self { name, fallback }
    }
}

/// Reference to either a core semantic token or a plugin-namespaced token.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TokenRef {
    Core(ThemeToken),
    Plugin {
        name: String,
        fallback: ThemeToken,
    },
}

impl From<ThemeToken> for TokenRef {
    fn from(value: ThemeToken) -> Self {
        Self::Core(value)
    }
}

impl From<PluginToken> for TokenRef {
    fn from(value: PluginToken) -> Self {
        Self::Plugin {
            name: value.name.to_string(),
            fallback: value.fallback,
        }
    }
}

/// Pure-Rust fluent theme object (XMonad style).
#[derive(Debug, Clone)]
pub struct Theme {
    pub name: String,
    tokens: HashMap<ThemeToken, ColorSpec>,
    plugin_tokens: HashMap<String, ColorSpec>,
    transparent_tokens: HashSet<ThemeToken>,
}

impl Theme {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            tokens: HashMap::new(),
            plugin_tokens: HashMap::new(),
            transparent_tokens: HashSet::new(),
        }
    }

    pub fn set(mut self, token: ThemeToken, color: ColorSpec) -> Self {
        self.tokens.insert(token, color);
        self.transparent_tokens.remove(&token);
        self
    }

    pub fn set_plugin(mut self, name: impl Into<String>, color: ColorSpec) -> Self {
        self.plugin_tokens.insert(name.into(), color);
        self
    }

    /// Enable or disable transparent base surfaces (`BgCanvas`, `BgPanel`, `BgHeader`, `BgStatusBar`)
    /// without discarding the underlying RGB palette (so toggling back to opaque or rendering in a
    /// future GUI frontend remains lossless).
    pub fn transparent(mut self, enabled: bool) -> Self {
        self.set_transparent(enabled);
        self
    }

    /// Mutably toggle transparent base surfaces at runtime.
    pub fn set_transparent(&mut self, enabled: bool) {
        if enabled {
            self.transparent_tokens
                .extend(TRANSPARENT_SURFACE_TOKENS);
        } else {
            self.transparent_tokens.clear();
        }
    }

    /// Returns `true` when base canvas/panel surfaces resolve transparently (`ColorSpec::Reset`).
    pub fn is_transparent(&self) -> bool {
        !self.transparent_tokens.is_empty()
    }

    pub fn resolve_core(&self, token: ThemeToken) -> ColorSpec {
        if self.transparent_tokens.contains(&token) {
            return ColorSpec::Reset;
        }
        self.tokens.get(&token).copied().unwrap_or(ColorSpec::Reset)
    }

    /// Resolve a core token's underlying stored color ignoring `transparent(...)` surface resets.
    /// Useful for opaque previews or future GUI frontends compositing with native alpha.
    pub fn resolve_core_opaque(&self, token: ThemeToken) -> ColorSpec {
        self.tokens.get(&token).copied().unwrap_or(ColorSpec::Reset)
    }

    pub fn resolve(&self, token: &TokenRef) -> ColorSpec {
        match token {
            TokenRef::Core(t) => self.resolve_core(*t),
            TokenRef::Plugin { name, fallback } => self
                .plugin_tokens
                .get(name)
                .copied()
                .unwrap_or_else(|| self.resolve_core(*fallback)),
        }
    }
}

pub mod themes {
    use super::*;

    /// Catppuccin Mocha — warm dark default theme (transparent terminal background by default;
    /// call `.transparent(false)` for solid opaque canvas backgrounds).
    pub fn catppuccin_mocha() -> Theme {
        use ThemeToken::*;
        Theme::new("catppuccin-mocha")
            .set(BgCanvas, rgb(0x1e, 0x1e, 0x2e))
            .set(BgPanel, rgb(0x18, 0x18, 0x25))
            .set(BgElevated, rgb(0x31, 0x32, 0x44))
            .set(BgSelection, rgb(0x45, 0x47, 0x5a))
            .set(BgSelectionInactive, rgb(0x31, 0x32, 0x44))
            .set(BgHeader, rgb(0x11, 0x11, 0x1b))
            .set(BgStatusBar, rgb(0x11, 0x11, 0x1b))
            .set(BorderSubtle, rgb(0x31, 0x32, 0x44))
            .set(BorderFocusActive, rgb(0x89, 0xb4, 0xfa))
            .set(BorderFocusInactive, rgb(0x45, 0x47, 0x5a))
            .set(FgPrimary, rgb(0xcd, 0xd6, 0xf4))
            .set(FgSecondary, rgb(0xba, 0xc2, 0xde))
            .set(FgMuted, rgb(0x6c, 0x70, 0x86))
            .set(FgOnAccent, rgb(0x11, 0x11, 0x1b))
            .set(AccentPrimary, rgb(0x89, 0xb4, 0xfa))
            .set(AccentSecondary, rgb(0xcb, 0xa6, 0xf7))
            .set(StatusInfo, rgb(0x89, 0xdc, 0xeb))
            .set(StatusSuccess, rgb(0xa6, 0xe3, 0xa1))
            .set(StatusWarning, rgb(0xf9, 0xe2, 0xaf))
            .set(StatusError, rgb(0xf3, 0x8b, 0xa8))
            .set(DiffAddedFg, rgb(0xa6, 0xe3, 0xa1))
            .set(DiffAddedBg, rgb(0x1f, 0x33, 0x26))
            .set(DiffDeletedFg, rgb(0xf3, 0x8b, 0xa8))
            .set(DiffDeletedBg, rgb(0x36, 0x1f, 0x28))
            .set(DiffModifiedFg, rgb(0xf9, 0xe2, 0xaf))
            .set(SyntaxKeyword, rgb(0xcb, 0xa6, 0xf7))
            .set(SyntaxString, rgb(0xa6, 0xe3, 0xa1))
            .set(SyntaxFunction, rgb(0x89, 0xb4, 0xfa))
            .set(SyntaxType, rgb(0xf9, 0xe2, 0xaf))
            .set(SyntaxComment, rgb(0x6c, 0x70, 0x86))
            .set(SyntaxNumber, rgb(0xfa, 0xb3, 0x87))
            .set(SyntaxOperator, rgb(0x89, 0xdc, 0xeb))
            .set(SyntaxVariable, rgb(0xcd, 0xd6, 0xf4))
            .set(SyntaxConstant, rgb(0xfa, 0xb3, 0x87))
            .set(SyntaxAttribute, rgb(0xf5, 0xc2, 0xe7))
            .set(SyntaxPunctuation, rgb(0x93, 0x99, 0xb2))
            .set(SyntaxHeading, rgb(0x89, 0xb4, 0xfa))
            .set(SyntaxLink, rgb(0x94, 0xe2, 0xd5))
            .set(SyntaxEmphasis, rgb(0xf5, 0xc2, 0xe7))
            .set(ModeNormal, rgb(0x89, 0xb4, 0xfa))
            .set(ModeInsert, rgb(0xa6, 0xe3, 0xa1))
            .set(ModeVisual, rgb(0xcb, 0xa6, 0xf7))
            .set(ModeSelect, rgb(0xf9, 0xe2, 0xaf))
            .set(ModeModern, rgb(0x94, 0xe2, 0xd5))
            .set(ModeEmacs, rgb(0xf5, 0xc2, 0xe7))
            .set(ModeLeader, rgb(0xfa, 0xb3, 0x87))
            .transparent(true)
    }

    /// Tokyo Night — crisp cool dark theme (transparent terminal background by default;
    /// call `.transparent(false)` for solid opaque canvas backgrounds).
    pub fn tokyo_night() -> Theme {
        use ThemeToken::*;
        Theme::new("tokyo-night")
            .set(BgCanvas, rgb(0x1a, 0x1b, 0x26))
            .set(BgPanel, rgb(0x16, 0x16, 0x1e))
            .set(BgElevated, rgb(0x24, 0x28, 0x3b))
            .set(BgSelection, rgb(0x33, 0x46, 0x7c))
            .set(BgSelectionInactive, rgb(0x29, 0x2e, 0x42))
            .set(BgHeader, rgb(0x13, 0x13, 0x1a))
            .set(BgStatusBar, rgb(0x13, 0x13, 0x1a))
            .set(BorderSubtle, rgb(0x29, 0x2e, 0x42))
            .set(BorderFocusActive, rgb(0x7a, 0xa2, 0xf7))
            .set(BorderFocusInactive, rgb(0x3b, 0x42, 0x61))
            .set(FgPrimary, rgb(0xc0, 0xca, 0xf5))
            .set(FgSecondary, rgb(0xa9, 0xb1, 0xd6))
            .set(FgMuted, rgb(0x56, 0x5f, 0x89))
            .set(FgOnAccent, rgb(0x15, 0x16, 0x1e))
            .set(AccentPrimary, rgb(0x7a, 0xa2, 0xf7))
            .set(AccentSecondary, rgb(0xbb, 0x9a, 0xf7))
            .set(StatusInfo, rgb(0x7d, 0xcf, 0xff))
            .set(StatusSuccess, rgb(0x9e, 0xce, 0x6a))
            .set(StatusWarning, rgb(0xe0, 0xaf, 0x68))
            .set(StatusError, rgb(0xf7, 0x76, 0x8e))
            .set(DiffAddedFg, rgb(0x9e, 0xce, 0x6a))
            .set(DiffAddedBg, rgb(0x20, 0x30, 0x2b))
            .set(DiffDeletedFg, rgb(0xf7, 0x76, 0x8e))
            .set(DiffDeletedBg, rgb(0x37, 0x22, 0x2c))
            .set(DiffModifiedFg, rgb(0xe0, 0xaf, 0x68))
            .set(SyntaxKeyword, rgb(0xbb, 0x9a, 0xf7))
            .set(SyntaxString, rgb(0x9e, 0xce, 0x6a))
            .set(SyntaxFunction, rgb(0x7a, 0xa2, 0xf7))
            .set(SyntaxType, rgb(0x2a, 0xc3, 0xde))
            .set(SyntaxComment, rgb(0x56, 0x5f, 0x89))
            .set(SyntaxNumber, rgb(0xff, 0x9e, 0x64))
            .set(SyntaxOperator, rgb(0x89, 0xdd, 0xff))
            .set(SyntaxVariable, rgb(0xc0, 0xca, 0xf5))
            .set(SyntaxConstant, rgb(0xff, 0x9e, 0x64))
            .set(SyntaxAttribute, rgb(0x7d, 0xcf, 0xff))
            .set(SyntaxPunctuation, rgb(0x89, 0xdd, 0xff))
            .set(SyntaxHeading, rgb(0x7a, 0xa2, 0xf7))
            .set(SyntaxLink, rgb(0x73, 0xda, 0xca))
            .set(SyntaxEmphasis, rgb(0xbb, 0x9a, 0xf7))
            .set(ModeNormal, rgb(0x7a, 0xa2, 0xf7))
            .set(ModeInsert, rgb(0x9e, 0xce, 0x6a))
            .set(ModeVisual, rgb(0xbb, 0x9a, 0xf7))
            .set(ModeSelect, rgb(0xe0, 0xaf, 0x68))
            .set(ModeModern, rgb(0x73, 0xda, 0xca))
            .set(ModeEmacs, rgb(0xf7, 0x76, 0x8e))
            .set(ModeLeader, rgb(0xff, 0x9e, 0x64))
            .transparent(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_themes_are_transparent_by_default_and_losslessly_toggle_opaque() {
        for theme in [themes::catppuccin_mocha(), themes::tokyo_night()] {
            assert!(theme.is_transparent());
            for tok in TRANSPARENT_SURFACE_TOKENS {
                assert_eq!(theme.resolve_core(tok), ColorSpec::Reset);
                assert!(matches!(theme.resolve_core_opaque(tok), ColorSpec::Rgb(_, _, _)));
            }
            // Elevated & selection surfaces keep tinted RGB contrast over transparent wallpapers.
            assert!(matches!(
                theme.resolve_core(ThemeToken::BgElevated),
                ColorSpec::Rgb(_, _, _)
            ));
            assert!(matches!(
                theme.resolve_core(ThemeToken::BgSelection),
                ColorSpec::Rgb(_, _, _)
            ));

            let opaque = theme.clone().transparent(false);
            assert!(!opaque.is_transparent());
            for tok in TRANSPARENT_SURFACE_TOKENS {
                assert_eq!(opaque.resolve_core(tok), theme.resolve_core_opaque(tok));
            }
        }
    }

    #[test]
    fn explicit_set_overrides_transparent_surface_for_single_token() {
        let custom_header = rgb(0x12, 0x34, 0x56);
        let theme = themes::catppuccin_mocha().set(ThemeToken::BgHeader, custom_header);
        assert!(theme.is_transparent());
        assert_eq!(theme.resolve_core(ThemeToken::BgHeader), custom_header);
        assert_eq!(theme.resolve_core(ThemeToken::BgCanvas), ColorSpec::Reset);
        assert_eq!(theme.resolve_core(ThemeToken::BgPanel), ColorSpec::Reset);
    }
}
