use crate::action::{ActionInvocation, ActionMeta, PickerSpec, TransientSpec};
use crate::completion::CompletionMatcher;
use crate::icons::TerminalCaps;
use crate::input::{KeyStroke, ScrollEvent};
use crate::job::{CancelFlag, JobId, JobRecord};
use crate::keymap::{KeyContext, KeymapBuilder};
use crate::menu::{ContextMenuContributor, ContextMenuSpec, MenuContext};
use crate::picker::{PickerLayoutResolver, PickerSession};
use crate::theme::ThemeToken;
use crate::ui::{
    AppEntry, DockOverlay, EditorRenderData, FocusId, GutterMarkKind, ShellChromeConfig, UiNode,
};
use crate::uri::Uri;
use crate::vfs::{
    Badge, ClipboardOp, FileClipboardState, LineDecorationFetcher, MetadataFetcher, VfsClient,
    VfsEntry, VfsProvider,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

/// Workspace Tab identifier (Emacs `tab-bar` / Yazi Tabs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TabId(pub u64);

/// Viewport slot inside the tiling window tree (Emacs Window).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WindowId(pub u64);

/// Independent live view instance that can be displayed in any window and outlives window closure (Emacs Buffer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BufferId(pub u64);

/// Backwards-compatible alias where callers refer to a window/pane slot.
pub type PaneId = WindowId;

/// Controls whether opening a URI pushes a buffer on top of the active window (Emacs flow) or splits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OpenTarget {
    /// Push the new buffer on top of the active window's history stack (pop back with `Alt-[` / `Space b p`).
    #[default]
    SameWindow,
    /// Open in a new side-by-side split window.
    SplitHorizontal,
    /// Open in a new stacked split window.
    SplitVertical,
}

/// Outcome when routing a keystroke to an embedded `EditTarget`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditRouteOutcome {
    Consumed,
    Submitted(String),
    Cancelled,
    Unhandled,
}

/// Trait implemented by `glyphst-edit::TextEditorState` so `glyphst-core` can
/// dispatch keys cleanly to ANY plugin's active text input or editor.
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
    WindowFocused { window_id: WindowId, buffer_id: BufferId, uri: Uri },
    /// Emitted when a view changes its active directory (e.g. `FilesView` navigation or Terminal OSC 7).
    DirectoryChanged { buffer_id: BufferId, uri: Uri },
    EditSchemeChanged { scheme_id: String },
    BadgesUpdated {
        parent: Uri,
        updates: Vec<(Uri, Vec<Badge>)>,
    },
    /// Emitted when a multi-stroke key chord is waiting for continuation (consumed by `WhichKeyPlugin`!).
    ChordPending {
        prefix: Vec<KeyStroke>,
        hints: Vec<(KeyStroke, String)>,
    },
    /// Emitted when a pending key chord resolves or cancels.
    ChordCleared,
    /// Emitted whenever a background job changes state.
    JobUpdated(JobRecord),
    Custom {
        kind: String,
        payload: Value,
    },
}

/// Async task messages delivered back to the owning `BufferId`'s `PluginView::on_message`.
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
    /// Delivered when async per-line gutter decorators (e.g. Git diff hunks) finish for `uri`.
    LineDecorationsReady {
        uri: Uri,
        marks: Vec<(usize, GutterMarkKind)>,
    },
    /// Delivered internally when an editable virtual buffer's `on_save` hook succeeds.
    VirtualSaveApplied {
        uri: Uri,
        outcome: VirtualSaveOutcome,
    },
    /// Global/background task completion applied directly by the Kernel (status/error + events).
    TaskOutcome(TaskOutcome),
    Custom(Box<dyn Any + Send>),
}

/// Outcome emitted by a global or background task for Kernel-level status & event delivery.
#[derive(Debug, Clone, Default)]
pub struct TaskOutcome {
    pub status: Option<String>,
    pub error: Option<String>,
    pub events: Vec<AppEvent>,
    /// Optional follow-up commands executed by the Kernel (e.g., opening a Vertico picker or scratch buffer).
    pub open_picker: Option<PickerSpec>,
    pub open_scratch: Option<(String, String, OpenTarget)>,
    /// When `true`, dismisses & kills the owning ephemeral/virtual buffer (e.g., after sending an email).
    pub close_buffer: bool,
}

