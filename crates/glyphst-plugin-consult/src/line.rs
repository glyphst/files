use crate::async_query::find_detail_highlights;
use glyphst_sdk::{
    BufferId, BufferSummary, CompletionCandidate, CompletionMatcher, KeyCode, KeyStroke,
    LivePickerItem, LivePickerView, OpenTarget, PickerDecision, PickerKeyCtx, PickerSession,
    PreviewMode, PreviewTarget, TaskRequest, Uri, VfsEntry, ViewCommand, ViewMessage,
    PICKER_BUFFER_ID,
};
use std::time::Duration;

fn is_split_key(key: KeyStroke) -> bool {
    !key.mods.shift
        && key.code == KeyCode::Char('o')
        && ((key.mods.alt && !key.mods.ctrl) || (key.mods.ctrl && !key.mods.alt))
}

fn is_edit_key(key: KeyStroke) -> bool {
    key.mods.alt && !key.mods.ctrl && !key.mods.shift && key.code == KeyCode::Char('e')
}

fn is_export_key(key: KeyStroke) -> bool {
    key.mods.alt && !key.mods.ctrl && key.mods.shift && key.code == KeyCode::Char('e')
}

fn format_line_display(raw: &str) -> String {
    raw.replace('\t', "  ")
}

/// Emacs `consult-line`: live Orderless line search inside the active buffer with 0ms live jump preview.
pub struct ConsultLineSession {
    uri: Uri,
    title: String,
    lines: Vec<String>,
    orig_line: usize,
    preview_mode: PreviewMode,
}

impl ConsultLineSession {
    pub fn new(
        uri: Uri,
        text: &str,
        orig_line: usize,
        preview_mode: PreviewMode,
    ) -> Self {
        let title = uri
            .file_name()
            .unwrap_or_else(|| uri.path())
            .to_string();
        let lines: Vec<String> = text.lines().map(format_line_display).collect();
        Self {
            uri,
            title,
            lines,
            orig_line,
            preview_mode,
        }
    }

    fn export_matches(&self, query: &str, items: &[LivePickerItem]) -> PickerDecision {
        let mut out = format!(
            "# Consult Line Export: {} ({} matches for {:?})\n\n",
            self.uri,
            items.len(),
            query.trim()
        );
        for item in items {
            out.push_str(&format!("{}:{}: {}\n", self.title, item.id + 1, item.primary));
        }
        PickerDecision::CommitCommands(vec![ViewCommand::OpenScratchBuffer {
            title: format!("consult-line-{}.txt", self.title),
            content: out,
            language: None,
            target: OpenTarget::SplitHorizontal,
        }])
    }
}

impl PickerSession for ConsultLineSession {
    fn id(&self) -> &'static str {
        "consult.line"
    }

    fn prompt(&self) -> String {
        "Go to line: ".into()
    }

    fn placeholder(&self) -> String {
        "Orderless line search (e.g. `fn parse !test`, M-o split, M-e edit, M-E export)".into()
    }

    fn preview_mode(&self) -> PreviewMode {
        self.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        Duration::ZERO
    }

    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView {
        let mut items = Vec::new();
        let mut first_at_or_after: Option<usize> = None;

        for (line_idx, line_text) in self.lines.iter().enumerate() {
            let tag = format!("L{}", line_idx + 1);
            let cand = CompletionCandidate {
                primary: line_text,
                tag: &tag,
                detail: "",
            };
            if let Some(m) = matcher.score(query, &cand) {
                if first_at_or_after.is_none() && line_idx >= self.orig_line {
                    first_at_or_after = Some(items.len());
                }
                items.push(
                    LivePickerItem::new(line_idx, line_text.clone(), tag, "")
                        .with_primary_highlights(m.primary_spans)
                        .active(line_idx == self.orig_line)
                        .with_preview(PreviewTarget::SameBufferLine(line_idx)),
                );
            }
        }

        LivePickerView {
            title: format!("Consult Line · {}", self.title),
            status_badge: None,
            hint: Some("C-n/C-p · Ret jump · M-o split · M-e edit · M-E export · C-g cancel".into()),
            initial_selected: first_at_or_after,
            total_unfiltered: Some(self.lines.len()),
            items,
        }
    }

    fn on_submit(
        &mut self,
        _query: &str,
        selected: Option<&LivePickerItem>,
        _items: &[LivePickerItem],
    ) -> PickerDecision {
        if let Some(item) = selected {
            PickerDecision::CommitSameBufferLine(item.id)
        } else {
            PickerDecision::Cancel
        }
    }

    fn on_key(&mut self, key: KeyStroke, ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        if is_export_key(key) {
            return Some(self.export_matches(ctx.query, ctx.items));
        }
        let item = ctx.selected?;
        if is_split_key(key) {
            return Some(PickerDecision::CommitUri {
                uri: self.uri.clone(),
                preferred_view: None,
                target: OpenTarget::SplitHorizontal,
                line: Some(item.id),
            });
        }
        if is_edit_key(key) {
            return Some(PickerDecision::CommitUri {
                uri: self.uri.clone(),
                preferred_view: Some("editor".into()),
                target: OpenTarget::SameWindow,
                line: Some(item.id),
            });
        }
        None
    }
}

