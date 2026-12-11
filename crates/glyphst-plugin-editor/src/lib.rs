pub mod highlight;
pub mod markdown;
pub mod pager;

use crate::highlight::TreeSitterHighlighter;
use crate::markdown::render_markdown_reader;
use crate::pager::{
    PagerViewFactory, ACTION_PAGER_EDIT, ACTION_PAGER_HALF_DOWN, ACTION_PAGER_HALF_UP,
    ACTION_PAGER_HUNK_NEXT, ACTION_PAGER_HUNK_PREV, ACTION_PAGER_PAGE_DOWN, ACTION_PAGER_PAGE_UP,
    ACTION_PAGER_SEARCH_NEXT, ACTION_PAGER_SEARCH_PREV, ACTION_PAGER_TOGGLE_MD,
    ACTION_PAGER_TOGGLE_WRAP,
};
use glyphst_edit::{Selection, TextEditorState};
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, ActionId, ActionInvocation, ActionMeta, ActionResult, AppEvent, AppPlugin,
    ContextMenuItem, ContextMenuSpec, EditTarget, FocusId, GutterMarkKind, KeyContext, MenuContext,
    PluginRegistrar, PluginView, RenderCtx, ThemeToken, UiNode, Uri, ViewCommand, ViewCtx,
    ViewFactory, ViewMessage,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub use pager::PagerView;

pub const ACTION_SAVE: &str = "editor.save";
pub const ACTION_TOGGLE_MD_READER: &str = "editor.toggle_markdown_reader";
pub const ACTION_TOGGLE_WRAP: &str = "editor.toggle_wrap";
pub const ACTION_HUNK_NEXT: &str = "editor.hunk_next";
pub const ACTION_HUNK_PREV: &str = "editor.hunk_prev";

/// Code & Markdown editor + `bat`/`less`-style `PagerView` plugin powered by `glyphst-edit` + `tree-sitter`.
#[derive(Debug, Clone, Default)]
pub struct EditorPlugin;

impl AppPlugin for EditorPlugin {
    fn id(&self) -> &'static str {
        "editor"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        let highlighter = Arc::new(TreeSitterHighlighter::new());
        reg.register_view_factory(Arc::new(PagerViewFactory {
            highlighter: highlighter.clone(),
        }));
        reg.register_view_factory(Arc::new(EditorViewFactory { highlighter }));

        let actions = [
            (ACTION_SAVE, "Save active editor buffer to its VFS URI", "editor"),
            (ACTION_TOGGLE_MD_READER, "Toggle formatted Markdown Reader mode", "editor"),
            (ACTION_TOGGLE_WRAP, "Toggle soft line wrapping inside EditorView", "editor"),
            (ACTION_HUNK_NEXT, "Jump to next changed gutter hunk in EditorView", "editor"),
            (ACTION_HUNK_PREV, "Jump to previous changed gutter hunk in EditorView", "editor"),
            (ACTION_PAGER_EDIT, "Switch from pager into EditorView at current line", "pager"),
            (ACTION_PAGER_HUNK_NEXT, "Jump to next changed gutter hunk in PagerView", "pager"),
            (ACTION_PAGER_HUNK_PREV, "Jump to previous changed gutter hunk in PagerView", "pager"),
            (ACTION_PAGER_HALF_DOWN, "Scroll half-page down in pager", "pager"),
            (ACTION_PAGER_HALF_UP, "Scroll half-page up in pager", "pager"),
            (ACTION_PAGER_PAGE_DOWN, "Scroll full-page down in pager", "pager"),
            (ACTION_PAGER_PAGE_UP, "Scroll full-page up in pager", "pager"),
            (ACTION_PAGER_SEARCH_NEXT, "Jump to next search match in pager", "pager"),
            (ACTION_PAGER_SEARCH_PREV, "Jump to previous search match in pager", "pager"),
            (ACTION_PAGER_TOGGLE_MD, "Toggle Markdown Reader inside pager", "pager"),
            (ACTION_PAGER_TOGGLE_WRAP, "Toggle soft line wrapping inside pager", "pager"),
        ];
        for (id, desc, cat) in actions {
            reg.register_action(ActionMeta {
                id: ActionId::new(id),
                description: desc.into(),
                category: cat.into(),
            });
        }