/// Outcome returned by an editable virtual buffer's `on_save` commit handler.
#[derive(Debug, Clone, Default)]
pub struct VirtualSaveOutcome {
    pub status: Option<String>,
    pub close_buffer: bool,
    pub events: Vec<AppEvent>,
}

/// Async commit handler executed when a user saves (`Ctrl-s`) a Plan 9 virtual buffer.
pub type VirtualSaveFuture =
    Pin<Box<dyn Future<Output = Result<VirtualSaveOutcome, String>> + Send>>;
pub type VirtualSaveHandler =
    Arc<dyn Fn(String, Arc<dyn VfsClient>) -> VirtualSaveFuture + Send + Sync>;

/// Specification for opening a Plan 9 virtual/scratch buffer (read-only or editable with save hook).
pub struct VirtualBufferSpec {
    pub name: String,
    pub content: String,
    pub preferred_view: Option<String>,
    pub target: OpenTarget,
    /// When `true`, dismissing via `view.quit` / `view.force_quit` automatically kills the buffer
    /// and removes its backing `scratch:///` entry.
    pub ephemeral: bool,
    pub on_save: Option<VirtualSaveHandler>,
}

/// Boxed cancellable async job factory registered with `TaskRequest::RunJob`.
pub type JobFuture = Pin<Box<dyn Future<Output = Result<ViewMessage, String>> + Send>>;
pub type JobTaskFn = Box<dyn FnOnce(JobId, CancelFlag) -> JobFuture + Send>;

/// Silent async VFS task (e.g., pluggable previewers) that does not spam `JobManager`.
pub type VfsTaskFuture = Pin<Box<dyn Future<Output = ViewMessage> + Send>>;
pub type VfsTaskFn = Box<dyn FnOnce(Arc<dyn VfsClient>) -> VfsTaskFuture + Send>;

/// Multi-message channel handle passed to streaming background tasks (e.g., progressive scanners, PTY readers).
#[derive(Clone)]
pub struct StreamSender {
    send_fn: Arc<dyn Fn(ViewMessage) -> bool + Send + Sync>,
}

impl StreamSender {
    pub fn new(f: impl Fn(ViewMessage) -> bool + Send + Sync + 'static) -> Self {
        Self {
            send_fn: Arc::new(f),
        }
    }

    pub fn send(&self, msg: ViewMessage) -> bool {
        (self.send_fn)(msg)
    }
}

/// Boxed streaming async task returning an optional completion summary string.
pub type StreamFuture = Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>>;
pub type StreamTaskFn =
    Box<dyn FnOnce(Option<JobId>, CancelFlag, StreamSender) -> StreamFuture + Send>;

/// Background async requests a `PluginView` can enqueue on the Kernel scheduler.
/// Long-running mutations (`WriteFile`, `Copy`, `Remove`, `Trash`, `Rename`, `RunJob`) are tracked in `JobManager`.
pub enum TaskRequest {
    ListDir {
        buffer_id: BufferId,
        tag: String,
        uri: Uri,
    },
    ReadFile {
        buffer_id: BufferId,
        tag: String,
        uri: Uri,
    },
    WriteFile {
        buffer_id: BufferId,
        tag: String,
        uri: Uri,
        data: Vec<u8>,
    },
    CreateFile {
        buffer_id: BufferId,
        tag: String,
        uri: Uri,
    },
    CreateDir {
        buffer_id: BufferId,
        tag: String,
        uri: Uri,
    },
    Remove {
        buffer_id: BufferId,
        tag: String,
        uri: Uri,
    },
    Trash {
        buffer_id: BufferId,
        tag: String,
        uri: Uri,
    },
    Rename {
        buffer_id: BufferId,
        tag: String,
        from: Uri,
        to: Uri,
    },
    Copy {
        buffer_id: BufferId,
        tag: String,
        from: Uri,
        to: Uri,
    },
    /// Generic tracked background job with cooperative cancellation support.
    RunJob {
        buffer_id: BufferId,
        title: String,
        category: String,
        cancellable: bool,
        task: JobTaskFn,
    },
    /// Lightweight background VFS task (e.g. pluggable previewers) without creating a `JobRecord`.
    RunVfsTask {
        buffer_id: BufferId,
        task: VfsTaskFn,
    },
    /// Streaming background task emitting multiple `ViewMessage`s over time via `StreamSender`.
    /// When `title` is `Some`, also registers a cancellable `JobRecord` in `JobManager`.
    RunStream {
        buffer_id: BufferId,
        title: Option<String>,
        category: String,
        cancellable: bool,
        task: StreamTaskFn,
    },
    /// Re-run registered `LineDecorationFetcher`s (e.g. Git diff gutter bars) for `uri`.
    FetchLineDecorations {
        buffer_id: BufferId,
        uri: Uri,
    },
}