/// Fallback when `consult-line` is invoked inside a directory view (`FilesView`):
/// asynchronously lists entries in the current directory with live preview & Orderless filtering.
pub struct ConsultDirLineSession {
    dir_uri: Uri,
    entries: Vec<VfsEntry>,
    loading: bool,
    preview_mode: PreviewMode,
    preview_debounce: Duration,
}

struct DirEntriesMsg(Result<Vec<VfsEntry>, String>);

impl ConsultDirLineSession {
    pub fn new(dir_uri: Uri, preview_mode: PreviewMode, preview_debounce: Duration) -> Self {
        Self {
            dir_uri,
            entries: Vec::new(),
            loading: true,
            preview_mode,
            preview_debounce,
        }
    }
}

impl PickerSession for ConsultDirLineSession {
    fn id(&self) -> &'static str {
        "consult.line"
    }

    fn prompt(&self) -> String {
        "Directory entry: ".into()
    }

    fn placeholder(&self) -> String {
        "Orderless jump in current directory (Ret open, M-o split, M-e edit)".into()
    }

    fn preview_mode(&self) -> PreviewMode {
        self.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        self.preview_debounce
    }

    fn on_open(&mut self, _matcher: &dyn CompletionMatcher) -> Vec<TaskRequest> {
        let uri = self.dir_uri.clone();
        vec![TaskRequest::RunVfsTask {
            buffer_id: PICKER_BUFFER_ID,
            task: Box::new(move |vfs| {
                Box::pin(async move {
                    let res = vfs.list(&uri).await.map_err(|e| e.to_string());
                    ViewMessage::Custom(Box::new(DirEntriesMsg(res)))
                })
            }),
        }]
    }

    fn on_message(&mut self, msg: ViewMessage, _matcher: &dyn CompletionMatcher) -> bool {
        if let ViewMessage::Custom(payload) = msg
            && let Some(DirEntriesMsg(res)) = payload.downcast_ref::<DirEntriesMsg>()
        {
            self.loading = false;
            if let Ok(mut list) = res.clone() {
                list.sort_by(|a, b| {
                    b.is_dir()
                        .cmp(&a.is_dir())
                        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                });
                self.entries = list;
            }
            return true;
        }
        false
    }

    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView {
        let query_empty = query.trim().is_empty();
        let mut scored: Vec<(usize, i64, LivePickerItem)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, e)| {
                let tag = if e.is_dir() {
                    "dir".to_string()
                } else {
                    e.uri
                        .extension()
                        .map(|x| x.to_lowercase())
                        .unwrap_or_else(|| "file".into())
                };
                let display = if e.is_dir() {
                    format!("{}/", e.name)
                } else {
                    e.name.clone()
                };
                let cand = CompletionCandidate {
                    primary: &display,
                    tag: &tag,
                    detail: "",
                };
                let m = matcher.score(query, &cand)?;
                let item = LivePickerItem::new(idx, display, tag, "")
                    .with_primary_highlights(m.primary_spans)
                    .with_preview(PreviewTarget::Uri {
                        uri: e.uri.clone(),
                        preferred_view: None,
                        line: None,
                    });
                Some((idx, m.score, item))
            })
            .collect();

        if !query_empty {
            scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }

        let dir_label = self.dir_uri.file_name().unwrap_or_else(|| self.dir_uri.path());
        LivePickerView {
            title: format!("Consult Dir · {dir_label}"),
            status_badge: self.loading.then(|| "loading...".into()),
            hint: Some("C-n/C-p · Ret open · M-o split · M-e edit · C-g cancel".into()),
            total_unfiltered: Some(self.entries.len()),
            initial_selected: None,
            items: scored.into_iter().map(|(_, _, item)| item).collect(),
        }
    }

    fn on_submit(
        &mut self,
        _query: &str,
        selected: Option<&LivePickerItem>,
        _items: &[LivePickerItem],
    ) -> PickerDecision {
        if let Some(item) = selected
            && let Some(entry) = self.entries.get(item.id)
        {
            return PickerDecision::CommitUri {
                uri: entry.uri.clone(),
                preferred_view: None,
                target: OpenTarget::SameWindow,
                line: None,
            };
        }
        PickerDecision::Cancel
    }

    fn on_key(&mut self, key: KeyStroke, ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        let item = ctx.selected?;
        let entry = self.entries.get(item.id)?;
        if is_split_key(key) {
            return Some(PickerDecision::CommitUri {
                uri: entry.uri.clone(),
                preferred_view: None,
                target: OpenTarget::SplitHorizontal,
                line: None,
            });
        }
        if is_edit_key(key) && !entry.is_dir() {
            return Some(PickerDecision::CommitUri {
                uri: entry.uri.clone(),
                preferred_view: Some("editor".into()),
                target: OpenTarget::SameWindow,
                line: None,
            });
        }
        None
    }
}

