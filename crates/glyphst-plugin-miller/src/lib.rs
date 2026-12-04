use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, icon_for_entry, ActionId, ActionInvocation, ActionMeta, ActionResult, AppEvent,
    AppPlugin, Axis, Badge, ContextMenuItem, ContextMenuSpec, EditTarget, EditorRenderData,
    FocusId, KeyContext, ListRow, MenuContext, OpenTarget, PluginRegistrar, PluginView, RenderCtx,
    RowElement, StyledSpan, TerminalCaps, ThemeToken, UiNode, Uri, VfsEntry, ViewCtx, ViewFactory,
    ViewMessage, WindowBorderStyle,
};
use serde_json::json;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub const ACTION_TOGGLE_HIDDEN: &str = "miller.toggle_hidden";
pub const ACTION_CYCLE_SORT: &str = "miller.cycle_sort";

/// Environment & directory context passed to Miller's conditional rules, sorters, and row formatters.
#[derive(Debug, Clone)]
pub struct MillerDirContext {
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
    Arc<dyn Fn(&MillerDirContext, &VfsEntry, &[Badge]) -> Vec<RowElement> + Send + Sync>;

/// Pluggable custom comparator for conditional sorting.
pub type CustomSorter =
    Arc<dyn Fn(&MillerDirContext, &VfsEntry, &VfsEntry) -> Ordering + Send + Sync>;

/// Pluggable context-menu contributor for Miller's Context Menu (`m` / `Alt-Enter`).
pub type MillerMenuContributor =
    Arc<dyn Fn(&MenuContext) -> Vec<ContextMenuItem> + Send + Sync>;

/// Built-in composable row formatters users can select or wrap in Pure Rust config.
pub mod formatters {
    use super::*;

    /// Default Yazi-style row: Nerd Icon + Name + Spacer + Badges + Size.
    pub fn default_row(
        _ctx: &MillerDirContext,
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
        _ctx: &MillerDirContext,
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
        ctx: &MillerDirContext,
        entry: &VfsEntry,
        badges: &[Badge],
    ) -> Vec<RowElement> {
        let mut elems = default_row(ctx, entry, badges);
        if let Some(ext) = entry.uri.extension()
            && matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg"
            )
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
pub struct MillerDirOverride {
    pub show_hidden: Option<bool>,
    pub sort_by: Option<SortBy>,
    pub dirs_first: Option<bool>,
    pub custom_sorter: Option<CustomSorter>,
    pub row_formatter: Option<RowFormatter>,
}

impl MillerDirOverride {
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
        f: impl Fn(&MillerDirContext, &VfsEntry, &VfsEntry) -> Ordering + Send + Sync + 'static,
    ) -> Self {
        self.custom_sorter = Some(Arc::new(f));
        self
    }