/// Side-effect commands emitted by a `PluginView` toward the Core Workspace Shell.
pub enum ViewCommand {
    OpenUri {
        uri: Uri,
        preferred_view: Option<String>,
        target: OpenTarget,
        line: Option<usize>,
    },
    /// Open an in-memory read-only scratch buffer (e.g., XMonad reload compiler diagnostics).
    OpenScratchBuffer {
        title: String,
        content: String,
        language: Option<String>,
        target: OpenTarget,
    },
    /// Open an editable or read-only Plan 9 virtual buffer with optional `on_save` commit handler.
    OpenVirtualBuffer(VirtualBufferSpec),
    /// Pop the active window back to the previous buffer on its history stack (Emacs-style!).
    PopBuffer,
    /// Display an existing live buffer by `BufferId` in the current window or a new split.
    ShowBuffer {
        buffer_id: BufferId,
        target: OpenTarget,
    },
    /// Permanently kill a specific buffer by `BufferId` (invoking `PluginView::on_kill`).
    KillBuffer(BufferId),
    /// Smart view dismissal (pop back stack, or close split window; optionally kill buffer).
    DismissView {
        kill_buffer: bool,
    },
    /// Copy plain text into the host OS clipboard / OSC 52 terminal clipboard.
    CopySystemClipboard(String),
    SetStatus(String),
    SetError(String),
    EmitEvent(AppEvent),
    OpenTransient(TransientSpec),
    /// Open a bottom Vertico / Orderless fuzzy picker overlay.
    OpenPicker(PickerSpec),
    /// Open a plugin-driven live interactive Vertico / Consult picker session with async search & live preview.
    OpenLivePicker(Box<dyn PickerSession>),
    /// Request the Shell to assemble & open a context menu (combining view items + global contributors!).
    OpenContextMenu {
        base: ContextMenuSpec,
        context: MenuContext,
    },
    /// Update the Kernel-shared file clipboard (enables cross-pane and cross-tab copy/cut/paste).
    SetClipboard(FileClipboardState),
    /// Clear the Kernel-shared file clipboard (e.g., after a successful Copy/Cut+Paste).
    ClearClipboard,
    /// Dispatch a shell/plugin action (used by `home:///` App Hub to launch decoupled plugin clients).
    DispatchAction(ActionInvocation),
    Task(TaskRequest),
}

/// Mutable helper passed to `PluginView` handlers for scheduling async tasks and shell commands.
pub struct ViewCtx {
    pub buffer_id: BufferId,
    pub active_edit_scheme: String,
    pub terminal_caps: TerminalCaps,
    pub clipboard: FileClipboardState,
    /// Optional inner `(width, height)` hint for the target pane when instantiating a new view
    /// (lets PTY/terminal views open directly at the exact split pane dimensions on frame 0).
    pub viewport_hint: Option<(u16, u16)>,
    commands: Vec<ViewCommand>,
}

impl ViewCtx {
    pub fn new(buffer_id: BufferId, active_edit_scheme: String, terminal_caps: TerminalCaps) -> Self {
        Self {
            buffer_id,
            active_edit_scheme,
            terminal_caps,
            clipboard: FileClipboardState::default(),
            viewport_hint: None,
            commands: Vec::new(),
        }
    }

    pub fn with_clipboard(mut self, clipboard: FileClipboardState) -> Self {
        self.clipboard = clipboard;
        self
    }

    pub fn with_viewport_hint(mut self, width: u16, height: u16) -> Self {
        self.viewport_hint = Some((width, height));
        self
    }

    pub fn clipboard(&self) -> &FileClipboardState {
        &self.clipboard
    }

    pub fn set_clipboard(&mut self, op: ClipboardOp, uris: Vec<Uri>) {
        let state = FileClipboardState { op, uris };
        self.clipboard = state.clone();
        self.commands.push(ViewCommand::SetClipboard(state));
    }