struct MultiLineRecord {
    buffer_id: BufferId,
    uri: Uri,
    buffer_title: String,
    line_idx: usize,
    text: String,
}

struct MultiLoadedMsg(Vec<(BufferId, Uri, String, String)>);

/// Emacs `consult-line-multi`: search lines across ALL open text buffers with cross-buffer live preview.
pub struct ConsultLineMultiSession {
    buffers: Vec<BufferSummary>,
    active_buffer_id: Option<BufferId>,
    records: Vec<MultiLineRecord>,
    loading: bool,
    preview_mode: PreviewMode,
}

impl ConsultLineMultiSession {
    pub fn new(
        open_buffers: Vec<BufferSummary>,
        active_buffer_id: Option<BufferId>,
        active_text: Option<&str>,
        preview_mode: PreviewMode,
    ) -> Self {
        let mut records = Vec::new();
        if let (Some(abid), Some(txt)) = (active_buffer_id, active_text)
            && let Some(buf) = open_buffers.iter().find(|b| b.id == abid)
        {
            for (idx, line) in txt.lines().enumerate() {
                records.push(MultiLineRecord {
                    buffer_id: abid,
                    uri: buf.uri.clone(),
                    buffer_title: buf.title.clone(),
                    line_idx: idx,
                    text: format_line_display(line),
                });
            }
        }
        let has_other_text = open_buffers.iter().any(|b| {
            Some(b.id) != active_buffer_id && matches!(b.view_type.as_str(), "editor" | "pager")
        });
        Self {
            buffers: open_buffers,
            active_buffer_id,
            records,
            loading: has_other_text,
            preview_mode,
        }
    }
}

