use crate::completion::CompletionMatcher;
use crate::icons::TerminalCaps;
use crate::input::KeyStroke;
use crate::plugin::{BufferId, OpenTarget, TaskRequest, ViewCommand, ViewMessage};
use crate::uri::Uri;
use std::time::{Duration, Instant};

/// Reserved pseudo-`BufferId` routed by `GlyphstApp::deliver_message` to the active `LivePicker` overlay.
pub const PICKER_BUFFER_ID: BufferId = BufferId(u64::MAX);

/// Controls how a `LivePicker` previews highlighted candidates in the active window (Emacs Consult style).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewMode {
    /// Automatically preview the highlighted candidate (optionally debounced).
    #[default]
    Auto,
    /// Only preview when the user presses the manual preview key (`M-.`).
    Manual,
    /// Disable live candidate preview completely.
    Disabled,
}

/// Placement / multiform layout strategy for a Vertico / Consult picker (Emacs `vertico-multiform` style).
///
/// Frontend-agnostic: TUI resolves aspect ratio from `TerminalCaps::is_landscape` (real cell pixel
/// dimensions or 1:2 fallback), while a future GUI frontend can resolve directly from logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PickerLayout {
    /// Standard compact bottom-docked Vertico minibuffer (prompt + up to 10 candidate rows).
    #[default]
    Bottom,
    /// Dedicated left side-pane beside the live preview workspace.
    Left {
        /// Percentage of workspace width (`20..=80`, default `50`).
        width_percent: u16,
    },
    /// Dedicated right side-pane beside the live preview workspace.
    Right {
        /// Percentage of workspace width (`20..=80`, default `50`).
        width_percent: u16,
    },
    /// Emacs `vertico-multiform` adaptive split:
    /// - Landscape (`visual_width > visual_height`) -> left-right split (picker on Left, preview on Right)
    /// - Portrait / square (`visual_width <= visual_height`) -> top-down split (preview on Top, picker on Bottom)
    Adaptive {
        /// Side-pane width percentage in landscape mode (`20..=80`, default `50`).
        side_width_percent: u16,
        /// Bottom-pane height percentage in portrait mode (`20..=75`, default `45`).
        bottom_height_percent: u16,
    },
}

impl PickerLayout {
    /// Left-right split with picker on the left (50% width) and preview on the right.
    pub const fn left() -> Self {
        Self::Left { width_percent: 50 }
    }

    /// Left-right split with preview on the left and picker on the right (50% width).
    pub const fn right() -> Self {
        Self::Right { width_percent: 50 }
    }

    /// Adaptive Vertico multiform layout: 50/50 left-right when width > height, else 55/45 top-down.
    pub const fn adaptive() -> Self {
        Self::Adaptive {
            side_width_percent: 50,
            bottom_height_percent: 45,
        }
    }

    /// Adaptive Vertico multiform layout with explicit side-pane width % and portrait bottom height %.
    pub const fn adaptive_with(side_width_percent: u16, bottom_height_percent: u16) -> Self {
        Self::Adaptive {
            side_width_percent,
            bottom_height_percent,
        }
    }
}

/// Context passed to a [`PickerLayoutResolver`] (Emacs `vertico-multiform` style) to decide
/// how an active Vertico minibuffer or picker should be laid out for the current viewport.
#[derive(Debug, Clone, Copy)]
pub struct PickerLayoutContext<'a> {
    /// Stable picker identifier:
    /// - Core overlays: `"cmd.palette"`, `"buffer.switch"`, `"help.which_key"`, `"picker"`
    /// - Plugin `LivePicker` sessions: `PickerSession::id()` (e.g. `"consult.ripgrep"`,
    ///   `"consult.line"`, `"consult.line_multi"`, `"consult.outline"`, `"consult.fd"`,
    ///   `"consult.buffer"`, `"consult.recent"`, `"consult.goto_line"`, `"zoxide.jump"`).
    pub picker_id: &'a str,
    /// Layout requested by the picker session itself (`PickerSession::layout()`).
    pub default_layout: PickerLayout,
    /// Current viewport width in columns (or logical units).
    pub viewport_width: u16,
    /// Current viewport height in rows (or logical units).
    pub viewport_height: u16,
    /// Active terminal capabilities (including `cell_size_px` and `is_landscape(...)`).
    pub terminal_caps: &'a TerminalCaps,
}

/// Pluggable Vertico layout resolver registered by plugins such as `VerticoMultiformPlugin`.
pub trait PickerLayoutResolver: Send + Sync {
    fn id(&self) -> &'static str;
    fn resolve(&self, ctx: &PickerLayoutContext<'_>) -> PickerLayout;
}

/// Default kernel resolver used when no multiform layout plugin is registered:
/// honors each picker session's `default_layout` (`PickerLayout::Bottom` by default).
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultPickerLayoutResolver;

impl PickerLayoutResolver for DefaultPickerLayoutResolver {
    fn id(&self) -> &'static str {
        "default"
    }

