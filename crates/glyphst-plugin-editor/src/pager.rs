use crate::highlight::TreeSitterHighlighter;
use crate::markdown::render_markdown_reader;
use crate::{compute_hunk_starts, jump_hunk_line, uri_matches_or_is_ancestor};
use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, ActionInvocation, ActionResult, AppEvent, ContextMenuItem, ContextMenuSpec, EditTarget,
    EditorRenderData, FocusId, GutterMarkKind, KeyContext, MenuContext, OpenTarget, PluginView,
    RenderCtx, StyledSpan, ThemeToken, UiNode, Uri, ViewCtx, ViewFactory, ViewMessage,
};
use serde_json::json;
use std::cell::Cell;
use std::collections::BTreeMap;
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
pub const ACTION_PAGER_HUNK_NEXT: &str = "pager.hunk_next";
pub const ACTION_PAGER_HUNK_PREV: &str = "pager.hunk_prev";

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
    gutter_marks: BTreeMap<usize, GutterMarkKind>,

    cursor_row: usize,
    scroll_row: usize,
    scroll_col: usize,
    pending_jump_line: Option<usize>,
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
            gutter_marks: BTreeMap::new(),
            cursor_row: 0,
            scroll_row: 0,
            scroll_col: 0,
            pending_jump_line: None,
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
        let max_row = self.lines.len().saturating_sub(1);
        if let Some(pending) = self.pending_jump_line.take() {
            self.cursor_row = pending.min(max_row);
            self.center_cursor();
        } else {
            if self.cursor_row > max_row {
                self.cursor_row = max_row;
            }
            if self.scroll_row > max_row {
                self.scroll_row = max_row;
            }
            self.ensure_cursor_visible();
        }
        self.recompute_matches();
    }

    fn ensure_cursor_visible(&mut self) {
        let vis = self.last_visible_rows.get().max(1);
        let max_row = self.max_scroll_row();
        self.cursor_row = self.cursor_row.min(max_row);
        let margin = 2usize.min(vis / 4);
        if self.cursor_row < self.scroll_row.saturating_add(margin) {
            self.scroll_row = self.cursor_row.saturating_sub(margin);
        } else if self.cursor_row + margin >= self.scroll_row + vis {
            self.scroll_row = (self.cursor_row + margin + 1).saturating_sub(vis);
        }
        let max_scroll = max_row.saturating_sub(vis.saturating_sub(1));
        self.scroll_row = self.scroll_row.min(max_scroll);
    }

    fn center_cursor(&mut self) {
        let vis = self.last_visible_rows.get().max(1);
        let max_row = self.max_scroll_row();
        self.cursor_row = self.cursor_row.min(max_row);
        let max_scroll = max_row.saturating_sub(vis.saturating_sub(1));
        self.scroll_row = self.cursor_row.saturating_sub(vis / 3).min(max_scroll);
    }

    fn is_markdown(&self) -> bool {
        self.language == Some("markdown")
    }

    fn is_unified_diff(&self) -> bool {
        (self.uri.scheme() == "git" && self.uri.authority == "diff")
            || self
                .uri
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("diff") || e.eq_ignore_ascii_case("patch"))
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
        self.cursor_row = self.search_matches[self.current_match_idx];
        self.center_cursor();
        ctx.set_status(format!(
            "Match {}/{} for '{}'",
            self.current_match_idx + 1,
            len,
            self.search_query
        ));
    }

    fn render_bat_lines(
        &self,
        visible_rows: usize,
        content_width: usize,
        focused: bool,
    ) -> Vec<Vec<StyledSpan>> {
        let digits = glyphst_sdk::line_number_digits(self.lines.len());
        let q_lower = self.search_query.to_lowercase();
        let max_w = content_width.max(1);
        let start_line = if self.cursor_row < self.scroll_row {
            self.cursor_row
        } else if self.cursor_row >= self.scroll_row + visible_rows {
            self.cursor_row.saturating_sub(visible_rows.saturating_sub(1))
        } else {
            self.scroll_row
        }
        .min(self.lines.len().saturating_sub(1));

        let mut all_rows: Vec<Vec<StyledSpan>> = Vec::with_capacity(visible_rows * 2);
        let mut cursor_last_vrow: Option<usize> = None;
        let max_line_scan = (start_line + visible_rows + 8)
            .max(self.cursor_row + 2)
            .min(self.lines.len());

        for (offset, line) in self
            .lines
            .iter()
            .take(max_line_scan)
            .skip(start_line)
            .enumerate()
        {
            let line_idx = start_line + offset;
            let is_cur_line = line_idx == self.cursor_row;
            let cur_bg = if is_cur_line {
                Some(if focused {
                    ThemeToken::BgElevated
                } else {
                    ThemeToken::BgSelectionInactive
                })
            } else {
                None
            };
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
                let mark = self.gutter_marks.get(&line_idx).copied();
                let mut spans = if seg_idx == 0 {
                    let mut num_span =
                        StyledSpan::plain(format!(" {:>digits$} ", line_idx + 1)).fg(
                            if is_cur_line {
                                ThemeToken::AccentPrimary
                            } else if is_match_line {
                                ThemeToken::ModeLeader
                            } else {
                                ThemeToken::FgMuted
                            },
                        );
                    if is_cur_line {
                        num_span = num_span.bold();
                    }
                    if let Some(bg) = cur_bg {
                        num_span = num_span.bg(bg);
                    }
                    vec![num_span, pager_gutter_sep(mark, false, cur_bg)]
                } else {
                    let mut blank_num =
                        StyledSpan::plain(format!(" {:>digits$} ", "")).fg(ThemeToken::FgMuted);
                    if let Some(bg) = cur_bg {
                        blank_num = blank_num.bg(bg);
                    }
                    vec![blank_num, pager_gutter_sep(mark, true, cur_bg)]
                };

                let mut seg_w = 0usize;
                if seg_start < seg_end {
                    seg_w = chars[seg_start..seg_end]
                        .iter()
                        .map(|c| {
                            UnicodeWidthChar::width(*c)
                                .unwrap_or(0)
                                .max(usize::from(*c == '\t'))
                        })
                        .sum();
                    if self.is_unified_diff() && q_lower.is_empty() {
                        let seg_text: String = chars[seg_start..seg_end].iter().collect();
                        let mut diff_span = style_unified_diff_line(line, seg_text);
                        if diff_span.bg.is_none()
                            && let Some(bg) = cur_bg
                        {
                            diff_span = diff_span.bg(bg);
                        }
                        spans.push(diff_span);
                    } else {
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
                            let in_match =
                                match_ranges.iter().any(|&(ms, me)| col >= ms && col < me);

                            if !run.is_empty() && (fg_tok != run_fg || in_match != run_match) {
                                spans.push(build_pager_span(
                                    std::mem::take(&mut run),
                                    run_fg,
                                    run_match,
                                    cur_bg,
                                ));
                            }
                            run.push(ch);
                            run_fg = fg_tok;
                            run_match = in_match;
                        }
                        if !run.is_empty() {
                            spans.push(build_pager_span(run, run_fg, run_match, cur_bg));
                        }
                    }
                }

                if let Some(bg) = cur_bg {
                    let pad = max_w.saturating_sub(seg_w);
                    if pad > 0 {
                        spans.push(StyledSpan::plain(" ".repeat(pad)).bg(bg));
                    }
                }

                if is_cur_line {
                    cursor_last_vrow = Some(all_rows.len());
                }
                all_rows.push(spans);
            }

            if all_rows.len() >= visible_rows && line_idx >= self.cursor_row {
                break;
            }
        }

        let vis_skip = match cursor_last_vrow {
            Some(cv) if cv >= visible_rows => cv + 1 - visible_rows,
            _ => 0,
        };
        all_rows.into_iter().skip(vis_skip).take(visible_rows).collect()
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