    pub fn row_formatter(
        mut self,
        f: impl Fn(&MillerDirContext, &VfsEntry, &[Badge]) -> Vec<RowElement> + Send + Sync + 'static,
    ) -> Self {
        self.row_formatter = Some(Arc::new(f));
        self
    }
}

#[derive(Clone)]
struct MillerRule {
    predicate: Arc<dyn Fn(&MillerDirContext) -> bool + Send + Sync>,
    overrides: MillerDirOverride,
}

#[derive(Clone)]
pub struct MillerConfig {
    pub show_hidden: bool,
    pub sort_by: SortBy,
    pub dirs_first: bool,
    pub default_open_target: OpenTarget,
    pub row_formatter: RowFormatter,
    pub custom_sorter: Option<CustomSorter>,
    rules: Vec<MillerRule>,
    menu_contributors: Vec<MillerMenuContributor>,
}

impl Default for MillerConfig {
    fn default() -> Self {
        Self {
            show_hidden: false,
            sort_by: SortBy::NameAsc,
            dirs_first: true,
            default_open_target: OpenTarget::SameWindow,
            row_formatter: Arc::new(formatters::default_row),
            custom_sorter: None,
            rules: Vec::new(),
            menu_contributors: Vec::new(),
        }
    }
}

impl MillerConfig {
    fn resolve_for(&self, ctx: &MillerDirContext) -> ResolvedDirSettings {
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

/// Yazi-style 3-column spatial VFS browser plugin with Emacs-grade conditional customization
/// and customizable Context Menus.
#[derive(Clone, Default)]
pub struct MillerPlugin {
    config: MillerConfig,
}

impl MillerPlugin {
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

    /// Choose whether `Enter` opens files on top of Miller (`SameWindow`, Emacs default) or in a split.
    pub fn default_open_target(mut self, target: OpenTarget) -> Self {
        self.config.default_open_target = target;
        self
    }

    pub fn row_formatter(
        mut self,
        f: impl Fn(&MillerDirContext, &VfsEntry, &[Badge]) -> Vec<RowElement> + Send + Sync + 'static,
    ) -> Self {
        self.config.row_formatter = Arc::new(f);
        self
    }

    pub fn custom_sorter(
        mut self,
        f: impl Fn(&MillerDirContext, &VfsEntry, &VfsEntry) -> Ordering + Send + Sync + 'static,
    ) -> Self {
        self.config.custom_sorter = Some(Arc::new(f));
        self
    }

    /// Emacs-style conditional configuration rule evaluated per directory/environment.
    pub fn when(
        mut self,
        predicate: impl Fn(&MillerDirContext) -> bool + Send + Sync + 'static,
        configure: impl FnOnce(MillerDirOverride) -> MillerDirOverride,
    ) -> Self {
        let overrides = configure(MillerDirOverride::default());
        self.config.rules.push(MillerRule {
            predicate: Arc::new(predicate),
            overrides,
        });
        self
    }

    /// Add custom conditional items to Miller's Context Menu (`m` / `Alt-Enter`).
    pub fn context_menu(
        mut self,
        contributor: impl Fn(&MenuContext) -> Vec<ContextMenuItem> + Send + Sync + 'static,
    ) -> Self {
        self.config.menu_contributors.push(Arc::new(contributor));
        self
    }
}

impl AppPlugin for MillerPlugin {
    fn id(&self) -> &'static str {
        "miller"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        reg.register_view_factory(Arc::new(MillerViewFactory {
            config: Arc::new(self.config.clone()),
        }));
        reg.register_action(ActionMeta {
            id: ActionId::new(ACTION_TOGGLE_HIDDEN),
            description: "Toggle hidden files in Miller browser".into(),
            category: "miller".into(),
        });
        reg.register_action(ActionMeta {
            id: ActionId::new(ACTION_CYCLE_SORT),
            description: "Cycle Miller directory sort order (name/mtime/size/ext)".into(),
            category: "miller".into(),
        });
        reg.register_keybindings(
            "miller",
            Box::new(|km| {
                km.bind("view == 'miller' && mode == 'normal'", ".", ACTION_TOGGLE_HIDDEN)
                    .bind("view == 'miller' && mode == 'normal'", ",", ACTION_CYCLE_SORT)
                    .bind("view == 'miller' && mode == 'normal'", "e", universal::ITEM_EDIT);
            }),
        );
    }
}

struct MillerViewFactory {
    config: Arc<MillerConfig>,
}

impl ViewFactory for MillerViewFactory {
    fn view_type(&self) -> &'static str {
        "miller"
    }

    fn supports_uri(&self, uri: &Uri, is_dir_hint: Option<bool>) -> Option<u32> {
        if is_dir_hint == Some(true) || (uri.scheme() == "state" && uri.path() == "/") {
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
        let mut view = MillerView::new(uri, focus_id, self.config.clone(), edit_scheme);
        view.request_refresh(ctx);
        Box::new(view)
    }
}

#[derive(Debug, Clone)]
enum InlinePromptKind {
    Filter,
    Rename { from: Uri },
    Create,
    DeleteConfirm { targets: Vec<Uri> },
}

struct InlinePrompt {
    kind: InlinePromptKind,
    editor: TextEditorState,
}

enum PreviewState {
    Empty,
    Loading(Uri),
    Dir(Vec<VfsEntry>),
    Text { lines: Vec<Vec<StyledSpan>> },
    Binary { name: String, size: usize },
    Error(String),
}

pub struct MillerView {
    current_dir: Uri,
    focus_id: FocusId,
    config: Arc<MillerConfig>,
    manual_show_hidden: Option<bool>,
    manual_sort_by: Option<SortBy>,
    edit_scheme: String,
    terminal_caps: TerminalCaps,

