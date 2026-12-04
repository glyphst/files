use crate::action::{ActionInvocation, ActionMeta, TransientSpec};
use crate::input::KeyStroke;
use crate::keymap::{KeyContext, KeymapBuilder};
use crate::theme::ThemeToken;
use crate::ui::{Axis, FocusId, UiNode};
use crate::uri::Uri;
use crate::vfs::{Badge, MetadataFetcher, VfsEntry, VfsProvider};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PaneId(pub u64);

/// Outcome when routing a keystroke to an embedded `EditTarget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditRouteOutcome {
    /// Keystroke was consumed by the editor (e.g., typed char, cursor move, pending chord).
    Consumed,
    /// Single-line prompt submitted with its current text value.
    Submitted(String),
    /// Single-line prompt or modal edit cancelled (e.g., Esc in single-line prompt).
    Cancelled,
    /// Keystroke was not handled by the edit scheme; bubble upward to plugin/shell!
    Unhandled,
}

/// Trait implemented by `glyphst-edit::TextEditorState` so `glyphst-core` can
/// dispatch keys cleanly to ANY plugin's active text input or editor without tight coupling.
pub trait EditTarget {
    fn handle_key(&mut self, key: KeyStroke) -> EditRouteOutcome;
    fn mode_name(&self) -> &str;
    fn mode_token(&self) -> ThemeToken;
    fn scheme_id(&self) -> &str;
    fn pending_hud(&self) -> Option<String>;
    fn is_single_line(&self) -> bool;
    fn is_insert_like(&self) -> bool;
    fn switch_scheme_by_id(&mut self, scheme_id: &str) -> bool;
}

/// Cross-plugin events broadcast over the Core Kernel EventBus.
#[derive(Debug, Clone)]
pub enum AppEvent {
    VfsInvalidated { uri: Uri },
    BufferSaved { uri: Uri },
    PaneFocused { pane_id: PaneId, uri: Uri },
    EditSchemeChanged { scheme_id: String },
    BadgesUpdated {
        parent: Uri,
        updates: Vec<(Uri, Vec<Badge>)>,
    },
    Custom {
        kind: String,
        payload: Value,
    },
}

/// Async task messages delivered back to the requesting `PluginView::on_message`.
pub enum ViewMessage {
    VfsListResult {
        tag: String,
        uri: Uri,
        result: Result<Vec<VfsEntry>, String>,
    },
    VfsReadResult {
        tag: String,
        uri: Uri,
        result: Result<Vec<u8>, String>,
    },
    VfsWriteResult {
        tag: String,
        uri: Uri,
        result: Result<(), String>,
    },
    VfsOpResult {
        tag: String,
        result: Result<String, String>,
    },
    BadgesReady {
        parent: Uri,
        updates: Vec<(Uri, Vec<Badge>)>,
    },
    Custom(Box<dyn Any + Send>),
}

/// Background async requests a `PluginView` can enqueue on the Kernel scheduler.
pub enum TaskRequest {
    ListDir {
        pane_id: PaneId,
        tag: String,
        uri: Uri,
    },
    ReadFile {
        pane_id: PaneId,
        tag: String,
        uri: Uri,
    },
    WriteFile {
        pane_id: PaneId,
        tag: String,
        uri: Uri,
        data: Vec<u8>,
    },
    CreateFile {
        pane_id: PaneId,
        tag: String,
        uri: Uri,
    },
    CreateDir {
        pane_id: PaneId,
        tag: String,
        uri: Uri,
    },
    Remove {
        pane_id: PaneId,
        tag: String,
        uri: Uri,
    },
    Rename {
        pane_id: PaneId,
        tag: String,
        from: Uri,
        to: Uri,
    },
    Copy {
        pane_id: PaneId,
        tag: String,
        from: Uri,
        to: Uri,
    },
    RunFuture {
        pane_id: PaneId,
        future: Pin<Box<dyn Future<Output = ViewMessage> + Send>>,
    },
}

/// Side-effect commands emitted by a `PluginView` toward the Core Workspace Shell.
pub enum ViewCommand {
    OpenUri {
        uri: Uri,
        preferred_view: Option<String>,
        split: Option<Axis>,
    },
    ReplacePaneUri {
        pane_id: PaneId,
        uri: Uri,
        preferred_view: Option<String>,
    },
    SetStatus(String),
    SetError(String),
    EmitEvent(AppEvent),
    OpenTransient(TransientSpec),
    Task(TaskRequest),
}

/// Mutable helper passed to `PluginView` handlers for scheduling async tasks and shell commands.
pub struct ViewCtx {
    pub pane_id: PaneId,
    pub active_edit_scheme: String,
    commands: Vec<ViewCommand>,
}

impl ViewCtx {
    pub fn new(pane_id: PaneId, active_edit_scheme: String) -> Self {
        Self {
            pane_id,
            active_edit_scheme,
            commands: Vec::new(),
        }
    }

    pub fn push(&mut self, cmd: ViewCommand) {
        self.commands.push(cmd);
    }

    pub fn open_uri(&mut self, uri: Uri, preferred_view: Option<String>, split: Option<Axis>) {
        self.commands.push(ViewCommand::OpenUri {
            uri,
            preferred_view,
            split,
        });
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.commands.push(ViewCommand::SetStatus(msg.into()));
    }