    fn resolve(&self, ctx: &PickerLayoutContext<'_>) -> PickerLayout {
        ctx.default_layout
    }
}

/// Live candidate preview target applied temporarily to the active window and unwound on cancel (`C-g`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewTarget {
    /// Jump directly to a 0-based line inside the originally focused buffer (0ms instant preview).
    SameBufferLine(usize),
    /// Temporarily display an already-open live buffer (optionally jumping to a 0-based `line`).
    Buffer {
        buffer_id: BufferId,
        line: Option<usize>,
    },
    /// Temporarily display any URI (reusing an existing open buffer if present, or opening a
    /// temporary preview buffer that the Kernel automatically cleans up on cancel/switch).
    Uri {
        uri: Uri,
        preferred_view: Option<String>,
        line: Option<usize>,
    },
}

/// Candidate row rendered inside a plugin-driven Vertico / Consult minibuffer.
#[derive(Debug, Clone)]
pub struct LivePickerItem {
    /// Opaque candidate identifier passed back to `PickerSession` on commit or secondary key actions.
    pub id: usize,
    /// Primary display text (file path, buffer title, code line, symbol name).
    pub primary: String,
    /// Compact tag/annotation pill (line number, source tag, view type, symbol kind).
    pub tag: String,
    /// Secondary detail text (matched line snippet, URI, directory context).
    pub detail: String,
    /// Optional shortcut or right-aligned annotation pill.
    pub annotation: Option<String>,
    /// Optional group header (e.g. `"Buffers"`, `"Recent"`, `"Project"`, or a file path).
    pub group: Option<String>,
    /// Matched char ranges `(start, end)` inside `group` for Orderless/Consult group-title highlighting
    /// (mirrors Emacs `vertico--format-group-title`).
    pub group_highlights: Vec<(usize, usize)>,
    /// Matched char ranges `(start, end)` inside `primary` for match highlighting.
    pub primary_highlights: Vec<(usize, usize)>,
    /// Matched char ranges `(start, end)` inside `detail` for match highlighting.
    pub detail_highlights: Vec<(usize, usize)>,
    /// Marks the currently active buffer/item with `*`.
    pub active_mark: bool,
    /// Optional live preview target rendered when this row is highlighted.
    pub preview: Option<PreviewTarget>,
}

impl LivePickerItem {
    pub fn new(
        id: usize,
        primary: impl Into<String>,
        tag: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            id,
            primary: primary.into(),
            tag: tag.into(),
            detail: detail.into(),
            annotation: None,
            group: None,
            group_highlights: Vec::new(),
            primary_highlights: Vec::new(),
            detail_highlights: Vec::new(),
            active_mark: false,
            preview: None,
        }
    }

    pub fn with_annotation(mut self, annotation: impl Into<String>) -> Self {
        self.annotation = Some(annotation.into());
        self
    }

    pub fn with_group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    pub fn with_group_highlights(mut self, spans: Vec<(usize, usize)>) -> Self {
        self.group_highlights = spans;
        self
    }

    pub fn with_primary_highlights(mut self, spans: Vec<(usize, usize)>) -> Self {
        self.primary_highlights = spans;
        self
    }

    pub fn with_detail_highlights(mut self, spans: Vec<(usize, usize)>) -> Self {
        self.detail_highlights = spans;
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active_mark = active;
        self
    }

    pub fn with_preview(mut self, preview: PreviewTarget) -> Self {
        self.preview = Some(preview);
        self
    }
}

/// Snapshot of header metadata and candidate rows returned by a `PickerSession` for Vertico rendering.
#[derive(Debug, Clone, Default)]
pub struct LivePickerView {
    pub title: String,
    /// Optional status pill rendered in the Vertico header (e.g. `"searching..."`, `"narrow: Buffers"`).
    pub status_badge: Option<String>,
    /// Optional custom right-aligned footer/header key hint overriding the default Vertico hint.
    pub hint: Option<String>,
    pub items: Vec<LivePickerItem>,
    /// Optional pre-filter total count (useful for showing `"12/420"` or truncated async badges).
    pub total_unfiltered: Option<usize>,
    /// Optional preferred initial selection index (used once on open when `selected == 0` and query is empty).
    pub initial_selected: Option<usize>,
}

/// Context handed to `PickerSession::on_key` for session-specific key shortcuts.
pub struct PickerKeyCtx<'a> {
    pub query: &'a str,
    pub cursor_at_end: bool,
    pub selected: Option<&'a LivePickerItem>,
    pub items: &'a [LivePickerItem],
}

