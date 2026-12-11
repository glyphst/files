use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

/// Strongly-named action identifier (e.g., `"nav.down"`, `"files.rename"`, `"editor.save"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ActionId(pub String);

impl ActionId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ActionId {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for ActionId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for ActionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Concrete invocation dispatched along the focus tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionInvocation {
    pub id: ActionId,
    pub args: Value,
}

impl ActionInvocation {
    pub fn new(id: impl Into<ActionId>) -> Self {
        Self {
            id: id.into(),
            args: Value::Null,
        }
    }

    pub fn with_args(id: impl Into<ActionId>, args: Value) -> Self {
        Self {
            id: id.into(),
            args,
        }
    }
}

/// Introspectable metadata for Command Palette, Key Inspector (`?`), and future IPC/MCP.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionMeta {
    pub id: ActionId,
    pub description: String,
    pub category: String,
}

/// Canonical Universal Action Vocabulary shared across all plugins for consistent muscle memory.
pub mod universal {
    pub const NAV_UP: &str = "nav.up";
    pub const NAV_DOWN: &str = "nav.down";
    pub const NAV_LEFT: &str = "nav.left";
    pub const NAV_RIGHT: &str = "nav.right";
    pub const NAV_TOP: &str = "nav.top";
    pub const NAV_BOTTOM: &str = "nav.bottom";
    pub const NAV_PAGE_UP: &str = "nav.page_up";
    pub const NAV_PAGE_DOWN: &str = "nav.page_down";

    pub const SELECT_TOGGLE: &str = "select.toggle";
    pub const SELECT_ALL: &str = "select.all";
    pub const SELECT_INVERT: &str = "select.invert";
    pub const SELECT_CLEAR: &str = "select.clear";

    pub const ITEM_OPEN: &str = "item.open";
    pub const ITEM_OPEN_SPLIT: &str = "item.open_split";
    pub const ITEM_EDIT: &str = "item.edit";
    pub const ITEM_YANK: &str = "item.yank";
    pub const ITEM_CUT: &str = "item.cut";
    pub const ITEM_PASTE: &str = "item.paste";
    pub const ITEM_TRASH: &str = "item.trash";
    pub const ITEM_DELETE: &str = "item.delete";
    pub const ITEM_CREATE: &str = "item.create";
    pub const ITEM_RENAME: &str = "item.rename";
    pub const ITEM_REFRESH: &str = "item.refresh";

    pub const SEARCH_START: &str = "search.start";
    pub const SEARCH_NEXT: &str = "search.next";
    pub const SEARCH_PREV: &str = "search.prev";
    pub const FILTER_START: &str = "filter.start";
    pub const CONTEXT_MENU_OPEN: &str = "menu.context";

    pub const HELP_WHICH_KEY: &str = "help.which_key";
    pub const CMD_PALETTE: &str = "cmd.palette";

    // Modernized Emacs Buffer & Window management
    pub const BUFFER_SWITCH: &str = "buffer.switch";
    pub const BUFFER_PREV: &str = "buffer.prev";
    pub const BUFFER_NEXT: &str = "buffer.next";
    pub const BUFFER_KILL: &str = "buffer.kill";

    pub const PANE_SPLIT_H: &str = "pane.split_h";
    pub const PANE_SPLIT_V: &str = "pane.split_v";
    pub const PANE_CLOSE: &str = "pane.close";
    pub const PANE_ZOOM: &str = "pane.zoom";
    pub const PANE_LAYOUT_UNDO: &str = "pane.layout_undo";
    pub const PANE_FOCUS_LEFT: &str = "pane.focus_left";
    pub const PANE_FOCUS_RIGHT: &str = "pane.focus_right";
    pub const PANE_FOCUS_UP: &str = "pane.focus_up";
    pub const PANE_FOCUS_DOWN: &str = "pane.focus_down";

    // Yazi / Emacs tab-bar Workspace Tabs
    pub const TAB_NEW: &str = "tab.new";
    pub const TAB_CLOSE: &str = "tab.close";
    pub const TAB_NEXT: &str = "tab.next";
    pub const TAB_PREV: &str = "tab.prev";
    pub const TAB_SELECT: &str = "tab.select";

