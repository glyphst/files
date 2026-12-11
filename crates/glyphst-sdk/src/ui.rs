use crate::action::ActionId;
use crate::icons::IconGlyph;
use crate::theme::{ColorSpec, ThemeToken, TokenRef};
use crate::uri::Uri;
use crate::vfs::Badge;
use std::sync::Arc;

/// Unique focus node identifier inspired by GPUI's `FocusHandle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FocusId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
}

/// Modeline layout style (Emacs TUI & Neovim `laststatus` reference).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelineStyle {
    /// Emacs TUI / Neovim `laststatus=2`: clean 1-row modeline per window showing each pane's mode.
    PerWindow,
    /// Neovim `laststatus=3`: single unified full-width modeline right above the Echo/Minibuffer.
    Global,
    /// Render both per-window modelines and a global summary modeline.
    Both,
}

/// Window separator style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowBorderStyle {
    /// Minimal 1-cell Emacs/Nvim split dividers (`│` / `─`) for a calm, high-density layout.
    MinimalDividers,
    /// Full 4-sided rounded frames around every window.
    RoundedBorders,
}

/// Persistent top header bar visibility (macOS menu bar / Noctalia / Waybar style).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopBarStyle {
    /// Always render the 1-row top App Switcher + Tabs + Live Status Tray header bar.
    Always,
    /// Only render the top bar when 2+ workspace tabs are open.
    TabsOnly,
    /// Hide the top header bar completely.
    Hidden,
}

/// Top-level application/domain descriptor registered by plugins via `GlobalPluginHook::app_entry`.
/// Powers both the persistent Top Header Bar App Switcher and the Miller-column `home:///` App Hub.
#[derive(Debug, Clone)]
pub struct AppEntry {
    pub id: String,
    pub label: String,
    pub icon: IconGlyph,
    pub accent: ThemeToken,
    pub launch_action: ActionId,
    pub view_types: Vec<String>,
    pub badge: Option<Badge>,
    pub summary: String,
    pub priority: i32,
}

/// Customizable shell chrome configuration (configured cleanly in pure Rust `main.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellChromeConfig {
    pub modeline: ModelineStyle,
    pub borders: WindowBorderStyle,
    /// Persistent 1-row top header bar (App Switcher + Tabs + Live Status Tray).
    pub top_bar: TopBarStyle,
    /// Show local `HH:MM` clock in the top header bar's right tray.
    pub show_clock: bool,
    /// Dedicated 1-row bottom Echo Area / Vertico Minibuffer (Emacs & Neovim style).
    pub show_minibuffer: bool,
}

impl Default for ShellChromeConfig {
    fn default() -> Self {
        Self {
            modeline: ModelineStyle::PerWindow,
            borders: WindowBorderStyle::MinimalDividers,
            top_bar: TopBarStyle::Always,
            show_clock: true,
            show_minibuffer: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    pub text: String,
    pub fg: Option<TokenRef>,
    pub bg: Option<TokenRef>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub dim: bool,
}

impl StyledSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            fg: None,
            bg: None,
            bold: false,
            italic: false,
            underline: false,
            dim: false,
        }
    }

    pub fn fg(mut self, token: impl Into<TokenRef>) -> Self {
        self.fg = Some(token.into());
        self
    }

    pub fn bg(mut self, token: impl Into<TokenRef>) -> Self {
        self.bg = Some(token.into());
        self
    }

    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    pub fn dim(mut self) -> Self {
        self.dim = true;
        self
    }
}

/// GUI-future-proof rich element inside a list row (not restricted to text-only templates!).
/// TUI renders Nerd Icons, Badges, ProgressBars, and Image fallbacks;
/// future GPUI GUI renders actual textures/SVGs/thumbnails/rounded pills from the exact same IR.
#[derive(Debug, Clone)]
pub enum RowElement {
    Text(StyledSpan),
    Icon {
        glyph: IconGlyph,
        fg: Option<TokenRef>,
    },
    Badge(Badge),
    /// Flex-grow spacer separating left-aligned content from right-aligned columns.
    Spacer,
    /// Future-proof media/thumbnail element (TUI shows fallback or Kitty graphics; GUI renders image).
    Image {
        uri: Uri,
        fallback: String,
        width: u16,
        height: u16,
    },
    /// Portable progress bar (used in Job Manager & transfer rows).
    ProgressBar {
        ratio: f32,
        width: u16,
        fg: ThemeToken,
    },
}

/// Semantic row-marking state for `VirtualList` (supports committed marks & live visual selection).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RowMarkStyle {
    #[default]
    None,
    /// Committed selection mark (`Tab`, `Ctrl-a`, committed visual range).
    Marked,
    /// Live visual-select preview range (`v`).
    VisualSelect,
    /// Live visual-unset preview range (`V`).
    VisualUnset,
}

#[derive(Debug, Clone)]
pub struct ListRow {
    pub id: String,
    pub elements: Vec<RowElement>,
    pub selected: bool,
    pub marked: bool,
    pub mark_style: RowMarkStyle,
}

