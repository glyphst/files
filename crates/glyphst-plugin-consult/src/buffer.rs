use crate::backend::{run_fd, FdEntry, FdRunOpts};
use crate::ConsultConfig;
use glyphst_sdk::{
    BufferId, BufferSummary, CancelFlag, CompletionCandidate, CompletionMatcher, KeyCode,
    KeyStroke, LivePickerItem, LivePickerView, OpenTarget, PickerDecision, PickerKeyCtx,
    PickerSession, PreviewMode, PreviewTarget, TaskRequest, Uri, ViewCommand, ViewMessage,
    PICKER_BUFFER_ID,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferSource {
    Buffers,
    Recent,
    Project,
    Virtual,
}

impl BufferSource {
    pub fn group_label(self) -> &'static str {
        match self {
            Self::Buffers => "Buffers",
            Self::Recent => "Recent",
            Self::Project => "Project",
            Self::Virtual => "Virtual",
        }
    }
}

/// Parse Consult narrow prefix (`"b "`, `"f "`, `"p "`, `"v "`) from the start of `query`.
pub fn parse_narrow_prefix(query: &str) -> (Option<BufferSource>, &str) {
    if let Some(rest) = query.strip_prefix("b ") {
        (Some(BufferSource::Buffers), rest)
    } else if let Some(rest) = query.strip_prefix("f ") {
        (Some(BufferSource::Recent), rest)
    } else if let Some(rest) = query.strip_prefix("p ") {
        (Some(BufferSource::Project), rest)
    } else if let Some(rest) = query.strip_prefix("v ") {
        (Some(BufferSource::Virtual), rest)
    } else {
        (None, query)
    }
}

#[derive(Debug, Clone)]
enum BufferCandidateKind {
    OpenBuffer {
        buffer_id: BufferId,
        uri: Uri,
        view_type: String,
    },
    UriEntry {
        uri: Uri,
        preferred_view: Option<String>,
        is_dir: bool,
    },
}

#[derive(Debug, Clone)]
struct BufferCandidate {
    source: BufferSource,
    primary: String,
    tag: String,
    detail: String,
    active_mark: bool,
    kind: BufferCandidateKind,
}

struct ProjectFilesMsg(Vec<FdEntry>);

/// Emacs `consult-buffer`: multi-source live-previewing switcher across
/// Open Buffers (`b `), Recent Files (`f `), Project Files (`p `), and Virtual views (`v `).
pub struct ConsultBufferSession {
    buffers: Vec<BufferSummary>,
    recent: Vec<Uri>,
    project_root: Option<PathBuf>,
    project_files: Vec<FdEntry>,
    virtual_items: Vec<(String, String, Uri, Option<String>)>,
    config: ConsultConfig,
    cancel: CancelFlag,
    scanning_project: bool,
}

impl ConsultBufferSession {
    pub fn new(
        buffers: Vec<BufferSummary>,
        recent: Vec<Uri>,
        project_root: Option<PathBuf>,
        config: ConsultConfig,
    ) -> Self {
        let mut virtual_items = vec![
            (
                "Home Hub".into(),
                "home".into(),
                Uri::new("home", "", "/"),
                Some("home".into()),
            ),
            (
                "State Root".into(),
                "state".into(),
                Uri::state("/"),
                Some("files".into()),
            ),
            (
                "State: Buffers".into(),
                "state".into(),
                Uri::state("/buffers"),
                Some("pager".into()),
            ),
            (
                "State: Keybindings".into(),
                "state".into(),
                Uri::state("/keybindings"),
                Some("pager".into()),
            ),
            (
                "State: Commands".into(),
                "state".into(),
                Uri::state("/commands"),
                Some("pager".into()),
            ),
            (
                "State: Jobs".into(),
                "state".into(),
                Uri::state("/jobs"),
                Some("pager".into()),
            ),
            (
                "State: Conflicts".into(),
                "state".into(),
                Uri::state("/conflicts"),
                Some("pager".into()),
            ),
        ];

        if let Some(ref root) = project_root
            && root.join(".git").exists()
        {
            virtual_items.push((
                "Git Status".into(),
                "git".into(),
                Uri::new("git", "status", root.to_string_lossy().to_string()),
                Some("git".into()),
            ));
        }

        let scanning_project = project_root.is_some();
        Self {
            buffers,
            recent,
            project_root,
            project_files: Vec::new(),
            virtual_items,
            config,
            cancel: CancelFlag::new(),
            scanning_project,
        }
    }