    // Background Job Manager
    pub const JOBS_OPEN: &str = "jobs.open";

    // Chrome customization toggles (global status line vs per-pane borders/mode lines)
    pub const CHROME_TOGGLE_GLOBAL_STATUS: &str = "chrome.toggle_global_status";
    pub const CHROME_TOGGLE_PANE_BORDERS: &str = "chrome.toggle_pane_borders";
    pub const CHROME_TOGGLE_PANE_MODE_LINE: &str = "chrome.toggle_pane_mode_line";

    pub const VIEW_QUIT: &str = "view.quit";
    pub const VIEW_FORCE_QUIT: &str = "view.force_quit";

    pub const EDIT_SWITCH_SCHEME: &str = "edit.switch_scheme";
    pub const THEME_CYCLE: &str = "theme.cycle";
    pub const THEME_TOGGLE_TRANSPARENT: &str = "theme.toggle_transparent";
    pub const APP_HOME: &str = "app.home";
    pub const APP_RELOAD: &str = "app.reload";
    pub const APP_QUIT: &str = "app.quit";
    pub const APP_FORCE_QUIT: &str = "app.force_quit";
    pub const APP_QUIT_NO_CWD: &str = "app.quit_no_cwd";
}

/// Declarative Magit-style Transient Dock specification (flags + grouped suffix actions).
#[derive(Debug, Clone)]
pub struct TransientSpec {
    pub id: String,
    pub title: String,
    pub flags: Vec<TransientFlag>,
    pub actions: Vec<TransientAction>,
}

impl TransientSpec {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            flags: Vec::new(),
            actions: Vec::new(),
        }
    }

    pub fn flag(mut self, flag: TransientFlag) -> Self {
        self.flags.push(flag);
        self
    }

    pub fn action(mut self, action: TransientAction) -> Self {
        self.actions.push(action);
        self
    }
}

#[derive(Debug, Clone)]
pub struct TransientFlag {
    pub key: String,
    pub flag: String,
    pub description: String,
    pub enabled: bool,
}

impl TransientFlag {
    pub fn new(
        key: impl Into<String>,
        flag: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            flag: flag.into(),
            description: description.into(),
            enabled: false,
        }
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

#[derive(Debug, Clone)]
pub struct TransientAction {
    pub key: String,
    pub description: String,
    pub action: ActionId,
    pub args: Value,
    pub section: Option<String>,
    pub danger: bool,
}

impl TransientAction {
    pub fn new(
        key: impl Into<String>,
        description: impl Into<String>,
        action: impl Into<ActionId>,
    ) -> Self {
        Self {
            key: key.into(),
            description: description.into(),
            action: action.into(),
            args: Value::Null,
            section: None,
            danger: false,
        }
    }

    pub fn with_args(mut self, args: Value) -> Self {
        self.args = args;
        self
    }

    pub fn section(mut self, section: impl Into<String>) -> Self {
        self.section = Some(section.into());
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// Candidate row inside a plugin-driven Vertico / Orderless fuzzy picker.
#[derive(Debug, Clone)]
pub struct PickerItem {
    pub primary: String,
    pub tag: String,
    pub detail: String,
    pub active_mark: bool,
    pub action: ActionInvocation,
}

impl PickerItem {
    pub fn new(
        primary: impl Into<String>,
        tag: impl Into<String>,
        detail: impl Into<String>,
        action: ActionInvocation,
    ) -> Self {
        Self {
            primary: primary.into(),
            tag: tag.into(),
            detail: detail.into(),
            active_mark: false,
            action,
        }
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active_mark = active;
        self
    }
}

/// Specification for a generic bottom Vertico Minibuffer fuzzy picker (Orderless-compatible).
#[derive(Debug, Clone)]
pub struct PickerSpec {
    pub title: String,
    pub prompt: String,
    pub placeholder: String,
    pub items: Vec<PickerItem>,
    /// Optional action dispatched with `{"input": <raw text>}` when submitting text with no matching item.
    pub fallback_action: Option<ActionId>,
}