impl ListRow {
    pub fn from_elements(
        id: impl Into<String>,
        elements: Vec<RowElement>,
        selected: bool,
        marked: bool,
    ) -> Self {
        Self {
            id: id.into(),
            elements,
            selected,
            marked,
            mark_style: if marked {
                RowMarkStyle::Marked
            } else {
                RowMarkStyle::None
            },
        }
    }

    pub fn with_mark_style(mut self, style: RowMarkStyle) -> Self {
        self.mark_style = style;
        self.marked = style != RowMarkStyle::None;
        self
    }
}

/// Visual hint overlay hook (designed for Emacs-Meow `1..9` expand labels & jump hints).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandHint {
    pub line: usize,
    pub col: usize,
    pub label: char,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelectionRange {
    pub start_line: usize,
    pub start_col: usize,
    pub end_line: usize,
    pub end_col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GutterMarkKind {
    Added,
    Modified,
    DeletedAbove,
    DeletedBelow,
}

/// Portable render snapshot of an embedded `glyphst-edit` text input or code editor.
#[derive(Debug, Clone)]
pub struct EditorRenderData {
    pub lines: Vec<String>,
    pub scroll_row: usize,
    pub scroll_col: usize,
    pub cursor: (usize, usize),
    pub extra_cursors: Vec<(usize, usize)>,
    pub cursor_shape: CursorShape,
    pub selections: Vec<TextSelectionRange>,
    /// Optional secondary selection range (e.g., Emacs-Meow Grab region).
    pub secondary_selection: Option<TextSelectionRange>,
    /// Per-line highlight spans: `(start_char_col, end_char_col, ThemeToken)`.
    pub highlights: Vec<Vec<(usize, usize, ThemeToken)>>,
    /// Per-line semantic gutter decorations (e.g. Git diff hunks, future LSP diagnostics).
    pub gutter_marks: Vec<(usize, GutterMarkKind)>,
    pub hints: Vec<ExpandHint>,
    pub mode_label: String,
    pub mode_token: ThemeToken,
    pub single_line: bool,
    pub show_line_numbers: bool,
    pub soft_wrap: bool,
    pub prompt: Option<String>,
    pub placeholder: Option<String>,
    pub focused: bool,
}

/// Canonical line-number digit width shared identically by `EditorView` and `PagerView`
/// so switching between Pager and Editor (`e` / `q`) never shifts code columns horizontally.
pub fn line_number_digits(line_count: usize) -> usize {
    line_count.max(1).to_string().len().max(3)
}

/// Canonical total line-number gutter width in cells (`" {:>digits$} │ "` => `digits + 4`).
pub fn line_gutter_width(line_count: usize) -> usize {
    line_number_digits(line_count) + 4
}

#[derive(Debug, Clone)]
pub struct UiChild {
    pub constraint: LayoutSize,
    pub node: UiNode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutSize {
    Fill(u16),
    Fixed(u16),
    Percent(u16),
}

/// Multi-column key/value grid cell (used by full-width Emacs-style `WhichKeyPlugin` & dashboards).
#[derive(Debug, Clone)]
pub struct GridCell {
    pub key: String,
    pub label: String,
    pub accent: ThemeToken,
}

/// Full-width dock panel contributed by an independent `GlobalPluginHook` (e.g., `WhichKeyPlugin`).
#[derive(Debug, Clone)]
pub struct DockOverlay {
    pub plugin_id: String,
    pub title: String,
    pub height: u16,
    pub node: UiNode,
}

/// Run-length encoded styled span inside an embedded `UiNode::Terminal` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSpan {
    pub text: String,
    pub fg: Option<ColorSpec>,
    pub bg: Option<ColorSpec>,
    pub bold: bool,
    pub italic: bool,
    pub dim: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub inverse: bool,
}

/// Frontend-agnostic render snapshot of an embedded VT terminal emulator (e.g. `libghostty-vt`).
#[derive(Debug, Clone)]
pub struct TerminalRenderData {
    pub cols: u16,
    pub rows: u16,
    pub lines: Vec<Vec<TerminalSpan>>,
    pub cursor: Option<(u16, u16)>,
    pub cursor_shape: CursorShape,
    pub scrollback_offset: usize,
    pub is_alt_screen: bool,
    pub focused: bool,
    pub default_fg: Option<ColorSpec>,
    pub default_bg: Option<ColorSpec>,
    pub bg: Option<TokenRef>,
    pub border: Option<TokenRef>,
    pub title: Option<String>,
}

/// Frontend-agnostic declarative UI IR (GPUI-inspired fluent builder).
/// Plugins build `UiNode` trees styled exclusively with semantic `ThemeToken`s.
#[derive(Debug, Clone)]
pub enum UiNode {
    Container {
        axis: Axis,
        children: Vec<UiChild>,
        bg: Option<TokenRef>,
        border: Option<TokenRef>,
        title: Option<String>,
        border_bottom_left: Option<String>,
        border_bottom_right: Option<String>,
        key_context: Vec<(String, String)>,
        focus_id: Option<FocusId>,
    },
    Split {
        axis: Axis,
        ratios: Vec<u16>,
        children: Vec<UiNode>,
    },
    VirtualList {
        items: Vec<ListRow>,
        scroll_offset: usize,
        active: bool,
        empty_text: String,
        bg: Option<TokenRef>,
        border: Option<TokenRef>,
        title: Option<String>,
    },
    RichText {
        lines: Vec<Vec<StyledSpan>>,
        scroll_offset: usize,
        wrap: bool,
        bg: Option<TokenRef>,
        border: Option<TokenRef>,
        title: Option<String>,
    },
    TextEditor(EditorRenderData),
    SectionHeader {
        title: String,
        count: Option<usize>,
        collapsed: bool,
    },
    Grid {
        columns: usize,
        cells: Vec<GridCell>,
        bg: Option<TokenRef>,
        border: Option<TokenRef>,
        title: Option<String>,
    },
    /// Frontend-agnostic image preview node (TUI renders Kitty/Sixel/iTerm2/Halfblocks; GUI renders native texture).
    Image {
        uri: Uri,
        caption: Option<String>,
        fallback: Vec<Vec<StyledSpan>>,
        /// Optional nearby image URIs the frontend may proactively preload in the background.
        preload: Vec<Uri>,
        bg: Option<TokenRef>,
        border: Option<TokenRef>,
        title: Option<String>,
    },
    /// Frontend-agnostic embedded terminal cell-grid snapshot (backed by `libghostty-vt`).
    Terminal(Arc<TerminalRenderData>),
    /// Transparent hit-test wrapper tagging a subtree for frontend-agnostic mouse scroll routing.
    ScrollRegion {
        id: String,
        child: Box<UiNode>,
    },
    Empty,
}

impl UiNode {
    /// Wrap this UI subtree in a named [`UiNode::ScrollRegion`] for mouse scroll hit-testing.
    pub fn with_scroll_id(self, id: impl Into<String>) -> Self {
        UiNode::ScrollRegion {
            id: id.into(),
            child: Box::new(self),
        }
    }

    /// Peel off any outer [`UiNode::ScrollRegion`] wrapper(s) to inspect the underlying UI node.
    pub fn unwrap_scroll_region(&self) -> &UiNode {
        let mut cur = self;
        while let UiNode::ScrollRegion { child, .. } = cur {
            cur = child;
        }
        cur
    }
}

pub fn row() -> ContainerBuilder {
    ContainerBuilder::new(Axis::Horizontal)
}

pub fn col() -> ContainerBuilder {
    ContainerBuilder::new(Axis::Vertical)
}

pub struct ContainerBuilder {
    axis: Axis,
    children: Vec<UiChild>,
    bg: Option<TokenRef>,
    border: Option<TokenRef>,
    title: Option<String>,
    border_bottom_left: Option<String>,
    border_bottom_right: Option<String>,
    key_context: Vec<(String, String)>,
    focus_id: Option<FocusId>,
}

impl ContainerBuilder {
    pub fn new(axis: Axis) -> Self {
        Self {
            axis,
            children: Vec::new(),
            bg: None,
            border: None,
            title: None,
            border_bottom_left: None,
            border_bottom_right: None,
            key_context: Vec::new(),
            focus_id: None,
        }
    }

    pub fn bg(mut self, token: impl Into<TokenRef>) -> Self {
        self.bg = Some(token.into());
        self
    }

    pub fn border(mut self, token: impl Into<TokenRef>) -> Self {
        self.border = Some(token.into());
        self
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn border_bottom_left(mut self, text: impl Into<String>) -> Self {
        self.border_bottom_left = Some(text.into());
        self
    }

    pub fn border_bottom_right(mut self, text: impl Into<String>) -> Self {
        self.border_bottom_right = Some(text.into());
        self
    }

    pub fn key_context(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.key_context.push((k.into(), v.into()));
        self
    }

    pub fn track_focus(mut self, focus: FocusId) -> Self {
        self.focus_id = Some(focus);
        self
    }

    pub fn child(mut self, node: UiNode) -> Self {
        self.children.push(UiChild {
            constraint: LayoutSize::Fill(1),
            node,
        });
        self
    }

    pub fn child_fixed(mut self, size: u16, node: UiNode) -> Self {
        self.children.push(UiChild {
            constraint: LayoutSize::Fixed(size),
            node,
        });
        self
    }

    pub fn child_pct(mut self, pct: u16, node: UiNode) -> Self {
        self.children.push(UiChild {
            constraint: LayoutSize::Percent(pct),
            node,
        });
        self
    }

    pub fn build(self) -> UiNode {
        UiNode::Container {
            axis: self.axis,
            children: self.children,
            bg: self.bg,
            border: self.border,
            title: self.title,
            border_bottom_left: self.border_bottom_left,
            border_bottom_right: self.border_bottom_right,
            key_context: self.key_context,
            focus_id: self.focus_id,
        }
    }
}
