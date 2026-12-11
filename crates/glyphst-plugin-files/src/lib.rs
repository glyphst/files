pub mod bulk_rename;
pub mod preview;

pub use bulk_rename::{open_bulk_rename, plan_bulk_renames, RenameStep};
pub use preview::{
    is_supported_image_ext, FilePreviewer, ImagePreviewer, PreviewRequestCtx, TextPreviewer,
};

use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, icon_for_entry, ActionId, ActionInvocation, ActionMeta, ActionResult, AppEntry,
    AppEvent, AppPlugin, Axis, Badge, ClipboardOp, ContextMenuItem, ContextMenuSpec, EditTarget,
    EditorRenderData, FileClipboardState, FocusId, GlobalActionCtx, GlobalPluginHook, KeyContext,
    ListRow, MenuContext, OpenTarget, PluginRegistrar, PluginView, RenderCtx, RowElement,
    RowMarkStyle, StyledSpan, TerminalCaps, ThemeToken, UiNode, Uri, VfsEntry, ViewCtx,
    ViewFactory, ViewMessage, WindowBorderStyle,
};
use preview::{apply_preview_scroll_and_border, builtin_previewers, style_preview_line, PreviewReadyMsg};
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

pub const ACTION_TOGGLE_HIDDEN: &str = "files.toggle_hidden";
pub const ACTION_CYCLE_SORT: &str = "files.cycle_sort";
pub const ACTION_VISUAL_SELECT: &str = "files.visual_select";
pub const ACTION_VISUAL_UNSET: &str = "files.visual_unset";
pub const ACTION_BULK_RENAME: &str = "files.bulk_rename";
pub const ACTION_PREVIEW_DOWN: &str = "files.preview_down";
pub const ACTION_PREVIEW_UP: &str = "files.preview_up";
pub const ACTION_COPY_PATH: &str = "files.copy_path";
pub const ACTION_COPY_DIR: &str = "files.copy_dir";
pub const ACTION_COPY_FILENAME: &str = "files.copy_filename";
pub const ACTION_COPY_STEM: &str = "files.copy_stem";
pub const ACTION_UNYANK: &str = "files.unyank";
pub const ACTION_TOGGLE_DIFF_PREVIEW: &str = "files.toggle_diff_preview";
pub const ACTION_OPEN_HOME: &str = "files.open_home";

/// Context passed to user-registered `FilesPlugin::on_action(...)` middleware handlers.
/// Gives Pure-Rust user config full access to current dir, hovered entry, and ordered selections.
pub struct FilesActionCtx<'a> {
    pub current_dir: &'a Uri,
    pub hovered: Option<&'a VfsEntry>,
    /// Marked/selected URIs in deterministic visible list order.
    pub selected: &'a [Uri],
    pub visible: &'a [VfsEntry],
    pub ctx: &'a mut ViewCtx,
}

/// Pluggable action middleware handler for `FilesPlugin`.
/// Return `ActionResult::Handled` to override default behavior, or `ActionResult::Ignored` to fall through.
pub type FilesActionHandler =
    Arc<dyn Fn(&ActionInvocation, &mut FilesActionCtx<'_>) -> ActionResult + Send + Sync>;

/// Environment & directory context passed to Files' conditional rules, sorters, and row formatters.
#[derive(Debug, Clone)]
pub struct FilesDirContext {
    pub uri: Uri,
    pub scheme: String,
    pub entry_count: usize,
    pub terminal_caps: TerminalCaps,
    pub viewport_width: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    NameAsc,
    NameDesc,
    ModifiedDesc,
    ModifiedAsc,
    SizeDesc,
    SizeAsc,
    ExtensionAsc,
}

impl SortBy {
    pub fn next(self) -> Self {
        match self {
            Self::NameAsc => Self::NameDesc,
            Self::NameDesc => Self::ModifiedDesc,
            Self::ModifiedDesc => Self::SizeDesc,
            Self::SizeDesc => Self::ExtensionAsc,
            Self::ExtensionAsc => Self::NameAsc,
            Self::ModifiedAsc => Self::ModifiedDesc,
            Self::SizeAsc => Self::SizeDesc,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NameAsc => "name↑",
            Self::NameDesc => "name↓",
            Self::ModifiedDesc => "mtime↓",
            Self::ModifiedAsc => "mtime↑",
            Self::SizeDesc => "size↓",
            Self::SizeAsc => "size↑",
            Self::ExtensionAsc => "ext↑",
        }
    }

    pub fn compare(self, dirs_first: bool, a: &VfsEntry, b: &VfsEntry) -> Ordering {
        if dirs_first {
            let dir_ord = b.is_dir().cmp(&a.is_dir());
            if dir_ord != Ordering::Equal {
                return dir_ord;
            }
        }
        match self {
            Self::NameAsc => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            Self::NameDesc => b.name.to_lowercase().cmp(&a.name.to_lowercase()),
            Self::ModifiedDesc => b
                .modified_secs
                .cmp(&a.modified_secs)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            Self::ModifiedAsc => a
                .modified_secs
                .cmp(&b.modified_secs)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            Self::SizeDesc => b
                .size
                .cmp(&a.size)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            Self::SizeAsc => a
                .size
                .cmp(&b.size)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            Self::ExtensionAsc => a
                .uri
                .extension()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b.uri.extension().unwrap_or("").to_lowercase())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        }
    }
}

/// Pluggable GUI-future-proof row builder producing rich `Vec<RowElement>` (Icons, Text, Badges, Images, ProgressBars).
pub type RowFormatter =
    Arc<dyn Fn(&FilesDirContext, &VfsEntry, &[Badge]) -> Vec<RowElement> + Send + Sync>;

/// Pluggable custom comparator for conditional sorting.
pub type CustomSorter =
    Arc<dyn Fn(&FilesDirContext, &VfsEntry, &VfsEntry) -> Ordering + Send + Sync>;

/// Pluggable context-menu contributor for Files' Context Menu (`m` / `Alt-Enter`).
pub type FilesMenuContributor =
    Arc<dyn Fn(&MenuContext) -> Vec<ContextMenuItem> + Send + Sync>;

/// Built-in composable row formatters users can select or wrap in Pure Rust config.
pub mod formatters {
    use super::*;

    /// Default Yazi-style row: Nerd Icon + Name + Spacer + Badges + Size.
    pub fn default_row(
        _ctx: &FilesDirContext,
        entry: &VfsEntry,
        badges: &[Badge],
    ) -> Vec<RowElement> {
        let (glyph, color) = icon_for_entry(entry);
        let mut elems = vec![
            RowElement::Icon {
                glyph,
                fg: Some(color.into()),
            },
            RowElement::Text(StyledSpan::plain(entry.name.clone()).fg(if entry.is_dir() {
                ThemeToken::AccentPrimary
            } else {
                ThemeToken::FgPrimary
            })),
            RowElement::Spacer,
        ];
        for b in badges {
            elems.push(RowElement::Badge(b.clone()));
        }
        if !entry.is_dir()
            && let Some(sz) = entry.size
        {
            elems.push(RowElement::Text(
                StyledSpan::plain(format!("{} ", format_size(sz))).fg(ThemeToken::FgMuted),
            ));
        }
        elems
    }

    /// Compact row for virtual schemes (`state:///`) or narrow columns: Icon + Name + Badges.
    pub fn compact_row(
        _ctx: &FilesDirContext,
        entry: &VfsEntry,
        badges: &[Badge],
    ) -> Vec<RowElement> {
        let (glyph, color) = icon_for_entry(entry);
        let mut elems = vec![
            RowElement::Icon {
                glyph,
                fg: Some(color.into()),
            },
            RowElement::Text(StyledSpan::plain(entry.name.clone()).fg(if entry.is_dir() {
                ThemeToken::AccentPrimary
            } else {
                ThemeToken::FgPrimary
            })),
            RowElement::Spacer,
        ];
        for b in badges {
            elems.push(RowElement::Badge(b.clone()));
        }
        elems
    }

    /// Media-aware row showcasing GUI-ready `RowElement::Image` for image files (renders `[img]` in TUI, thumbnail in GUI).
    pub fn media_aware_row(
        ctx: &FilesDirContext,
        entry: &VfsEntry,
        badges: &[Badge],
    ) -> Vec<RowElement> {
        let mut elems = default_row(ctx, entry, badges);
        if let Some(ext) = entry.uri.extension()
            && is_supported_image_ext(ext)
        {
            elems.insert(
                0,
                RowElement::Image {
                    uri: entry.uri.clone(),
                    fallback: "img".into(),
                    width: 2,
                    height: 1,
                },
            );
        }
        elems
    }
}

/// Conditional per-directory overrides (Emacs `dir-locals` / hook style).
#[derive(Clone, Default)]
pub struct FilesDirOverride {
    pub show_hidden: Option<bool>,
    pub sort_by: Option<SortBy>,
    pub dirs_first: Option<bool>,
    pub custom_sorter: Option<CustomSorter>,
    pub row_formatter: Option<RowFormatter>,
}

impl FilesDirOverride {
    pub fn show_hidden(mut self, show: bool) -> Self {
        self.show_hidden = Some(show);
        self
    }

    pub fn sort_by(mut self, sort: SortBy) -> Self {
        self.sort_by = Some(sort);
        self
    }

    pub fn dirs_first(mut self, dirs_first: bool) -> Self {
        self.dirs_first = Some(dirs_first);
        self
    }

    pub fn custom_sorter(
        mut self,
        f: impl Fn(&FilesDirContext, &VfsEntry, &VfsEntry) -> Ordering + Send + Sync + 'static,
    ) -> Self {
        self.custom_sorter = Some(Arc::new(f));
        self
    }

    pub fn row_formatter(
        mut self,
        f: impl Fn(&FilesDirContext, &VfsEntry, &[Badge]) -> Vec<RowElement> + Send + Sync + 'static,
    ) -> Self {
        self.row_formatter = Some(Arc::new(f));
        self
    }
}

#[derive(Clone)]
struct FilesRule {
    predicate: Arc<dyn Fn(&FilesDirContext) -> bool + Send + Sync>,
    overrides: FilesDirOverride,
}

#[derive(Clone)]
pub struct FilesConfig {
    pub show_hidden: bool,
    pub sort_by: SortBy,
    pub dirs_first: bool,
    pub default_open_target: OpenTarget,
    pub bulk_rename_target: OpenTarget,
    pub row_formatter: RowFormatter,
    pub custom_sorter: Option<CustomSorter>,
    rules: Vec<FilesRule>,
    menu_contributors: Vec<FilesMenuContributor>,
    previewers: Vec<Arc<dyn FilePreviewer>>,
    action_handlers: Vec<(Option<String>, FilesActionHandler)>,
}

impl Default for FilesConfig {
    fn default() -> Self {
        Self {
            show_hidden: false,
            sort_by: SortBy::NameAsc,
            dirs_first: true,
            default_open_target: OpenTarget::SameWindow,
            bulk_rename_target: OpenTarget::SameWindow,
            row_formatter: Arc::new(formatters::default_row),
            custom_sorter: None,
            rules: Vec::new(),
            menu_contributors: Vec::new(),
            previewers: builtin_previewers(),
            action_handlers: Vec::new(),
        }
    }
}

impl FilesConfig {
    fn resolve_for(&self, ctx: &FilesDirContext) -> ResolvedDirSettings {
        let mut s = ResolvedDirSettings {
            show_hidden: self.show_hidden,
            sort_by: self.sort_by,
            dirs_first: self.dirs_first,
            custom_sorter: self.custom_sorter.clone(),
            row_formatter: self.row_formatter.clone(),
        };
        for r in &self.rules {
            if (r.predicate)(ctx) {
                if let Some(v) = r.overrides.show_hidden {
                    s.show_hidden = v;
                }
                if let Some(v) = r.overrides.sort_by {
                    s.sort_by = v;
                }
                if let Some(v) = r.overrides.dirs_first {
                    s.dirs_first = v;
                }
                if let Some(ref f) = r.overrides.custom_sorter {
                    s.custom_sorter = Some(f.clone());
                }
                if let Some(ref f) = r.overrides.row_formatter {
                    s.row_formatter = f.clone();
                }
            }
        }
        s
    }
}

struct ResolvedDirSettings {
    show_hidden: bool,
    sort_by: SortBy,
    dirs_first: bool,
    custom_sorter: Option<CustomSorter>,
    row_formatter: RowFormatter,
}

/// Yazi-style 3-column spatial VFS browser plugin (`Files`) with Emacs-grade conditional
/// customization, Kernel-shared clipboard (cross-pane/cross-tab copy & cut), and Context Menus.
#[derive(Clone, Default)]
pub struct FilesPlugin {
    config: FilesConfig,
}

impl FilesPlugin {
    pub fn show_hidden(mut self, show: bool) -> Self {
        self.config.show_hidden = show;
        self
    }

    pub fn sort_by(mut self, sort: SortBy) -> Self {
        self.config.sort_by = sort;
        self
    }

    pub fn dirs_first(mut self, dirs_first: bool) -> Self {
        self.config.dirs_first = dirs_first;
        self
    }

    /// Choose whether `Enter` opens files on top of Files (`SameWindow`, Emacs default) or in a split.
    pub fn default_open_target(mut self, target: OpenTarget) -> Self {
        self.config.default_open_target = target;
        self
    }

    /// Choose where batch rename opens its editable virtual buffer (defaults to `SameWindow`).
    pub fn bulk_rename_target(mut self, target: OpenTarget) -> Self {
        self.config.bulk_rename_target = target;
        self
    }

    /// Register a custom async `FilePreviewer` (higher `supports()` score beats built-ins).
    pub fn add_previewer(mut self, previewer: impl FilePreviewer + 'static) -> Self {
        self.config.previewers.push(Arc::new(previewer));
        self
    }