    parent_entries: Vec<VfsEntry>,
    current_entries: Vec<VfsEntry>,
    badges: HashMap<Uri, Vec<Badge>>,

    selected_idx: usize,
    scroll_offset: usize,
    preferred_select_name: Option<String>,
    filter_query: String,
    marked: HashSet<Uri>,
    yanked: Vec<Uri>,

    preview: PreviewState,
    prompt: Option<InlinePrompt>,
}

impl MillerView {
    pub fn new(
        uri: Uri,
        focus_id: FocusId,
        config: Arc<MillerConfig>,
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
            preferred_select_name: None,
            filter_query: String::new(),
            marked: HashSet::new(),
            yanked: Vec::new(),
            preview: PreviewState::Empty,
            prompt: None,
        }
    }

    fn dir_context(&self, viewport_width: u16, caps: TerminalCaps) -> MillerDirContext {
        MillerDirContext {
            uri: self.current_dir.clone(),
            scheme: self.current_dir.scheme().to_string(),
            entry_count: self.current_entries.len(),
            terminal_caps: caps,
            viewport_width,
        }
    }

    fn resolved_settings(&self, ctx: &MillerDirContext) -> ResolvedDirSettings {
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
        ctx.list_dir("current", self.current_dir.clone());
        if let Some(parent) = self.current_dir.parent() {
            ctx.list_dir("parent", parent);
        } else {
            self.parent_entries.clear();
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

    fn clamp_selection(&mut self) {
        let len = self.visible_entries().len();
        if len == 0 {
            self.selected_idx = 0;
            self.scroll_offset = 0;
        } else {
            self.selected_idx = self.selected_idx.min(len - 1);
            if self.selected_idx < self.scroll_offset {
                self.scroll_offset = self.selected_idx;
            }
        }
    }

    fn trigger_preview(&mut self, ctx: &mut ViewCtx) {
        let Some(entry) = self.hovered_entry() else {
            self.preview = PreviewState::Empty;
            return;
        };
        self.preview = PreviewState::Loading(entry.uri.clone());
        if entry.is_dir() {
            ctx.list_dir("preview_dir", entry.uri);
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

    fn build_context_menu(&self) -> (ContextMenuSpec, MenuContext) {
        let hovered = self.hovered_entry();
        let menu_ctx = MenuContext {
            view_type: "miller".into(),
            current_uri: self.current_dir.clone(),
            entry: hovered.clone(),
            marked_count: self.marked.len(),
            extra: json!({
                "yanked_count": self.yanked.len(),
            }),
        };

        let title = hovered
            .as_ref()
            .map(|e| format!("Actions: {}", e.name))
            .unwrap_or_else(|| format!("Directory: {}", self.current_dir.path()));

        let mut items = Vec::new();
        if let Some(ref e) = hovered {
            if e.is_dir() {
                items.push(
                    ContextMenuItem::new("open", "Enter Directory", universal::ITEM_OPEN)
                        .key('o')
                        .icon(glyphs::FOLDER_OPEN),
                );
                items.push(
                    ContextMenuItem::new("open_split", "Open Directory in Split", universal::ITEM_OPEN_SPLIT)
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
            items.push(
                ContextMenuItem::new("rename", "Rename", universal::ITEM_RENAME)
                    .key('r')
                    .icon(glyphs::RENAME),
            );
            items.push(
                ContextMenuItem::new("yank", "Copy / Yank", universal::ITEM_YANK)
                    .key('y')
                    .icon(glyphs::COPY),
            );
        }

        if !self.yanked.is_empty() {
            items.push(
                ContextMenuItem::new(
                    "paste",
                    format!("Paste {} Yanked Item(s)", self.yanked.len()),
                    universal::ITEM_PASTE,
                )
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
            ContextMenuItem::new("sort", "Cycle Sort Order", ACTION_CYCLE_SORT)
                .key('S')
                .icon(glyphs::SORT),
        );
        items.push(
            ContextMenuItem::new("hidden", "Toggle Hidden Files", ACTION_TOGGLE_HIDDEN)
                .key('.')
                .icon(glyphs::INFO)
                .separator_after(),
        );

        if hovered.is_some() || !self.marked.is_empty() {
            items.push(
                ContextMenuItem::new("delete", "Delete...", universal::ITEM_DELETE)
                    .key('d')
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

    fn format_entry_row(
        &self,
        dctx: &MillerDirContext,
        settings: &ResolvedDirSettings,
        entry: &VfsEntry,
        selected: bool,
    ) -> ListRow {
        let mut all_badges = entry.badges.clone();
        if let Some(extra) = self.badges.get(&entry.uri) {
            all_badges.extend(extra.iter().cloned());
        }
        let elements = (settings.row_formatter)(dctx, entry, &all_badges);
        ListRow::from_elements(
            entry.uri.to_string(),
            elements,
            selected,
            self.marked.contains(&entry.uri),
        )
    }
}

impl PluginView for MillerView {
    fn view_type(&self) -> &'static str {
        "miller"
    }

    fn title(&self) -> String {
        let base = self
            .current_dir
            .file_name()
            .unwrap_or_else(|| self.current_dir.path());
        if self.filter_query.is_empty() {
            format!("Files: {base}")
        } else {
            format!("Files: {base} [/{}]", self.filter_query)
        }
    }

    fn uri(&self) -> Uri {
        self.current_dir.clone()
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn key_context(&self) -> KeyContext {
        let mut ctx = KeyContext::new()
            .with("view", "miller")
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
            ctx.set("mode", "normal");
        }
        ctx
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if let Some(ref p) = self.prompt {
            (
                format!("PROMPT:{}", p.editor.mode_name()),
                p.editor.mode_token(),
            )
        } else {
            ("MILLER".into(), ThemeToken::ModeNormal)
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let dctx = self.dir_context(100, self.terminal_caps.clone());
        let settings = self.resolved_settings(&dctx);
        let vis = self.visible_entries();
        let idx = if vis.is_empty() { 0 } else { self.selected_idx + 1 };
        Some(format!("{idx}/{}  sort:{}", vis.len(), settings.sort_by.label()))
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
            .map(|e| self.format_entry_row(&dctx, &compact_settings, e, e.name == current_name))
            .collect();
        let parent_sel = parent_rows.iter().position(|r| r.selected).unwrap_or(0);
        let parent_scroll = compute_scroll(parent_sel, vis_height);

        let parent_col = UiNode::VirtualList {
            items: parent_rows,
            scroll_offset: parent_scroll,
            active: false,
            empty_text: "root".into(),
            bg: Some(ThemeToken::BgPanel.into()),
            border: col_border.clone(),
            title: None,
        };

        // Column 2: Current directory (uses resolved conditional formatter & sorter!)
        let vis = self.visible_entries();
        let cur_scroll = compute_scroll(self.selected_idx, vis_height);
        let cur_rows: Vec<ListRow> = vis
            .iter()
            .enumerate()
            .map(|(i, e)| self.format_entry_row(&dctx, &settings, e, i == self.selected_idx))
            .collect();

        let current_col = UiNode::VirtualList {
            items: cur_rows,
            scroll_offset: cur_scroll,
            active: ctx.focused,
            empty_text: "(empty directory)".into(),
            bg: Some(ThemeToken::BgPanel.into()),
            border: col_border.clone(),
            title: None,
        };

        // Column 3: Async Preview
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
                    .map(|e| self.format_entry_row(&dctx, &compact_settings, e, false))
                    .collect();
                UiNode::VirtualList {
                    items: rows,
                    scroll_offset: 0,
                    active: false,
                    empty_text: "(empty dir)".into(),
                    bg: Some(ThemeToken::BgPanel.into()),
                    border: col_border.clone(),
                    title: None,
                }
            }
            PreviewState::Text { lines, .. } => UiNode::RichText {
                lines: lines.clone(),
                scroll_offset: 0,
                wrap: false,
                bg: Some(ThemeToken::BgPanel.into()),
                border: col_border.clone(),
                title: None,
            },
            PreviewState::Binary { name, size } => UiNode::RichText {
                lines: vec![
                    vec![StyledSpan::plain(name.clone()).bold()],
                    vec![StyledSpan::plain(format!(
                        "Binary file ({})",
                        format_size(*size as u64)
                    ))
                    .dim()],
                ],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: col_border.clone(),
                title: None,
            },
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
            children: vec![parent_col, current_col, preview_col],
        }
    }

    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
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
                    self.current_dir = parent;
                    self.filter_query.clear();
                    self.selected_idx = 0;
                    self.request_refresh(ctx);
                }
                ActionResult::Handled
            }
            universal::NAV_RIGHT | universal::ITEM_OPEN => {
                if let Some(entry) = self.hovered_entry() {
                    if entry.is_dir() {
                        self.current_dir = entry.uri;
                        self.filter_query.clear();
                        self.selected_idx = 0;
                        self.request_refresh(ctx);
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
                if let Some(entry) = self.hovered_entry()
                    && !entry.is_dir()
                {
                    ctx.open_uri(
                        entry.uri,
                        Some("editor".into()),
                        self.config.default_open_target,
                    );
                }
                ActionResult::Handled
            }
            universal::ITEM_OPEN_SPLIT => {
                if let Some(entry) = self.hovered_entry() {
                    let pref = if entry.is_dir() { "miller" } else { "pager" };
                    ctx.open_uri(entry.uri, Some(pref.into()), OpenTarget::SplitHorizontal);
                }
                ActionResult::Handled
            }
            universal::CONTEXT_MENU_OPEN => {
                let (spec, mctx) = self.build_context_menu();
                ctx.open_context_menu(spec, mctx);
                ActionResult::Handled
            }
            universal::SELECT_TOGGLE => {
                if let Some(entry) = self.hovered_entry() {
                    if !self.marked.remove(&entry.uri) {
                        self.marked.insert(entry.uri);
                    }
                    self.move_cursor(1, ctx);
                }
                ActionResult::Handled
            }
            universal::SELECT_CLEAR => {
                self.marked.clear();
                self.filter_query.clear();
                ActionResult::Handled
            }
            universal::ITEM_YANK => {
                if !self.marked.is_empty() {
                    self.yanked = self.marked.iter().cloned().collect();
                    self.marked.clear();
                } else if let Some(entry) = self.hovered_entry() {
                    self.yanked = vec![entry.uri];
                }
                ctx.set_status(format!("Yanked {} item(s)", self.yanked.len()));
                ActionResult::Handled
            }
            universal::ITEM_PASTE => {
                if self.yanked.is_empty() {
                    ctx.set_status("Nothing yanked");
                } else {
                    for src in &self.yanked {
                        if let Some(name) = src.file_name() {
                            let mut dst = self.current_dir.join(name);
                            if dst == *src {
                                dst = self.current_dir.join(&format!("{name}.copy"));
                            }
                            ctx.copy_uri("paste", src.clone(), dst);
                        }
                    }
                }
                ActionResult::Handled
            }
            universal::ITEM_RENAME => {
                if let Some(entry) = self.hovered_entry() {
                    let name = entry.name.clone();
                    self.open_prompt(
                        InlinePromptKind::Rename { from: entry.uri },
                        "Rename: ",
                        &name,
                    );
                }
                ActionResult::Handled
            }
            universal::ITEM_CREATE => {
                self.open_prompt(InlinePromptKind::Create, "Create (end with / for dir): ", "");
                ActionResult::Handled
            }
            universal::ITEM_DELETE => {
                let targets: Vec<Uri> = if !self.marked.is_empty() {
                    self.marked.iter().cloned().collect()
                } else if let Some(entry) = self.hovered_entry() {
                    vec![entry.uri]
                } else {
                    Vec::new()
                };
                if !targets.is_empty() {
                    let msg = format!("Delete {} item(s)? Type 'y' + Enter: ", targets.len());
                    self.open_prompt(InlinePromptKind::DeleteConfirm { targets }, &msg, "");
                }
                ActionResult::Handled
            }
            universal::FILTER_START | universal::SEARCH_START => {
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
            _ => ActionResult::Ignored,
        }
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        match msg {
            ViewMessage::VfsListResult { tag, uri, result } => match tag.as_str() {
                "current" if uri == self.current_dir => match result {
                    Ok(entries) => {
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
                "preview_dir" => match result {
                    Ok(entries) => self.preview = PreviewState::Dir(entries),
                    Err(e) => self.preview = PreviewState::Error(e),
                },
                _ => {}
            },
            ViewMessage::VfsReadResult { tag, uri, result } if tag == "preview_file" => {
                match result {
                    Ok(bytes) => {
                        let sample = &bytes[..bytes.len().min(32 * 1024)];
                        if sample.contains(&0) {
                            self.preview = PreviewState::Binary {
                                name: uri.file_name().unwrap_or("file").to_string(),
                                size: bytes.len(),
                            };
                        } else {
                            let text = String::from_utf8_lossy(sample);
                            let lines: Vec<Vec<StyledSpan>> = text
                                .lines()
                                .take(200)
                                .map(|line| style_preview_line(uri.extension(), line))
                                .collect();
                            self.preview = PreviewState::Text { lines };
                        }
                    }
                    Err(e) => self.preview = PreviewState::Error(e),
                }
            }
            ViewMessage::VfsOpResult { result, .. } => match result {
                Ok(msg) => {
                    ctx.set_status(msg);
                    self.marked.clear();
                    self.request_refresh(ctx);
                }
                Err(e) => ctx.set_error(e),
            },
            ViewMessage::BadgesReady { parent, updates } if parent == self.current_dir => {
                for (u, b) in updates {
                    self.badges.insert(u, b);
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
            AppEvent::BufferSaved { uri }
                if self.hovered_entry().map(|e| e.uri == *uri).unwrap_or(false) =>
            {
                self.trigger_preview(ctx);
            }
            _ => {}
        }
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
            InlinePromptKind::DeleteConfirm { targets } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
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

fn style_preview_line(ext: Option<&str>, line: &str) -> Vec<StyledSpan> {
    if matches!(ext, Some("md" | "markdown")) {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            return vec![StyledSpan::plain(line).fg(ThemeToken::SyntaxHeading).bold()];
        }
        if trimmed.starts_with("```") {
            return vec![StyledSpan::plain(line).fg(ThemeToken::SyntaxComment)];
        }
        if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            return vec![StyledSpan::plain(line).fg(ThemeToken::AccentSecondary)];
        }
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('#') {
        return vec![StyledSpan::plain(line).fg(ThemeToken::SyntaxComment)];
    }
    vec![StyledSpan::plain(line)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{BufferId, EditRouteOutcome, EntryKind, KeyStroke};

    fn make_entry(name: &str, kind: EntryKind, size: u64, mtime: i64) -> VfsEntry {
        VfsEntry {
            uri: Uri::file(format!("/tmp/Downloads/{name}")),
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
    fn conditional_rules_sorting_row_elements_and_custom_context_menu() {
        let plugin = MillerPlugin::default()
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
        let mut view = MillerView::new(dir.clone(), FocusId(1), Arc::new(plugin.config), "modern");
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());

        view.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: dir.clone(),
                result: Ok(vec![
                    make_entry("older.rs", EntryKind::File, 100, 1000),
                    make_entry("newer.png", EntryKind::File, 5000, 9999),
                ]),
            },
            &mut ctx,
        );

        // Conditional rule sorted Downloads by ModifiedDesc -> newer.png comes FIRST!
        let vis = view.visible_entries();
        assert_eq!(vis[0].name, "newer.png");
        assert_eq!(vis[1].name, "older.rs");

        // Conditional media_aware_row emits GUI-ready RowElement::Image for newer.png!
        let dctx = view.dir_context(100, TerminalCaps::default());
        let settings = view.resolved_settings(&dctx);
        let row = view.format_entry_row(&dctx, &settings, &vis[0], true);
        assert!(row.elements.iter().any(|e| matches!(e, RowElement::Image { .. })));

        // Context menu includes our conditional custom item for `.png`!
        let (spec, _) = view.build_context_menu();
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
}