    fn build_candidates(&self, narrow: Option<BufferSource>) -> Vec<BufferCandidate> {
        let mut out = Vec::new();
        let open_uris: HashSet<Uri> = self.buffers.iter().map(|b| b.uri.clone()).collect();
        let mut seen_recent: HashSet<Uri> = HashSet::new();

        // 1. Open Buffers (`b `)
        if narrow.is_none() || narrow == Some(BufferSource::Buffers) {
            for b in &self.buffers {
                let dirty = if b.dirty { " ●" } else { "" };
                out.push(BufferCandidate {
                    source: BufferSource::Buffers,
                    primary: format!("{}{dirty}", b.title),
                    tag: b.view_type.clone(),
                    detail: b.uri.to_string(),
                    active_mark: b.active_in_focused_window,
                    kind: BufferCandidateKind::OpenBuffer {
                        buffer_id: b.id,
                        uri: b.uri.clone(),
                        view_type: b.view_type.clone(),
                    },
                });
            }
        }

        // 2. Recent Files & Dirs (`f `)
        if narrow.is_none() || narrow == Some(BufferSource::Recent) {
            for uri in &self.recent {
                if narrow.is_none() && open_uris.contains(uri) {
                    continue;
                }
                if !seen_recent.insert(uri.clone()) {
                    continue;
                }
                let is_dir = uri.as_file_path().is_some_and(|p| p.is_dir());
                let name = uri
                    .file_name()
                    .map(|n| if is_dir { format!("{n}/") } else { n.to_string() })
                    .unwrap_or_else(|| uri.to_string());
                let tag = if is_dir {
                    "dir".into()
                } else {
                    uri.extension()
                        .map(|e| e.to_lowercase())
                        .unwrap_or_else(|| uri.scheme().to_string())
                };
                out.push(BufferCandidate {
                    source: BufferSource::Recent,
                    primary: name,
                    tag,
                    detail: uri.to_string(),
                    active_mark: false,
                    kind: BufferCandidateKind::UriEntry {
                        uri: uri.clone(),
                        preferred_view: None,
                        is_dir,
                    },
                });
            }
        }

        // 3. Project / Directory Files (`p `)
        if narrow.is_none() || narrow == Some(BufferSource::Project) {
            for entry in &self.project_files {
                let uri = Uri::file(&entry.path);
                if narrow.is_none() && (open_uris.contains(&uri) || seen_recent.contains(&uri)) {
                    continue;
                }
                let primary = if entry.is_dir {
                    format!("{}/", entry.rel_path)
                } else {
                    entry.rel_path.clone()
                };
                let tag = if entry.is_dir {
                    "dir".into()
                } else {
                    entry
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(str::to_lowercase)
                        .unwrap_or_else(|| "file".into())
                };
                out.push(BufferCandidate {
                    source: BufferSource::Project,
                    primary,
                    tag,
                    detail: entry.path.to_string_lossy().to_string(),
                    active_mark: false,
                    kind: BufferCandidateKind::UriEntry {
                        uri,
                        preferred_view: None,
                        is_dir: entry.is_dir,
                    },
                });
            }
        }

        // 4. Virtual / Special (`v `)
        if narrow.is_none() || narrow == Some(BufferSource::Virtual) {
            for (title, tag, uri, pref) in &self.virtual_items {
                out.push(BufferCandidate {
                    source: BufferSource::Virtual,
                    primary: title.clone(),
                    tag: tag.clone(),
                    detail: uri.to_string(),
                    active_mark: false,
                    kind: BufferCandidateKind::UriEntry {
                        uri: uri.clone(),
                        preferred_view: pref.clone(),
                        is_dir: false,
                    },
                });
            }
        }

        out
    }

    fn commit_candidate(
        &self,
        cand: &BufferCandidate,
        target: OpenTarget,
        force_editor: bool,
    ) -> PickerDecision {
        match &cand.kind {
            BufferCandidateKind::OpenBuffer {
                buffer_id,
                uri,
                view_type,
            } => {
                if force_editor && view_type != "files" {
                    PickerDecision::CommitUri {
                        uri: uri.clone(),
                        preferred_view: Some("editor".into()),
                        target,
                        line: None,
                    }
                } else {
                    PickerDecision::CommitBuffer {
                        buffer_id: *buffer_id,
                        target,
                        line: None,
                    }
                }
            }
            BufferCandidateKind::UriEntry {
                uri,
                preferred_view,
                is_dir,
            } => PickerDecision::CommitUri {
                uri: uri.clone(),
                preferred_view: if force_editor && !*is_dir {
                    Some("editor".into())
                } else {
                    preferred_view.clone()
                },
                target,
                line: None,
            },
        }
    }
}