    /// Register a custom Pure-Rust middleware handler for a specific action ID (e.g., `universal::ITEM_RENAME`).
    /// Return `ActionResult::Ignored` to fall through to default `FilesView` behavior.
    pub fn on_action(
        mut self,
        action_id: impl Into<String>,
        handler: impl Fn(&ActionInvocation, &mut FilesActionCtx<'_>) -> ActionResult + Send + Sync + 'static,
    ) -> Self {
        self.config
            .action_handlers
            .push((Some(action_id.into()), Arc::new(handler)));
        self
    }

    /// Register a catch-all Pure-Rust middleware handler invoked for every action dispatched to `FilesView`.
    pub fn on_any_action(
        mut self,
        handler: impl Fn(&ActionInvocation, &mut FilesActionCtx<'_>) -> ActionResult + Send + Sync + 'static,
    ) -> Self {
        self.config
            .action_handlers
            .push((None, Arc::new(handler)));
        self
    }

    pub fn row_formatter(
        mut self,
        f: impl Fn(&FilesDirContext, &VfsEntry, &[Badge]) -> Vec<RowElement> + Send + Sync + 'static,
    ) -> Self {
        self.config.row_formatter = Arc::new(f);
        self
    }

    pub fn custom_sorter(
        mut self,
        f: impl Fn(&FilesDirContext, &VfsEntry, &VfsEntry) -> Ordering + Send + Sync + 'static,
    ) -> Self {
        self.config.custom_sorter = Some(Arc::new(f));
        self
    }

    /// Emacs-style conditional configuration rule evaluated per directory/environment.
    pub fn when(
        mut self,
        predicate: impl Fn(&FilesDirContext) -> bool + Send + Sync + 'static,
        configure: impl FnOnce(FilesDirOverride) -> FilesDirOverride,
    ) -> Self {
        let overrides = configure(FilesDirOverride::default());
        self.config.rules.push(FilesRule {
            predicate: Arc::new(predicate),
            overrides,
        });
        self
    }

    /// Add custom conditional items to Files' Context Menu (`m` / `Alt-Enter`).
    pub fn context_menu(
        mut self,
        contributor: impl Fn(&MenuContext) -> Vec<ContextMenuItem> + Send + Sync + 'static,
    ) -> Self {
        self.config.menu_contributors.push(Arc::new(contributor));
        self
    }
}

impl AppPlugin for FilesPlugin {
    fn id(&self) -> &'static str {
        "files"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        reg.register_view_factory(Arc::new(FilesViewFactory {
            config: Arc::new(self.config.clone()),
        }));
        reg.register_hook(Box::new(FilesHook));
        let actions = [
            (ACTION_OPEN_HOME, "Open or return to Files browser", "files"),
            (ACTION_TOGGLE_HIDDEN, "Toggle hidden files in Files browser", "files"),
            (ACTION_CYCLE_SORT, "Cycle Files directory sort order (name/mtime/size/ext)", "files"),
            (ACTION_VISUAL_SELECT, "Enter or confirm Visual Select range mode", "select"),
            (ACTION_VISUAL_UNSET, "Enter or confirm Visual Unset range mode", "select"),
            (ACTION_BULK_RENAME, "Batch rename selected/hovered items in EditorView", "files"),
            (ACTION_PREVIEW_DOWN, "Scroll Files preview pane down", "files"),
            (ACTION_PREVIEW_UP, "Scroll Files preview pane up", "files"),
            (ACTION_COPY_PATH, "Copy full path(s) to system clipboard", "files"),
            (ACTION_COPY_DIR, "Copy current directory path to system clipboard", "files"),
            (ACTION_COPY_FILENAME, "Copy filename(s) to system clipboard", "files"),
            (ACTION_COPY_STEM, "Copy filename stem(s) without extension to system clipboard", "files"),
            (ACTION_UNYANK, "Clear shared file clipboard yank/cut marks", "files"),
            (
                ACTION_TOGGLE_DIFF_PREVIEW,
                "Toggle live Git diff preview in column 3 (via git://diff)",
                "files",
            ),
        ];
        for (id, desc, cat) in actions {
            reg.register_action(ActionMeta {
                id: ActionId::new(id),
                description: desc.into(),
                category: cat.into(),
            });
        }
        reg.register_keybindings(
            "files",
            Box::new(|km| {
                km.bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "z h",
                    ACTION_TOGGLE_HIDDEN,
                    Value::Null,
                    Some("Toggle hidden files".into()),
                )
                .bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "z d",
                    ACTION_TOGGLE_DIFF_PREVIEW,
                    Value::Null,
                    Some("Toggle Git diff preview".into()),
                )
                .bind("view == 'files' && mode == 'normal'", "ctrl-h", ACTION_TOGGLE_HIDDEN)
                .bind("view == 'files' && mode == 'normal'", ",", ACTION_CYCLE_SORT)
                .bind("view == 'files' && mode == 'normal'", "e", universal::ITEM_EDIT)
                .bind("view == 'files' && mode == 'normal'", "x", universal::ITEM_CUT)
                .bind("view == 'files' && mode == 'normal'", "v", ACTION_VISUAL_SELECT)
                .bind("view == 'files' && mode == 'normal'", "V", ACTION_VISUAL_UNSET)
                .bind("view == 'files' && mode == 'normal'", "J", ACTION_PREVIEW_DOWN)
                .bind("view == 'files' && mode == 'normal'", "K", ACTION_PREVIEW_UP)
                .bind("view == 'files' && mode == 'normal'", "Y", ACTION_UNYANK)
                .bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "c c",
                    ACTION_COPY_PATH,
                    Value::Null,
                    Some("Copy full path".into()),
                )
                .bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "c d",
                    ACTION_COPY_DIR,
                    Value::Null,
                    Some("Copy directory path".into()),
                )
                .bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "c f",
                    ACTION_COPY_FILENAME,
                    Value::Null,
                    Some("Copy filename".into()),
                )
                .bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "c n",
                    ACTION_COPY_STEM,
                    Value::Null,
                    Some("Copy filename without ext".into()),
                );
            }),
        );
    }
}

struct FilesViewFactory {
    config: Arc<FilesConfig>,
}

impl ViewFactory for FilesViewFactory {
    fn view_type(&self) -> &'static str {
        "files"
    }

    fn reusable(&self) -> bool {
        // Every Files split window or tab gets its own independent browser instance (never mirrors!).
        false
    }

    fn supports_uri(&self, uri: &Uri, is_dir_hint: Option<bool>) -> Option<u32> {
        if uri.scheme() == "git" && uri.authority.contains('@') && uri.path() == "/" {
            Some(150)
        } else if is_dir_hint == Some(true) || (uri.scheme() == "state" && uri.path() == "/") {
            Some(100)
        } else if is_dir_hint.is_none() {
            Some(20)
        } else {
            None
        }
    }

    fn create(
        &self,
        uri: Uri,
        focus_id: FocusId,
        edit_scheme: &str,
        ctx: &mut ViewCtx,
    ) -> Box<dyn PluginView> {
        let mut view = FilesView::new(uri.clone(), focus_id, self.config.clone(), edit_scheme);
        view.request_refresh(ctx);
        if uri.scheme() == "file" {
            ctx.emit_event(AppEvent::DirectoryChanged {
                buffer_id: ctx.buffer_id,
                uri,
            });
        }
        Box::new(view)
    }
}

#[derive(Debug, Clone)]
enum InlinePromptKind {
    Search,
    Filter,
    Rename { from: Uri },
    Create,
    TrashConfirm { targets: Vec<Uri> },
    DeleteConfirm { targets: Vec<Uri> },
}

struct InlinePrompt {
    kind: InlinePromptKind,
    editor: TextEditorState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VisualMode {
    Select { anchor: usize },
    Unset { anchor: usize },
}

enum PreviewState {
    Empty,
    Loading(Uri),
    Dir(Vec<VfsEntry>),
    Node(UiNode),
    Error(String),
}

pub struct FilesView {
    current_dir: Uri,
    focus_id: FocusId,
    config: Arc<FilesConfig>,
    manual_show_hidden: Option<bool>,
    manual_sort_by: Option<SortBy>,
    edit_scheme: String,
    terminal_caps: TerminalCaps,

    parent_entries: Vec<VfsEntry>,
    current_entries: Vec<VfsEntry>,
    badges: HashMap<Uri, Vec<Badge>>,

    selected_idx: usize,
    scroll_offset: usize,
    parent_scroll_override: Option<usize>,
    preferred_select_name: Option<String>,
    search_query: String,
    filter_query: String,
    marked: HashSet<Uri>,
    visual_mode: Option<VisualMode>,
    pending_invalidate_dirs: Vec<Uri>,

    preview: PreviewState,
    preview_gen: u64,
    preview_scroll: usize,
    diff_preview_mode: bool,
    prompt: Option<InlinePrompt>,
}

impl FilesView {
    pub fn new(
        uri: Uri,
        focus_id: FocusId,
        config: Arc<FilesConfig>,
        edit_scheme: &str,
    ) -> Self {
        Self {
            current_dir: uri,
            focus_id,
            config,
            manual_show_hidden: None,
            manual_sort_by: None,
            edit_scheme: edit_scheme.to_string(),
            terminal_caps: TerminalCaps::default(),
            parent_entries: Vec::new(),
            current_entries: Vec::new(),
            badges: HashMap::new(),
            selected_idx: 0,
            scroll_offset: 0,
            parent_scroll_override: None,
            preferred_select_name: None,
            search_query: String::new(),
            filter_query: String::new(),
            marked: HashSet::new(),
            visual_mode: None,
            pending_invalidate_dirs: Vec::new(),
            preview: PreviewState::Empty,
            preview_gen: 0,
            preview_scroll: 0,
            diff_preview_mode: false,
            prompt: None,
        }
    }

    fn dir_context(&self, viewport_width: u16, caps: TerminalCaps) -> FilesDirContext {
        FilesDirContext {
            uri: self.current_dir.clone(),
            scheme: self.current_dir.scheme().to_string(),
            entry_count: self.current_entries.len(),
            terminal_caps: caps,
            viewport_width,
        }
    }

    fn resolved_settings(&self, ctx: &FilesDirContext) -> ResolvedDirSettings {
        let mut s = self.config.resolve_for(ctx);
        if let Some(h) = self.manual_show_hidden {
            s.show_hidden = h;
        }
        if let Some(sort) = self.manual_sort_by {
            s.sort_by = sort;
            s.custom_sorter = None;
        }
        s
    }

    fn request_refresh(&mut self, ctx: &mut ViewCtx) {
        self.terminal_caps = ctx.terminal_caps.clone();
        self.parent_scroll_override = None;
        ctx.list_dir("current", self.current_dir.clone());
        if let Some(parent) = self.current_dir.parent() {
            ctx.list_dir("parent", parent);
        } else {
            self.parent_entries.clear();
        }
    }

    fn preview_max_scroll(&self) -> Option<usize> {
        let dctx = self.dir_context(100, self.terminal_caps.clone());
        let settings = self.resolved_settings(&dctx);
        match &self.preview {
            PreviewState::Dir(entries) => Some(
                entries
                    .iter()
                    .filter(|e| settings.show_hidden || !e.is_hidden)
                    .count()
                    .saturating_sub(1),
            ),
            PreviewState::Node(node) => Some(match node.unwrap_scroll_region() {
                UiNode::RichText { lines, .. } => lines.len().saturating_sub(1),
                UiNode::VirtualList { items, .. } => items.len().saturating_sub(1),
                _ => 0,
            }),
            PreviewState::Loading(_) => None,
            PreviewState::Empty | PreviewState::Error(_) => Some(0),
        }
    }

    fn visible_entries(&self) -> Vec<VfsEntry> {
        let dctx = self.dir_context(100, self.terminal_caps.clone());
        let settings = self.resolved_settings(&dctx);
        let q = self.filter_query.to_lowercase();
        let mut list: Vec<VfsEntry> = self
            .current_entries
            .iter()
            .filter(|e| settings.show_hidden || !e.is_hidden)
            .filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q))
            .cloned()
            .collect();

