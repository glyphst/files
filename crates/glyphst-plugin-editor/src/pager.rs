use crate::highlight::TreeSitterHighlighter;
use crate::markdown::render_markdown_reader;
use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    ActionInvocation, ActionResult, AppEvent, EditTarget, EditorRenderData, FocusId, KeyContext,
    OpenTarget, PluginView, RenderCtx, StyledSpan, ThemeToken, UiNode, Uri, ViewCtx, ViewFactory,
    ViewMessage,
};
use std::cell::Cell;
use std::sync::Arc;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const ACTION_PAGER_EDIT: &str = "pager.edit";
pub const ACTION_PAGER_HALF_DOWN: &str = "pager.half_down";
pub const ACTION_PAGER_HALF_UP: &str = "pager.half_up";
pub const ACTION_PAGER_PAGE_DOWN: &str = "pager.page_down";
pub const ACTION_PAGER_PAGE_UP: &str = "pager.page_up";
pub const ACTION_PAGER_SEARCH_NEXT: &str = "pager.search_next";
pub const ACTION_PAGER_SEARCH_PREV: &str = "pager.search_prev";
pub const ACTION_PAGER_TOGGLE_MD: &str = "pager.toggle_markdown";
pub const ACTION_PAGER_TOGGLE_WRAP: &str = "pager.toggle_wrap";

pub(crate) struct PagerViewFactory {
    pub highlighter: Arc<TreeSitterHighlighter>,
}

impl ViewFactory for PagerViewFactory {
    fn view_type(&self) -> &'static str {
        "pager"
    }

    fn supports_uri(&self, uri: &Uri, is_dir_hint: Option<bool>) -> Option<u32> {
        // Default file viewer (higher priority than `editor` for files, `state:///...`, `scratch:///...`).
        if is_dir_hint == Some(false)
            || (uri.scheme() == "state" && uri.path() != "/")
            || uri.scheme() == "scratch"
        {
            Some(120)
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
        let view = PagerView::new(uri.clone(), focus_id, edit_scheme, self.highlighter.clone());
        ctx.read_file("load", uri);
        Box::new(view)
    }
}

/// Read-only `bat`/`less`-style file viewer with Tree-sitter syntax highlighting,
/// line numbers, live `/` search (`n`/`N`), Markdown Reader toggle, and `e` handoff to `EditorView`.
pub struct PagerView {
    uri: Uri,
    focus_id: FocusId,
    edit_scheme: String,
    highlighter: Arc<TreeSitterHighlighter>,
    language: Option<&'static str>,

    loading: bool,
    binary_size: Option<usize>,
    raw_text: String,
    lines: Vec<String>,
    highlights: Vec<Vec<(usize, usize, ThemeToken)>>,

    scroll_row: usize,
    scroll_col: usize,
    soft_wrap: bool,
    last_content_width: Cell<usize>,
    last_visible_rows: Cell<usize>,
    markdown_reader_mode: bool,

    search_query: String,
    search_matches: Vec<usize>,
    current_match_idx: usize,
    search_prompt: Option<TextEditorState>,
}