fn build_pager_span(
    text: String,
    fg: Option<ThemeToken>,
    is_match: bool,
    row_bg: Option<ThemeToken>,
) -> StyledSpan {
    let mut s = StyledSpan::plain(text);
    if is_match {
        s = s.fg(ThemeToken::FgOnAccent).bg(ThemeToken::ModeLeader).bold();
    } else {
        if let Some(tok) = fg {
            s = s.fg(tok);
        }
        if let Some(bg) = row_bg {
            s = s.bg(bg);
        }
    }
    s
}

fn pager_gutter_sep(
    mark: Option<GutterMarkKind>,
    is_continuation: bool,
    row_bg: Option<ThemeToken>,
) -> StyledSpan {
    let mut span = match mark {
        Some(GutterMarkKind::Added) => StyledSpan::plain("▎ ").fg(ThemeToken::DiffAddedFg),
        Some(GutterMarkKind::Modified) => StyledSpan::plain("▎ ").fg(ThemeToken::DiffModifiedFg),
        Some(GutterMarkKind::DeletedAbove) if !is_continuation => {
            StyledSpan::plain("▔ ").fg(ThemeToken::DiffDeletedFg)
        }
        Some(GutterMarkKind::DeletedBelow) if !is_continuation => {
            StyledSpan::plain("▁ ").fg(ThemeToken::DiffDeletedFg)
        }
        _ => StyledSpan::plain(if is_continuation { "┆ " } else { "│ " })
            .fg(ThemeToken::BorderSubtle),
    };
    if let Some(bg) = row_bg {
        span = span.bg(bg);
    }
    span
}