        if let Some(ref custom) = settings.custom_sorter {
            list.sort_by(|a, b| custom(&dctx, a, b));
        } else {
            list.sort_by(|a, b| settings.sort_by.compare(settings.dirs_first, a, b));
        }
        list
    }

    fn hovered_entry(&self) -> Option<VfsEntry> {
        let vis = self.visible_entries();
        vis.get(self.selected_idx).cloned()
    }

    /// Active highlight-search query (reflects live text while typing inside `/` prompt!).
    fn active_search_query(&self) -> String {
        if let Some(ref p) = self.prompt
            && matches!(p.kind, InlinePromptKind::Search)
        {
            return p.editor.doc.text().trim().to_string();
        }
        self.search_query.clone()
    }

    fn search_match_indices(&self, vis: &[VfsEntry], query: &str) -> Vec<usize> {
        if query.is_empty() {
            return Vec::new();
        }
        vis.iter()
            .enumerate()
            .filter_map(|(idx, e)| (!find_smart_case_ranges(&e.name, query).is_empty()).then_some(idx))
            .collect()
    }

    fn jump_search_match(&mut self, forward: bool, include_current: bool, ctx: &mut ViewCtx) {
        if self.search_query.is_empty() {
            ctx.set_status("No active search (press / to search)");
            return;
        }
        let vis = self.visible_entries();
        let matches = self.search_match_indices(&vis, &self.search_query);
        if matches.is_empty() {
            ctx.set_status(format!("Pattern not found: {}", self.search_query));
            return;
        }
        let target_pos = if forward {
            matches
                .iter()
                .position(|&idx| {
                    if include_current {
                        idx >= self.selected_idx
                    } else {
                        idx > self.selected_idx
                    }
                })
                .unwrap_or(0)
        } else {
            matches
                .iter()
                .rposition(|&idx| {
                    if include_current {
                        idx <= self.selected_idx
                    } else {
                        idx < self.selected_idx
                    }
                })
                .unwrap_or(matches.len() - 1)
        };
        let next_idx = matches[target_pos];
        if next_idx != self.selected_idx {
            self.selected_idx = next_idx;
            self.trigger_preview(ctx);
        }
        ctx.set_status(format!(
            "Match {}/{} for '{}' (n/N to navigate)",
            target_pos + 1,
            matches.len(),
            self.search_query
        ));
    }

    /// Collect nearby image URIs (`+1`, `+2`, `-1`) for proactive background preloading.
    fn adjacent_image_uris(&self, vis: &[VfsEntry]) -> Vec<Uri> {
        if vis.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(3);
        let cur = self.selected_idx as isize;
        let len = vis.len() as isize;
        for delta in [1isize, 2, -1] {
            let idx = cur + delta;
            if idx >= 0 && idx < len {
                let entry = &vis[idx as usize];
                if !entry.is_dir()
                    && entry.uri.extension().is_some_and(is_supported_image_ext)
                    && !out.contains(&entry.uri)
                {
                    out.push(entry.uri.clone());
                }
            }
        }
        out
    }

    fn visual_range(&self) -> Option<(usize, usize)> {
        let vm = self.visual_mode?;
        let anchor = match vm {
            VisualMode::Select { anchor } | VisualMode::Unset { anchor } => anchor,
        };
        Some((anchor.min(self.selected_idx), anchor.max(self.selected_idx)))
    }

    fn row_mark_style(&self, idx: usize, uri: &Uri) -> RowMarkStyle {
        if let Some((start, end)) = self.visual_range()
            && idx >= start
            && idx <= end
        {
            return match self.visual_mode {
                Some(VisualMode::Select { .. }) => RowMarkStyle::VisualSelect,
                Some(VisualMode::Unset { .. }) => RowMarkStyle::VisualUnset,
                None => RowMarkStyle::None,
            };
        }
        if self.marked.contains(uri) {
            RowMarkStyle::Marked
        } else {
            RowMarkStyle::None
        }
    }

    /// Commit any active Visual Select/Unset range into `self.marked` and exit visual mode.
    fn commit_visual_mode(&mut self) {
        let Some(vm) = self.visual_mode.take() else {
            return;
        };
        let vis = self.visible_entries();
        if vis.is_empty() {
            return;
        }
        let anchor = match vm {
            VisualMode::Select { anchor } | VisualMode::Unset { anchor } => {
                anchor.min(vis.len() - 1)
            }
        };
        let cur = self.selected_idx.min(vis.len() - 1);
        let (start, end) = (anchor.min(cur), anchor.max(cur));
        for entry in &vis[start..=end] {
            match vm {
                VisualMode::Select { .. } => {
                    self.marked.insert(entry.uri.clone());
                }
                VisualMode::Unset { .. } => {
                    self.marked.remove(&entry.uri);
                }
            }
        }
    }

    /// Return marked URIs in deterministic visible list order (plus any hidden/filtered marks sorted by URI).
    fn ordered_marked_uris(&self) -> Vec<Uri> {
        let vis = self.visible_entries();
        let mut out = Vec::with_capacity(self.marked.len());
        let mut seen = HashSet::with_capacity(self.marked.len());
        for entry in &vis {
            if self.marked.contains(&entry.uri) {
                seen.insert(entry.uri.clone());
                out.push(entry.uri.clone());
            }
        }
        let mut extras: Vec<Uri> = self
            .marked
            .iter()
            .filter(|u| !seen.contains(*u))
            .cloned()
            .collect();
        extras.sort_by_key(|a| a.to_string());
        out.extend(extras);
        out
    }

    /// Return effective selected URIs (applying any live visual mode without mutating state) in visible order.
    fn effective_selected_uris(&self) -> Vec<Uri> {
        let vis = self.visible_entries();
        let mut effective = self.marked.clone();
        if let Some(vm) = self.visual_mode
            && !vis.is_empty()
        {
            let anchor = match vm {
                VisualMode::Select { anchor } | VisualMode::Unset { anchor } => {
                    anchor.min(vis.len() - 1)
                }
            };
            let cur = self.selected_idx.min(vis.len() - 1);
            let (start, end) = (anchor.min(cur), anchor.max(cur));
            for entry in &vis[start..=end] {
                match vm {
                    VisualMode::Select { .. } => {
                        effective.insert(entry.uri.clone());
                    }
                    VisualMode::Unset { .. } => {
                        effective.remove(&entry.uri);
                    }
                }
            }
        }
        let mut out = Vec::with_capacity(effective.len());
        let mut seen = HashSet::with_capacity(effective.len());
        for entry in &vis {
            if effective.contains(&entry.uri) {
                seen.insert(entry.uri.clone());
                out.push(entry.uri.clone());
            }
        }
        let mut extras: Vec<Uri> = effective
            .into_iter()
            .filter(|u| !seen.contains(u))
            .collect();
        extras.sort_by_key(|a| a.to_string());
        out.extend(extras);
        out
    }

    fn take_selected_or_hovered_uris(&mut self) -> Vec<Uri> {
        self.commit_visual_mode();
        if !self.marked.is_empty() {
            let uris = self.ordered_marked_uris();
            self.marked.clear();
            uris
        } else if let Some(entry) = self.hovered_entry() {
            vec![entry.uri]
        } else {
            Vec::new()
        }
    }

    fn peek_selected_or_hovered_uris(&self) -> Vec<Uri> {
        let eff = self.effective_selected_uris();
        if !eff.is_empty() {
            eff
        } else if let Some(entry) = self.hovered_entry() {
            vec![entry.uri]
        } else {
            Vec::new()
        }
    }

    fn prune_clipboard(&self, removed: &[Uri], ctx: &mut ViewCtx) {
        let clip = ctx.clipboard().clone();
        if clip.is_empty() {
            return;
        }
        let remaining: Vec<Uri> = clip
            .uris
            .into_iter()
            .filter(|u| !removed.contains(u))
            .collect();
        if remaining.is_empty() {
            ctx.clear_clipboard();
        } else if remaining.len() != ctx.clipboard().len() {
            ctx.set_clipboard(clip.op, remaining);
        }
    }

    fn clamp_selection(&mut self) {
        let len = self.visible_entries().len();
        if len == 0 {
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.visual_mode = None;
        } else {
            self.selected_idx = self.selected_idx.min(len - 1);
            if self.selected_idx < self.scroll_offset {
                self.scroll_offset = self.selected_idx;
            }
        }
    }

    fn trigger_preview(&mut self, ctx: &mut ViewCtx) {
        self.preview_gen = self.preview_gen.wrapping_add(1);
        self.preview_scroll = 0;
        let generation = self.preview_gen;

        let Some(entry) = self.hovered_entry() else {
            self.preview = PreviewState::Empty;
            return;
        };

        // Pick highest-scoring registered `FilePreviewer` (later registration breaks ties so user overrides win).
        let best_previewer = self
            .config
            .previewers
            .iter()
            .enumerate()
            .filter_map(|(idx, p)| p.supports(&entry).map(|score| (score, idx, p.clone())))
            .max_by_key(|(score, idx, _)| (*score, *idx));

        self.preview = PreviewState::Loading(entry.uri.clone());

        // Contextual `.git` portal preview (Plan 9 VFS decoupled: reads `git://summary/<parent>`!)
        if entry.is_dir() && entry.uri.scheme() == "file" && entry.name == ".git" {
            let parent_path = entry
                .uri
                .as_file_path()
                .and_then(|p| p.parent().map(|pp| pp.to_string_lossy().to_string()));
            if let Some(repo_dir) = parent_path {
                let uri_clone = entry.uri.clone();
                ctx.run_vfs_task(Box::new(move |vfs| {
                    Box::pin(async move {
                        let summary_uri = Uri::new("git", "summary", repo_dir);
                        if let Ok(bytes) = vfs.read(&summary_uri).await
                            && !bytes.is_empty()
                        {
                            let text = String::from_utf8_lossy(&bytes);
                            let node = build_git_portal_preview_node(&text);
                            return ViewMessage::Custom(Box::new(PreviewReadyMsg {
                                generation,
                                uri: uri_clone,
                                result: Ok(node),
                            }));
                        }
                        // Fallback when GitPlugin isn't loaded: list `.git/` normally
                        let res = vfs.list(&uri_clone).await;
                        ViewMessage::VfsListResult {
                            tag: format!("preview_dir:{generation}"),
                            uri: uri_clone,
                            result: res.map_err(|e| e.to_string()),
                        }
                    })
                }));
                return;
            }
        }

        if entry.is_dir() && !best_previewer.as_ref().is_some_and(|(score, _, _)| *score > 100) {
            ctx.list_dir(format!("preview_dir:{generation}"), entry.uri);
            return;
        }

        if let Some((_, _, previewer)) = best_previewer {
            if !self.diff_preview_mode
                && let Some(node) = previewer.preview_sync(&entry)
            {
                self.preview = PreviewState::Node(node);
                return;
            }
            let diff_mode = self.diff_preview_mode && entry.uri.scheme() == "file";
            let dctx = self.dir_context(100, self.terminal_caps.clone());
            let show_hidden = self.resolved_settings(&dctx).show_hidden;
            let caps = self.terminal_caps.clone();
            let entry_clone = entry.clone();
            let uri_clone = entry.uri.clone();
            ctx.run_vfs_task(Box::new(move |vfs| {
                Box::pin(async move {
                    if diff_mode {
                        let diff_uri = Uri::new("git", "diff", entry_clone.uri.path());
                        if let Ok(bytes) = vfs.read(&diff_uri).await
                            && !bytes.is_empty()
                        {
                            let text = String::from_utf8_lossy(&bytes);
                            let node = build_diff_preview_node(&entry_clone.name, &text);
                            return ViewMessage::Custom(Box::new(PreviewReadyMsg {
                                generation,
                                uri: uri_clone,
                                result: Ok(node),
                            }));
                        }
                    }
                    let req_ctx = PreviewRequestCtx {
                        vfs,
                        terminal_caps: caps,
                        show_hidden,
                    };
                    let result = previewer.preview(&entry_clone, &req_ctx).await;
                    ViewMessage::Custom(Box::new(PreviewReadyMsg {
                        generation,
                        uri: uri_clone,
                        result,
                    }))
                })
            }));
        } else {
            ctx.read_file("preview_file", entry.uri);
        }
    }

    fn move_cursor(&mut self, delta: isize, ctx: &mut ViewCtx) {
        let len = self.visible_entries().len();
        if len == 0 {
            return;
        }
        let next = (self.selected_idx as isize + delta).clamp(0, (len - 1) as isize) as usize;
        if next != self.selected_idx {
            self.selected_idx = next;
            self.trigger_preview(ctx);
        }
    }

    fn open_prompt(&mut self, kind: InlinePromptKind, label: &str, initial: &str) {
        let editor = TextEditorState::single_line(initial, &self.edit_scheme).with_prompt(label);
        self.prompt = Some(InlinePrompt { kind, editor });
    }

    fn build_context_menu(
        &self,
        clipboard: &FileClipboardState,
    ) -> (ContextMenuSpec, MenuContext) {
        let hovered = self.hovered_entry();
        let menu_ctx = MenuContext {
            view_type: "files".into(),
            current_uri: self.current_dir.clone(),
            entry: hovered.clone(),
            marked_count: self.marked.len(),
            extra: json!({
                "clipboard_count": clipboard.len(),
                "clipboard_op": match clipboard.op {
                    ClipboardOp::Copy => "copy",
                    ClipboardOp::Cut => "cut",
                },
            }),
        };

        let title = hovered
            .as_ref()
            .map(|e| format!("Actions: {}", e.name))
            .unwrap_or_else(|| format!("Directory: {}", self.current_dir.path()));

        let mut items = Vec::new();
        if let Some(ref e) = hovered {
            if e.is_dir() && e.uri.scheme() == "file" && e.name == ".git" {
                items.push(
                    ContextMenuItem::new("open", "Open Git Client", universal::ITEM_OPEN)
                        .key('o')
                        .icon(glyphs::GIT_BRANCH),
                );
                items.push(
                    ContextMenuItem::new(
                        "edit",
                        "Browse raw .git/ directory",
                        universal::ITEM_EDIT,
                    )
                    .key('e')
                    .icon(glyphs::FOLDER_OPEN),
                );
                items.push(
                    ContextMenuItem::new(
                        "open_split",
                        "Open Directory in Split",
                        universal::ITEM_OPEN_SPLIT,
                    )
                    .key('s')
                    .icon(glyphs::SPLIT)
                    .separator_after(),
                );
            } else if e.is_dir() {
                items.push(
                    ContextMenuItem::new("open", "Enter Directory", universal::ITEM_OPEN)
                        .key('o')
                        .icon(glyphs::FOLDER_OPEN),
                );
                items.push(
                    ContextMenuItem::new(
                        "open_split",
                        "Open Directory in Split",
                        universal::ITEM_OPEN_SPLIT,
                    )
                    .key('s')
                    .icon(glyphs::SPLIT)
                    .separator_after(),
                );
            } else {
                items.push(
                    ContextMenuItem::new("open", "View File (bat/less)", universal::ITEM_OPEN)
                        .key('o')
                        .icon(glyphs::FILE),
                );
                items.push(
                    ContextMenuItem::new("edit", "Edit File", universal::ITEM_EDIT)
                        .key('e')
                        .icon(glyphs::EDIT),
                );
                items.push(
                    ContextMenuItem::new("open_split", "View in Side-by-Side Split", universal::ITEM_OPEN_SPLIT)
                        .key('s')
                        .icon(glyphs::SPLIT)
                        .separator_after(),
                );
            }
            let rename_label = if self.effective_selected_uris().len() >= 2 {
                "Batch Rename in Editor..."
            } else {
                "Rename"
            };
            items.push(
                ContextMenuItem::new("rename", rename_label, universal::ITEM_RENAME)
                    .key('r')
                    .icon(glyphs::RENAME),
            );
            items.push(
                ContextMenuItem::new("yank", "Copy / Yank", universal::ITEM_YANK)
                    .key('y')
                    .icon(glyphs::COPY),
            );
            items.push(
                ContextMenuItem::new("cut", "Cut / Move", universal::ITEM_CUT)
                    .key('x')
                    .icon(glyphs::COPY),
            );
        }

        if !clipboard.is_empty() {
            let label = match clipboard.op {
                ClipboardOp::Copy => format!("Paste {} Copied Item(s)", clipboard.len()),
                ClipboardOp::Cut => format!("Move {} Cut Item(s) Here", clipboard.len()),
            };
            items.push(
                ContextMenuItem::new("paste", label, universal::ITEM_PASTE)
                    .key('p')
                    .icon(glyphs::PASTE),
            );
        }

        items.push(
            ContextMenuItem::new("create", "New File / Folder...", universal::ITEM_CREATE)
                .key('a')
                .icon(glyphs::PLUS),
        );
        items.push(
            ContextMenuItem::new("copy_path", "Copy Full Path", ACTION_COPY_PATH)
                .key('c')
                .icon(glyphs::COPY),
        );
        items.push(
            ContextMenuItem::new("sort", "Cycle Sort Order", ACTION_CYCLE_SORT)
                .key('S')
                .icon(glyphs::SORT),
        );
        items.push(
            ContextMenuItem::new("hidden", "Toggle Hidden Files", ACTION_TOGGLE_HIDDEN)
                .key('h')
                .icon(glyphs::INFO)
                .separator_after(),
        );

        if hovered.is_some() || !self.marked.is_empty() {
            items.push(
                ContextMenuItem::new("trash", "Move to Trash...", universal::ITEM_TRASH)
                    .key('d')
                    .icon(glyphs::TRASH),
            );
            items.push(
                ContextMenuItem::new("delete", "Permanently Delete...", universal::ITEM_DELETE)
                    .key('D')
                    .icon(glyphs::TRASH)
                    .danger(),
            );
        }

        for contrib in &self.config.menu_contributors {
            let extra = contrib(&menu_ctx);
            if !extra.is_empty() {
                if let Some(last) = items.last_mut() {
                    last.separator_after = true;
                }
                items.extend(extra);
            }
        }

        (ContextMenuSpec { title, items }, menu_ctx)
    }

    #[allow(clippy::too_many_arguments)]
    fn format_entry_row(
        &self,
        dctx: &FilesDirContext,
        settings: &ResolvedDirSettings,
        entry: &VfsEntry,
        selected: bool,
        mark_style: RowMarkStyle,
        clipboard: &FileClipboardState,
        highlight_query: Option<&str>,
    ) -> ListRow {
        let mut all_badges = entry.badges.clone();
        if let Some(extra) = self.badges.get(&entry.uri) {
            all_badges.extend(extra.iter().cloned());
        }
        if clipboard.contains(&entry.uri) {
            let badge = match clipboard.op {
                ClipboardOp::Copy => Badge::new("Y", ThemeToken::AccentSecondary),
                ClipboardOp::Cut => Badge::new("X", ThemeToken::StatusWarning),
            };
            all_badges.push(badge);
        }
        let mut elements = (settings.row_formatter)(dctx, entry, &all_badges);
        if let Some(q) = highlight_query
            && !q.is_empty()
        {
            elements = highlight_row_elements(elements, q);
        }
        ListRow::from_elements(
            entry.uri.to_string(),
            elements,
            selected,
            mark_style != RowMarkStyle::None,
        )
        .with_mark_style(mark_style)
    }
}

