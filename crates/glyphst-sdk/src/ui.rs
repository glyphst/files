use crate::theme::{ThemeToken, TokenRef};
use crate::vfs::Badge;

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

#[derive(Debug, Clone)]
pub struct ListRow {
    pub id: String,
    pub primary: String,
    pub secondary: Option<String>,
    pub icon: Option<String>,
    pub badges: Vec<Badge>,
    pub selected: bool,
    pub marked: bool,
    pub fg: Option<TokenRef>,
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

/// Portable render snapshot of an embedded `glyphst-edit` text input or code editor.
/// Rendered identically by Ratatui TUI today and GPUI GUI in the future.
#[derive(Debug, Clone)]
pub struct EditorRenderData {
    pub lines: Vec<String>,
    pub scroll_row: usize,
    pub scroll_col: usize,
    pub cursor: (usize, usize),
    pub extra_cursors: Vec<(usize, usize)>,
    pub cursor_shape: CursorShape,
    pub selections: Vec<TextSelectionRange>,
    /// Per-line highlight spans: `(start_char_col, end_char_col, ThemeToken)`.
    pub highlights: Vec<Vec<(usize, usize, ThemeToken)>>,
    pub hints: Vec<ExpandHint>,
    pub mode_label: String,
    pub mode_token: ThemeToken,
    pub single_line: bool,
    pub show_line_numbers: bool,
    pub prompt: Option<String>,
    pub placeholder: Option<String>,
    pub focused: bool,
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
    Empty,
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
            key_context: self.key_context,
            focus_id: self.focus_id,
        }
    }
}