impl PickerSession for ConsultBufferSession {
    fn id(&self) -> &'static str {
        "consult.buffer"
    }

    fn prompt(&self) -> String {
        "Switch to: ".into()
    }

    fn placeholder(&self) -> String {
        "Orderless or narrow: `b ` Buffers · `f ` Recent · `p ` Project · `v ` Virtual".into()
    }

    fn preview_mode(&self) -> PreviewMode {
        self.config.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        self.config.preview_debounce
    }

    fn on_open(&mut self, _matcher: &dyn CompletionMatcher) -> Vec<TaskRequest> {
        let Some(root) = self.project_root.clone() else {
            self.scanning_project = false;
            return Vec::new();
        };
        let flag = self.cancel.clone();
        let opts = FdRunOpts {
            bin: self.config.fd_bin.clone(),
            max_results: self.config.max_results.min(400),
            include_hidden: self.config.include_hidden,
        };
        vec![TaskRequest::RunVfsTask {
            buffer_id: PICKER_BUFFER_ID,
            task: Box::new(move |_vfs| {
                Box::pin(async move {
                    let res = run_fd(root, String::new(), Vec::new(), opts, flag).await;
                    ViewMessage::Custom(Box::new(ProjectFilesMsg(res.entries)))
                })
            }),
        }]
    }

    fn on_message(&mut self, msg: ViewMessage, _matcher: &dyn CompletionMatcher) -> bool {
        if let ViewMessage::Custom(payload) = msg
            && let Some(ProjectFilesMsg(entries)) = payload.downcast_ref::<ProjectFilesMsg>()
        {
            self.scanning_project = false;
            self.project_files = entries.clone();
            return true;
        }
        false
    }

    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView {
        let (narrow, filter_q) = parse_narrow_prefix(query);
        let cands = self.build_candidates(narrow);
        let filter_empty = filter_q.trim().is_empty();

        // Keep source group ordering (Buffers -> Recent -> Project -> Virtual), sorting by score inside each group!
        let mut items = Vec::new();
        let sources = [
            BufferSource::Buffers,
            BufferSource::Recent,
            BufferSource::Project,
            BufferSource::Virtual,
        ];

        for src in sources {
            let mut group_scored: Vec<(usize, i64, LivePickerItem)> = cands
                .iter()
                .enumerate()
                .filter(|(_, c)| c.source == src)
                .filter_map(|(idx, c)| {
                    let (score, spans) = if filter_empty {
                        (0i64, Vec::new())
                    } else {
                        let cc = CompletionCandidate {
                            primary: &c.primary,
                            tag: &c.tag,
                            detail: &c.detail,
                        };
                        let m = matcher.score(filter_q, &cc)?;
                        (m.score, m.primary_spans)
                    };
                    let preview = match &c.kind {
                        BufferCandidateKind::OpenBuffer { buffer_id, .. } => {
                            PreviewTarget::Buffer {
                                buffer_id: *buffer_id,
                                line: None,
                            }
                        }
                        BufferCandidateKind::UriEntry {
                            uri,
                            preferred_view,
                            ..
                        } => PreviewTarget::Uri {
                            uri: uri.clone(),
                            preferred_view: preferred_view.clone(),
                            line: None,
                        },
                    };
                    let item = LivePickerItem::new(idx, c.primary.clone(), c.tag.clone(), c.detail.clone())
                        .with_group(src.group_label())
                        .with_primary_highlights(spans)
                        .active(c.active_mark)
                        .with_preview(preview);
                    Some((idx, score, item))
                })
                .collect();

            if !filter_empty {
                group_scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            }
            items.extend(group_scored.into_iter().map(|(_, _, i)| i));
        }

        let status_badge = match (narrow, self.scanning_project) {
            (Some(src), _) => Some(format!("narrow: {}", src.group_label())),
            (None, true) => Some("b:Buf f:Recent p:Files... v:Virt".into()),
            (None, false) => Some("b:Buf f:Recent p:Files v:Virt".into()),
        };

        LivePickerView {
            title: "Consult Buffer".into(),
            status_badge,
            hint: Some("Ret open · M-o split · M-k/C-k kill · M-. prev · M-E export · C-g cancel".into()),
            total_unfiltered: Some(cands.len()),
            initial_selected: None,
            items,
        }
    }

    fn on_submit(
        &mut self,
        query: &str,
        selected: Option<&LivePickerItem>,
        _items: &[LivePickerItem],
    ) -> PickerDecision {
        let (narrow, _) = parse_narrow_prefix(query);
        let cands = self.build_candidates(narrow);
        if let Some(item) = selected
            && let Some(cand) = cands.get(item.id)
        {
            return self.commit_candidate(cand, OpenTarget::SameWindow, false);
        }
        PickerDecision::Cancel
    }

    fn on_key(&mut self, key: KeyStroke, ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        let (narrow, _) = parse_narrow_prefix(ctx.query);
        let cands = self.build_candidates(narrow);

        if key.mods.alt && !key.mods.ctrl && key.mods.shift && key.code == KeyCode::Char('e') {
            let mut out = format!("# Consult Buffer Export ({} items)\n\n", ctx.items.len());
            for item in ctx.items {
                let grp = item.group.as_deref().unwrap_or("-");
                out.push_str(&format!("[{grp:<7}] {:<30}  {}\n", item.primary, item.detail));
            }
            return Some(PickerDecision::CommitCommands(vec![
                ViewCommand::OpenScratchBuffer {
                    title: "consult-buffer.txt".into(),
                    content: out,
                    language: None,
                    target: OpenTarget::SplitHorizontal,
                },
            ]));
        }

        let item = ctx.selected?;
        let cand = cands.get(item.id)?;

        // `M-k` always kills selected open buffer; `C-k` kills selected open buffer when cursor is at EOL.
        let is_kill = (key.mods.alt
            && !key.mods.ctrl
            && !key.mods.shift
            && key.code == KeyCode::Char('k'))
            || (key.mods.ctrl
                && !key.mods.alt
                && !key.mods.shift
                && key.code == KeyCode::Char('k')
                && ctx.cursor_at_end);
        if is_kill
            && let BufferCandidateKind::OpenBuffer { buffer_id, .. } = cand.kind
        {
            return Some(PickerDecision::KillBuffer(buffer_id));
        }

        if !key.mods.shift
            && key.code == KeyCode::Char('o')
            && ((key.mods.alt && !key.mods.ctrl) || (key.mods.ctrl && !key.mods.alt))
        {
            return Some(self.commit_candidate(cand, OpenTarget::SplitHorizontal, false));
        }

        if key.mods.alt && !key.mods.ctrl && !key.mods.shift && key.code == KeyCode::Char('e') {
            return Some(self.commit_candidate(cand, OpenTarget::SameWindow, true));
        }

        None
    }

    fn on_buffer_killed(&mut self, buffer_id: BufferId) {
        self.buffers.retain(|b| b.id != buffer_id);
    }

    fn on_close(&mut self) {
        self.cancel.cancel();
    }
}