impl PluginView for FilesView {
    fn view_type(&self) -> &'static str {
        "files"
    }

    fn title(&self) -> String {
        let base = self
            .current_dir
            .file_name()
            .unwrap_or_else(|| self.current_dir.path());
        if self.filter_query.is_empty() {
            base.to_string()
        } else {
            format!("{base} [/{}]", self.filter_query)
        }
    }

    fn uri(&self) -> Uri {
        self.current_dir.clone()
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn focused_item_uri(&self) -> Option<Uri> {
        self.hovered_entry().map(|e| e.uri)
    }

    fn selected_item_uris(&self) -> Vec<Uri> {
        self.effective_selected_uris()
    }

    fn key_context(&self) -> KeyContext {
        let mut ctx = KeyContext::new()
            .with("view", "files")
            .with("uri.scheme", self.current_dir.scheme());
        if let Some(ref p) = self.prompt {
            ctx.set(
                "mode",
                if p.editor.is_insert_like() {
                    "insert"
                } else {
                    "prompt"
                },
            );
        } else {
            // Keep `mode == 'normal'` during Visual Mode so all universal motion/operator keys
            // (`j`/`k`/`gg`/`G`/`y`/`x`/`d`/`D`/`r`/`Esc`) remain active seamlessly!
            ctx.set("mode", "normal");
        }
        let visual_tag = match self.visual_mode {
            None => "none",
            Some(VisualMode::Select { .. }) => "select",
            Some(VisualMode::Unset { .. }) => "unset",
        };
        ctx.set("files.visual", visual_tag);
        let sel_count = self.effective_selected_uris().len();
        let sel_tag = match sel_count {
            0 => "none",
            1 => "single",
            _ => "multiple",
        };
        ctx.set("selection", sel_tag);
        ctx
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if let Some(ref p) = self.prompt {
            (
                format!("PROMPT:{}", p.editor.mode_name()),
                p.editor.mode_token(),
            )
        } else if let Some(vm) = self.visual_mode {
            match vm {
                VisualMode::Select { .. } => ("VISUAL".into(), ThemeToken::ModeVisual),
                VisualMode::Unset { .. } => ("UNSET".into(), ThemeToken::StatusError),
            }
        } else {
            ("FILES".into(), ThemeToken::ModeNormal)
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let dctx = self.dir_context(100, self.terminal_caps.clone());
        let settings = self.resolved_settings(&dctx);
        let vis = self.visible_entries();
        let idx = if vis.is_empty() { 0 } else { self.selected_idx + 1 };
        let sel_count = self.effective_selected_uris().len();
        let search_q = self.active_search_query();

        let mut parts = Vec::new();
        if !search_q.is_empty() {
            let hits = self.search_match_indices(&vis, &search_q);
            parts.push(format!("/{search_q} ({} hits)", hits.len()));
        }
        if !self.filter_query.is_empty() {
            parts.push(format!("filter:{}", self.filter_query));
        }
        if sel_count > 0 {
            parts.push(format!("{sel_count} sel"));
        }
        if self.diff_preview_mode {
            parts.push("diff".to_string());
        }
        parts.push(format!("{idx}/{}", vis.len()));
        parts.push(format!("sort:{}", settings.sort_by.label()));
        Some(parts.join("  "))
    }

    fn inline_minibuffer_render(&self, focused: bool) -> Option<EditorRenderData> {
        self.prompt
            .as_ref()
            .map(|p| p.editor.to_render_data(focused, Vec::new()))
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        let vis_height = ctx.viewport_height.saturating_sub(3) as usize;
        let current_name = self.current_dir.file_name().unwrap_or("");
        let dctx = self.dir_context(ctx.viewport_width, ctx.terminal_caps.clone());
        let settings = self.resolved_settings(&dctx);
        let col_border = match ctx.chrome.borders {
            WindowBorderStyle::MinimalDividers => None,
            WindowBorderStyle::RoundedBorders => Some(ThemeToken::BorderSubtle.into()),
        };

        // Column 1: Parent directory (compact formatting)
        let compact_settings = ResolvedDirSettings {
            show_hidden: settings.show_hidden,
            sort_by: settings.sort_by,
            dirs_first: settings.dirs_first,
            custom_sorter: None,
            row_formatter: Arc::new(formatters::compact_row),
        };
        let parent_rows: Vec<ListRow> = self
            .parent_entries
            .iter()
            .filter(|e| settings.show_hidden || !e.is_hidden)
            .map(|e| {
                self.format_entry_row(
                    &dctx,
                    &compact_settings,
                    e,
                    e.name == current_name,
                    RowMarkStyle::None,
                    &ctx.clipboard,
                    None,
                )
            })
            .collect();
        let parent_sel = parent_rows.iter().position(|r| r.selected).unwrap_or(0);
        let parent_scroll = self
            .parent_scroll_override
            .map(|s| s.min(parent_rows.len().saturating_sub(1)))
            .unwrap_or_else(|| compute_scroll(parent_sel, vis_height));

        let parent_col = UiNode::VirtualList {
            items: parent_rows,
            scroll_offset: parent_scroll,
            active: false,
            empty_text: "root".into(),
            bg: Some(ThemeToken::BgPanel.into()),
            border: col_border.clone(),
            title: None,
        }
        .with_scroll_id("parent");

        // Column 2: Current directory (uses resolved conditional formatter, sorter & live `/` search highlight!)
        let vis = self.visible_entries();
        let active_search = self.active_search_query();
        let search_opt = (!active_search.is_empty()).then_some(active_search.as_str());
        let cur_scroll = compute_scroll(self.selected_idx, vis_height);
        let cur_rows: Vec<ListRow> = vis
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mark_style = self.row_mark_style(i, &e.uri);
                self.format_entry_row(
                    &dctx,
                    &settings,
                    e,
                    i == self.selected_idx,
                    mark_style,
                    &ctx.clipboard,
                    search_opt,
                )
            })
            .collect();

        let current_col = UiNode::VirtualList {
            items: cur_rows,
            scroll_offset: cur_scroll,
            active: ctx.focused,
            empty_text: "(empty directory)".into(),
            bg: Some(ThemeToken::BgPanel.into()),
            border: col_border.clone(),
            title: None,
        }
        .with_scroll_id("current");

        // Column 3: Async Preview (with `J`/`K` scroll offset + adjacent image preloading!)
        let preload_uris = self.adjacent_image_uris(&vis);
        let preview_col = match &self.preview {
            PreviewState::Empty => UiNode::RichText {
                lines: vec![vec![StyledSpan::plain("No item selected").dim()]],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: col_border.clone(),
                title: None,
            },
            PreviewState::Loading(u) => UiNode::RichText {
                lines: vec![vec![StyledSpan::plain(format!(
                    "Loading {}...",
                    u.file_name().unwrap_or(u.path())
                ))
                .dim()]],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: col_border.clone(),
                title: None,
            },
            PreviewState::Dir(entries) => {
                let rows: Vec<ListRow> = entries
                    .iter()
                    .filter(|e| settings.show_hidden || !e.is_hidden)
                    .map(|e| {
                        self.format_entry_row(
                            &dctx,
                            &compact_settings,
                            e,
                            false,
                            RowMarkStyle::None,
                            &ctx.clipboard,
                            None,
                        )
                    })
                    .collect();
                let scroll = self.preview_scroll.min(rows.len().saturating_sub(1));
                UiNode::VirtualList {
                    items: rows,
                    scroll_offset: scroll,
                    active: false,
                    empty_text: "(empty dir)".into(),
                    bg: Some(ThemeToken::BgPanel.into()),
                    border: col_border.clone(),
                    title: None,
                }
            }
            PreviewState::Node(node) => {
                apply_preview_scroll_and_border(node, self.preview_scroll, col_border, preload_uris)
            }
            PreviewState::Error(e) => UiNode::RichText {
                lines: vec![vec![StyledSpan::plain(e.clone()).fg(ThemeToken::StatusError)]],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: col_border,
                title: None,
            },
        };

        UiNode::Split {
            axis: Axis::Horizontal,
            ratios: vec![18, 41, 41],
            children: vec![parent_col, current_col, preview_col.with_scroll_id("preview")],
        }
    }

    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
        // 0. User-registered Pure-Rust action middleware (`FilesPlugin::on_action` / `on_any_action`).
        if !self.config.action_handlers.is_empty() {
            let visible = self.visible_entries();
            let hovered = visible.get(self.selected_idx);
            let selected = self.effective_selected_uris();
            for (filter, handler) in &self.config.action_handlers {
                if filter.as_deref().is_none_or(|id| id == action.id.as_str()) {
                    let mut actx = FilesActionCtx {
                        current_dir: &self.current_dir,
                        hovered,
                        selected: &selected,
                        visible: &visible,
                        ctx,
                    };
                    if handler(action, &mut actx) == ActionResult::Handled {
                        return ActionResult::Handled;
                    }
                }
            }
        }

        match action.id.as_str() {
            universal::NAV_DOWN => {
                self.move_cursor(1, ctx);
                ActionResult::Handled
            }
            universal::NAV_UP => {
                self.move_cursor(-1, ctx);
                ActionResult::Handled
            }
            universal::NAV_PAGE_DOWN => {
                self.move_cursor(12, ctx);
                ActionResult::Handled
            }
            universal::NAV_PAGE_UP => {
                self.move_cursor(-12, ctx);
                ActionResult::Handled
            }
            universal::NAV_TOP => {
                self.selected_idx = 0;
                self.trigger_preview(ctx);
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                let len = self.visible_entries().len();
                if len > 0 {
                    self.selected_idx = len - 1;
                    self.trigger_preview(ctx);
                }
                ActionResult::Handled
            }
            universal::NAV_LEFT => {
                if let Some(parent) = self.current_dir.parent() {
                    self.preferred_select_name = self.current_dir.file_name().map(str::to_string);
                    self.current_dir = parent.clone();
                    self.search_query.clear();
                    self.filter_query.clear();
                    self.visual_mode = None;
                    self.selected_idx = 0;
                    self.request_refresh(ctx);
                    if parent.scheme() == "file" {
                        ctx.emit_event(AppEvent::DirectoryChanged {
                            buffer_id: ctx.buffer_id,
                            uri: parent,
                        });
                    }
                }
                ActionResult::Handled
            }
            universal::NAV_RIGHT | universal::ITEM_OPEN => {
                if action.id.as_str() == universal::ITEM_OPEN && self.visual_mode.is_some() {
                    self.commit_visual_mode();
                    let count = self.marked.len();
                    ctx.set_status(format!("{count} item(s) selected"));
                    return ActionResult::Handled;
                }
                if let Some(entry) = self.hovered_entry() {
                    if entry.is_dir()
                        && entry.uri.scheme() == "file"
                        && entry.name == ".git"
                        && let Some(parent) = entry
                            .uri
                            .as_file_path()
                            .and_then(|p| p.parent().map(|pp| pp.to_string_lossy().to_string()))
                    {
                        ctx.open_uri(
                            Uri::new("git", "status", parent),
                            Some("git".into()),
                            OpenTarget::SameWindow,
                        );
                        return ActionResult::Handled;
                    }
                    if entry.is_dir() {
                        let next_dir = entry.uri;
                        self.current_dir = next_dir.clone();
                        self.search_query.clear();
                        self.filter_query.clear();
                        self.visual_mode = None;
                        self.selected_idx = 0;
                        self.request_refresh(ctx);
                        if next_dir.scheme() == "file" {
                            ctx.emit_event(AppEvent::DirectoryChanged {
                                buffer_id: ctx.buffer_id,
                                uri: next_dir,
                            });
                        }
                    } else {
                        // Enter / `l` / `->` opens `bat`/`less`-style PagerView by default (press `e` to edit!).
                        ctx.open_uri(
                            entry.uri,
                            Some("pager".into()),
                            self.config.default_open_target,
                        );
                    }
                }
                ActionResult::Handled
            }
            universal::ITEM_EDIT => {
                if let Some(entry) = self.hovered_entry() {
                    if entry.is_dir() && entry.name == ".git" {
                        // Pressing `e` on `.git` explicitly enters the raw `.git/` directory!
                        let next_dir = entry.uri;
                        self.current_dir = next_dir.clone();
                        self.search_query.clear();
                        self.filter_query.clear();
                        self.visual_mode = None;
                        self.selected_idx = 0;
                        self.request_refresh(ctx);
                        if next_dir.scheme() == "file" {
                            ctx.emit_event(AppEvent::DirectoryChanged {
                                buffer_id: ctx.buffer_id,
                                uri: next_dir,
                            });
                        }
                    } else if !entry.is_dir() {
                        ctx.open_uri(
                            entry.uri,
                            Some("editor".into()),
                            self.config.default_open_target,
                        );
                    }
                }
                ActionResult::Handled
            }
            universal::ITEM_OPEN_SPLIT => {
                if let Some(entry) = self.hovered_entry() {
                    let pref = if entry.is_dir() { "files" } else { "pager" };
                    ctx.open_uri(entry.uri, Some(pref.into()), OpenTarget::SplitHorizontal);
                }
                ActionResult::Handled
            }
            universal::CONTEXT_MENU_OPEN => {
                let (spec, mctx) = self.build_context_menu(ctx.clipboard());
                ctx.open_context_menu(spec, mctx);
                ActionResult::Handled
            }
            universal::SELECT_TOGGLE => {
                self.commit_visual_mode();
                if let Some(entry) = self.hovered_entry() {
                    if !self.marked.remove(&entry.uri) {
                        self.marked.insert(entry.uri);
                    }
                    self.move_cursor(1, ctx);
                }
                ActionResult::Handled
            }
            universal::SELECT_ALL => {
                self.visual_mode = None;
                let vis = self.visible_entries();
                for entry in &vis {
                    self.marked.insert(entry.uri.clone());
                }
                ctx.set_status(format!("Selected {} item(s)", self.marked.len()));
                ActionResult::Handled
            }
            universal::SELECT_INVERT => {
                self.visual_mode = None;
                let vis = self.visible_entries();
                for entry in &vis {
                    if !self.marked.remove(&entry.uri) {
                        self.marked.insert(entry.uri.clone());
                    }
                }
                ctx.set_status(format!("Selection inverted ({} selected)", self.marked.len()));
                ActionResult::Handled
            }
            universal::SELECT_CLEAR => {
                if self.visual_mode.is_some() {
                    self.visual_mode = None;
                    ctx.set_status("Exited visual mode");
                } else if !self.marked.is_empty() {
                    self.marked.clear();
                    ctx.set_status("Cleared selection");
                } else if !ctx.clipboard().is_empty() {
                    ctx.clear_clipboard();
                    ctx.set_status("Cleared clipboard");
                } else if !self.search_query.is_empty() {
                    self.search_query.clear();
                    ctx.set_status("Cleared search highlight");
                } else if !self.filter_query.is_empty() {
                    self.filter_query.clear();
                    self.clamp_selection();
                    self.trigger_preview(ctx);
                    ctx.set_status("Cleared filter");
                }
                ActionResult::Handled
            }
            ACTION_VISUAL_SELECT => {
                match self.visual_mode {
                    Some(VisualMode::Select { .. }) => {
                        self.commit_visual_mode();
                        ctx.set_status(format!("{} item(s) selected", self.marked.len()));
                    }
                    _ => {
                        if !self.visible_entries().is_empty() {
                            self.visual_mode = Some(VisualMode::Select {
                                anchor: self.selected_idx,
                            });
                            ctx.set_status(
                                "Visual select (j/k extend, v/Enter confirm, Esc cancel)",
                            );
                        }
                    }
                }
                ActionResult::Handled
            }
            ACTION_VISUAL_UNSET => {
                match self.visual_mode {
                    Some(VisualMode::Unset { .. }) => {
                        self.commit_visual_mode();
                        ctx.set_status(format!("{} item(s) selected", self.marked.len()));
                    }
                    _ => {
                        if !self.visible_entries().is_empty() {
                            self.visual_mode = Some(VisualMode::Unset {
                                anchor: self.selected_idx,
                            });
                            ctx.set_status(
                                "Visual unset (j/k extend, V/Enter confirm, Esc cancel)",
                            );
                        }
                    }
                }
                ActionResult::Handled
            }
            ACTION_UNYANK => {
                ctx.clear_clipboard();
                ctx.set_status("Cleared clipboard");
                ActionResult::Handled
            }
            universal::ITEM_YANK => {
                let uris = self.take_selected_or_hovered_uris();
                if uris.is_empty() {
                    ctx.set_status("Nothing selected to copy");
                } else {
                    let count = uris.len();
                    ctx.set_clipboard(ClipboardOp::Copy, uris);
                    ctx.set_status(format!(
                        "Copied {count} item(s) to shared clipboard (press p in any pane or tab)"
                    ));
                }
                ActionResult::Handled
            }
            universal::ITEM_CUT => {
                let uris = self.take_selected_or_hovered_uris();
                if uris.is_empty() {
                    ctx.set_status("Nothing selected to cut");
                } else {
                    let count = uris.len();
                    ctx.set_clipboard(ClipboardOp::Cut, uris);
                    ctx.set_status(format!(
                        "Cut {count} item(s) to shared clipboard (press p in any pane or tab to move)"
                    ));
                }
                ActionResult::Handled
            }
            universal::ITEM_PASTE => {
                let clip = ctx.clipboard().clone();
                if clip.is_empty() {
                    ctx.set_status("Clipboard is empty");
                } else {
                    match clip.op {
                        ClipboardOp::Copy => {
                            let mut copied_any = false;
                            for src in &clip.uris {
                                if let Some(name) = src.file_name() {
                                    let mut dst = self.current_dir.join(name);
                                    if dst == *src {
                                        dst = self.current_dir.join(&format!("{name}.copy"));
                                    }
                                    ctx.copy_uri("paste", src.clone(), dst);
                                    copied_any = true;
                                }
                            }
                            if copied_any {
                                ctx.clear_clipboard();
                            }
                        }
                        ClipboardOp::Cut => {
                            let mut moved_any = false;
                            for src in &clip.uris {
                                if let Some(name) = src.file_name() {
                                    let dst = self.current_dir.join(name);
                                    if dst != *src {
                                        if let Some(src_parent) = src.parent()
                                            && !self.pending_invalidate_dirs.contains(&src_parent)
                                        {
                                            self.pending_invalidate_dirs.push(src_parent);
                                        }
                                        ctx.rename_uri("move", src.clone(), dst);
                                        moved_any = true;
                                    }
                                }
                            }
                            if moved_any {
                                ctx.clear_clipboard();
                            } else {
                                ctx.set_status("Cut item(s) already in this directory");
                            }
                        }
                    }
                }
                ActionResult::Handled
            }
            universal::ITEM_RENAME => {
                self.commit_visual_mode();
                let marked = self.ordered_marked_uris();
                if marked.len() >= 2 {
                    self.marked.clear();
                    open_bulk_rename(
                        &self.current_dir,
                        marked,
                        self.config.bulk_rename_target,
                        ctx,
                    );
                } else if marked.len() == 1 {
                    let from = marked[0].clone();
                    let name = from.file_name().unwrap_or("").to_string();
                    self.open_prompt(InlinePromptKind::Rename { from }, "Rename: ", &name);
                } else if let Some(entry) = self.hovered_entry() {
                    let name = entry.name.clone();
                    self.open_prompt(
                        InlinePromptKind::Rename { from: entry.uri },
                        "Rename: ",
                        &name,
                    );
                }
                ActionResult::Handled
            }
            ACTION_BULK_RENAME => {
                let targets = self.take_selected_or_hovered_uris();
                open_bulk_rename(
                    &self.current_dir,
                    targets,
                    self.config.bulk_rename_target,
                    ctx,
                );
                ActionResult::Handled
            }
            universal::ITEM_CREATE => {
                self.open_prompt(InlinePromptKind::Create, "Create (end with / for dir): ", "");
                ActionResult::Handled
            }
            universal::ITEM_TRASH => {
                self.commit_visual_mode();
                let targets = self.peek_selected_or_hovered_uris();
                if !targets.is_empty() {
                    let msg = format!("Move {} item(s) to Trash? (y/N): ", targets.len());
                    self.open_prompt(InlinePromptKind::TrashConfirm { targets }, &msg, "");
                }
                ActionResult::Handled
            }
            universal::ITEM_DELETE => {
                self.commit_visual_mode();
                let targets = self.peek_selected_or_hovered_uris();
                if !targets.is_empty() {
                    let msg = format!(
                        "PERMANENTLY delete {} item(s)? Type 'y' + Enter: ",
                        targets.len()
                    );
                    self.open_prompt(InlinePromptKind::DeleteConfirm { targets }, &msg, "");
                }
                ActionResult::Handled
            }
            ACTION_PREVIEW_DOWN => {
                let next = self.preview_scroll.saturating_add(5);
                self.preview_scroll = match self.preview_max_scroll() {
                    Some(max_scroll) => next.min(max_scroll),
                    None => next,
                };
                ActionResult::Handled
            }
            ACTION_PREVIEW_UP => {
                self.preview_scroll = self.preview_scroll.saturating_sub(5);
                ActionResult::Handled
            }
            ACTION_COPY_PATH => {
                let uris = self.peek_selected_or_hovered_uris();
                if !uris.is_empty() {
                    let text = uris
                        .iter()
                        .map(uri_display_path)
                        .collect::<Vec<_>>()
                        .join("\n");
                    ctx.copy_system_clipboard(text);
                    ctx.set_status(format!("Copied {} path(s) to system clipboard", uris.len()));
                }
                ActionResult::Handled
            }
            ACTION_COPY_DIR => {
                let dir_str = uri_display_path(&self.current_dir);
                ctx.copy_system_clipboard(dir_str.clone());
                ctx.set_status(format!("Copied directory path: {dir_str}"));
                ActionResult::Handled
            }
            ACTION_COPY_FILENAME => {
                let uris = self.peek_selected_or_hovered_uris();
                if !uris.is_empty() {
                    let text = uris
                        .iter()
                        .filter_map(|u| u.file_name())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !text.is_empty() {
                        ctx.copy_system_clipboard(text);
                        ctx.set_status(format!(
                            "Copied {} filename(s) to system clipboard",
                            uris.len()
                        ));
                    }
                }
                ActionResult::Handled
            }
            ACTION_COPY_STEM => {
                let uris = self.peek_selected_or_hovered_uris();
                if !uris.is_empty() {
                    let text = uris
                        .iter()
                        .filter_map(|u| {
                            let name = u.file_name()?;
                            Path::new(name)
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .or(Some(name))
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !text.is_empty() {
                        ctx.copy_system_clipboard(text);
                        ctx.set_status(format!(
                            "Copied {} filename stem(s) to system clipboard",
                            uris.len()
                        ));
                    }
                }
                ActionResult::Handled
            }
            universal::SEARCH_START => {
                self.open_prompt(InlinePromptKind::Search, "/", "");
                ActionResult::Handled
            }
            universal::SEARCH_NEXT => {
                self.jump_search_match(true, false, ctx);
                ActionResult::Handled
            }
            universal::SEARCH_PREV => {
                self.jump_search_match(false, false, ctx);
                ActionResult::Handled
            }
            universal::FILTER_START => {
                let existing = self.filter_query.clone();
                self.open_prompt(InlinePromptKind::Filter, "Filter: ", &existing);
                ActionResult::Handled
            }
            universal::ITEM_REFRESH => {
                self.request_refresh(ctx);
                ctx.set_status("Refreshed");
                ActionResult::Handled
            }
            ACTION_TOGGLE_HIDDEN => {
                let dctx = self.dir_context(100, self.terminal_caps.clone());
                let cur = self.resolved_settings(&dctx).show_hidden;
                self.manual_show_hidden = Some(!cur);
                self.clamp_selection();
                self.trigger_preview(ctx);
                ctx.set_status(if !cur {
                    "Showing hidden files"
                } else {
                    "Hiding hidden files"
                });
                ActionResult::Handled
            }
            ACTION_CYCLE_SORT => {
                let dctx = self.dir_context(100, self.terminal_caps.clone());
                let next = self.resolved_settings(&dctx).sort_by.next();
                self.manual_sort_by = Some(next);
                self.clamp_selection();
                self.trigger_preview(ctx);
                ctx.set_status(format!("Sort order: {}", next.label()));
                ActionResult::Handled
            }
            ACTION_TOGGLE_DIFF_PREVIEW => {
                self.diff_preview_mode = !self.diff_preview_mode;
                self.trigger_preview(ctx);
                ctx.set_status(if self.diff_preview_mode {
                    "Git diff preview: ON (column 3 shows git diff for modified files)"
                } else {
                    "Git diff preview: OFF"
                });
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn handle_scroll(
        &mut self,
        event: &glyphst_sdk::ScrollEvent,
        ctx: &mut ViewCtx,
    ) -> ActionResult {
        use glyphst_sdk::ScrollDirection;
        let up = match event.direction {
            ScrollDirection::Up => true,
            ScrollDirection::Down => false,
            ScrollDirection::Left | ScrollDirection::Right => return ActionResult::Ignored,
        };
        let ticks = usize::from(event.ticks.max(1));

        match event.region() {
            Some("preview") => {
                let step = ticks.saturating_mul(3);
                if up {
                    self.preview_scroll = self.preview_scroll.saturating_sub(step);
                } else {
                    let next = self.preview_scroll.saturating_add(step);
                    self.preview_scroll = match self.preview_max_scroll() {
                        Some(max_scroll) => next.min(max_scroll),
                        None => next,
                    };
                }
                ActionResult::Handled
            }
            Some("parent") => {
                let dctx = self.dir_context(100, self.terminal_caps.clone());
                let settings = self.resolved_settings(&dctx);
                let visible_parents: Vec<&VfsEntry> = self
                    .parent_entries
                    .iter()
                    .filter(|e| settings.show_hidden || !e.is_hidden)
                    .collect();
                let max_scroll = visible_parents.len().saturating_sub(1);
                let base = self.parent_scroll_override.unwrap_or_else(|| {
                    let cur_name = self.current_dir.file_name().unwrap_or("");
                    let sel = visible_parents
                        .iter()
                        .position(|e| e.name == cur_name)
                        .unwrap_or(0);
                    compute_scroll(sel, 20)
                });
                let next = if up {
                    base.saturating_sub(ticks)
                } else {
                    base.saturating_add(ticks).min(max_scroll)
                };
                self.parent_scroll_override = Some(next);
                ActionResult::Handled
            }
            _ => {
                let delta = if up {
                    -(ticks as isize)
                } else {
                    ticks as isize
                };
                self.move_cursor(delta, ctx);
                ActionResult::Handled
            }
        }
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        match msg {
            ViewMessage::VfsListResult { tag, uri, result } => match tag.as_str() {
                "current" if uri == self.current_dir => match result {
                    Ok(entries) => {
                        let valid_uris: HashSet<Uri> =
                            entries.iter().map(|e| e.uri.clone()).collect();
                        self.marked.retain(|u| valid_uris.contains(u));
                        self.current_entries = entries;
                        if let Some(pref) = self.preferred_select_name.take()
                            && let Some(pos) =
                                self.visible_entries().iter().position(|e| e.name == pref)
                        {
                            self.selected_idx = pos;
                        }
                        self.clamp_selection();
                        self.trigger_preview(ctx);
                    }
                    Err(e) => ctx.set_error(e),
                },
                "parent" => {
                    if let Ok(entries) = result {
                        self.parent_entries = entries;
                    }
                }
                t if t == "preview_dir"
                    || t.strip_prefix("preview_dir:")
                        .and_then(|g| g.parse::<u64>().ok())
                        == Some(self.preview_gen) =>
                {
                    match result {
                        Ok(entries) => self.preview = PreviewState::Dir(entries),
                        Err(e) => self.preview = PreviewState::Error(e),
                    }
                }
                _ => {}
            },
            ViewMessage::VfsReadResult { tag, uri, result } if tag == "preview_file" => {
                match result {
                    Ok(bytes) => {
                        let sample = &bytes[..bytes.len().min(32 * 1024)];
                        if sample.contains(&0) {
                            let name = uri.file_name().unwrap_or("file").to_string();
                            self.preview = PreviewState::Node(UiNode::RichText {
                                lines: vec![
                                    vec![StyledSpan::plain(name).bold()],
                                    vec![StyledSpan::plain(format!(
                                        "Binary file ({})",
                                        format_size(bytes.len() as u64)
                                    ))
                                    .dim()],
                                ],
                                scroll_offset: 0,
                                wrap: true,
                                bg: Some(ThemeToken::BgPanel.into()),
                                border: None,
                                title: None,
                            });
                        } else {
                            let text = String::from_utf8_lossy(sample);
                            let lines: Vec<Vec<StyledSpan>> = text
                                .lines()
                                .take(500)
                                .map(|line| style_preview_line(uri.extension(), line))
                                .collect();
                            self.preview = PreviewState::Node(UiNode::RichText {
                                lines,
                                scroll_offset: 0,
                                wrap: false,
                                bg: Some(ThemeToken::BgPanel.into()),
                                border: None,
                                title: None,
                            });
                        }
                    }
                    Err(e) => self.preview = PreviewState::Error(e),
                }
            }
            ViewMessage::VfsOpResult { result, .. } => match result {
                Ok(msg) => {
                    ctx.set_status(msg);
                    self.marked.clear();
                    self.visual_mode = None;
                    self.request_refresh(ctx);
                    for dir in std::mem::take(&mut self.pending_invalidate_dirs) {
                        ctx.push(glyphst_sdk::ViewCommand::EmitEvent(
                            AppEvent::VfsInvalidated { uri: dir },
                        ));
                    }
                    ctx.push(glyphst_sdk::ViewCommand::EmitEvent(
                        AppEvent::VfsInvalidated {
                            uri: self.current_dir.clone(),
                        },
                    ));
                }
                Err(e) => ctx.set_error(e),
            },
            ViewMessage::BadgesReady { parent, updates }
                if parent == self.current_dir
                    || self.current_dir.parent().as_ref() == Some(&parent)
                    || self.hovered_entry().is_some_and(|e| e.uri == parent) =>
            {
                for (u, b) in updates {
                    if b.is_empty() {
                        self.badges.remove(&u);
                    } else {
                        self.badges.insert(u, b);
                    }
                }
            }
            ViewMessage::Custom(boxed) => {
                if let Ok(ready) = boxed.downcast::<PreviewReadyMsg>() {
                    if ready.generation != self.preview_gen {
                        return;
                    }
                    if self
                        .hovered_entry()
                        .is_some_and(|e| e.uri == ready.uri)
                    {
                        self.preview = match ready.result {
                            Ok(node) => PreviewState::Node(node),
                            Err(e) => PreviewState::Error(e),
                        };
                    }
                }
            }
            _ => {}
        }
    }

    fn on_event(&mut self, event: &AppEvent, ctx: &mut ViewCtx) {
        match event {
            AppEvent::EditSchemeChanged { scheme_id } => {
                self.edit_scheme = scheme_id.clone();
                if let Some(ref mut p) = self.prompt {
                    p.editor.switch_scheme_by_id(scheme_id);
                }
            }
            AppEvent::BufferSaved { uri } => {
                if is_ancestor_uri(&self.current_dir, uri) {
                    self.request_refresh(ctx);
                } else if self.hovered_entry().is_some_and(|e| e.uri == *uri) {
                    self.trigger_preview(ctx);
                }
            }
            AppEvent::VfsInvalidated { uri }
                if *uri == self.current_dir
                    || self.current_dir.parent().as_ref() == Some(uri)
                    || is_ancestor_uri(uri, &self.current_dir) =>
            {
                self.request_refresh(ctx);
            }
            _ => {}
        }
    }

    fn active_editor(&self) -> Option<&dyn EditTarget> {
        self.prompt
            .as_ref()
            .map(|p| &p.editor as &dyn EditTarget)
    }

    fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
        self.prompt
            .as_mut()
            .map(|p| &mut p.editor as &mut dyn EditTarget)
    }

    fn on_editor_submitted(&mut self, text: String, ctx: &mut ViewCtx) {
        let Some(prompt) = self.prompt.take() else {
            return;
        };
        let trimmed = text.trim();
        match prompt.kind {
            InlinePromptKind::Search => {
                self.search_query = trimmed.to_string();
                if self.search_query.is_empty() {
                    ctx.set_status("Cleared search");
                } else {
                    self.jump_search_match(true, true, ctx);
                }
            }
            InlinePromptKind::Filter => {
                self.filter_query = trimmed.to_string();
                self.selected_idx = 0;
                self.clamp_selection();
                self.trigger_preview(ctx);
            }
            InlinePromptKind::Rename { from } => {
                if !trimmed.is_empty() {
                    let to = self.current_dir.join(trimmed);
                    self.preferred_select_name = Some(trimmed.to_string());
                    ctx.rename_uri("rename", from, to);
                }
            }
            InlinePromptKind::Create => {
                if let Some(dir_name) = trimmed.strip_suffix('/') {
                    if !dir_name.is_empty() {
                        let target = self.current_dir.join(dir_name);
                        self.preferred_select_name = Some(dir_name.to_string());
                        ctx.create_dir("create_dir", target);
                    }
                } else if !trimmed.is_empty() {
                    let target = self.current_dir.join(trimmed);
                    self.preferred_select_name = Some(trimmed.to_string());
                    ctx.create_file("create_file", target);
                }
            }
            InlinePromptKind::TrashConfirm { targets } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    self.prune_clipboard(&targets, ctx);
                    for u in targets {
                        ctx.trash_uri("trash", u);
                    }
                } else {
                    ctx.set_status("Trash cancelled");
                }
            }
            InlinePromptKind::DeleteConfirm { targets } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    self.prune_clipboard(&targets, ctx);
                    for u in targets {
                        ctx.remove_uri("delete", u);
                    }
                } else {
                    ctx.set_status("Delete cancelled");
                }
            }
        }
    }

    fn on_editor_cancelled(&mut self, _ctx: &mut ViewCtx) {
        self.prompt = None;
    }
}

