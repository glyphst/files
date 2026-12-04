use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    col, ActionId, ActionInvocation, ActionMeta, ActionResult, AppEvent, AppPlugin, Axis, Badge,
    EditTarget, EntryKind, FocusId, KeyContext, ListRow, PluginRegistrar, PluginView, RenderCtx,
    StyledSpan, ThemeToken, UiNode, Uri, VfsEntry, ViewCtx, ViewFactory, ViewMessage,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub const ACTION_TOGGLE_HIDDEN: &str = "miller.toggle_hidden";

/// Yazi-style 3-column spatial VFS browser plugin (`Parent | Current | Preview`).
#[derive(Debug, Clone, Default)]
pub struct MillerPlugin {
    pub show_hidden: bool,
}

impl MillerPlugin {
    pub fn show_hidden(mut self, show: bool) -> Self {
        self.show_hidden = show;
        self
    }
}

impl AppPlugin for MillerPlugin {
    fn id(&self) -> &'static str {
        "miller"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        reg.register_view_factory(Arc::new(MillerViewFactory {
            default_show_hidden: self.show_hidden,
        }));
        reg.register_action(ActionMeta {
            id: ActionId::new(ACTION_TOGGLE_HIDDEN),
            description: "Toggle hidden files in Miller browser".into(),
            category: "miller".into(),
        });
        reg.register_keybindings(
            "miller",
            Box::new(|km| {
                km.bind("view == 'miller' && mode == 'normal'", ".", ACTION_TOGGLE_HIDDEN);
            }),
        );
    }
}

struct MillerViewFactory {
    default_show_hidden: bool,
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
        let mut view = MillerView::new(uri, focus_id, self.default_show_hidden, edit_scheme);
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
    Text { uri: Uri, lines: Vec<Vec<StyledSpan>> },
    Binary { name: String, size: usize },
    Error(String),
}

pub struct MillerView {
    current_dir: Uri,
    focus_id: FocusId,
    show_hidden: bool,
    edit_scheme: String,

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
    pub fn new(uri: Uri, focus_id: FocusId, show_hidden: bool, edit_scheme: &str) -> Self {
        Self {
            current_dir: uri,
            focus_id,
            show_hidden,
            edit_scheme: edit_scheme.to_string(),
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

    fn request_refresh(&mut self, ctx: &mut ViewCtx) {
        ctx.list_dir("current", self.current_dir.clone());
        if let Some(parent) = self.current_dir.parent() {
            ctx.list_dir("parent", parent);
        } else {
            self.parent_entries.clear();
        }
    }

    fn visible_entries(&self) -> Vec<&VfsEntry> {
        let q = self.filter_query.to_lowercase();
        self.current_entries
            .iter()
            .filter(|e| self.show_hidden || !e.is_hidden)
            .filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q))
            .collect()
    }