    pub fn clear_clipboard(&mut self) {
        self.clipboard = FileClipboardState::default();
        self.commands.push(ViewCommand::ClearClipboard);
    }

    pub fn push(&mut self, cmd: ViewCommand) {
        self.commands.push(cmd);
    }

    pub fn open_uri(&mut self, uri: Uri, preferred_view: Option<String>, target: OpenTarget) {
        self.commands.push(ViewCommand::OpenUri {
            uri,
            preferred_view,
            target,
            line: None,
        });
    }

    pub fn open_uri_at_line(
        &mut self,
        uri: Uri,
        preferred_view: Option<String>,
        target: OpenTarget,
        line: usize,
    ) {
        self.commands.push(ViewCommand::OpenUri {
            uri,
            preferred_view,
            target,
            line: Some(line),
        });
    }

    pub fn pop_buffer(&mut self) {
        self.commands.push(ViewCommand::PopBuffer);
    }

    pub fn dismiss_view(&mut self, kill_buffer: bool) {
        self.commands.push(ViewCommand::DismissView { kill_buffer });
    }

    pub fn show_buffer(&mut self, buffer_id: BufferId, target: OpenTarget) {
        self.commands.push(ViewCommand::ShowBuffer { buffer_id, target });
    }

    pub fn kill_buffer(&mut self, buffer_id: BufferId) {
        self.commands.push(ViewCommand::KillBuffer(buffer_id));
    }

    pub fn open_virtual_buffer(&mut self, spec: VirtualBufferSpec) {
        self.commands.push(ViewCommand::OpenVirtualBuffer(spec));
    }

    pub fn open_scratch_buffer(
        &mut self,
        title: impl Into<String>,
        content: impl Into<String>,
        language: Option<String>,
        target: OpenTarget,
    ) {
        self.commands.push(ViewCommand::OpenScratchBuffer {
            title: title.into(),
            content: content.into(),
            language,
            target,
        });
    }

    pub fn open_transient(&mut self, spec: TransientSpec) {
        self.commands.push(ViewCommand::OpenTransient(spec));
    }

    pub fn open_picker(&mut self, spec: PickerSpec) {
        self.commands.push(ViewCommand::OpenPicker(spec));
    }

    pub fn open_live_picker(&mut self, session: Box<dyn PickerSession>) {
        self.commands.push(ViewCommand::OpenLivePicker(session));
    }

    pub fn emit_event(&mut self, event: AppEvent) {
        self.commands.push(ViewCommand::EmitEvent(event));
    }

    pub fn dispatch_action(&mut self, action: ActionInvocation) {
        self.commands.push(ViewCommand::DispatchAction(action));
    }

    pub fn run_job(
        &mut self,
        title: impl Into<String>,
        category: impl Into<String>,
        cancellable: bool,
        task: JobTaskFn,
    ) {
        self.commands.push(ViewCommand::Task(TaskRequest::RunJob {
            buffer_id: self.buffer_id,
            title: title.into(),
            category: category.into(),
            cancellable,
            task,
        }));
    }

    pub fn copy_system_clipboard(&mut self, text: impl Into<String>) {
        self.commands
            .push(ViewCommand::CopySystemClipboard(text.into()));
    }

    pub fn open_context_menu(&mut self, base: ContextMenuSpec, context: MenuContext) {
        self.commands
            .push(ViewCommand::OpenContextMenu { base, context });
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.commands.push(ViewCommand::SetStatus(msg.into()));
    }

    pub fn set_error(&mut self, msg: impl Into<String>) {
        self.commands.push(ViewCommand::SetError(msg.into()));
    }