fn find_smart_case_ranges(text: &str, query: &str) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let case_sensitive = query.chars().any(char::is_uppercase);
    let hay: Vec<char> = if case_sensitive {
        text.chars().collect()
    } else {
        text.to_lowercase().chars().collect()
    };
    let needle: Vec<char> = if case_sensitive {
        query.chars().collect()
    } else {
        query.to_lowercase().chars().collect()
    };
    if needle.is_empty() || needle.len() > hay.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + needle.len() <= hay.len() {
        if hay[i..(i + needle.len())] == needle[..] {
            out.push((i, i + needle.len()));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// Split matching character ranges inside filename `RowElement::Text` spans into highlighted spans
/// so `/` highlight search works automatically with built-in and custom `RowFormatter`s.
fn highlight_row_elements(elements: Vec<RowElement>, query: &str) -> Vec<RowElement> {
    let mut out = Vec::with_capacity(elements.len());
    let mut past_spacer = false;
    for elem in elements {
        if matches!(elem, RowElement::Spacer) {
            past_spacer = true;
            out.push(elem);
            continue;
        }
        if !past_spacer
            && let RowElement::Text(span) = elem
        {
            let ranges = find_smart_case_ranges(&span.text, query);
            if ranges.is_empty() {
                out.push(RowElement::Text(span));
                continue;
            }
            let chars: Vec<char> = span.text.chars().collect();
            let mut cursor = 0usize;
            for (s, e) in ranges {
                let s = s.min(chars.len());
                let e = e.min(chars.len());
                if s > cursor {
                    let mut normal = span.clone();
                    normal.text = chars[cursor..s].iter().collect();
                    out.push(RowElement::Text(normal));
                }
                if e > s {
                    let matched_text: String = chars[s..e].iter().collect();
                    out.push(RowElement::Text(
                        StyledSpan::plain(matched_text)
                            .fg(ThemeToken::FgOnAccent)
                            .bg(ThemeToken::ModeLeader)
                            .bold(),
                    ));
                }
                cursor = e;
            }
            if cursor < chars.len() {
                let mut tail = span.clone();
                tail.text = chars[cursor..].iter().collect();
                out.push(RowElement::Text(tail));
            }
        } else {
            out.push(elem);
        }
    }
    out
}

fn uri_display_path(uri: &Uri) -> String {
    uri.as_file_path()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| uri.to_string())
}

fn is_ancestor_uri(ancestor: &Uri, candidate: &Uri) -> bool {
    if ancestor.scheme != candidate.scheme || ancestor.authority != candidate.authority {
        return false;
    }
    if ancestor.path == "/" {
        return true;
    }
    let anc = ancestor.path.trim_end_matches('/');
    let cand = candidate.path.trim_end_matches('/');
    cand == anc || cand.strip_prefix(anc).is_some_and(|rest| rest.starts_with('/'))
}

struct FilesHook;

impl GlobalPluginHook for FilesHook {
    fn id(&self) -> &'static str {
        "files"
    }

    fn app_entry(
        &self,
        active_uri: Option<&Uri>,
        _active_view_type: Option<&str>,
    ) -> Option<AppEntry> {
        let summary = active_uri
            .and_then(|u| u.as_file_path())
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
            .filter(|s| !s.is_empty())
            .map(|n| format!("~/{n}"))
            .unwrap_or_else(|| "Spatial 3-column file manager".into());
        Some(AppEntry {
            id: "files".into(),
            label: "Files".into(),
            icon: glyphs::FOLDER,
            accent: ThemeToken::AccentPrimary,
            launch_action: ActionId::new(ACTION_OPEN_HOME),
            view_types: vec!["files".into(), "pager".into(), "editor".into()],
            badge: None,
            summary,
            priority: 10,
        })
    }

    fn app_preview(&self, active_uri: Option<&Uri>, _width: u16, _height: u16) -> Option<UiNode> {
        let dir = active_uri
            .and_then(|u| u.as_file_path())
            .map(|p| {
                if p.is_file() {
                    p.parent().unwrap_or(&p).to_path_buf()
                } else {
                    p
                }
            })
            .or_else(|| std::env::var("HOME").ok().map(std::path::PathBuf::from))
            .or_else(|| std::env::current_dir().ok())?;

        let mut lines = vec![vec![
            StyledSpan::plain(format!(" {}", dir.display()))
                .fg(ThemeToken::FgMuted)
                .italic(),
        ]];
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut entries: Vec<(bool, String)> = rd
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') {
                        return None;
                    }
                    let is_dir = e.file_type().ok().is_some_and(|t| t.is_dir());
                    Some((is_dir, name))
                })
                .collect();
            entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            for (is_dir, name) in entries.iter().take(12) {
                if *is_dir {
                    lines.push(vec![
                        StyledSpan::plain(" ▸ ").fg(ThemeToken::AccentPrimary),
                        StyledSpan::plain(format!("{name}/"))
                            .fg(ThemeToken::FgPrimary)
                            .bold(),
                    ]);
                } else {
                    lines.push(vec![
                        StyledSpan::plain("   ").fg(ThemeToken::FgMuted),
                        StyledSpan::plain(name.clone()).fg(ThemeToken::FgSecondary),
                    ]);
                }
            }
            if entries.len() > 12 {
                lines.push(vec![
                    StyledSpan::plain(format!("   … +{} more", entries.len() - 12))
                        .fg(ThemeToken::FgMuted)
                        .italic(),
                ]);
            }
        }
        Some(UiNode::RichText {
            lines,
            scroll_offset: 0,
            wrap: false,
            bg: Some(ThemeToken::BgPanel.into()),
            border: None,
            title: None,
        })
    }

    fn handle_action(
        &mut self,
        action: &ActionInvocation,
        gctx: &mut GlobalActionCtx<'_>,
    ) -> ActionResult {
        if action.id.as_str() == ACTION_OPEN_HOME {
            let target_dir = gctx
                .active_uri
                .and_then(|u| u.as_file_path())
                .map(|p| {
                    if p.is_file() {
                        p.parent().unwrap_or(&p).to_path_buf()
                    } else {
                        p
                    }
                })
                .or_else(|| std::env::current_dir().ok())
                .or_else(|| std::env::var("HOME").ok().map(std::path::PathBuf::from))
                .unwrap_or_else(|| std::path::PathBuf::from("/"));
            gctx.ctx.open_uri(
                Uri::file(target_dir),
                Some("files".into()),
                OpenTarget::SameWindow,
            );
            return ActionResult::Handled;
        }
        ActionResult::Ignored
    }
}