/// Outcome returned by a `PickerSession` when the user confirms, cancels, or invokes a secondary key.
pub enum PickerDecision {
    /// Keep the picker open (optionally spawning async tasks or triggering immediate preview).
    Continue {
        tasks: Vec<TaskRequest>,
        trigger_preview: bool,
    },
    /// Close the picker and unwind live preview back to the exact original buffer & cursor line.
    Cancel,
    /// Close the picker and commit to a URI (promoting an already-loaded preview buffer on `SameWindow`).
    CommitUri {
        uri: Uri,
        preferred_view: Option<String>,
        target: OpenTarget,
        line: Option<usize>,
    },
    /// Close the picker and switch to an existing live buffer (optionally jumping to `line`).
    CommitBuffer {
        buffer_id: BufferId,
        target: OpenTarget,
        line: Option<usize>,
    },
    /// Close the picker and stay at `line` (0-based) inside the originally focused buffer.
    CommitSameBufferLine(usize),
    /// Close the picker (restoring preview state) and execute arbitrary `ViewCommand`s
    /// (e.g. Embark-style export to a persistent `scratch:///` buffer).
    CommitCommands(Vec<ViewCommand>),
    /// Kill a buffer while keeping the picker open (refreshes session via `on_buffer_killed`).
    KillBuffer(BufferId),
}

impl PickerDecision {
    pub fn stay() -> Self {
        Self::Continue {
            tasks: Vec::new(),
            trigger_preview: false,
        }
    }
}

/// Pluggable interactive Vertico / Consult session owned by `glyphst-core`'s `ActiveOverlay::LivePicker`.
///
/// Decoupled plugins (such as `glyphst-plugin-consult`) implement this trait using only `glyphst-sdk`
/// to power async live search, two-level `#async#orderless` filtering, multi-source narrowing,
/// live active-window preview with unwind-on-cancel, and Embark-style export.
pub trait PickerSession: Send {
    fn id(&self) -> &'static str;
    fn prompt(&self) -> String;
    fn placeholder(&self) -> String;

    /// Initial text pre-filled into the minibuffer input (e.g. `"#"` for Consult async commands).
    fn initial_input(&self) -> String {
        String::new()
    }

    fn preview_mode(&self) -> PreviewMode {
        PreviewMode::Auto
    }

    /// Debounce delay before applying automatic preview on candidate movement (`Duration::ZERO` = instant).
    fn preview_debounce(&self) -> Duration {
        Duration::ZERO
    }

    /// Preferred Vertico multiform layout for this picker session (defaults to compact `Bottom`).
    fn layout(&self) -> PickerLayout {
        PickerLayout::Bottom
    }

    /// Invoked once right after the picker opens to start any initial async enumeration.
    fn on_open(&mut self, _matcher: &dyn CompletionMatcher) -> Vec<TaskRequest> {
        Vec::new()
    }

    /// Invoked whenever the minibuffer input string changes.
    fn on_query_changed(
        &mut self,
        _query: &str,
        _now: Instant,
        _matcher: &dyn CompletionMatcher,
    ) -> Vec<TaskRequest> {
        Vec::new()
    }

    /// Invoked when `next_wakeup()` expires (drives zero-poll async search debouncing).
    fn on_tick(&mut self, _now: Instant, _matcher: &dyn CompletionMatcher) -> Vec<TaskRequest> {
        Vec::new()
    }

    fn next_wakeup(&self) -> Option<Instant> {
        None
    }

    /// Deliver an async `ViewMessage` sent to `PICKER_BUFFER_ID`. Returns `true` if candidates changed.
    fn on_message(&mut self, _msg: ViewMessage, _matcher: &dyn CompletionMatcher) -> bool {
        false
    }

    /// Build the current Vertico candidate list & header metadata for `query`.
    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView;

    /// Confirm the currently selected candidate (`Enter` / `C-j`).
    fn on_submit(
        &mut self,
        query: &str,
        selected: Option<&LivePickerItem>,
        items: &[LivePickerItem],
    ) -> PickerDecision;

    /// Optional session-specific key shortcut (`M-o`/`C-o` split, `M-e` edit, `M-E` export, `C-k`/`M-k` kill).
    /// Return `None` to let the Vertico minibuffer / text input handle the key normally.
    fn on_key(&mut self, _key: KeyStroke, _ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        None
    }

    /// Called after Core fulfills `PickerDecision::KillBuffer` so the session can prune that entry.
    fn on_buffer_killed(&mut self, _buffer_id: BufferId) {}

    /// Called when the picker closes (cancel or commit) so the session can cancel in-flight async work.
    fn on_close(&mut self) {}
}