fn style_unified_diff_line(full_line: &str, seg_text: String) -> StyledSpan {
    if full_line.starts_with("diff ")
        || full_line.starts_with("+++")
        || full_line.starts_with("---")
    {
        StyledSpan::plain(seg_text)
            .fg(ThemeToken::AccentPrimary)
            .bold()
    } else if full_line.starts_with("@@") {
        StyledSpan::plain(seg_text)
            .fg(ThemeToken::StatusInfo)
            .bold()
    } else if full_line.starts_with('+') {
        StyledSpan::plain(seg_text)
            .fg(ThemeToken::DiffAddedFg)
            .bg(ThemeToken::DiffAddedBg)
    } else if full_line.starts_with('-') {
        StyledSpan::plain(seg_text)
            .fg(ThemeToken::DiffDeletedFg)
            .bg(ThemeToken::DiffDeletedBg)
    } else {
        StyledSpan::plain(seg_text).fg(ThemeToken::FgSecondary)
    }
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
        let mut ctx = KeyContext::new()
            .with("view", "pager")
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
            ("PAGER".into(), ThemeToken::StatusInfo)
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let total = self.lines.len().max(1);
        let pct = ((self.cursor_row + 1) * 100 / total).min(100);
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
                self.cursor_row + 1,
                total
            ))
        } else {
            Some(format!(
                "/{} ({} hits)  Ln {}/{}  {suffix}",
                self.search_query,
                self.search_matches.len(),
                self.cursor_row + 1,
                total
            ))
        }
    }

    fn cursor_line(&self) -> Option<usize> {
        Some(self.pending_jump_line.unwrap_or(self.cursor_row))
    }

    fn jump_to_line(&mut self, line: usize) {
        if self.loading {
            self.pending_jump_line = Some(line);
        } else {
            self.cursor_row = line.min(self.max_scroll_row());
            self.center_cursor();
        }
    }

    fn export_buffer_text(&self) -> Option<String> {
        if self.loading || self.binary_size.is_some() {
            None
        } else {
            Some(self.raw_text.clone())
        }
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
        let gutter_width = glyphst_sdk::line_gutter_width(self.lines.len());
        let content_width = (ctx.viewport_width as usize)
            .saturating_sub(gutter_width)
            .max(1);
        self.last_content_width.set(content_width);
        self.last_visible_rows.set(vis_rows);

        let lines = self.render_bat_lines(vis_rows, content_width, ctx.focused);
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
                if self.markdown_reader_mode {
                    self.scroll_row = self.scroll_row.saturating_add(1);
                } else {
                    self.cursor_row = (self.cursor_row + 1).min(self.max_scroll_row());
                    self.ensure_cursor_visible();
                }
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            universal::NAV_UP => {
                if self.markdown_reader_mode {
                    self.scroll_row = self.scroll_row.saturating_sub(1);
                } else {
                    self.cursor_row = self.cursor_row.saturating_sub(1);
                    self.ensure_cursor_visible();
                }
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
                let step = (self.last_visible_rows.get() / 2).max(10);
                if self.markdown_reader_mode {
                    self.scroll_row = self.scroll_row.saturating_add(step);
                } else {
                    self.cursor_row = (self.cursor_row + step).min(self.max_scroll_row());
                    self.scroll_row = (self.scroll_row + step).min(self.max_scroll_row());
                    self.ensure_cursor_visible();
                }
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            ACTION_PAGER_HALF_UP | universal::NAV_PAGE_UP => {
                let step = (self.last_visible_rows.get() / 2).max(10);
                if self.markdown_reader_mode {
                    self.scroll_row = self.scroll_row.saturating_sub(step);
                } else {
                    self.cursor_row = self.cursor_row.saturating_sub(step);
                    self.scroll_row = self.scroll_row.saturating_sub(step);
                    self.ensure_cursor_visible();
                }
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            ACTION_PAGER_PAGE_DOWN => {
                let step = self.last_visible_rows.get().max(20);
                if self.markdown_reader_mode {
                    self.scroll_row = self.scroll_row.saturating_add(step);
                } else {
                    self.cursor_row = (self.cursor_row + step).min(self.max_scroll_row());
                    self.scroll_row = (self.scroll_row + step).min(self.max_scroll_row());
                    self.ensure_cursor_visible();
                }
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            ACTION_PAGER_PAGE_UP => {
                let step = self.last_visible_rows.get().max(20);
                if self.markdown_reader_mode {
                    self.scroll_row = self.scroll_row.saturating_sub(step);
                } else {
                    self.cursor_row = self.cursor_row.saturating_sub(step);
                    self.scroll_row = self.scroll_row.saturating_sub(step);
                    self.ensure_cursor_visible();
                }
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            universal::NAV_TOP => {
                self.cursor_row = 0;
                self.scroll_row = 0;
                self.clamp_horizontal_scroll();
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                self.cursor_row = self.max_scroll_row();
                self.ensure_cursor_visible();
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
                        self.cursor_row,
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
            ACTION_PAGER_HUNK_NEXT | ACTION_PAGER_HUNK_PREV => {
                let hunks = compute_hunk_starts(&self.gutter_marks);
                let forward = action.id.as_str() == ACTION_PAGER_HUNK_NEXT;
                if let Some((target, idx, total)) = jump_hunk_line(&hunks, self.cursor_row, forward) {
                    self.cursor_row = target.min(self.max_scroll_row());
                    self.center_cursor();
                    self.clamp_horizontal_scroll();
                    ctx.set_status(format!("Hunk {idx}/{total} (Ln {})", self.cursor_row + 1));
                } else {
                    ctx.set_status("No changed hunks in file");
                }
                ActionResult::Handled
            }
            universal::CONTEXT_MENU_OPEN => {
                let mut items = Vec::new();
                if self.uri.scheme() == "file" {
                    items.push(
                        ContextMenuItem::new("edit", "Edit File at Line", ACTION_PAGER_EDIT)
                            .key('e')
                            .icon(glyphs::EDIT),
                    );
                }
                items.push(
                    ContextMenuItem::new("wrap", "Toggle Soft Wrap", ACTION_PAGER_TOGGLE_WRAP)
                        .key('w')
                        .icon(glyphs::INFO),
                );
                if self.is_markdown() {
                    items.push(
                        ContextMenuItem::new(
                            "md_reader",
                            "Toggle Markdown Reader",
                            ACTION_PAGER_TOGGLE_MD,
                        )
                        .key('m')
                        .icon(glyphs::MARKDOWN),
                    );
                }
                if !self.gutter_marks.is_empty() {
                    items.push(
                        ContextMenuItem::new(
                            "hunk_next",
                            "Next Changed Hunk",
                            ACTION_PAGER_HUNK_NEXT,
                        )
                        .key(']')
                        .icon(glyphs::GIT_DIFF),
                    );
                    items.push(
                        ContextMenuItem::new(
                            "hunk_prev",
                            "Previous Changed Hunk",
                            ACTION_PAGER_HUNK_PREV,
                        )
                        .key('[')
                        .icon(glyphs::GIT_DIFF),
                    );
                }
                let title = format!(
                    "Pager: {} (Ln {})",
                    self.uri.file_name().unwrap_or(self.uri.path()),
                    self.cursor_row + 1
                );
                let mctx = MenuContext {
                    view_type: "pager".into(),
                    current_uri: self.uri.clone(),
                    entry: None,
                    marked_count: 0,
                    extra: json!({
                        "cursor_line": self.cursor_row,
                    }),
                };
                ctx.open_context_menu(ContextMenuSpec { title, items }, mctx);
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
        let horiz_left = matches!(event.direction, ScrollDirection::Left)
            || (event.mods.shift
                && !self.soft_wrap
                && matches!(event.direction, ScrollDirection::Up));
        let horiz_right = matches!(event.direction, ScrollDirection::Right)
            || (event.mods.shift
                && !self.soft_wrap
                && matches!(event.direction, ScrollDirection::Down));

        if horiz_left || horiz_right {
            let hstep = ticks.saturating_mul(4);
            let max_col = self.max_horizontal_scroll();
            if horiz_left {
                self.scroll_col = self.scroll_col.saturating_sub(hstep);
            } else if max_col > 0 {
                self.scroll_col = self.scroll_col.saturating_add(hstep).min(max_col);
            }
            return ActionResult::Handled;
        }

        let step = ticks.saturating_mul(3);
        let vis_rows = self.last_visible_rows.get().max(1);

        if self.markdown_reader_mode {
            let total = render_markdown_reader(&self.raw_text, &self.highlighter).len();
            let max_scroll = total.saturating_sub(vis_rows);
            match event.direction {
                ScrollDirection::Up => {
                    self.scroll_row = self.scroll_row.saturating_sub(step);
                }
                ScrollDirection::Down => {
                    self.scroll_row = self.scroll_row.saturating_add(step).min(max_scroll);
                }
                _ => return ActionResult::Ignored,
            }
            return ActionResult::Handled;
        }

        // Sync `scroll_row` with current `cursor_row` viewport before applying wheel delta
        if self.cursor_row < self.scroll_row {
            self.scroll_row = self.cursor_row;
        } else if self.cursor_row >= self.scroll_row + vis_rows {
            self.scroll_row = self.cursor_row.saturating_sub(vis_rows.saturating_sub(1));
        }

        let max_scroll = self.lines.len().saturating_sub(vis_rows);
        match event.direction {
            ScrollDirection::Up => {
                self.scroll_row = self.scroll_row.saturating_sub(step);
            }
            ScrollDirection::Down => {
                self.scroll_row = self.scroll_row.saturating_add(step).min(max_scroll);
            }
            _ => return ActionResult::Ignored,
        }
        let win_top = self.scroll_row;
        let win_bot = (win_top + vis_rows.saturating_sub(1)).min(self.max_scroll_row());
        self.cursor_row = self.cursor_row.clamp(win_top, win_bot);
        self.clamp_horizontal_scroll();
        ActionResult::Handled
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        match msg {
            ViewMessage::VfsReadResult { tag, result, .. } if tag == "load" => match result {
                Ok(bytes) => self.load_bytes(&bytes),
                Err(e) => {
                    self.loading = false;
                    ctx.set_error(format!("Failed to read {}: {e}", self.uri));
                }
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
                self.edit_scheme = scheme_id.clone();
                if let Some(ref mut p) = self.search_prompt {
                    p.switch_scheme_by_id(scheme_id);
                }
            }
            AppEvent::BufferSaved { uri } if *uri == self.uri => {
                ctx.read_file("load", self.uri.clone());
            }
            AppEvent::VfsInvalidated { uri } if uri_matches_or_is_ancestor(uri, &self.uri) => {
                if self.uri.scheme() == "file" {
                    ctx.read_file("load", self.uri.clone());
                } else {
                    ctx.fetch_line_decorations(self.uri.clone());
                }
            }
            AppEvent::Custom { kind, .. }
                if kind == "git.changed" && self.uri.scheme() == "file" =>
            {
                ctx.read_file("load", self.uri.clone());
            }
            _ => {}
        }
    }

    fn active_editor(&self) -> Option<&dyn EditTarget> {
        self.search_prompt
            .as_ref()
            .map(|p| p as &dyn EditTarget)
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
            self.cursor_row = first_line;
            self.center_cursor();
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