        reg.register_keybindings(
            "editor",
            Box::new(|km| {
                // EditorView bindings
                km.bind("view == 'editor'", "ctrl-s", ACTION_SAVE)
                    .bind("view == 'editor'", "ctrl-q", universal::VIEW_QUIT)
                    .bind("view == 'editor'", "alt-Q", universal::VIEW_FORCE_QUIT)
                    .bind("view == 'editor'", "alt-p", ACTION_TOGGLE_MD_READER)
                    .bind("view == 'editor'", "alt-r", ACTION_TOGGLE_WRAP)
                    .bind("view == 'editor' && mode == 'normal'", "w", ACTION_TOGGLE_WRAP)
                    .bind(
                        "view == 'editor' && mode == 'normal'",
                        "space m p",
                        ACTION_TOGGLE_MD_READER,
                    )
                    .bind(
                        "view == 'editor' && mode == 'normal'",
                        "space m w",
                        ACTION_TOGGLE_WRAP,
                    )
                    .bind_labeled(
                        "view == 'editor' && mode == 'normal'",
                        "] h",
                        ACTION_HUNK_NEXT,
                        Value::Null,
                        Some("Next changed hunk".into()),
                    )
                    .bind_labeled(
                        "view == 'editor' && mode == 'normal'",
                        "[ h",
                        ACTION_HUNK_PREV,
                        Value::Null,
                        Some("Previous changed hunk".into()),
                    )
                    // PagerView (`less` / `bat`) bindings (`q` / `Q` inherited from universal `view.quit`)
                    .bind("view == 'pager' && mode == 'normal'", "e", ACTION_PAGER_EDIT)
                    .bind("view == 'pager' && mode == 'normal'", "i", ACTION_PAGER_EDIT)
                    .bind_labeled(
                        "view == 'pager' && mode == 'normal'",
                        "] h",
                        ACTION_PAGER_HUNK_NEXT,
                        Value::Null,
                        Some("Next changed hunk".into()),
                    )
                    .bind_labeled(
                        "view == 'pager' && mode == 'normal'",
                        "[ h",
                        ACTION_PAGER_HUNK_PREV,
                        Value::Null,
                        Some("Previous changed hunk".into()),
                    )
                    .bind("view == 'pager' && mode == 'normal'", "d", ACTION_PAGER_HALF_DOWN)
                    .bind("view == 'pager' && mode == 'normal'", "u", ACTION_PAGER_HALF_UP)
                    .bind("view == 'pager' && mode == 'normal'", "f", ACTION_PAGER_PAGE_DOWN)
                    .bind(
                        "view == 'pager' && mode == 'normal'",
                        "pagedown",
                        ACTION_PAGER_PAGE_DOWN,
                    )
                    .bind("view == 'pager' && mode == 'normal'", "b", ACTION_PAGER_PAGE_UP)
                    .bind("view == 'pager' && mode == 'normal'", "pageup", ACTION_PAGER_PAGE_UP)
                    .bind("view == 'pager' && mode == 'normal'", "n", ACTION_PAGER_SEARCH_NEXT)
                    .bind("view == 'pager' && mode == 'normal'", "N", ACTION_PAGER_SEARCH_PREV)
                    .bind("view == 'pager' && mode == 'normal'", "r", ACTION_PAGER_TOGGLE_MD)
                    .bind("view == 'pager' && mode == 'normal'", "w", ACTION_PAGER_TOGGLE_WRAP)
                    .bind("view == 'pager'", "alt-p", ACTION_PAGER_TOGGLE_MD);
            }),
        );
    }
}

struct EditorViewFactory {
    highlighter: Arc<TreeSitterHighlighter>,
}

impl ViewFactory for EditorViewFactory {
    fn view_type(&self) -> &'static str {
        "editor"
    }

    fn supports_uri(&self, uri: &Uri, is_dir_hint: Option<bool>) -> Option<u32> {
        if is_dir_hint == Some(false) || (uri.scheme() == "state" && uri.path() != "/") {
            Some(100)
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
        let view = EditorView::new(uri.clone(), focus_id, edit_scheme, self.highlighter.clone());
        ctx.read_file("load", uri);
        Box::new(view)
    }
}

pub struct EditorView {
    uri: Uri,
    focus_id: FocusId,
    editor: TextEditorState,
    highlighter: Arc<TreeSitterHighlighter>,
    language: Option<&'static str>,
    cached_text_snapshot: String,
    cached_highlights: Vec<Vec<(usize, usize, ThemeToken)>>,
    gutter_marks: BTreeMap<usize, GutterMarkKind>,
    markdown_reader_mode: bool,
    reader_scroll: usize,
    last_viewport_rows: std::sync::atomic::AtomicUsize,
    loading: bool,
    pending_jump_line: Option<usize>,
    pending_dirty_restore: Option<String>,
}

impl EditorView {
    pub fn new(
        uri: Uri,
        focus_id: FocusId,
        edit_scheme: &str,
        highlighter: Arc<TreeSitterHighlighter>,
    ) -> Self {
        let language = TreeSitterHighlighter::language_for_ext(uri.extension());
        Self {
            uri,
            focus_id,
            editor: TextEditorState::multi_line("", edit_scheme),
            highlighter,
            language,
            cached_text_snapshot: String::new(),
            cached_highlights: Vec::new(),
            gutter_marks: BTreeMap::new(),
            markdown_reader_mode: false,
            reader_scroll: 0,
            last_viewport_rows: std::sync::atomic::AtomicUsize::new(24),
            loading: true,
            pending_jump_line: None,
            pending_dirty_restore: None,
        }
    }

    fn refresh_highlights_if_needed(&mut self) {
        let current = self.editor.doc.text();
        if current == self.cached_text_snapshot {
            return;
        }
        self.cached_highlights = if let Some(lang) = self.language {
            self.highlighter.highlight_lines(lang, &current)
        } else {
            Vec::new()
        };
        self.cached_text_snapshot = current;
    }

    fn is_markdown(&self) -> bool {
        self.language == Some("markdown")
    }

    fn apply_jump_line(&mut self, line: usize) {
        let pos = self.editor.doc.line_col_to_char(line, 0);
        self.editor.doc.selections_mut().set_single(Selection::point(pos));
        self.editor.scroll_row = line.saturating_sub(6);
    }
}