impl PickerSession for ConsultLineMultiSession {
    fn id(&self) -> &'static str {
        "consult.line_multi"
    }

    fn prompt(&self) -> String {
        "Go to line (all buffers): ".into()
    }

    fn placeholder(&self) -> String {
        "Orderless search across open buffers (Ret jump, M-o split, M-E export)".into()
    }

    fn preview_mode(&self) -> PreviewMode {
        self.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        Duration::ZERO
    }

    fn on_open(&mut self, _matcher: &dyn CompletionMatcher) -> Vec<TaskRequest> {
        let to_load: Vec<(BufferId, Uri, String)> = self
            .buffers
            .iter()
            .filter(|b| {
                Some(b.id) != self.active_buffer_id
                    && matches!(b.view_type.as_str(), "editor" | "pager")
            })
            .map(|b| (b.id, b.uri.clone(), b.title.clone()))
            .collect();
        if to_load.is_empty() {
            self.loading = false;
            return Vec::new();
        }
        vec![TaskRequest::RunVfsTask {
            buffer_id: PICKER_BUFFER_ID,
            task: Box::new(move |vfs| {
                Box::pin(async move {
                    let mut loaded = Vec::new();
                    for (bid, uri, title) in to_load {
                        if let Ok(bytes) = vfs.read(&uri).await {
                            let sample = &bytes[..bytes.len().min(4096)];
                            if !sample.contains(&0) {
                                let txt = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
                                loaded.push((bid, uri, title, txt));
                            }
                        }
                    }
                    ViewMessage::Custom(Box::new(MultiLoadedMsg(loaded)))
                })
            }),
        }]
    }

    fn on_message(&mut self, msg: ViewMessage, _matcher: &dyn CompletionMatcher) -> bool {
        if let ViewMessage::Custom(payload) = msg
            && let Some(MultiLoadedMsg(loaded)) = payload.downcast_ref::<MultiLoadedMsg>()
        {
            self.loading = false;
            for (bid, uri, title, txt) in loaded {
                for (idx, line) in txt.lines().enumerate() {
                    self.records.push(MultiLineRecord {
                        buffer_id: *bid,
                        uri: uri.clone(),
                        buffer_title: title.clone(),
                        line_idx: idx,
                        text: format_line_display(line),
                    });
                }
            }
            return true;
        }
        false
    }

    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView {
        let query_empty = query.trim().is_empty();
        let mut items = Vec::new();
        for (idx, rec) in self.records.iter().enumerate() {
            let line_label = format!("{}:", rec.line_idx + 1);
            let cand = CompletionCandidate {
                primary: &rec.text,
                tag: &rec.buffer_title,
                detail: &line_label,
            };
            if let Some(m) = matcher.score(query, &cand) {
                let group_hl = if query_empty {
                    Vec::new()
                } else {
                    find_detail_highlights(&rec.buffer_title, "", query)
                };
                items.push(
                    LivePickerItem::new(idx, line_label, "", rec.text.clone())
                        .with_group(rec.buffer_title.clone())
                        .with_group_highlights(group_hl)
                        .with_detail_highlights(m.primary_spans)
                        .with_preview(PreviewTarget::Buffer {
                            buffer_id: rec.buffer_id,
                            line: Some(rec.line_idx),
                        }),
                );
                if items.len() >= 1500 {
                    break;
                }
            }
        }
        LivePickerView {
            title: "Consult Line Multi".into(),
            status_badge: self.loading.then(|| "loading buffers...".into()),
            hint: Some(
                "C-n/C-p · M-}/M-{ grp · Ret jump · M-o split · M-E export · C-g cancel".into(),
            ),
            total_unfiltered: Some(self.records.len()),
            initial_selected: None,
            items,
        }
    }

    fn on_submit(
        &mut self,
        _query: &str,
        selected: Option<&LivePickerItem>,
        _items: &[LivePickerItem],
    ) -> PickerDecision {
        if let Some(item) = selected
            && let Some(rec) = self.records.get(item.id)
        {
            return PickerDecision::CommitBuffer {
                buffer_id: rec.buffer_id,
                target: OpenTarget::SameWindow,
                line: Some(rec.line_idx),
            };
        }
        PickerDecision::Cancel
    }

    fn on_key(&mut self, key: KeyStroke, ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        if is_export_key(key) {
            let mut out = format!(
                "# Consult Line Multi Export ({} matches for {:?})\n\n",
                ctx.items.len(),
                ctx.query.trim()
            );
            for item in ctx.items {
                if let Some(rec) = self.records.get(item.id) {
                    out.push_str(&format!(
                        "{}:{}: {}\n",
                        rec.buffer_title,
                        rec.line_idx + 1,
                        rec.text
                    ));
                }
            }
            return Some(PickerDecision::CommitCommands(vec![
                ViewCommand::OpenScratchBuffer {
                    title: "consult-line-multi.txt".into(),
                    content: out,
                    language: None,
                    target: OpenTarget::SplitHorizontal,
                },
            ]));
        }
        let item = ctx.selected?;
        let rec = self.records.get(item.id)?;
        if is_split_key(key) {
            return Some(PickerDecision::CommitBuffer {
                buffer_id: rec.buffer_id,
                target: OpenTarget::SplitHorizontal,
                line: Some(rec.line_idx),
            });
        }
        if is_edit_key(key) {
            return Some(PickerDecision::CommitUri {
                uri: rec.uri.clone(),
                preferred_view: Some("editor".into()),
                target: OpenTarget::SameWindow,
                line: Some(rec.line_idx),
            });
        }
        None
    }
}