    pub fn set_error(&mut self, msg: impl Into<String>) {
        self.commands.push(ViewCommand::SetError(msg.into()));
    }

    pub fn list_dir(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::ListDir {
            pane_id: self.pane_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn read_file(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::ReadFile {
            pane_id: self.pane_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn write_file(&mut self, tag: impl Into<String>, uri: Uri, data: Vec<u8>) {
        self.commands.push(ViewCommand::Task(TaskRequest::WriteFile {
            pane_id: self.pane_id,
            tag: tag.into(),
            uri,
            data,
        }));
    }

    pub fn create_file(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::CreateFile {
            pane_id: self.pane_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn create_dir(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::CreateDir {
            pane_id: self.pane_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn remove_uri(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::Remove {
            pane_id: self.pane_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn rename_uri(&mut self, tag: impl Into<String>, from: Uri, to: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::Rename {
            pane_id: self.pane_id,
            tag: tag.into(),
            from,
            to,
        }));
    }

    pub fn copy_uri(&mut self, tag: impl Into<String>, from: Uri, to: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::Copy {
            pane_id: self.pane_id,
            tag: tag.into(),
            from,
            to,
        }));
    }

    pub fn into_commands(self) -> Vec<ViewCommand> {
        self.commands
    }
}

/// Read-only render info passed to `PluginView::render`.
pub struct RenderCtx {
    pub pane_id: PaneId,
    pub focused: bool,
    pub viewport_width: u16,
    pub viewport_height: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionResult {
    Handled,
    Ignored,
}

/// Trait implemented by every plugin-owned custom UI pane (Miller, Editor, Git, Mail, etc.).
pub trait PluginView: Send {
    fn view_type(&self) -> &'static str;
    fn title(&self) -> String;
    fn uri(&self) -> Uri;
    fn focus_id(&self) -> FocusId;

    /// Context tags pushed onto the focus stack for context-scoped keybinding dispatch.
    fn key_context(&self) -> KeyContext;

    /// Status bar mode indicator `(label, semantic color token)`.
    fn mode_badge(&self) -> (String, ThemeToken);

    /// Render a frontend-agnostic declarative `UiNode` tree.
    fn render(&self, ctx: &RenderCtx) -> UiNode;

    /// Handle a dispatched action; return `Ignored` to bubble upward to the Workspace Shell.
    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult;

    /// Receive async background task results (VFS listings, file reads, badges, etc.).
    fn on_message(&mut self, _msg: ViewMessage, _ctx: &mut ViewCtx) {}

    /// React to global kernel events (e.g., edit scheme changed, buffer saved).
    fn on_event(&mut self, _event: &AppEvent, _ctx: &mut ViewCtx) {}

    /// If this view currently has a focused text input or editor, expose it for shared `glyphst-edit` routing.
    fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
        None
    }

    /// Called by the kernel when a focused inline prompt inside this view submits or cancels.
    fn on_editor_submitted(&mut self, _text: String, _ctx: &mut ViewCtx) {}
    fn on_editor_cancelled(&mut self, _ctx: &mut ViewCtx) {}
}

/// Factory registered by plugins to instantiate views for matching URIs.
pub trait ViewFactory: Send + Sync {
    fn view_type(&self) -> &'static str;
    /// Priority score if this factory can open `uri` (higher wins; `None` = cannot open).
    fn supports_uri(&self, uri: &Uri, is_dir_hint: Option<bool>) -> Option<u32>;
    fn create(
        &self,
        uri: Uri,
        focus_id: FocusId,
        edit_scheme: &str,
        ctx: &mut ViewCtx,
    ) -> Box<dyn PluginView>;
}

/// Registrar interface exposed to `AppPlugin::build` (Bevy-style modular composition).
pub trait PluginRegistrar {
    fn register_vfs(&mut self, provider: Arc<dyn VfsProvider>);
    fn register_fetcher(&mut self, fetcher: Arc<dyn MetadataFetcher>);
    fn register_view_factory(&mut self, factory: Arc<dyn ViewFactory>);
    fn register_action(&mut self, meta: ActionMeta);
    fn register_keybindings(&mut self, plugin_id: &'static str, f: Box<dyn FnOnce(&mut KeymapBuilder)>);
}

/// Top-level modular plugin trait (Bevy-inspired).
pub trait AppPlugin: Send + Sync + 'static {
    fn id(&self) -> &'static str;
    fn build(&self, reg: &mut dyn PluginRegistrar);
}

/// Tuple ergonomics so users can write `.add_plugins((MillerPlugin::default(), EditorPlugin::default()))`.
pub trait PluginGroup {
    fn register_all(self, reg: &mut dyn PluginRegistrar);
}

impl<P: AppPlugin> PluginGroup for P {
    fn register_all(self, reg: &mut dyn PluginRegistrar) {
        self.build(reg);
    }
}

macro_rules! impl_plugin_group_tuple {
    ($($name:ident : $idx:tt),+) => {
        impl<$($name: AppPlugin),+> PluginGroup for ($($name,)+) {
            fn register_all(self, reg: &mut dyn PluginRegistrar) {
                $(self.$idx.build(reg);)+
            }
        }
    };
}

impl_plugin_group_tuple!(P0: 0);
impl_plugin_group_tuple!(P0: 0, P1: 1);
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2);
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2, P3: 3);
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2, P3: 3, P4: 4);
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2, P3: 3, P4: 4, P5: 5);