impl PluginView for EditorView {
    fn view_type(&self) -> &'static str {
        "editor"
    }

    fn title(&self) -> String {
        let name = self.uri.file_name().unwrap_or_else(|| self.uri.path());
        let dirty = if self.editor.doc.is_dirty() { "*" } else { "" };
        if self.markdown_reader_mode {
            format!("MD Reader: {name}{dirty}")
        } else if let Some(lang) = self.language {
            format!("Edit [{lang}]: {name}{dirty}")
        } else {
            format!("Edit: {name}{dirty}")
        }
    }

    fn uri(&self) -> Uri {
        self.uri.clone()
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn key_context(&self) -> KeyContext {
        let mode = if self.markdown_reader_mode {
            "normal"
        } else if self.editor.is_insert_like() {
            "insert"
        } else {
            "normal"
        };
        let mut ctx = KeyContext::new()
            .with("view", "editor")
            .with("uri.scheme", self.uri.scheme())
            .with("mode", mode);
        if !self.gutter_marks.is_empty() {
            ctx.set("buffer.has_gutter_marks", "true");
        }
        ctx
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if self.markdown_reader_mode {
            ("MD:READ".into(), ThemeToken::AccentSecondary)
        } else {
            (self.editor.mode_name().to_string(), self.editor.mode_token())
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let (line, col) = self
            .editor
            .doc
            .char_to_line_col(self.editor.doc.selections().primary().head);
        let lang = self.language.unwrap_or("text");
        if self.editor.soft_wrap && !self.markdown_reader_mode {
            Some(format!("Ln {}, Col {}  [{lang}] [wrap]", line + 1, col + 1))
        } else {
            Some(format!("Ln {}, Col {}  [{lang}]", line + 1, col + 1))
        }
    }

    fn is_dirty(&self) -> bool {
        self.editor.doc.is_dirty()
    }

    fn cursor_line(&self) -> Option<usize> {
        Some(
            self.editor
                .doc
                .char_to_line_col(self.editor.doc.selections().primary().head)
                .0,
        )
    }

    fn jump_to_line(&mut self, line: usize) {
        if self.loading {
            self.pending_jump_line = Some(line);
        } else {
            self.apply_jump_line(line);
        }
    }

    fn export_dirty_content(&self) -> Option<String> {
        if self.editor.doc.is_dirty() {
            Some(self.editor.doc.text())
        } else {
            None
        }
    }

    fn export_buffer_text(&self) -> Option<String> {
        if self.loading {
            self.pending_dirty_restore.clone()
        } else {
            Some(self.editor.doc.text())
        }
    }

    fn restore_dirty_content(&mut self, content: String) {
        if self.loading {
            self.pending_dirty_restore = Some(content);
        } else {
            let scheme = self.editor.scheme_id().to_string();
            let wrap = self.editor.soft_wrap;
            self.editor = TextEditorState::multi_line("", &scheme);
            self.editor.soft_wrap = wrap;
            self.editor.doc.insert_str(&content);
            self.cached_text_snapshot.clear();
            self.refresh_highlights_if_needed();
        }
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        if self.loading {
            return UiNode::RichText {
                lines: vec![vec![glyphst_sdk::StyledSpan::plain("Loading buffer...").dim()]],
                scroll_offset: 0,
                wrap: false,
                bg: Some(ThemeToken::BgPanel.into()),
                border: None,
                title: None,
            };
        }

        if self.markdown_reader_mode {
            let text = self.editor.doc.text();
            let lines = render_markdown_reader(&text, &self.highlighter);
            return UiNode::RichText {
                lines,
                scroll_offset: self.reader_scroll,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: None,
                title: None,
            };
        }

        let current_text = self.editor.doc.text();
        let highlights = if current_text == self.cached_text_snapshot {
            self.cached_highlights.clone()
        } else if let Some(lang) = self.language {
            self.highlighter.highlight_lines(lang, &current_text)
        } else {
            Vec::new()
        };

        let mut render_data = self.editor.to_render_data(ctx.focused, highlights);
        render_data.gutter_marks = self.gutter_marks.iter().map(|(&k, &v)| (k, v)).collect();
        let v_rows = ctx.viewport_height.saturating_sub(3).max(1) as usize;
        self.last_viewport_rows
            .store(v_rows, std::sync::atomic::Ordering::Relaxed);
        if render_data.cursor.0 >= render_data.scroll_row + v_rows {
            render_data.scroll_row = render_data.cursor.0 + 1 - v_rows;
        } else if render_data.cursor.0 < render_data.scroll_row {
            render_data.scroll_row = render_data.cursor.0;
        }
        UiNode::TextEditor(render_data)
    }

    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
        match action.id.as_str() {
            ACTION_SAVE => {
                let bytes = self.editor.doc.text().into_bytes();
                ctx.write_file("save", self.uri.clone(), bytes);
                ActionResult::Handled
            }
            ACTION_TOGGLE_MD_READER => {
                if self.is_markdown() {
                    self.markdown_reader_mode = !self.markdown_reader_mode;
                    self.reader_scroll = 0;
                    ctx.set_status(if self.markdown_reader_mode {
                        "Markdown Reader mode (Alt-p to edit)"
                    } else {
                        "Editor mode (Alt-p for Markdown Reader)"
                    });
                } else {
                    ctx.set_status("Markdown Reader is available on .md files");
                }
                ActionResult::Handled
            }
            ACTION_TOGGLE_WRAP => {
                self.editor.soft_wrap = !self.editor.soft_wrap;
                if self.editor.soft_wrap {
                    self.editor.scroll_col = 0;
                }
                ctx.set_status(if self.editor.soft_wrap {
                    "Editor soft wrap enabled"
                } else {
                    "Editor soft wrap disabled"
                });
                ActionResult::Handled
            }
            ACTION_HUNK_NEXT | ACTION_HUNK_PREV => {
                let hunks = compute_hunk_starts(&self.gutter_marks);
                let cur = self.cursor_line().unwrap_or(0);
                let forward = action.id.as_str() == ACTION_HUNK_NEXT;
                if let Some((target, idx, total)) = jump_hunk_line(&hunks, cur, forward) {
                    self.apply_jump_line(target);
                    ctx.set_status(format!("Hunk {idx}/{total} (Ln {})", target + 1));
                } else {
                    ctx.set_status("No changed hunks in buffer");
                }
                ActionResult::Handled
            }
            universal::CONTEXT_MENU_OPEN => {
                let line = self.cursor_line().unwrap_or(0);
                let mut items = vec![
                    ContextMenuItem::new("save", "Save Buffer", ACTION_SAVE)
                        .key('S')
                        .icon(glyphs::EDIT),
                    ContextMenuItem::new("wrap", "Toggle Soft Wrap", ACTION_TOGGLE_WRAP)
                        .key('w')
                        .icon(glyphs::INFO),
                ];
                if self.is_markdown() {
                    items.push(
                        ContextMenuItem::new(
                            "md_reader",
                            "Toggle Markdown Reader",
                            ACTION_TOGGLE_MD_READER,
                        )
                        .key('m')
                        .icon(glyphs::MARKDOWN),
                    );
                }
                if !self.gutter_marks.is_empty() {
                    items.push(
                        ContextMenuItem::new("hunk_next", "Next Changed Hunk", ACTION_HUNK_NEXT)
                            .key(']')
                            .icon(glyphs::GIT_DIFF),
                    );
                    items.push(
                        ContextMenuItem::new(
                            "hunk_prev",
                            "Previous Changed Hunk",
                            ACTION_HUNK_PREV,
                        )
                        .key('[')
                        .icon(glyphs::GIT_DIFF),
                    );
                }
                let title = format!(
                    "Editor: {} (Ln {})",
                    self.uri.file_name().unwrap_or(self.uri.path()),
                    line + 1
                );
                let mctx = MenuContext {
                    view_type: "editor".into(),
                    current_uri: self.uri.clone(),
                    entry: None,
                    marked_count: 0,
                    extra: json!({
                        "cursor_line": line,
                        "dirty": self.is_dirty(),
                    }),
                };
                ctx.open_context_menu(ContextMenuSpec { title, items }, mctx);
                ActionResult::Handled
            }
            universal::NAV_DOWN if self.markdown_reader_mode => {
                self.reader_scroll = self.reader_scroll.saturating_add(1);
                ActionResult::Handled
            }
            universal::NAV_UP if self.markdown_reader_mode => {
                self.reader_scroll = self.reader_scroll.saturating_sub(1);
                ActionResult::Handled
            }
            universal::NAV_PAGE_DOWN if self.markdown_reader_mode => {
                self.reader_scroll = self.reader_scroll.saturating_add(15);
                ActionResult::Handled
            }
            universal::NAV_PAGE_UP if self.markdown_reader_mode => {
                self.reader_scroll = self.reader_scroll.saturating_sub(15);
                ActionResult::Handled
            }
            universal::NAV_TOP if self.markdown_reader_mode => {
                self.reader_scroll = 0;
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn handle_scroll(
        &mut self,
        event: &glyphst_sdk::ScrollEvent,
        _ctx: &mut ViewCtx,
    ) -> ActionResult {
        use glyphst_sdk::ScrollDirection;
        if self.loading {
            return ActionResult::Ignored;
        }

        let ticks = usize::from(event.ticks.max(1));
        let v_rows = self
            .last_viewport_rows
            .load(std::sync::atomic::Ordering::Relaxed)
            .max(1);

        if self.markdown_reader_mode {
            let step = ticks.saturating_mul(3);
            let total = render_markdown_reader(&self.editor.doc.text(), &self.highlighter).len();
            let max_scroll = total.saturating_sub(v_rows);
            match event.direction {
                ScrollDirection::Up => {
                    self.reader_scroll = self.reader_scroll.saturating_sub(step);
                    ActionResult::Handled
                }
                ScrollDirection::Down => {
                    self.reader_scroll = self.reader_scroll.saturating_add(step).min(max_scroll);
                    ActionResult::Handled
                }
                ScrollDirection::Left | ScrollDirection::Right => ActionResult::Ignored,
            }
        } else {
            let horiz_left = matches!(event.direction, ScrollDirection::Left)
                || (event.mods.shift
                    && !self.editor.soft_wrap
                    && matches!(event.direction, ScrollDirection::Up));
            let horiz_right = matches!(event.direction, ScrollDirection::Right)
                || (event.mods.shift
                    && !self.editor.soft_wrap
                    && matches!(event.direction, ScrollDirection::Down));

            if horiz_left || horiz_right {
                if !self.editor.soft_wrap {
                    let hstep = ticks.saturating_mul(4);
                    if horiz_left {
                        self.editor.scroll_col = self.editor.scroll_col.saturating_sub(hstep);
                    } else {
                        let max_col = (0..self.editor.doc.len_lines())
                            .map(|i| self.editor.doc.line_text_no_newline(i).chars().count())
                            .max()
                            .unwrap_or(0)
                            .saturating_sub(1);
                        self.editor.scroll_col =
                            self.editor.scroll_col.saturating_add(hstep).min(max_col);
                    }
                }
                return ActionResult::Handled;
            }

            let step = ticks.saturating_mul(3);
            let total_lines = self.editor.doc.len_lines().max(1);
            let max_scroll = total_lines.saturating_sub(v_rows);
            let (cur_line, cur_col) = self
                .editor
                .doc
                .char_to_line_col(self.editor.doc.selections().primary().head);

            // Sync persisted `scroll_row` with current cursor viewport before applying delta
            if cur_line >= self.editor.scroll_row + v_rows {
                self.editor.scroll_row = cur_line + 1 - v_rows;
            } else if cur_line < self.editor.scroll_row {
                self.editor.scroll_row = cur_line;
            }

            match event.direction {
                ScrollDirection::Up => {
                    self.editor.scroll_row = self.editor.scroll_row.saturating_sub(step);
                }
                ScrollDirection::Down => {
                    self.editor.scroll_row =
                        self.editor.scroll_row.saturating_add(step).min(max_scroll);
                }
                _ => return ActionResult::Ignored,
            }

            // Keep cursor inside the scrolled viewport so `render()` preserves the scrolled position.
            let win_top = self.editor.scroll_row;
            let win_bot = (win_top + v_rows.saturating_sub(1)).min(total_lines - 1);
            let clamped_line = cur_line.clamp(win_top, win_bot);
            if clamped_line != cur_line {
                let target_line_len = self
                    .editor
                    .doc
                    .line_text_no_newline(clamped_line)
                    .chars()
                    .count();
                let pos = self
                    .editor
                    .doc
                    .line_col_to_char(clamped_line, cur_col.min(target_line_len));
                self.editor
                    .doc
                    .selections_mut()
                    .set_single(Selection::point(pos));
            }
            ActionResult::Handled
        }
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        match msg {
            ViewMessage::VfsReadResult { tag, result, .. } if tag == "load" => {
                self.loading = false;
                let wrap = self.editor.soft_wrap;
                if let Some(dirty_text) = self.pending_dirty_restore.take() {
                    let scheme = self.editor.scheme_id().to_string();
                    self.editor = TextEditorState::multi_line("", &scheme);
                    self.editor.soft_wrap = wrap;
                    self.editor.doc.insert_str(&dirty_text);
                    self.cached_text_snapshot.clear();
                    self.refresh_highlights_if_needed();
                } else {
                    match result {
                        Ok(bytes) => {
                            let text = String::from_utf8_lossy(&bytes).to_string();
                            let scheme = self.editor.scheme_id().to_string();
                            self.editor = TextEditorState::multi_line(&text, &scheme);
                            self.editor.soft_wrap = wrap;
                            self.cached_text_snapshot.clear();
                            self.refresh_highlights_if_needed();
                        }
                        Err(e) => ctx.set_error(format!("Failed to load {}: {e}", self.uri)),
                    }
                }
                if let Some(line) = self.pending_jump_line.take() {
                    self.apply_jump_line(line);
                }
            }
            ViewMessage::VfsWriteResult { tag, uri, result } if tag == "save" => match result {
                Ok(()) => {
                    self.editor.doc.mark_clean();
                    ctx.set_status(format!("Saved {}", uri.file_name().unwrap_or(uri.path())));
                    ctx.push(ViewCommand::EmitEvent(AppEvent::BufferSaved { uri: uri.clone() }));
                    ctx.fetch_line_decorations(uri);
                }
                Err(e) => ctx.set_error(format!("Save failed: {e}")),
            },
            ViewMessage::LineDecorationsReady { uri, marks } if uri == self.uri => {
                self.gutter_marks = marks.into_iter().collect();
            }
            _ => {}
        }
    }

    fn on_event(&mut self, event: &AppEvent, ctx: &mut ViewCtx) {
        match event {
            AppEvent::EditSchemeChanged { scheme_id } => {
                self.editor.switch_scheme_by_id(scheme_id);
            }
            AppEvent::BufferSaved { uri } if *uri == self.uri => {
                ctx.fetch_line_decorations(self.uri.clone());
            }
            AppEvent::VfsInvalidated { uri } if uri_matches_or_is_ancestor(uri, &self.uri) => {
                if !self.is_dirty() && self.uri.scheme() == "file" {
                    if let Some(line) = self.cursor_line() {
                        self.pending_jump_line = Some(line);
                    }
                    ctx.read_file("load", self.uri.clone());
                } else {
                    ctx.fetch_line_decorations(self.uri.clone());
                }
            }
            AppEvent::Custom { kind, .. } if kind == "git.changed" => {
                if !self.is_dirty() && self.uri.scheme() == "file" {
                    if let Some(line) = self.cursor_line() {
                        self.pending_jump_line = Some(line);
                    }
                    ctx.read_file("load", self.uri.clone());
                } else {
                    ctx.fetch_line_decorations(self.uri.clone());
                }
            }
            _ => {}
        }
    }

    fn active_editor(&self) -> Option<&dyn EditTarget> {
        if self.markdown_reader_mode {
            None
        } else {
            Some(&self.editor)
        }
    }

    fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
        if self.markdown_reader_mode {
            None
        } else {
            Some(&mut self.editor)
        }
    }
}

pub(crate) fn compute_hunk_starts(marks: &BTreeMap<usize, GutterMarkKind>) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut prev: Option<usize> = None;
    for &ln in marks.keys() {
        if prev.is_none_or(|p| ln > p + 1) {
            starts.push(ln);
        }
        prev = Some(ln);
    }
    starts
}

pub(crate) fn jump_hunk_line(
    hunks: &[usize],
    current_line: usize,
    forward: bool,
) -> Option<(usize, usize, usize)> {
    if hunks.is_empty() {
        return None;
    }
    let idx = if forward {
        hunks
            .iter()
            .position(|&ln| ln > current_line)
            .unwrap_or(0)
    } else {
        hunks
            .iter()
            .rposition(|&ln| ln < current_line)
            .unwrap_or(hunks.len() - 1)
    };
    Some((hunks[idx], idx + 1, hunks.len()))
}

pub(crate) fn uri_matches_or_is_ancestor(ancestor: &Uri, candidate: &Uri) -> bool {
    if ancestor.scheme != candidate.scheme || ancestor.authority != candidate.authority {
        return false;
    }
    if ancestor.path == "/" {
        return true;
    }
    let anc = ancestor.path.trim_end_matches('/');
    let cand = candidate.path.trim_end_matches('/');
    cand == anc || cand.strip_prefix(anc).is_some_and(|r| r.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{BufferId, TerminalCaps};

    #[test]
    fn tree_sitter_highlights_rust_and_markdown() {
        let hl = TreeSitterHighlighter::new();
        let rust_spans = hl.highlight_lines("rust", "pub fn main() {\n    let x = \"hi\";\n}");
        assert_eq!(rust_spans.len(), 3);
        assert!(rust_spans[0].iter().any(|(_, _, t)| *t == ThemeToken::SyntaxKeyword));
        assert!(rust_spans[1].iter().any(|(_, _, t)| *t == ThemeToken::SyntaxString));

        let md = "# Title\n\n- **Bold** item with `code`\n\n```rust\nfn hi() {}\n```\n";
        let rendered = render_markdown_reader(md, &hl);
        assert!(rendered.len() >= 6);
        assert_eq!(rendered[0][0].text, "Title");
    }

    #[test]
    fn pager_view_scroll_search_overflow_gate_and_q_quit() {
        use glyphst_sdk::{FileClipboardState, ShellChromeConfig, WindowId};

        let hl = Arc::new(TreeSitterHighlighter::new());
        let uri = Uri::file("/tmp/sample.rs");
        let mut pager = PagerView::new(uri.clone(), FocusId(1), "modern", hl);
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());

        pager.on_message(
            ViewMessage::VfsReadResult {
                tag: "load".into(),
                uri: uri.clone(),
                result: Ok(b"fn alpha() {}\nfn beta() {}\nfn target_fn() {}\n".to_vec()),
            },
            &mut ctx,
        );

        let rctx_wide = RenderCtx {
            window_id: WindowId(1),
            buffer_id: BufferId(1),
            focused: true,
            viewport_width: 80,
            viewport_height: 20,
            terminal_caps: TerminalCaps::default(),
            chrome: ShellChromeConfig::default(),
            clipboard: FileClipboardState::default(),
        };
        let _ = pager.render(&rctx_wide);

        // Soft wrap is ON by default in PagerView!
        assert!(pager.is_soft_wrap());
        let rctx_narrow = RenderCtx {
            window_id: WindowId(1),
            buffer_id: BufferId(1),
            focused: true,
            viewport_width: 20,
            viewport_height: 20,
            terminal_caps: TerminalCaps::default(),
            chrome: ShellChromeConfig::default(),
            clipboard: FileClipboardState::default(),
        };
        // Wrapped output must keep left line-number gutter aligned (continuation row uses `┆ `, never col 0 text!)
        if let UiNode::RichText { lines, wrap, .. } = pager.render(&rctx_narrow) {
            assert!(!wrap, "Pager performs gutter-aware wrapping itself");
            assert!(lines.len() >= 4, "long line should wrap into multiple visual rows");
            assert!(lines.iter().any(|row| row.iter().any(|s| s.text == "┆ ")));
        } else {
            panic!("expected RichText from PagerView");
        }
        assert_eq!(pager.max_horizontal_scroll(), 0);
        pager.handle_action(&ActionInvocation::new(universal::NAV_RIGHT), &mut ctx);
        assert_eq!(pager.scroll_col(), 0);

        // NAV_LEFT (`h` / `Left`) NEVER quits the pager!
        let mut left_ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        pager.handle_action(&ActionInvocation::new(universal::NAV_LEFT), &mut left_ctx);
        assert!(!left_ctx
            .into_commands()
            .iter()
            .any(|c| matches!(c, ViewCommand::PopBuffer)));

        // Disabling soft wrap enables horizontal scroll when lines overflow narrow viewport!
        pager.handle_action(&ActionInvocation::new(ACTION_PAGER_TOGGLE_WRAP), &mut ctx);
        assert!(!pager.is_soft_wrap());
        let _ = pager.render(&rctx_narrow);
        assert_eq!(pager.max_horizontal_scroll(), 4);
        pager.handle_action(&ActionInvocation::new(universal::NAV_RIGHT), &mut ctx);
        assert_eq!(pager.scroll_col(), 4);
        // Does not scroll past max_horizontal_scroll
        pager.handle_action(&ActionInvocation::new(universal::NAV_RIGHT), &mut ctx);
        assert_eq!(pager.scroll_col(), 4);
        pager.handle_action(&ActionInvocation::new(universal::NAV_LEFT), &mut ctx);
        assert_eq!(pager.scroll_col(), 0);

        // Short lines do NOT overflow 80-col viewport -> NAV_RIGHT stays at 0!
        let _ = pager.render(&rctx_wide);
        assert_eq!(pager.max_horizontal_scroll(), 0);

        // Re-enabling soft wrap resets horizontal scroll to 0!
        pager.handle_action(&ActionInvocation::new(ACTION_PAGER_TOGGLE_WRAP), &mut ctx);
        assert!(pager.is_soft_wrap());
        assert_eq!(pager.max_horizontal_scroll(), 0);

        // Search via `/` -> jumps to line 2 (`target_fn`)
        pager.handle_action(&ActionInvocation::new(universal::SEARCH_START), &mut ctx);
        assert!(pager.inline_minibuffer_render(true).is_some());
        pager.on_editor_submitted("target_fn".into(), &mut ctx);
        assert_eq!(pager.cursor_line(), Some(2));

        // Pressing `e` hands off to `editor` at exact line 2!
        let mut handoff_ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        pager.handle_action(&ActionInvocation::new(ACTION_PAGER_EDIT), &mut handoff_ctx);
        let cmds = handoff_ctx.into_commands();
        assert!(cmds.iter().any(|c| matches!(
            c,
            ViewCommand::OpenUri {
                preferred_view: Some(v),
                line: Some(2),
                ..
            } if v == "editor"
        )));

        // Shared `view.quit` bubbles to `GlyphstApp` for uniform pop-or-close-split dismissal!
        let mut quit_ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        assert_eq!(
            pager.handle_action(&ActionInvocation::new(universal::VIEW_QUIT), &mut quit_ctx),
            ActionResult::Ignored
        );
    }

    #[test]
    fn editor_view_soft_wrap_default_on_and_toggleable() {
        use glyphst_sdk::{FileClipboardState, ShellChromeConfig, WindowId};

        let hl = Arc::new(TreeSitterHighlighter::new());
        let uri = Uri::file("/tmp/wrap.rs");
        let mut editor = EditorView::new(uri.clone(), FocusId(1), "modern", hl);
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());

        editor.on_message(
            ViewMessage::VfsReadResult {
                tag: "load".into(),
                uri,
                result: Ok(b"let very_long_identifier = 1234567890;\n".to_vec()),
            },
            &mut ctx,
        );

        let rctx = RenderCtx {
            window_id: WindowId(1),
            buffer_id: BufferId(1),
            focused: true,
            viewport_width: 24,
            viewport_height: 10,
            terminal_caps: TerminalCaps::default(),
            chrome: ShellChromeConfig::default(),
            clipboard: FileClipboardState::default(),
        };

        assert!(editor.pane_status_right().unwrap().contains("[wrap]"));
        match editor.render(&rctx) {
            UiNode::TextEditor(ed) => assert!(ed.soft_wrap),
            _ => panic!("expected TextEditor"),
        }

        editor.handle_action(&ActionInvocation::new(ACTION_TOGGLE_WRAP), &mut ctx);
        assert!(!editor.pane_status_right().unwrap().contains("[wrap]"));
        match editor.render(&rctx) {
            UiNode::TextEditor(ed) => assert!(!ed.soft_wrap),
            _ => panic!("expected TextEditor"),
        }
    }

    #[test]
    fn editor_and_pager_apply_gutter_marks_and_jump_between_hunks() {
        use glyphst_sdk::{FileClipboardState, GutterMarkKind, ShellChromeConfig, WindowId};

        let hl = Arc::new(TreeSitterHighlighter::new());
        let uri = Uri::file("/tmp/hunks.rs");
        let sample = "l0\nl1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\n";
        let marks = vec![
            (1, GutterMarkKind::Added),
            (2, GutterMarkKind::Added),
            (5, GutterMarkKind::Modified),
            (8, GutterMarkKind::DeletedBelow),
        ];

        let rctx = RenderCtx {
            window_id: WindowId(1),
            buffer_id: BufferId(1),
            focused: true,
            viewport_width: 60,
            viewport_height: 15,
            terminal_caps: TerminalCaps::default(),
            chrome: ShellChromeConfig::default(),
            clipboard: FileClipboardState::default(),
        };

        // 1. EditorView gutter marks + ]h / [h hunk jumping + `buffer.has_gutter_marks` key context!
        let mut editor = EditorView::new(uri.clone(), FocusId(1), "helix", hl.clone());
        let mut ctx = ViewCtx::new(BufferId(1), "helix".into(), TerminalCaps::default());
        assert_eq!(editor.key_context().get("buffer.has_gutter_marks"), None);
        editor.on_message(
            ViewMessage::VfsReadResult {
                tag: "load".into(),
                uri: uri.clone(),
                result: Ok(sample.as_bytes().to_vec()),
            },
            &mut ctx,
        );
        editor.on_message(
            ViewMessage::LineDecorationsReady {
                uri: uri.clone(),
                marks: marks.clone(),
            },
            &mut ctx,
        );
        assert_eq!(
            editor.key_context().get("buffer.has_gutter_marks"),
            Some("true")
        );
        match editor.render(&rctx) {
            UiNode::TextEditor(ed) => assert_eq!(ed.gutter_marks, marks),
            _ => panic!("expected TextEditor"),
        }
        assert_eq!(editor.cursor_line(), Some(0));
        editor.handle_action(&ActionInvocation::new(ACTION_HUNK_NEXT), &mut ctx);
        assert_eq!(editor.cursor_line(), Some(1));
        editor.handle_action(&ActionInvocation::new(ACTION_HUNK_NEXT), &mut ctx);
        assert_eq!(editor.cursor_line(), Some(5));
        editor.handle_action(&ActionInvocation::new(ACTION_HUNK_NEXT), &mut ctx);
        assert_eq!(editor.cursor_line(), Some(8));
        editor.handle_action(&ActionInvocation::new(ACTION_HUNK_NEXT), &mut ctx);
        assert_eq!(editor.cursor_line(), Some(1)); // wraps
        editor.handle_action(&ActionInvocation::new(ACTION_HUNK_PREV), &mut ctx);
        assert_eq!(editor.cursor_line(), Some(8)); // wraps backward

        // 2. PagerView gutter marks + cursor_row highlight + ]h / [h hunk jumping + context tag!
        let mut pager = PagerView::new(uri.clone(), FocusId(2), "modern", hl.clone());
        let mut pctx = ViewCtx::new(BufferId(2), "modern".into(), TerminalCaps::default());
        assert_eq!(pager.key_context().get("buffer.has_gutter_marks"), None);
        pager.on_message(
            ViewMessage::VfsReadResult {
                tag: "load".into(),
                uri: uri.clone(),
                result: Ok(sample.as_bytes().to_vec()),
            },
            &mut pctx,
        );
        pager.on_message(
            ViewMessage::LineDecorationsReady { uri, marks },
            &mut pctx,
        );
        assert_eq!(
            pager.key_context().get("buffer.has_gutter_marks"),
            Some("true")
        );
        if let UiNode::RichText { lines, .. } = pager.render(&rctx) {
            assert!(lines.iter().any(|row| row.iter().any(|s| s.text == "▎ ")));
            assert!(lines.iter().any(|row| row.iter().any(|s| s.text == "▁ ")));
            // Current cursor row (row 0) renders bold AccentPrimary line number + BgElevated highlight!
            assert!(
                lines[0][0].bold
                    && lines[0][0].fg == Some(ThemeToken::AccentPrimary.into())
                    && lines[0][0].bg == Some(ThemeToken::BgElevated.into()),
                "expected active cursor row highlight on PagerView row 0, got {:?}",
                lines[0][0]
            );
            assert_eq!(lines[1][0].bg, None);
        } else {
            panic!("expected RichText from PagerView");
        }
        pager.handle_action(&ActionInvocation::new(ACTION_PAGER_HUNK_NEXT), &mut pctx);
        assert_eq!(pager.cursor_line(), Some(1));
        if let UiNode::RichText { lines, .. } = pager.render(&rctx) {
            assert_eq!(lines[0][0].bg, None);
            assert_eq!(lines[1][0].bg, Some(ThemeToken::BgElevated.into()));
        }
        pager.handle_action(&ActionInvocation::new(ACTION_PAGER_HUNK_NEXT), &mut pctx);
        assert_eq!(pager.cursor_line(), Some(5));
        pager.handle_action(&ActionInvocation::new(ACTION_PAGER_HUNK_PREV), &mut pctx);
        assert_eq!(pager.cursor_line(), Some(1));

        // 3. PagerView unified diff highlighting for `git://diff/...`
        let diff_uri = Uri::new("git", "diff", "/tmp/hunks.rs");
        let mut diff_pager = PagerView::new(diff_uri.clone(), FocusId(3), "modern", hl);
        diff_pager.on_message(
            ViewMessage::VfsReadResult {
                tag: "load".into(),
                uri: diff_uri,
                result: Ok(b"@@ -1,2 +1,2 @@\n-old\n+new\n".to_vec()),
            },
            &mut pctx,
        );
        if let UiNode::RichText { lines, .. } = diff_pager.render(&rctx) {
            assert!(lines.iter().any(|row| row.iter().any(|s| {
                s.text == "+new" && s.fg == Some(ThemeToken::DiffAddedFg.into())
            })));
            assert!(lines.iter().any(|row| row.iter().any(|s| {
                s.text == "-old" && s.fg == Some(ThemeToken::DiffDeletedFg.into())
            })));
        } else {
            panic!("expected RichText for git://diff");
        }
    }
}