fn build_git_portal_preview_node(summary_text: &str) -> UiNode {
    let mut lines: Vec<Vec<StyledSpan>> = Vec::new();
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked = Vec::new();
    let mut commits = Vec::new();

    for line in summary_text.lines() {
        if let Some(repo) = line.strip_prefix("REPO ") {
            lines.push(vec![
                StyledSpan::plain(format!(" Git Repository: {repo}"))
                    .fg(ThemeToken::AccentSecondary)
                    .bold(),
            ]);
        } else if let Some(branch) = line.strip_prefix("BRANCH ") {
            lines.push(vec![
                StyledSpan::plain(" Branch: ").fg(ThemeToken::FgMuted),
                StyledSpan::plain(branch)
                    .fg(ThemeToken::AccentPrimary)
                    .bold(),
            ]);
        } else if let Some(counts) = line.strip_prefix("COUNTS ") {
            lines.push(vec![
                StyledSpan::plain(format!(" Status: {counts}")).fg(ThemeToken::FgSecondary),
            ]);
            lines.push(vec![
                StyledSpan::plain("────────────────────────────────────")
                    .fg(ThemeToken::BorderSubtle),
            ]);
        } else if let Some(p) = line.strip_prefix("STAGED ") {
            staged.push(p.to_string());
        } else if let Some(p) = line.strip_prefix("UNSTAGED ") {
            unstaged.push(p.to_string());
        } else if let Some(p) = line.strip_prefix("UNTRACKED ") {
            untracked.push(p.to_string());
        } else if let Some(c) = line.strip_prefix("COMMIT ") {
            commits.push(c.to_string());
        }
    }

    if !staged.is_empty() {
        lines.push(vec![
            StyledSpan::plain(" Staged:")
                .fg(ThemeToken::StatusSuccess)
                .bold(),
        ]);
        for p in staged {
            lines.push(vec![
                StyledSpan::plain(format!("  + {p}")).fg(ThemeToken::StatusSuccess),
            ]);
        }
    }
    if !unstaged.is_empty() {
        lines.push(vec![
            StyledSpan::plain(" Unstaged:")
                .fg(ThemeToken::StatusWarning)
                .bold(),
        ]);
        for p in unstaged {
            lines.push(vec![
                StyledSpan::plain(format!("  ~ {p}")).fg(ThemeToken::StatusWarning),
            ]);
        }
    }
    if !untracked.is_empty() {
        lines.push(vec![
            StyledSpan::plain(" Untracked:")
                .fg(ThemeToken::FgMuted)
                .bold(),
        ]);
        for p in untracked {
            lines.push(vec![
                StyledSpan::plain(format!("  ? {p}")).fg(ThemeToken::FgMuted),
            ]);
        }
    }
    if !commits.is_empty() {
        lines.push(Vec::new());
        lines.push(vec![
            StyledSpan::plain(" Recent Commits:")
                .fg(ThemeToken::AccentPrimary)
                .bold(),
        ]);
        for c in commits {
            if let Some((oid, msg)) = c.split_once(' ') {
                lines.push(vec![
                    StyledSpan::plain(format!("  {oid} ")).fg(ThemeToken::AccentSecondary),
                    StyledSpan::plain(msg).fg(ThemeToken::FgSecondary),
                ]);
            }
        }
    }
    lines.push(Vec::new());
    lines.push(vec![
        StyledSpan::plain(" Enter / l: open Git client · e: browse raw .git/")
            .fg(ThemeToken::FgMuted),
    ]);

    UiNode::RichText {
        lines,
        scroll_offset: 0,
        wrap: true,
        bg: Some(ThemeToken::BgPanel.into()),
        border: None,
        title: None,
    }
}

