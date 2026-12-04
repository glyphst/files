use crate::action::{ActionId, ActionInvocation};
use crate::icons::IconGlyph;
use crate::uri::Uri;
use crate::vfs::VfsEntry;
use serde_json::Value;

/// Context passed to registered context-menu contributors so plugins & user Rust config
/// can conditionally show/hide menu entries based on hovered file, directory, scheme, or marks.
#[derive(Debug, Clone)]
pub struct MenuContext {
    pub view_type: String,
    pub current_uri: Uri,
    pub entry: Option<VfsEntry>,
    pub marked_count: usize,
    pub extra: Value,
}

#[derive(Debug, Clone)]
pub struct ContextMenuItem {
    pub id: String,
    pub label: String,
    pub key_hint: Option<char>,
    pub icon: Option<IconGlyph>,
    pub action: ActionInvocation,
    pub danger: bool,
    pub separator_after: bool,
}

impl ContextMenuItem {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        action: impl Into<ActionId>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            key_hint: None,
            icon: None,
            action: ActionInvocation::new(action),
            danger: false,
            separator_after: false,
        }
    }

    pub fn with_args(mut self, args: Value) -> Self {
        self.action.args = args;
        self
    }

    pub fn key(mut self, c: char) -> Self {
        self.key_hint = Some(c);
        self
    }

    pub fn icon(mut self, glyph: IconGlyph) -> Self {
        self.icon = Some(glyph);
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn separator_after(mut self) -> Self {
        self.separator_after = true;
        self
    }
}

/// Portable context menu rendered by the Shell (TUI popup today, native/GPUI popover tomorrow).
#[derive(Debug, Clone)]
pub struct ContextMenuSpec {
    pub title: String,
    pub items: Vec<ContextMenuItem>,
}

/// Dynamic contributor invoked when a context menu opens.
pub type ContextMenuContributor =
    Box<dyn Fn(&MenuContext) -> Vec<ContextMenuItem> + Send + Sync + 'static>;