    fn hovered_entry(&self) -> Option<VfsEntry> {
        let vis = self.visible_entries();
        vis.get(self.selected_idx).map(|e| (*e).clone())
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

    fn entry_to_row(&self, entry: &VfsEntry, selected: bool) -> ListRow {
        let mut badges = entry.badges.clone();
        if let Some(extra) = self.badges.get(&entry.uri) {
            badges.extend(extra.iter().cloned());
        }
        let (icon, fg) = match entry.kind {
            EntryKind::Dir => (Some("▸".to_string()), Some(ThemeToken::AccentPrimary.into())),
            EntryKind::Virtual => (Some("◈".to_string()), Some(ThemeToken::AccentSecondary.into())),
            EntryKind::Symlink => (Some("↪".to_string()), Some(ThemeToken::StatusInfo.into())),
            EntryKind::File => (Some("·".to_string()), None),
        };
        let secondary = if entry.is_dir() {
            None
        } else {
            entry.size.map(format_size)
        };
        ListRow {
            id: entry.uri.to_string(),
            primary: entry.name.clone(),
            secondary,
            icon,
            badges,
            selected,
            marked: self.marked.contains(&entry.uri),
            fg,
        }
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
            ctx.set("mode", if p.editor.is_insert_like() { "insert" } else { "prompt" });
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

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        let vis_height = ctx.viewport_height.saturating_sub(4) as usize;
        let current_name = self.current_dir.file_name().unwrap_or("");

        // Column 1: Parent directory
        let parent_rows: Vec<ListRow> = self
            .parent_entries
            .iter()
            .filter(|e| self.show_hidden || !e.is_hidden)
            .map(|e| self.entry_to_row(e, e.name == current_name))
            .collect();
        let parent_sel = parent_rows.iter().position(|r| r.selected).unwrap_or(0);
        let parent_scroll = compute_scroll(parent_sel, vis_height);

        let parent_col = UiNode::VirtualList {
            items: parent_rows,
            scroll_offset: parent_scroll,
            active: false,
            empty_text: "root".into(),
            bg: Some(ThemeToken::BgPanel.into()),
            border: Some(ThemeToken::BorderSubtle.into()),
            title: None,
        };

        // Column 2: Current directory
        let vis = self.visible_entries();
        let cur_scroll = compute_scroll(self.selected_idx, vis_height);
        let cur_rows: Vec<ListRow> = vis
            .iter()
            .enumerate()
            .map(|(i, e)| self.entry_to_row(e, i == self.selected_idx))
            .collect();

        let current_col = UiNode::VirtualList {
            items: cur_rows,
            scroll_offset: cur_scroll,
            active: ctx.focused,
            empty_text: "(empty directory)".into(),
            bg: Some(ThemeToken::BgPanel.into()),
            border: Some(ThemeToken::BorderSubtle.into()),
            title: None,
        };

        // Column 3: Async Preview
        let preview_col = match &self.preview {
            PreviewState::Empty => UiNode::RichText {
                lines: vec![vec![StyledSpan::plain("No item selected").dim()]],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: Some(ThemeToken::BorderSubtle.into()),
                title: Some("Preview".into()),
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
                border: Some(ThemeToken::BorderSubtle.into()),
                title: Some("Preview".into()),
            },
            PreviewState::Dir(entries) => {
                let rows: Vec<ListRow> = entries
                    .iter()
                    .filter(|e| self.show_hidden || !e.is_hidden)
                    .map(|e| self.entry_to_row(e, false))
                    .collect();
                UiNode::VirtualList {
                    items: rows,
                    scroll_offset: 0,
                    active: false,
                    empty_text: "(empty dir)".into(),
                    bg: Some(ThemeToken::BgPanel.into()),
                    border: Some(ThemeToken::BorderSubtle.into()),
                    title: Some("Directory".into()),
                }
            }
            PreviewState::Text { uri, lines } => UiNode::RichText {
                lines: lines.clone(),
                scroll_offset: 0,
                wrap: false,
                bg: Some(ThemeToken::BgPanel.into()),
                border: Some(ThemeToken::BorderSubtle.into()),
                title: Some(uri.file_name().unwrap_or("Preview").to_string()),
            },
            PreviewState::Binary { name, size } => UiNode::RichText {
                lines: vec![
                    vec![StyledSpan::plain(name.clone()).bold()],
                    vec![StyledSpan::plain(format!("Binary file ({})", format_size(*size as u64))).dim()],
                ],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: Some(ThemeToken::BorderSubtle.into()),
                title: Some("Binary".into()),
            },
            PreviewState::Error(e) => UiNode::RichText {
                lines: vec![vec![StyledSpan::plain(e.clone()).fg(ThemeToken::StatusError)]],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: Some(ThemeToken::BorderSubtle.into()),
                title: Some("Error".into()),
            },
        };

        let columns = UiNode::Split {
            axis: Axis::Horizontal,
            ratios: vec![20, 40, 40],
            children: vec![parent_col, current_col, preview_col],
        };

        if let Some(ref p) = self.prompt {
            col()
                .child(columns)
                .child_fixed(1, UiNode::TextEditor(p.editor.to_render_data(ctx.focused, Vec::new())))
                .build()
        } else {
            columns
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
                        // Open file in EditorPlugin side-by-side!
                        ctx.open_uri(entry.uri, Some("editor".into()), Some(Axis::Horizontal));
                    }
                }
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
                    self.open_prompt(InlinePromptKind::Rename { from: entry.uri }, "Rename: ", &name);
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
                self.show_hidden = !self.show_hidden;
                self.clamp_selection();
                self.trigger_preview(ctx);
                ctx.set_status(if self.show_hidden {
                    "Showing hidden files"
                } else {
                    "Hiding hidden files"
                });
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
                            && let Some(pos) = self.visible_entries().iter().position(|e| e.name == pref) {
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
                        // Limit preview size for instant TUI responsiveness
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
                            self.preview = PreviewState::Text { uri, lines };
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
                if self.hovered_entry().map(|e| e.uri == *uri).unwrap_or(false) => {
                    self.trigger_preview(ctx);
                }
            _ => {}
        }
    }

    fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
        self.prompt.as_mut().map(|p| &mut p.editor as &mut dyn EditTarget)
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

fn format_size(bytes: u64) -> String {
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
    use glyphst_sdk::{EditRouteOutcome, KeyStroke};

    fn make_entry(name: &str, kind: EntryKind) -> VfsEntry {
        VfsEntry {
            uri: Uri::file(format!("/tmp/test/{name}")),
            name: name.to_string(),
            kind,
            size: Some(42),
            modified_secs: None,
            badges: Vec::new(),
            columns: Vec::new(),
            is_hidden: name.starts_with('.'),
            readonly: false,
        }
    }

    #[test]
    fn miller_navigation_filter_inline_edit_and_async_badges() {
        let dir = Uri::file("/tmp/test");
        let mut view = MillerView::new(dir.clone(), FocusId(1), false, "modern");
        let mut ctx = ViewCtx::new(glyphst_sdk::PaneId(1), "modern".into());

        // Deliver directory listing (includes a hidden dotfile)
        view.on_message(
            ViewMessage::VfsListResult {
                tag: "current".into(),
                uri: dir.clone(),
                result: Ok(vec![
                    make_entry(".env", EntryKind::File),
                    make_entry("alpha.rs", EntryKind::File),
                    make_entry("beta.md", EntryKind::File),
                ]),
            },
            &mut ctx,
        );
        assert_eq!(view.visible_entries().len(), 2);
        assert_eq!(view.hovered_entry().unwrap().name, "alpha.rs");

        // External MetadataFetcher delivers async Git-style badge cleanly
        view.on_message(
            ViewMessage::BadgesReady {
                parent: dir.clone(),
                updates: vec![(
                    Uri::file("/tmp/test/alpha.rs"),
                    vec![Badge::new("M", ThemeToken::DiffModifiedFg)],
                )],
            },
            &mut ctx,
        );
        let row = view.entry_to_row(&view.hovered_entry().unwrap(), true);
        assert_eq!(row.badges.len(), 1);
        assert_eq!(row.badges[0].text, "M");

        // Trigger inline Filter prompt (uses shared glyphst-edit ModernScheme!)
        assert_eq!(
            view.handle_action(&ActionInvocation::new(universal::FILTER_START), &mut ctx),
            ActionResult::Handled
        );
        {
            let ed = view.active_editor_mut().expect("inline filter editor active");
            assert_eq!(ed.scheme_id(), "modern");
            assert_eq!(ed.handle_key(KeyStroke::char('b')), EditRouteOutcome::Consumed);
            assert_eq!(ed.handle_key(KeyStroke::char('e')), EditRouteOutcome::Consumed);
            assert_eq!(
                ed.handle_key(KeyStroke::parse("enter").unwrap()),
                EditRouteOutcome::Submitted("be".into())
            );
        }
        view.on_editor_submitted("be".into(), &mut ctx);
        assert_eq!(view.visible_entries().len(), 1);
        assert_eq!(view.hovered_entry().unwrap().name, "beta.md");

        // Toggle hidden files shows `.env` once filter is cleared
        view.handle_action(&ActionInvocation::new(universal::SELECT_CLEAR), &mut ctx);
        view.handle_action(&ActionInvocation::new(ACTION_TOGGLE_HIDDEN), &mut ctx);
        assert_eq!(view.visible_entries().len(), 3);
    }
}