/// Emacs `consult-recent-file`: fuzzy switcher over recently visited files & directories with live preview.
pub struct ConsultRecentSession {
    recent: Vec<Uri>,
    preview_mode: PreviewMode,
    preview_debounce: Duration,
}

impl ConsultRecentSession {
    pub fn new(recent: Vec<Uri>, preview_mode: PreviewMode, preview_debounce: Duration) -> Self {
        Self {
            recent,
            preview_mode,
            preview_debounce,
        }
    }
}

impl PickerSession for ConsultRecentSession {
    fn id(&self) -> &'static str {
        "consult.recent"
    }

    fn prompt(&self) -> String {
        "Recent file: ".into()
    }

    fn placeholder(&self) -> String {
        "Orderless recent files & dirs (Ret open, M-o split, M-e edit, M-r dir, M-E export)".into()
    }

    fn preview_mode(&self) -> PreviewMode {
        self.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        self.preview_debounce
    }

    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView {
        let query_empty = query.trim().is_empty();
        let mut scored: Vec<(usize, i64, LivePickerItem)> = self
            .recent
            .iter()
            .enumerate()
            .filter_map(|(idx, uri)| {
                let is_dir = uri.as_file_path().is_some_and(|p| p.is_dir());
                let primary = uri
                    .file_name()
                    .map(|n| if is_dir { format!("{n}/") } else { n.to_string() })
                    .unwrap_or_else(|| uri.to_string());
                let tag = if is_dir {
                    "dir".into()
                } else {
                    uri.extension()
                        .map(|e| e.to_lowercase())
                        .unwrap_or_else(|| uri.scheme().to_string())
                };
                let detail = uri.to_string();
                let (score, spans) = if query_empty {
                    (0i64, Vec::new())
                } else {
                    let cand = CompletionCandidate {
                        primary: &primary,
                        tag: &tag,
                        detail: &detail,
                    };
                    let m = matcher.score(query, &cand)?;
                    (m.score, m.primary_spans)
                };
                let item = LivePickerItem::new(idx, primary, tag, detail)
                    .with_primary_highlights(spans)
                    .with_preview(PreviewTarget::Uri {
                        uri: uri.clone(),
                        preferred_view: None,
                        line: None,
                    });
                Some((idx, score, item))
            })
            .collect();

        if !query_empty {
            scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }

        LivePickerView {
            title: "Consult Recent".into(),
            status_badge: self.recent.is_empty().then(|| "no recent URIs yet".into()),
            hint: Some("Ret open · M-o split · M-e edit · M-r dir · M-E export · C-g cancel".into()),
            total_unfiltered: Some(self.recent.len()),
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
            && let Some(uri) = self.recent.get(item.id)
        {
            return PickerDecision::CommitUri {
                uri: uri.clone(),
                preferred_view: None,
                target: OpenTarget::SameWindow,
                line: None,
            };
        }
        PickerDecision::Cancel
    }

    fn on_key(&mut self, key: KeyStroke, ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        if key.mods.alt && !key.mods.ctrl && key.mods.shift && key.code == KeyCode::Char('e') {
            let mut out = format!("# Consult Recent Export ({} items)\n\n", ctx.items.len());
            for item in ctx.items {
                if let Some(uri) = self.recent.get(item.id) {
                    out.push_str(&format!("{uri}\n"));
                }
            }
            return Some(PickerDecision::CommitCommands(vec![
                ViewCommand::OpenScratchBuffer {
                    title: "consult-recent.txt".into(),
                    content: out,
                    language: None,
                    target: OpenTarget::SplitHorizontal,
                },
            ]));
        }

        let item = ctx.selected?;
        let uri = self.recent.get(item.id)?;
        let is_dir = uri.as_file_path().is_some_and(|p| p.is_dir());

        if !key.mods.shift
            && key.code == KeyCode::Char('o')
            && ((key.mods.alt && !key.mods.ctrl) || (key.mods.ctrl && !key.mods.alt))
        {
            return Some(PickerDecision::CommitUri {
                uri: uri.clone(),
                preferred_view: None,
                target: OpenTarget::SplitHorizontal,
                line: None,
            });
        }
        if key.mods.alt && !key.mods.ctrl && !key.mods.shift && key.code == KeyCode::Char('e') && !is_dir {
            return Some(PickerDecision::CommitUri {
                uri: uri.clone(),
                preferred_view: Some("editor".into()),
                target: OpenTarget::SameWindow,
                line: None,
            });
        }
        if key.mods.alt && !key.mods.ctrl && !key.mods.shift && key.code == KeyCode::Char('r') {
            let target = if is_dir {
                uri.clone()
            } else {
                uri.parent().unwrap_or_else(|| uri.clone())
            };
            return Some(PickerDecision::CommitUri {
                uri: target,
                preferred_view: Some("files".into()),
                target: OpenTarget::SameWindow,
                line: None,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_consult_buffer_narrow_prefixes() {
        assert_eq!(parse_narrow_prefix("b main"), (Some(BufferSource::Buffers), "main"));
        assert_eq!(parse_narrow_prefix("f notes"), (Some(BufferSource::Recent), "notes"));
        assert_eq!(parse_narrow_prefix("p cargo"), (Some(BufferSource::Project), "cargo"));
        assert_eq!(parse_narrow_prefix("v state"), (Some(BufferSource::Virtual), "state"));
        assert_eq!(parse_narrow_prefix("buffer"), (None, "buffer"));
    }
}