fn build_diff_preview_node(name: &str, diff_text: &str) -> UiNode {
    let mut lines: Vec<Vec<StyledSpan>> = Vec::new();
    lines.push(vec![
        StyledSpan::plain(format!("Git Diff: {name}"))
            .fg(ThemeToken::AccentPrimary)
            .bold(),
    ]);
    for line in diff_text.lines().take(600) {
        let styled = if line.starts_with("+++") || line.starts_with("---") || line.starts_with("diff ") {
            vec![StyledSpan::plain(line).fg(ThemeToken::AccentPrimary).bold()]
        } else if line.starts_with("@@") {
            vec![StyledSpan::plain(line).fg(ThemeToken::StatusInfo).bold()]
        } else if line.starts_with('+') {
            vec![StyledSpan::plain(line)
                .fg(ThemeToken::DiffAddedFg)
                .bg(ThemeToken::DiffAddedBg)]
        } else if line.starts_with('-') {
            vec![StyledSpan::plain(line)
                .fg(ThemeToken::DiffDeletedFg)
                .bg(ThemeToken::DiffDeletedBg)]
        } else {
            vec![StyledSpan::plain(line).fg(ThemeToken::FgSecondary)]
        };
        lines.push(styled);
    }
    UiNode::RichText {
        lines,
        scroll_offset: 0,
        wrap: false,
        bg: Some(ThemeToken::BgPanel.into()),
        border: None,
        title: None,
    }
}

fn compute_scroll(selected: usize, viewport_height: usize) -> usize {
    if viewport_height == 0 || selected < viewport_height {
        0
    } else {
        selected + 1 - viewport_height
    }
}