impl PagerView {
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
            edit_scheme: edit_scheme.to_string(),
            highlighter,
            language,
            loading: true,
            binary_size: None,
            raw_text: String::new(),
            lines: Vec::new(),
            highlights: Vec::new(),
            scroll_row: 0,
            scroll_col: 0,
            soft_wrap: true,
            last_content_width: Cell::new(80),
            last_visible_rows: Cell::new(24),
            markdown_reader_mode: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            current_match_idx: 0,
            search_prompt: None,
        }
    }

    fn load_bytes(&mut self, bytes: &[u8]) {
        self.loading = false;
        let sample = &bytes[..bytes.len().min(8 * 1024)];
        if sample.contains(&0) {
            self.binary_size = Some(bytes.len());
            self.raw_text.clear();
            self.lines.clear();
            self.highlights.clear();
            return;
        }
        self.binary_size = None;
        self.raw_text = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        self.lines = self.raw_text.lines().map(str::to_string).collect();
        self.highlights = if let Some(lang) = self.language {
            self.highlighter.highlight_lines(lang, &self.raw_text)
        } else {
            Vec::new()
        };
        if self.scroll_row >= self.lines.len() {
            self.scroll_row = self.lines.len().saturating_sub(1);
        }
        self.recompute_matches();
    }

    fn is_markdown(&self) -> bool {
        self.language == Some("markdown")
    }

    fn max_scroll_row(&self) -> usize {
        self.lines.len().saturating_sub(1)
    }

    /// Maximum legal horizontal scroll offset.
    /// Returns `0` whenever soft-wrapping is enabled, Markdown Reader mode is active,
    /// or no visible line actually overflows the current code-column width.
    pub fn max_horizontal_scroll(&self) -> usize {
        if self.soft_wrap || self.markdown_reader_mode || self.loading || self.binary_size.is_some()
        {
            return 0;
        }
        let content_width = self.last_content_width.get().max(1);
        let vis_rows = self.last_visible_rows.get().max(1);
        let max_line_width = self
            .lines
            .iter()
            .skip(self.scroll_row)
            .take(vis_rows)
            .map(|l| UnicodeWidthStr::width(l.as_str()))
            .max()
            .unwrap_or(0);
        max_line_width.saturating_sub(content_width)
    }

    pub fn scroll_col(&self) -> usize {
        self.scroll_col
    }

    pub fn is_soft_wrap(&self) -> bool {
        self.soft_wrap
    }

    fn clamp_horizontal_scroll(&mut self) {
        self.scroll_col = self.scroll_col.min(self.max_horizontal_scroll());
    }

    fn recompute_matches(&mut self) {
        self.search_matches.clear();
        self.current_match_idx = 0;
        if self.search_query.is_empty() {
            return;
        }
        let q = self.search_query.to_lowercase();
        for (idx, line) in self.lines.iter().enumerate() {
            if line.to_lowercase().contains(&q) {
                self.search_matches.push(idx);
            }
        }
    }

    fn jump_match(&mut self, forward: bool, ctx: &mut ViewCtx) {
        if self.search_matches.is_empty() {
            ctx.set_status(format!("Pattern not found: {}", self.search_query));
            return;
        }
        let len = self.search_matches.len();
        self.current_match_idx = if forward {
            (self.current_match_idx + 1) % len
        } else if self.current_match_idx == 0 {
            len - 1
        } else {
            self.current_match_idx - 1
        };
        self.scroll_row = self.search_matches[self.current_match_idx];
        ctx.set_status(format!(
            "Match {}/{} for '{}'",
            self.current_match_idx + 1,
            len,
            self.search_query
        ));
    }

    fn render_bat_lines(&self, visible_rows: usize, content_width: usize) -> Vec<Vec<StyledSpan>> {
        let total = self.lines.len().max(1);
        let digits = total.to_string().len().max(3);
        let q_lower = self.search_query.to_lowercase();
        let mut rendered = Vec::with_capacity(visible_rows);
        let max_w = content_width.max(1);

        for (offset, line) in self.lines.iter().skip(self.scroll_row).enumerate() {
            if rendered.len() >= visible_rows {
                break;
            }
            let line_idx = self.scroll_row + offset;
            let is_match_line = !q_lower.is_empty() && line.to_lowercase().contains(&q_lower);
            let chars: Vec<char> = line.chars().collect();
            let line_hl = self.highlights.get(line_idx);
            let match_ranges = if !q_lower.is_empty() {
                find_char_match_ranges(line, &q_lower)
            } else {
                Vec::new()
            };

            let segments: Vec<(usize, usize)> = if self.soft_wrap {
                wrap_chars_to_width(&chars, max_w)
            } else {
                let start = self.scroll_col.min(chars.len());
                vec![(start, chars.len())]
            };

            for (seg_idx, (seg_start, seg_end)) in segments.into_iter().enumerate() {
                if rendered.len() >= visible_rows {
                    break;
                }
                let mut spans = if seg_idx == 0 {
                    vec![
                        StyledSpan::plain(format!(" {:>digits$} ", line_idx + 1)).fg(
                            if is_match_line {
                                ThemeToken::ModeLeader
                            } else {
                                ThemeToken::FgMuted
                            },
                        ),
                        StyledSpan::plain("│ ").fg(ThemeToken::BorderSubtle),
                    ]
                } else {
                    vec![
                        StyledSpan::plain(format!(" {:>digits$} ", "")).fg(ThemeToken::FgMuted),
                        StyledSpan::plain("┆ ").fg(ThemeToken::BorderSubtle),
                    ]
                };

                if seg_start >= seg_end {
                    rendered.push(spans);
                    continue;
                }

                let mut run = String::new();
                let mut run_fg: Option<ThemeToken> = None;
                let mut run_match = false;

                for (col, &ch) in chars.iter().enumerate().take(seg_end).skip(seg_start) {
                    let mut fg_tok: Option<ThemeToken> = None;
                    if let Some(hls) = line_hl {
                        for &(s, e, tok) in hls {
                            if col >= s && col < e {
                                fg_tok = Some(tok);
                                break;
                            }
                        }
                    }
                    let in_match = match_ranges.iter().any(|&(ms, me)| col >= ms && col < me);

                    if !run.is_empty() && (fg_tok != run_fg || in_match != run_match) {
                        spans.push(build_pager_span(std::mem::take(&mut run), run_fg, run_match));
                    }
                    run.push(ch);
                    run_fg = fg_tok;
                    run_match = in_match;
                }
                if !run.is_empty() {
                    spans.push(build_pager_span(run, run_fg, run_match));
                }
                rendered.push(spans);
            }
        }

        rendered
    }
}