    pub fn list_dir(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::ListDir {
            buffer_id: self.buffer_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn read_file(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::ReadFile {
            buffer_id: self.buffer_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn write_file(&mut self, tag: impl Into<String>, uri: Uri, data: Vec<u8>) {
        self.commands.push(ViewCommand::Task(TaskRequest::WriteFile {
            buffer_id: self.buffer_id,
            tag: tag.into(),
            uri,
            data,
        }));
    }

    pub fn create_file(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::CreateFile {
            buffer_id: self.buffer_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn create_dir(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::CreateDir {
            buffer_id: self.buffer_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn remove_uri(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::Remove {
            buffer_id: self.buffer_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn trash_uri(&mut self, tag: impl Into<String>, uri: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::Trash {
            buffer_id: self.buffer_id,
            tag: tag.into(),
            uri,
        }));
    }

    pub fn run_vfs_task(&mut self, task: VfsTaskFn) {
        self.commands
            .push(ViewCommand::Task(TaskRequest::RunVfsTask {
                buffer_id: self.buffer_id,
                task,
            }));
    }

    /// Spawn a silent streaming task (no `JobManager` entry; ideal for PTY output readers).
    pub fn run_stream(&mut self, category: impl Into<String>, task: StreamTaskFn) {
        self.commands
            .push(ViewCommand::Task(TaskRequest::RunStream {
                buffer_id: self.buffer_id,
                title: None,
                category: category.into(),
                cancellable: true,
                task,
            }));
    }

    /// Spawn a tracked, cancellable streaming job in `JobManager` (ideal for progressive disk scans).
    pub fn run_tracked_stream(
        &mut self,
        title: impl Into<String>,
        category: impl Into<String>,
        cancellable: bool,
        task: StreamTaskFn,
    ) {
        self.commands
            .push(ViewCommand::Task(TaskRequest::RunStream {
                buffer_id: self.buffer_id,
                title: Some(title.into()),
                category: category.into(),
                cancellable,
                task,
            }));
    }

    pub fn fetch_line_decorations(&mut self, uri: Uri) {
        self.commands
            .push(ViewCommand::Task(TaskRequest::FetchLineDecorations {
                buffer_id: self.buffer_id,
                uri,
            }));
    }

    pub fn rename_uri(&mut self, tag: impl Into<String>, from: Uri, to: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::Rename {
            buffer_id: self.buffer_id,
            tag: tag.into(),
            from,
            to,
        }));
    }

    pub fn copy_uri(&mut self, tag: impl Into<String>, from: Uri, to: Uri) {
        self.commands.push(ViewCommand::Task(TaskRequest::Copy {
            buffer_id: self.buffer_id,
            tag: tag.into(),
            from,
            to,
        }));
    }

    pub fn into_commands(self) -> Vec<ViewCommand> {
        self.commands
    }
}

/// Read-only render context passed to `PluginView::render`.
pub struct RenderCtx {
    pub window_id: WindowId,
    pub buffer_id: BufferId,
    pub focused: bool,
    pub viewport_width: u16,
    pub viewport_height: u16,
    pub terminal_caps: TerminalCaps,
    pub chrome: ShellChromeConfig,
    pub clipboard: FileClipboardState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionResult {
    Handled,
    Ignored,
}

/// Outcome when routing a raw keystroke directly to a view (e.g. embedded PTY terminal passthrough).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawKeyOutcome {
    Consumed,
    Unhandled,
}

/// Trait implemented by every plugin-owned custom UI buffer (Files, Editor, Pager, Git, Mail, Jobs, etc.).
pub trait PluginView: Send {
    fn view_type(&self) -> &'static str;
    fn title(&self) -> String;
    fn uri(&self) -> Uri;
    fn focus_id(&self) -> FocusId;

    fn key_context(&self) -> KeyContext;

    /// Mode badge `(label, color token)` shown in the global status bar AND optionally inside the window border.
    fn mode_badge(&self) -> (String, ThemeToken);

    /// Optional extra status summary rendered on the right side of the per-window mode line (e.g., `Ln 12, Col 4`).
    fn pane_status_right(&self) -> Option<String> {
        None
    }

    /// Whether this buffer has unsaved edits (protects against accidental kill & preserved on reload).
    fn is_dirty(&self) -> bool {
        false
    }

    /// Optional human-readable reason guarding against accidental app quit (defaults to `"unsaved edits"` when dirty).
    fn quit_guard_reason(&self) -> Option<String> {
        self.is_dirty().then(|| "unsaved edits".to_string())
    }

    /// Invoked right before this buffer is permanently killed/removed from `BufferStore`.
    fn on_kill(&mut self) {}

    /// Current 0-based line position (used for Pager -> Editor handoff).
    fn cursor_line(&self) -> Option<usize> {
        None
    }

    /// Jump cursor/scroll to a 0-based line number once loaded.
    fn jump_to_line(&mut self, _line: usize) {}

    /// Optional hovered/focused item URI inside list-oriented views (e.g. `FilesView`) for global plugin actions.
    fn focused_item_uri(&self) -> Option<Uri> {
        None
    }

    /// Optional marked/selected item URIs inside list-oriented views for batch global plugin actions.
    fn selected_item_uris(&self) -> Vec<Uri> {
        Vec::new()
    }

    /// Export unsaved buffer text so XMonad `--resume` reload preserves dirty edits!
    fn export_dirty_content(&self) -> Option<String> {
        None
    }

    /// Export full live text of text-backed buffers (clean or dirty) for global plugin hooks
    /// (e.g., sending an active Emacs `message-mode` compose buffer via `Ctrl-Enter` / `Alt-S`).
    fn export_buffer_text(&self) -> Option<String> {
        self.export_dirty_content()
    }

    /// Restore unsaved buffer text after XMonad `--resume` reload.
    fn restore_dirty_content(&mut self, _content: String) {}

    /// If this view currently owns a single-line inline prompt (e.g., Files Filter/Rename, Pager Search),
    /// return its render data so the Shell renders it cleanly inside the unified bottom Minibuffer!
    fn inline_minibuffer_render(&self, _focused: bool) -> Option<EditorRenderData> {
        None
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode;
    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult;

    /// Optional raw keystroke passthrough executed after `ShellProtected` and pending chords,
    /// before `KeymapEngine` (used by embedded PTY terminals in input passthrough mode).
    fn handle_raw_key(&mut self, _key: KeyStroke, _ctx: &mut ViewCtx) -> RawKeyOutcome {
        RawKeyOutcome::Unhandled
    }

    /// Handle a frontend-agnostic pointer scroll gesture targeting this view (or a tagged `UiNode::ScrollRegion`).
    /// Returns `ActionResult::Handled` when consumed.
    fn handle_scroll(&mut self, _event: &ScrollEvent, _ctx: &mut ViewCtx) -> ActionResult {
        ActionResult::Ignored
    }

    fn on_message(&mut self, _msg: ViewMessage, _ctx: &mut ViewCtx) {}
    fn on_event(&mut self, _event: &AppEvent, _ctx: &mut ViewCtx) {}

    fn active_editor(&self) -> Option<&dyn EditTarget> {
        None
    }

    fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
        None
    }

    fn on_editor_submitted(&mut self, _text: String, _ctx: &mut ViewCtx) {}
    fn on_editor_cancelled(&mut self, _ctx: &mut ViewCtx) {}
}

/// Factory registered by plugins to instantiate buffers for matching URIs.
pub trait ViewFactory: Send + Sync {
    fn view_type(&self) -> &'static str;
    fn supports_uri(&self, uri: &Uri, is_dir_hint: Option<bool>) -> Option<u32>;
    /// Whether opening the same `(uri, view_type)` in another window/tab should reuse an existing
    /// buffer instance (`true` for shared editors; `false` for independent `Files` browser panes!).
    fn reusable(&self) -> bool {
        true
    }
    fn create(
        &self,
        uri: Uri,
        focus_id: FocusId,
        edit_scheme: &str,
        ctx: &mut ViewCtx,
    ) -> Box<dyn PluginView>;
}

/// Lightweight descriptor of a live workspace buffer exposed to decoupled plugins (e.g. `ConsultPlugin`).
#[derive(Debug, Clone)]
pub struct BufferSummary {
    pub id: BufferId,
    pub view_type: String,
    pub title: String,
    pub uri: Uri,
    pub dirty: bool,
    pub active_in_focused_window: bool,
}

/// Context passed to `GlobalPluginHook::handle_action` so decoupled plugins can act on the active view.
pub struct GlobalActionCtx<'a> {
    pub active_buffer_id: Option<BufferId>,
    pub active_view_type: Option<&'a str>,
    pub active_uri: Option<&'a Uri>,
    pub active_hovered_uri: Option<&'a Uri>,
    pub active_selected_uris: &'a [Uri],
    pub active_cursor_line: Option<usize>,
    pub active_buffer_text: Option<&'a str>,
    pub open_buffers: &'a [BufferSummary],
    pub ctx: &'a mut ViewCtx,
}

/// Global non-view plugin hook (powers decoupled plugins like `WhichKeyPlugin`, `GitPlugin`, and external plugins).
/// Runs for the entire application lifecycle: initializes on boot (`on_startup`), schedules periodic
/// background work (`next_wakeup`/`on_tick_ctx`), registers top-bar/Hub `AppEntry` & live previews,
/// observes events, handles global plugin actions, contributes modeline/header badges, and can render
/// a full-width `DockOverlay`.
pub trait GlobalPluginHook: Send {
    fn id(&self) -> &'static str;
    /// Called once when `GlyphstApp` boots or resumes from snapshot (starts app-lifecycle services!).
    fn on_startup(&mut self, _ctx: &mut ViewCtx) {}
    fn on_event(&mut self, _event: &AppEvent, _now: Instant) {}
    fn on_tick(&mut self, _now: Instant) -> bool {
        false
    }
    /// Periodic tick with `ViewCtx` so background services (e.g. plugin sync loops) can spawn async tasks.
    fn on_tick_ctx(&mut self, now: Instant, _ctx: &mut ViewCtx) -> bool {
        self.on_tick(now)
    }
    fn next_wakeup(&self) -> Option<Instant> {
        None
    }
    fn dock_overlay(&self, _width: u16) -> Option<DockOverlay> {
        None
    }
    fn handle_action(
        &mut self,
        _action: &ActionInvocation,
        _gctx: &mut GlobalActionCtx<'_>,
    ) -> ActionResult {
        ActionResult::Ignored
    }
    fn modeline_segment(&self, _active_uri: Option<&Uri>) -> Option<Badge> {
        None
    }
    /// Live badge rendered in the persistent Top Header Bar's right status tray.
    fn header_segment(&self, active_uri: Option<&Uri>) -> Option<Badge> {
        self.modeline_segment(active_uri)
    }
    /// Top-level client/domain entry shown in the Top Header Bar App Switcher and `home:///` App Hub.
    fn app_entry(
        &self,
        _active_uri: Option<&Uri>,
        _active_view_type: Option<&str>,
    ) -> Option<AppEntry> {
        None
    }
    /// Live first-column preview `UiNode` rendered in the rightmost pane of `home:///` when this app is hovered.
    fn app_preview(&self, _active_uri: Option<&Uri>, _width: u16, _height: u16) -> Option<UiNode> {
        None
    }
    /// Called once when `GlyphstApp` is shutting down (normal quit or reload) to clean up external resources.
    fn on_shutdown(&mut self) {}
}

/// Registrar interface exposed to `AppPlugin::build` (Bevy-style modular composition).
pub trait PluginRegistrar {
    fn register_vfs(&mut self, provider: Arc<dyn VfsProvider>);
    fn register_fetcher(&mut self, fetcher: Arc<dyn MetadataFetcher>);
    fn register_line_fetcher(&mut self, fetcher: Arc<dyn LineDecorationFetcher>);
    fn register_view_factory(&mut self, factory: Arc<dyn ViewFactory>);
    fn register_action(&mut self, meta: ActionMeta);
    fn register_keybindings(&mut self, plugin_id: &'static str, f: Box<dyn FnOnce(&mut KeymapBuilder)>);
    fn register_hook(&mut self, hook: Box<dyn GlobalPluginHook>);
    fn register_context_menu_contributor(&mut self, contributor: ContextMenuContributor);
    fn register_completion_matcher(&mut self, matcher: Arc<dyn CompletionMatcher>);
    fn register_picker_layout_resolver(&mut self, resolver: Arc<dyn PickerLayoutResolver>);
}

/// Top-level modular plugin trait (Bevy-inspired).
pub trait AppPlugin: Send + Sync + 'static {
    fn id(&self) -> &'static str;
    fn build(&self, reg: &mut dyn PluginRegistrar);
}

/// Tuple ergonomics so users can write `.add_plugins((FilesPlugin::default(), EditorPlugin, WhichKeyPlugin::default(), OrderlessPlugin::default()))`.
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
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2, P3: 3, P4: 4, P5: 5, P6: 6);
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2, P3: 3, P4: 4, P5: 5, P6: 6, P7: 7);
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2, P3: 3, P4: 4, P5: 5, P6: 6, P7: 7, P8: 8);
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2, P3: 3, P4: 4, P5: 5, P6: 6, P7: 7, P8: 8, P9: 9);
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2, P3: 3, P4: 4, P5: 5, P6: 6, P7: 7, P8: 8, P9: 9, P10: 10);
impl_plugin_group_tuple!(P0: 0, P1: 1, P2: 2, P3: 3, P4: 4, P5: 5, P6: 6, P7: 7, P8: 8, P9: 9, P10: 10, P11: 11);