pub fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        format!("{:.1}G", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1}M", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1}K", bytes as f64 / KB as f64)
    } else {
        format!("{bytes}B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{BufferId, EditRouteOutcome, EntryKind, KeyStroke, TaskRequest, ViewCommand};

    fn make_entry(dir: &str, name: &str, kind: EntryKind, size: u64, mtime: i64) -> VfsEntry {
        VfsEntry {
            uri: Uri::file(format!("{dir}/{name}")),
            name: name.to_string(),
            kind,
            size: Some(size),
            modified_secs: Some(mtime),
            badges: Vec::new(),
            columns: Vec::new(),
            is_hidden: name.starts_with('.'),
            readonly: false,
        }
    }

    #[test]
    fn files_factory_is_non_reusable_so_panes_never_mirror() {
        let factory = FilesViewFactory {
            config: Arc::new(FilesConfig::default()),
        };
        assert_eq!(factory.view_type(), "files");
        assert!(!factory.reusable());
    }

    #[test]
    fn conditional_rules_sorting_row_elements_and_custom_context_menu() {
        let plugin = FilesPlugin::default()
            .when(
                |ctx| ctx.uri.path().contains("Downloads"),
                |cfg| {
                    cfg.sort_by(SortBy::ModifiedDesc)
                        .row_formatter(formatters::media_aware_row)
                },
            )
            .context_menu(|mctx| {
                if mctx
                    .entry
                    .as_ref()
                    .and_then(|e| e.uri.extension())
                    == Some("png")
                {
                    vec![ContextMenuItem::new("custom_img", "Inspect Image", "img.inspect").key('I')]
                } else {
                    Vec::new()
                }
            });

        let dir = Uri::file("/tmp/Downloads");
        let mut view = FilesView::new(dir.clone(), FocusId(1), Arc::new(plugin.config), "modern");
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());

        view.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: dir.clone(),
                result: Ok(vec![
                    make_entry("/tmp/Downloads", "older.rs", EntryKind::File, 100, 1000),
                    make_entry("/tmp/Downloads", "newer.png", EntryKind::File, 5000, 9999),
                ]),
            },
            &mut ctx,
        );

        assert_eq!(view.mode_badge().0, "FILES");

        // Conditional rule sorted Downloads by ModifiedDesc -> newer.png comes FIRST!
        let vis = view.visible_entries();
        assert_eq!(vis[0].name, "newer.png");
        assert_eq!(vis[1].name, "older.rs");

        // Conditional media_aware_row emits GUI-ready RowElement::Image for newer.png!
        let dctx = view.dir_context(100, TerminalCaps::default());
        let settings = view.resolved_settings(&dctx);
        let row = view.format_entry_row(
            &dctx,
            &settings,
            &vis[0],
            true,
            RowMarkStyle::None,
            &FileClipboardState::default(),
            None,
        );
        assert!(row.elements.iter().any(|e| matches!(e, RowElement::Image { .. })));

        // Context menu includes our conditional custom item for `.png`!
        let (spec, _) = view.build_context_menu(&FileClipboardState::default());
        assert!(spec.items.iter().any(|i| i.id == "custom_img" && i.key_hint == Some('I')));

        // Inline Filter uses shared glyphst-edit
        assert_eq!(
            view.handle_action(&ActionInvocation::new(universal::FILTER_START), &mut ctx),
            ActionResult::Handled
        );
        {
            let ed = view.active_editor_mut().unwrap();
            assert_eq!(ed.handle_key(KeyStroke::char('o')), EditRouteOutcome::Consumed);
            assert_eq!(
                ed.handle_key(KeyStroke::parse("enter").unwrap()),
                EditRouteOutcome::Submitted("o".into())
            );
        }
        view.on_editor_submitted("o".into(), &mut ctx);
        assert_eq!(view.visible_entries().len(), 1);
        assert_eq!(view.visible_entries()[0].name, "older.rs");
    }

    #[test]
    fn cross_pane_cut_and_paste_uses_shared_clipboard() {
        let src_dir = Uri::file("/tmp/pane_a");
        let dst_dir = Uri::file("/tmp/pane_b");
        let cfg = Arc::new(FilesConfig::default());

        let mut pane_a = FilesView::new(src_dir.clone(), FocusId(1), cfg.clone(), "modern");
        let mut pane_b = FilesView::new(dst_dir.clone(), FocusId(2), cfg, "modern");

        let mut ctx_a = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        pane_a.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: src_dir.clone(),
                result: Ok(vec![make_entry(
                    "/tmp/pane_a",
                    "report.md",
                    EntryKind::File,
                    42,
                    100,
                )]),
            },
            &mut ctx_a,
        );

        // Cut in Pane A
        let mut cut_ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        assert_eq!(
            pane_a.handle_action(&ActionInvocation::new(universal::ITEM_CUT), &mut cut_ctx),
            ActionResult::Handled
        );
        let shared_clip = cut_ctx.clipboard().clone();
        assert_eq!(shared_clip.op, ClipboardOp::Cut);
        assert_eq!(shared_clip.uris, vec![Uri::file("/tmp/pane_a/report.md")]);

        // Paste in Pane B with shared clipboard -> emits Rename + ClearClipboard!
        let mut paste_ctx = ViewCtx::new(BufferId(2), "modern".into(), TerminalCaps::default())
            .with_clipboard(shared_clip);
        assert_eq!(
            pane_b.handle_action(&ActionInvocation::new(universal::ITEM_PASTE), &mut paste_ctx),
            ActionResult::Handled
        );
        let cmds = paste_ctx.into_commands();
        assert!(cmds.iter().any(|c| matches!(
            c,
            ViewCommand::Task(TaskRequest::Rename { from, to, .. })
                if *from == Uri::file("/tmp/pane_a/report.md")
                    && *to == Uri::file("/tmp/pane_b/report.md")
        )));
        assert!(cmds.iter().any(|c| matches!(c, ViewCommand::ClearClipboard)));
    }

    #[test]
    fn visual_selection_invert_select_all_and_deterministic_ordering() {
        let dir = Uri::file("/tmp/sel_test");
        let cfg = Arc::new(FilesConfig::default());
        let mut view = FilesView::new(dir.clone(), FocusId(1), cfg, "modern");
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());

        view.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: dir.clone(),
                result: Ok(vec![
                    make_entry("/tmp/sel_test", "a.txt", EntryKind::File, 10, 100),
                    make_entry("/tmp/sel_test", "b.txt", EntryKind::File, 10, 100),
                    make_entry("/tmp/sel_test", "c.txt", EntryKind::File, 10, 100),
                    make_entry("/tmp/sel_test", "d.txt", EntryKind::File, 10, 100),
                ]),
            },
            &mut ctx,
        );

        // Visual select a.txt..=c.txt (`v`, `j`, `j`, `Enter`)
        view.handle_action(&ActionInvocation::new(ACTION_VISUAL_SELECT), &mut ctx);
        assert_eq!(view.mode_badge().0, "VISUAL");
        assert_eq!(view.key_context().get("files.visual"), Some("select"));
        view.handle_action(&ActionInvocation::new(universal::NAV_DOWN), &mut ctx);
        view.handle_action(&ActionInvocation::new(universal::NAV_DOWN), &mut ctx);
        assert_eq!(view.key_context().get("selection"), Some("multiple"));
        assert_eq!(
            view.row_mark_style(1, &Uri::file("/tmp/sel_test/b.txt")),
            RowMarkStyle::VisualSelect
        );

        // Enter commits visual range in exact visible order
        view.handle_action(&ActionInvocation::new(universal::ITEM_OPEN), &mut ctx);
        assert_eq!(view.mode_badge().0, "FILES");
        assert_eq!(
            view.ordered_marked_uris(),
            vec![
                Uri::file("/tmp/sel_test/a.txt"),
                Uri::file("/tmp/sel_test/b.txt"),
                Uri::file("/tmp/sel_test/c.txt"),
            ]
        );

        // Invert selection (`Ctrl-r`) -> only d.txt remains selected
        view.handle_action(&ActionInvocation::new(universal::SELECT_INVERT), &mut ctx);
        assert_eq!(
            view.ordered_marked_uris(),
            vec![Uri::file("/tmp/sel_test/d.txt")]
        );

        // Select all (`Ctrl-a`) -> all 4 in visible order
        view.handle_action(&ActionInvocation::new(universal::SELECT_ALL), &mut ctx);
        assert_eq!(view.ordered_marked_uris().len(), 4);

        // Visual unset (`V` on c.txt, move to b.txt, confirm `V`)
        view.handle_action(&ActionInvocation::new(ACTION_VISUAL_UNSET), &mut ctx);
        assert_eq!(view.mode_badge().0, "UNSET");
        view.handle_action(&ActionInvocation::new(universal::NAV_UP), &mut ctx);
        assert_eq!(
            view.row_mark_style(1, &Uri::file("/tmp/sel_test/b.txt")),
            RowMarkStyle::VisualUnset
        );
        view.handle_action(&ActionInvocation::new(ACTION_VISUAL_UNSET), &mut ctx);
        assert_eq!(
            view.ordered_marked_uris(),
            vec![
                Uri::file("/tmp/sel_test/a.txt"),
                Uri::file("/tmp/sel_test/d.txt"),
            ]
        );
    }

    #[test]
    fn copy_state_mark_cleared_after_paste_re_yank_and_esc() {
        let dir = Uri::file("/tmp/clip_bug");
        let cfg = Arc::new(FilesConfig::default());
        let mut view = FilesView::new(dir.clone(), FocusId(1), cfg, "modern");
        let mut init_ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: dir.clone(),
                result: Ok(vec![
                    make_entry("/tmp/clip_bug", "a.txt", EntryKind::File, 10, 100),
                    make_entry("/tmp/clip_bug", "b.txt", EntryKind::File, 10, 100),
                ]),
            },
            &mut init_ctx,
        );

        // 1. Yank a.txt -> clipboard holds [a.txt]
        let mut ctx1 = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.handle_action(&ActionInvocation::new(universal::ITEM_YANK), &mut ctx1);
        let clip_a = ctx1.clipboard().clone();
        assert_eq!(clip_a.uris, vec![Uri::file("/tmp/clip_bug/a.txt")]);

        // 2. Paste in same dir -> MUST emit Copy AND ClearClipboard (fixing stuck `Y` mark bug!)
        let mut paste_ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default())
            .with_clipboard(clip_a.clone());
        view.handle_action(&ActionInvocation::new(universal::ITEM_PASTE), &mut paste_ctx);
        assert!(paste_ctx.clipboard().is_empty());
        let paste_cmds = paste_ctx.into_commands();
        assert!(paste_cmds
            .iter()
            .any(|c| matches!(c, ViewCommand::Task(TaskRequest::Copy { .. }))));
        assert!(paste_cmds
            .iter()
            .any(|c| matches!(c, ViewCommand::ClearClipboard)));

        // 3. Re-yanking b.txt replaces a.txt in clipboard cleanly
        let mut ctx2 = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default())
            .with_clipboard(clip_a);
        view.handle_action(&ActionInvocation::new(universal::NAV_DOWN), &mut ctx2);
        view.handle_action(&ActionInvocation::new(universal::ITEM_YANK), &mut ctx2);
        assert_eq!(ctx2.clipboard().uris, vec![Uri::file("/tmp/clip_bug/b.txt")]);
        assert!(!ctx2.clipboard().contains(&Uri::file("/tmp/clip_bug/a.txt")));

        // 4. Pressing Esc (`select.clear`) with no marks clears the clipboard too!
        let clip_b = ctx2.clipboard().clone();
        let mut esc_ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default())
            .with_clipboard(clip_b);
        view.handle_action(&ActionInvocation::new(universal::SELECT_CLEAR), &mut esc_ctx);
        assert!(esc_ctx.clipboard().is_empty());
    }

    #[test]
    fn custom_action_middleware_and_cyclic_bulk_rename_planner() {
        // 1. Test cyclic swap (a <-> b) and validation errors in `plan_bulk_renames`
        let dir = Uri::file("/tmp/br");
        let existing: HashSet<String> = ["a.txt", "b.txt", "keep.txt"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let originals = vec![Uri::file("/tmp/br/a.txt"), Uri::file("/tmp/br/b.txt")];

        // Swap succeeds via 2-phase temp staging (4 steps, zero overwrite)
        let steps = plan_bulk_renames(
            &dir,
            &originals,
            &["b.txt".into(), "a.txt".into()],
            &existing,
        )
        .unwrap();
        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0].from, Uri::file("/tmp/br/a.txt"));
        assert_eq!(steps[1].from, Uri::file("/tmp/br/b.txt"));
        assert_eq!(steps[2].to, Uri::file("/tmp/br/b.txt"));
        assert_eq!(steps[3].to, Uri::file("/tmp/br/a.txt"));

        // Line count mismatch rejected
        assert!(plan_bulk_renames(&dir, &originals, &["only_one.txt".into()], &existing).is_err());
        // Duplicate target rejected
        assert!(
            plan_bulk_renames(&dir, &originals, &["dup.txt".into(), "dup.txt".into()], &existing)
                .is_err()
        );
        // Collision with untouched existing file rejected
        assert!(
            plan_bulk_renames(&dir, &originals, &["keep.txt".into(), "x.txt".into()], &existing)
                .is_err()
        );

        // 2. Test user-registered `FilesPlugin::on_action(...)` middleware receives ordered selections
        let plugin = FilesPlugin::default().on_action("custom.batch", |_inv, actx| {
            let joined = actx
                .selected
                .iter()
                .filter_map(|u| u.file_name())
                .collect::<Vec<_>>()
                .join(",");
            actx.ctx.set_status(format!("batch:{joined}"));
            ActionResult::Handled
        });
        let mut view = FilesView::new(dir.clone(), FocusId(1), Arc::new(plugin.config), "modern");
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: dir,
                result: Ok(vec![
                    make_entry("/tmp/br", "a.txt", EntryKind::File, 10, 100),
                    make_entry("/tmp/br", "b.txt", EntryKind::File, 10, 100),
                ]),
            },
            &mut ctx,
        );
        view.handle_action(&ActionInvocation::new(universal::SELECT_ALL), &mut ctx);
        let mut mctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        assert_eq!(
            view.handle_action(&ActionInvocation::new("custom.batch"), &mut mctx),
            ActionResult::Handled
        );
        assert!(mctx
            .into_commands()
            .iter()
            .any(|c| matches!(c, ViewCommand::SetStatus(s) if s == "batch:a.txt,b.txt")));
    }

    #[test]
    fn copy_path_chords_trash_vs_delete_and_preview_scroll() {
        let dir = Uri::file("/tmp/cp_test");
        let cfg = Arc::new(FilesConfig::default());
        let mut view = FilesView::new(dir.clone(), FocusId(1), cfg, "modern");
        let mut init_ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: dir,
                result: Ok(vec![make_entry(
                    "/tmp/cp_test",
                    "hello.rs",
                    EntryKind::File,
                    10,
                    100,
                )]),
            },
            &mut init_ctx,
        );

        // Copy path / filename / stem / dir
        for (action, expected) in [
            (ACTION_COPY_PATH, "/tmp/cp_test/hello.rs"),
            (ACTION_COPY_FILENAME, "hello.rs"),
            (ACTION_COPY_STEM, "hello"),
            (ACTION_COPY_DIR, "/tmp/cp_test"),
        ] {
            let mut c = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
            view.handle_action(&ActionInvocation::new(action), &mut c);
            assert!(c
                .into_commands()
                .iter()
                .any(|cmd| matches!(cmd, ViewCommand::CopySystemClipboard(t) if t == expected)));
        }

        // `d` -> Trash (`TaskRequest::Trash`); `D` -> permanent Delete (`TaskRequest::Remove`)
        let mut tctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.handle_action(&ActionInvocation::new(universal::ITEM_TRASH), &mut tctx);
        view.on_editor_submitted("y".into(), &mut tctx);
        assert!(tctx
            .into_commands()
            .iter()
            .any(|cmd| matches!(cmd, ViewCommand::Task(TaskRequest::Trash { .. }))));

        let mut dctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.handle_action(&ActionInvocation::new(universal::ITEM_DELETE), &mut dctx);
        view.on_editor_submitted("y".into(), &mut dctx);
        assert!(dctx
            .into_commands()
            .iter()
            .any(|cmd| matches!(cmd, ViewCommand::Task(TaskRequest::Remove { .. }))));

        // Preview scroll (`J`/`K`) adjusts scroll offset and resets on stale gen check
        let mut pctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.handle_action(&ActionInvocation::new(ACTION_PREVIEW_DOWN), &mut pctx);
        assert_eq!(view.preview_scroll, 5);
        view.handle_action(&ActionInvocation::new(ACTION_PREVIEW_UP), &mut pctx);
        assert_eq!(view.preview_scroll, 0);
    }

    #[test]
    fn image_previewer_uses_sync_fast_path_with_zero_async_tasks() {
        let dir = Uri::file("/tmp/img_sync");
        let cfg = Arc::new(FilesConfig::default());
        let mut view = FilesView::new(dir.clone(), FocusId(1), cfg, "modern");
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: dir,
                result: Ok(vec![make_entry(
                    "/tmp/img_sync",
                    "wallpaper.png",
                    EntryKind::File,
                    4_000_000,
                    100,
                )]),
            },
            &mut ctx,
        );
        // Zero `RunVfsTask` spawned for `ImagePreviewer`—`UiNode::Image` is ready immediately!
        assert!(!ctx
            .into_commands()
            .iter()
            .any(|c| matches!(c, ViewCommand::Task(TaskRequest::RunVfsTask { .. }))));
        assert!(matches!(view.preview, PreviewState::Node(UiNode::Image { .. })));
    }

    #[test]
    fn highlight_search_preserves_rows_jumps_n_and_preload_populates_neighbors() {
        use glyphst_sdk::{ShellChromeConfig, WindowId};

        let dir = Uri::file("/tmp/search_test");
        let cfg = Arc::new(FilesConfig::default());
        let mut view = FilesView::new(dir.clone(), FocusId(1), cfg, "modern");
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: dir,
                result: Ok(vec![
                    make_entry("/tmp/search_test", "alpha.png", EntryKind::File, 100, 100),
                    make_entry("/tmp/search_test", "beta_target.jpg", EntryKind::File, 100, 100),
                    make_entry("/tmp/search_test", "gamma.webp", EntryKind::File, 100, 100),
                    make_entry("/tmp/search_test", "zeta_target.rs", EntryKind::File, 100, 100),
                ]),
            },
            &mut ctx,
        );

        // Adjacent image preload populates [+1, +2] while hovering alpha.png!
        let rctx = RenderCtx {
            window_id: WindowId(1),
            buffer_id: BufferId(1),
            focused: true,
            viewport_width: 100,
            viewport_height: 20,
            terminal_caps: TerminalCaps::default(),
            chrome: ShellChromeConfig::default(),
            clipboard: FileClipboardState::default(),
        };
        if let UiNode::Split { children, .. } = view.render(&rctx) {
            if let UiNode::Image { preload, .. } = children[2].unwrap_scroll_region() {
                assert_eq!(
                    preload,
                    &vec![
                        Uri::file("/tmp/search_test/beta_target.jpg"),
                        Uri::file("/tmp/search_test/gamma.webp"),
                    ]
                );
            } else {
                panic!("expected UiNode::Image preview");
            }
        }

        // `/` (`SEARCH_START`) highlights matches WITHOUT hiding non-matching rows and jumps to first hit!
        view.handle_action(&ActionInvocation::new(universal::SEARCH_START), &mut ctx);
        view.on_editor_submitted("target".into(), &mut ctx);
        assert_eq!(view.visible_entries().len(), 4);
        assert_eq!(view.hovered_entry().unwrap().name, "beta_target.jpg");

        // Rendered row contains highlighted span with ModeLeader background!
        if let UiNode::Split { children, .. } = view.render(&rctx)
            && let UiNode::VirtualList { items, .. } = children[1].unwrap_scroll_region()
        {
            let has_hl = items[1].elements.iter().any(|e| {
                matches!(
                    e,
                    RowElement::Text(s) if s.text == "target" && s.bg == Some(ThemeToken::ModeLeader.into())
                )
            });
            assert!(has_hl, "expected highlighted 'target' span in filename row");
        }

        // `n` (`SEARCH_NEXT`) jumps to zeta_target.rs; `N` (`SEARCH_PREV`) jumps back to beta_target.jpg!
        view.handle_action(&ActionInvocation::new(universal::SEARCH_NEXT), &mut ctx);
        assert_eq!(view.hovered_entry().unwrap().name, "zeta_target.rs");
        view.handle_action(&ActionInvocation::new(universal::SEARCH_PREV), &mut ctx);
        assert_eq!(view.hovered_entry().unwrap().name, "beta_target.jpg");

        // `Esc` (`SELECT_CLEAR`) clears the search highlight cleanly!
        view.handle_action(&ActionInvocation::new(universal::SELECT_CLEAR), &mut ctx);
        assert!(view.search_query.is_empty());
    }
}