/// Emacs `consult-goto-line`: jump to `N`, `N:col`, `+N`, or `-N` with instant live preview & restore on `C-g`.
pub struct ConsultGotoLineSession {
    title: String,
    lines: Vec<String>,
    orig_line: usize,
    preview_mode: PreviewMode,
}

impl ConsultGotoLineSession {
    pub fn new(uri: &Uri, text: &str, orig_line: usize, preview_mode: PreviewMode) -> Self {
        let title = uri.file_name().unwrap_or_else(|| uri.path()).to_string();
        let lines: Vec<String> = text.lines().map(format_line_display).collect();
        Self {
            title,
            lines,
            orig_line,
            preview_mode,
        }
    }

    /// Parse `42`, `42:10`, `+5`, `-5` into a clamped 0-based line number.
    pub fn parse_target_line(&self, query: &str) -> Option<usize> {
        let total = self.lines.len();
        if total == 0 {
            return Some(0);
        }
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Some(self.orig_line.min(total - 1));
        }
        if let Some(rest) = trimmed.strip_prefix('+') {
            let delta = rest.trim().parse::<usize>().ok()?;
            return Some((self.orig_line + delta).min(total - 1));
        }
        if let Some(rest) = trimmed.strip_prefix('-') {
            let delta = rest.trim().parse::<usize>().ok()?;
            return Some(self.orig_line.saturating_sub(delta).min(total - 1));
        }
        let line_part = trimmed.split(':').next().unwrap_or(trimmed).trim();
        let line_1 = line_part.parse::<usize>().ok()?;
        Some(line_1.saturating_sub(1).min(total - 1))
    }
}

impl PickerSession for ConsultGotoLineSession {
    fn id(&self) -> &'static str {
        "consult.goto_line"
    }

    fn prompt(&self) -> String {
        format!("Go to line (1..{}): ", self.lines.len().max(1))
    }

    fn placeholder(&self) -> String {
        "Line number, +offset, or -offset (live preview, Ret jump, C-g restore)".into()
    }

    fn preview_mode(&self) -> PreviewMode {
        self.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        Duration::ZERO
    }

    fn view(&self, query: &str, _matcher: &dyn CompletionMatcher) -> LivePickerView {
        if self.lines.is_empty() {
            return LivePickerView {
                title: format!("Consult Goto Line · {}", self.title),
                status_badge: Some("empty buffer".into()),
                hint: Some("Ret close · C-g cancel".into()),
                items: Vec::new(),
                total_unfiltered: Some(0),
                initial_selected: None,
            };
        }

        let Some(target) = self.parse_target_line(query) else {
            return LivePickerView {
                title: format!("Consult Goto Line · {}", self.title),
                status_badge: Some("invalid line number".into()),
                hint: Some("Enter 1-based line, +N, or -N · C-g cancel".into()),
                items: Vec::new(),
                total_unfiltered: Some(self.lines.len()),
                initial_selected: None,
            };
        };

        let start = target.saturating_sub(3);
        let end = (target + 4).min(self.lines.len());
        let mut items = Vec::with_capacity(end - start);
        let mut target_pos = 0usize;
        for (i, line_idx) in (start..end).enumerate() {
            if line_idx == target {
                target_pos = i;
            }
            items.push(
                LivePickerItem::new(
                    line_idx,
                    self.lines[line_idx].clone(),
                    format!("L{}", line_idx + 1),
                    "",
                )
                .active(line_idx == self.orig_line)
                .with_preview(PreviewTarget::SameBufferLine(line_idx)),
            );
        }

        LivePickerView {
            title: format!("Consult Goto Line · {}", self.title),
            status_badge: Some(format!("Ln {}/{}", target + 1, self.lines.len())),
            hint: Some("Ret jump · C-n/C-p adjust · C-g restore".into()),
            items,
            total_unfiltered: Some(self.lines.len()),
            initial_selected: Some(target_pos),
        }
    }

    fn on_submit(
        &mut self,
        query: &str,
        selected: Option<&LivePickerItem>,
        _items: &[LivePickerItem],
    ) -> PickerDecision {
        if let Some(item) = selected {
            return PickerDecision::CommitSameBufferLine(item.id);
        }
        if let Some(target) = self.parse_target_line(query) {
            return PickerDecision::CommitSameBufferLine(target);
        }
        PickerDecision::Cancel
    }
}