fn wrap_chars_to_width(chars: &[char], max_width: usize) -> Vec<(usize, usize)> {
    if chars.is_empty() {
        return vec![(0, 0)];
    }
    let limit = max_width.max(1);
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut width = 0usize;
    for (i, &ch) in chars.iter().enumerate() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0).max(usize::from(ch == '\t'));
        if width > 0 && width + cw > limit {
            segments.push((start, i));
            start = i;
            width = cw;
        } else {
            width += cw;
        }
    }
    if start < chars.len() {
        segments.push((start, chars.len()));
    }
    segments
}

fn build_pager_span(text: String, fg: Option<ThemeToken>, is_match: bool) -> StyledSpan {
    let mut s = StyledSpan::plain(text);
    if is_match {
        s = s.fg(ThemeToken::FgOnAccent).bg(ThemeToken::ModeLeader).bold();
    } else if let Some(tok) = fg {
        s = s.fg(tok);
    }
    s
}

fn find_char_match_ranges(line: &str, needle_lower: &str) -> Vec<(usize, usize)> {
    let haystack: Vec<char> = line.to_lowercase().chars().collect();
    let needle: Vec<char> = needle_lower.chars().collect();
    if needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= haystack.len() {
        if haystack[i..(i + needle.len())] == needle[..] {
            out.push((i, i + needle.len()));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

impl PluginView for PagerView {
    fn view_type(&self) -> &'static str {
        "pager"
    }

    fn title(&self) -> String {
        let name = self.uri.file_name().unwrap_or_else(|| self.uri.path());
        if self.markdown_reader_mode {
            format!("MD: {name}")
        } else if let Some(lang) = self.language {
            format!("View [{lang}]: {name}")
        } else {
            format!("View: {name}")
        }
    }

    fn uri(&self) -> Uri {
        self.uri.clone()
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn key_context(&self) -> KeyContext {
        let mode = if let Some(ref p) = self.search_prompt {
            if p.is_insert_like() { "insert" } else { "prompt" }
        } else {
            "normal"
        };
        KeyContext::new()
            .with("view", "pager")
            .with("uri.scheme", self.uri.scheme())
            .with("mode", mode)
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if self.markdown_reader_mode {
            ("MD:READ".into(), ThemeToken::AccentSecondary)
        } else {
            ("PAGER".into(), ThemeToken::StatusInfo)
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let total = self.lines.len().max(1);
        let pct = ((self.scroll_row + 1) * 100 / total).min(100);
        let lang = self.language.unwrap_or("text");
        let mut suffix = format!("[{lang}]");
        if self.soft_wrap && !self.markdown_reader_mode {
            suffix.push_str(" [wrap]");
        } else if self.scroll_col > 0 {
            suffix.push_str(&format!(" [+{}c]", self.scroll_col));
        }
        if self.search_query.is_empty() {
            Some(format!(
                "Ln {}/{} ({pct}%)  {suffix}",
                self.scroll_row + 1,
                total
            ))
        } else {
            Some(format!(
                "/{} ({} hits)  Ln {}/{}  {suffix}",
                self.search_query,
                self.search_matches.len(),
                self.scroll_row + 1,
                total
            ))
        }
    }

    fn cursor_line(&self) -> Option<usize> {
        Some(self.scroll_row)
    }

    fn jump_to_line(&mut self, line: usize) {
        self.scroll_row = line.min(self.max_scroll_row());
    }

    fn inline_minibuffer_render(&self, focused: bool) -> Option<EditorRenderData> {
        self.search_prompt
            .as_ref()
            .map(|ed| ed.to_render_data(focused, Vec::new()))
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        if self.loading {
            return UiNode::RichText {
                lines: vec![vec![StyledSpan::plain("Loading file...").dim()]],
                scroll_offset: 0,
                wrap: false,
                bg: Some(ThemeToken::BgPanel.into()),
                border: None,
                title: None,
            };
        }

        if let Some(sz) = self.binary_size {
            return UiNode::RichText {
                lines: vec![
                    vec![StyledSpan::plain(format!(
                        "Binary file: {}",
                        self.uri.file_name().unwrap_or(self.uri.path())
                    ))
                    .bold()],
                    vec![StyledSpan::plain(format!("Size: {sz} bytes (press q to close)")).dim()],
                ],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: None,
                title: None,
            };
        }

        if self.markdown_reader_mode {
            let lines = render_markdown_reader(&self.raw_text, &self.highlighter);
            return UiNode::RichText {
                lines,
                scroll_offset: self.scroll_row,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: None,
                title: None,
            };
        }

        let vis_rows = ctx.viewport_height.saturating_sub(2).max(1) as usize;
        let total = self.lines.len().max(1);
        let digits = total.to_string().len().max(3);
        let gutter_width = digits + 4; // " {:>digits$} │ "
        let content_width = (ctx.viewport_width as usize)
            .saturating_sub(gutter_width)
            .max(1);
        self.last_content_width.set(content_width);
        self.last_visible_rows.set(vis_rows);

        let lines = self.render_bat_lines(vis_rows, content_width);
        // `render_bat_lines` already performs gutter-preserving visual wrapping so the line-number
        // column stays aligned; keep `Paragraph` wrap disabled so Ratatui never wraps into col 0.
        UiNode::RichText {
            lines,
            scroll_offset: 0,
            wrap: false,
            bg: Some(ThemeToken::BgPanel.into()),
            border: None,
            title: None,
        }
    }

    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
        match action.id.as_str() {
            universal::NAV_DOWN => {
                self.scroll_row = (self.scroll_row + 1).min(self.max_scroll_row());
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            universal::NAV_UP => {
                self.scroll_row = self.scroll_row.saturating_sub(1);
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            universal::NAV_RIGHT => {
                let max_col = self.max_horizontal_scroll();
                if max_col > 0 {
                    self.scroll_col = (self.scroll_col + 4).min(max_col);
                }
                ActionResult::Handled
            }
            universal::NAV_LEFT => {
                if self.max_horizontal_scroll() > 0 && self.scroll_col > 0 {
                    self.scroll_col = self.scroll_col.saturating_sub(4);
                }
                ActionResult::Handled
            }
            ACTION_PAGER_HALF_DOWN | universal::NAV_PAGE_DOWN => {
                self.scroll_row = (self.scroll_row + 15).min(self.max_scroll_row());
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            ACTION_PAGER_HALF_UP | universal::NAV_PAGE_UP => {
                self.scroll_row = self.scroll_row.saturating_sub(15);
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            ACTION_PAGER_PAGE_DOWN => {
                self.scroll_row = (self.scroll_row + 30).min(self.max_scroll_row());
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            ACTION_PAGER_PAGE_UP => {
                self.scroll_row = self.scroll_row.saturating_sub(30);
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            universal::NAV_TOP => {
                self.scroll_row = 0;
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                self.scroll_row = self.max_scroll_row();
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            ACTION_PAGER_TOGGLE_WRAP => {
                self.soft_wrap = !self.soft_wrap;
                if self.soft_wrap {
                    self.scroll_col = 0;
                }
                ctx.set_status(if self.soft_wrap {
                    "Soft wrap enabled"
                } else {
                    "Soft wrap disabled (horizontal scroll enabled on long lines)"
                });
                ActionResult::Handled
            }
            ACTION_PAGER_EDIT | universal::ITEM_EDIT => {
                if self.uri.scheme() == "scratch" || self.uri.scheme() == "state" {
                    ctx.set_status("Buffer is read-only");
                } else {
                    ctx.open_uri_at_line(
                        self.uri.clone(),
                        Some("editor".into()),
                        OpenTarget::SameWindow,
                        self.scroll_row,
                    );
                }
                ActionResult::Handled
            }
            ACTION_PAGER_TOGGLE_MD => {
                if self.is_markdown() {
                    self.markdown_reader_mode = !self.markdown_reader_mode;
                    self.scroll_row = 0;
                    ctx.set_status(if self.markdown_reader_mode {
                        "Markdown Reader mode (r / Alt-p for source)"
                    } else {
                        "Pager source view (r / Alt-p for Markdown Reader)"
                    });
                } else {
                    ctx.set_status("Markdown Reader is available on .md files");
                }
                ActionResult::Handled
            }
            universal::FILTER_START | universal::SEARCH_START => {
                let ed = TextEditorState::single_line(&self.search_query, &self.edit_scheme)
                    .with_prompt("/");
                self.search_prompt = Some(ed);
                ActionResult::Handled
            }
            ACTION_PAGER_SEARCH_NEXT | universal::SEARCH_NEXT => {
                self.jump_match(true, ctx);
                ActionResult::Handled
            }
            ACTION_PAGER_SEARCH_PREV | universal::SEARCH_PREV => {
                self.jump_match(false, ctx);
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        if let ViewMessage::VfsReadResult { tag, result, .. } = msg
            && tag == "load"
        {
            match result {
                Ok(bytes) => self.load_bytes(&bytes),
                Err(e) => {
                    self.loading = false;
                    ctx.set_error(format!("Failed to read {}: {e}", self.uri));
                }
            }
        }
    }

    fn on_event(&mut self, event: &AppEvent, ctx: &mut ViewCtx) {
        match event {
            AppEvent::EditSchemeChanged { scheme_id } => {
                self.edit_scheme = scheme_id.clone();
                if let Some(ref mut p) = self.search_prompt {
                    p.switch_scheme_by_id(scheme_id);
                }
            }
            AppEvent::BufferSaved { uri } if *uri == self.uri => {
                ctx.read_file("load", self.uri.clone());
            }
            _ => {}
        }
    }

    fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
        self.search_prompt
            .as_mut()
            .map(|p| p as &mut dyn EditTarget)
    }

    fn on_editor_submitted(&mut self, text: String, ctx: &mut ViewCtx) {
        self.search_prompt = None;
        self.search_query = text;
        self.recompute_matches();
        if let Some(&first_line) = self.search_matches.first() {
            self.scroll_row = first_line;
            ctx.set_status(format!(
                "{} match(es) for '{}' (n/N to navigate)",
                self.search_matches.len(),
                self.search_query
            ));
        } else if !self.search_query.is_empty() {
            ctx.set_status(format!("Pattern not found: {}", self.search_query));
        }
    }

    fn on_editor_cancelled(&mut self, _ctx: &mut ViewCtx) {
        self.search_prompt = None;
    }
}
