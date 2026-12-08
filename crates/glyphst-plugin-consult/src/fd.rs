use crate::async_query::parse_async_query;
use crate::backend::{run_fd, FdEntry, FdResult, FdRunOpts};
use crate::ConsultConfig;
use glyphst_sdk::{
    CancelFlag, CompletionCandidate, CompletionMatcher, KeyCode, KeyStroke, LivePickerItem,
    LivePickerView, OpenTarget, PickerDecision, PickerKeyCtx, PickerSession, PreviewMode,
    PreviewTarget, TaskRequest, Uri, ViewCommand, ViewMessage, PICKER_BUFFER_ID,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct FdMsg {
    generation: u64,
    result: FdResult,
}

/// Emacs `consult-fd` / `consult-find`: live async recursive file & directory finder.
/// Populates immediately on open for instant Orderless filtering, AND supports Consult
/// `#pattern [-- -e rs -t f]#orderless` two-part async queries with live active-window preview.
pub struct ConsultFdSession {
    root: PathBuf,
    root_label: String,
    config: ConsultConfig,
    generation: u64,
    active_cancel: Option<CancelFlag>,
    last_async_key: (String, Vec<String>),
    pending_search: Option<(String, Vec<String>, Instant)>,
    searching: bool,
    entries: Vec<FdEntry>,
    truncated: bool,
    used_fallback: bool,
    last_error: Option<String>,
}

impl ConsultFdSession {
    pub fn new(root: PathBuf, config: ConsultConfig) -> Self {
        let root_label = root
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| root.to_string_lossy().to_string());
        Self {
            root,
            root_label,
            config,
            generation: 0,
            active_cancel: None,
            last_async_key: (String::new(), Vec::new()),
            pending_search: None,
            searching: true,
            entries: Vec::new(),
            truncated: false,
            used_fallback: false,
            last_error: None,
        }
    }

    fn cancel_inflight(&mut self) {
        if let Some(flag) = self.active_cancel.take() {
            flag.cancel();
        }
    }

    fn spawn_fd(&mut self, term: String, extra_args: Vec<String>) -> TaskRequest {
        self.cancel_inflight();
        self.generation += 1;
        let generation = self.generation;
        let flag = CancelFlag::new();
        self.active_cancel = Some(flag.clone());
        self.searching = true;
        self.last_error = None;

        let root = self.root.clone();
        let opts = FdRunOpts {
            bin: self.config.fd_bin.clone(),
            max_results: self.config.max_results,
            include_hidden: self.config.include_hidden,
        };

        TaskRequest::RunVfsTask {
            buffer_id: PICKER_BUFFER_ID,
            task: Box::new(move |_vfs| {
                Box::pin(async move {
                    let result = run_fd(root, term, extra_args, opts, flag).await;
                    ViewMessage::Custom(Box::new(FdMsg { generation, result }))
                })
            }),
        }
    }

    fn export_entries(&self, query: &str, items: &[LivePickerItem]) -> PickerDecision {
        let mut out = format!(
            "# Consult Fd Export ({}) — {} entries for `{}`\n\n",
            self.root.display(),
            items.len(),
            query.trim()
        );
        for item in items {
            if let Some(entry) = self.entries.get(item.id) {
                let suffix = if entry.is_dir { "/" } else { "" };
                out.push_str(&format!("{}{suffix}\n", entry.rel_path));
            }
        }
        PickerDecision::CommitCommands(vec![ViewCommand::OpenScratchBuffer {
            title: format!("consult-fd-{}.txt", self.root_label),
            content: out,
            language: None,
            target: OpenTarget::SplitHorizontal,
        }])
    }
}

impl PickerSession for ConsultFdSession {
    fn id(&self) -> &'static str {
        "consult.fd"
    }

    fn prompt(&self) -> String {
        format!("Find ({}): ", self.root_label)
    }

    fn placeholder(&self) -> String {
        format!(
            "Orderless paths or {}pattern -- -e rs{}filter (M-o split, M-e edit, M-r dir, M-E export)",
            self.config.async_split_char, self.config.async_split_char
        )
    }

    fn preview_mode(&self) -> PreviewMode {
        self.config.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        self.config.preview_debounce
    }

    fn on_open(&mut self, _matcher: &dyn CompletionMatcher) -> Vec<TaskRequest> {
        vec![self.spawn_fd(String::new(), Vec::new())]
    }

    fn on_query_changed(
        &mut self,
        query: &str,
        now: Instant,
        _matcher: &dyn CompletionMatcher,
    ) -> Vec<TaskRequest> {
        let parsed = parse_async_query(query, self.config.async_split_char);
        let next_key = if parsed.has_prefix {
            (parsed.async_term, parsed.extra_args)
        } else if self.truncated {
            // If initial scan hit cap, forward the first positive token to `fd` so deep trees stay searchable.
            let first_tok = query
                .split_whitespace()
                .find(|t| !t.starts_with('!'))
                .map(|t| {
                    t.strip_prefix('^')
                        .or_else(|| t.strip_prefix('='))
                        .or_else(|| t.strip_prefix('~'))
                        .unwrap_or(t)
                        .to_string()
                })
                .unwrap_or_default();
            (first_tok, Vec::new())
        } else {
            (String::new(), Vec::new())
        };

        if next_key == self.last_async_key {
            return Vec::new();
        }
        self.last_async_key = next_key.clone();

        if self.config.async_debounce.is_zero() {
            self.pending_search = None;
            vec![self.spawn_fd(next_key.0, next_key.1)]
        } else {
            self.searching = true;
            self.pending_search = Some((next_key.0, next_key.1, now + self.config.async_debounce));
            Vec::new()
        }
    }

    fn on_tick(&mut self, now: Instant, _matcher: &dyn CompletionMatcher) -> Vec<TaskRequest> {
        if let Some((_, _, deadline)) = self.pending_search
            && now >= deadline
            && let Some((term, args, _)) = self.pending_search.take()
        {
            return vec![self.spawn_fd(term, args)];
        }
        Vec::new()
    }

    fn next_wakeup(&self) -> Option<Instant> {
        self.pending_search.as_ref().map(|(_, _, at)| *at)
    }

    fn on_message(&mut self, msg: ViewMessage, _matcher: &dyn CompletionMatcher) -> bool {
        if let ViewMessage::Custom(payload) = msg
            && let Some(fd_msg) = payload.downcast_ref::<FdMsg>()
        {
            if fd_msg.generation != self.generation {
                return false;
            }
            self.searching = false;
            self.entries = fd_msg.result.entries.clone();
            self.truncated = fd_msg.result.truncated;
            self.used_fallback = fd_msg.result.used_fallback;
            self.last_error = fd_msg.result.error.clone();
            return true;
        }
        false
    }

    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView {
        let parsed = parse_async_query(query, self.config.async_split_char);
        let filter_query = if parsed.has_prefix {
            parsed.local_filter.as_str()
        } else {
            query
        };
        let filter_empty = filter_query.trim().is_empty();

        let mut scored: Vec<(usize, i64, LivePickerItem)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let display = if entry.is_dir {
                    format!("{}/", entry.rel_path)
                } else {
                    entry.rel_path.clone()
                };
                let tag = if entry.is_dir {
                    "dir".to_string()
                } else {
                    entry
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(str::to_lowercase)
                        .unwrap_or_else(|| "file".into())
                };
                let (score, spans) = if filter_empty {
                    (0i64, Vec::new())
                } else {
                    let cand = CompletionCandidate {
                        primary: &display,
                        tag: &tag,
                        detail: "",
                    };
                    let m = matcher.score(filter_query, &cand)?;
                    (m.score, m.primary_spans)
                };
                let item = LivePickerItem::new(idx, display, tag, "")
                    .with_primary_highlights(spans)
                    .with_preview(PreviewTarget::Uri {
                        uri: Uri::file(&entry.path),
                        preferred_view: None,
                        line: None,
                    });
                Some((idx, score, item))
            })
            .collect();

        if !filter_empty {
            scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }

        let status_badge = if self.searching {
            Some("scanning...".into())
        } else if let Some(ref err) = self.last_error {
            Some(err.chars().take(40).collect())
        } else if self.truncated {
            Some(format!("capped at {}", self.config.max_results))
        } else if self.used_fallback {
            Some("rust-walk".into())
        } else {
            None
        };

        LivePickerView {
            title: format!("Consult Fd · {}", self.root_label),
            status_badge,
            hint: Some(
                "C-n/C-p · Ret open · M-o split · M-e edit · M-r dir · M-E export · C-g cancel"
                    .into(),
            ),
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
                uri: Uri::file(&entry.path),
                preferred_view: None,
                target: OpenTarget::SameWindow,
                line: None,
            };
        }
        PickerDecision::Cancel
    }

    fn on_key(&mut self, key: KeyStroke, ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        if key.mods.alt && !key.mods.ctrl && key.mods.shift && key.code == KeyCode::Char('e') {
            return Some(self.export_entries(ctx.query, ctx.items));
        }
        let item = ctx.selected?;
        let entry = self.entries.get(item.id)?;
        if !key.mods.shift
            && key.code == KeyCode::Char('o')
            && ((key.mods.alt && !key.mods.ctrl) || (key.mods.ctrl && !key.mods.alt))
        {
            return Some(PickerDecision::CommitUri {
                uri: Uri::file(&entry.path),
                preferred_view: None,
                target: OpenTarget::SplitHorizontal,
                line: None,
            });
        }
        if key.mods.alt
            && !key.mods.ctrl
            && !key.mods.shift
            && key.code == KeyCode::Char('e')
            && !entry.is_dir
        {
            return Some(PickerDecision::CommitUri {
                uri: Uri::file(&entry.path),
                preferred_view: Some("editor".into()),
                target: OpenTarget::SameWindow,
                line: None,
            });
        }
        if key.mods.alt && !key.mods.ctrl && !key.mods.shift && key.code == KeyCode::Char('r') {
            let target_dir = if entry.is_dir {
                entry.path.as_path()
            } else {
                entry.path.parent().unwrap_or(&self.root)
            };
            return Some(PickerDecision::CommitUri {
                uri: Uri::file(target_dir),
                preferred_view: Some("files".into()),
                target: OpenTarget::SameWindow,
                line: None,
            });
        }
        None
    }

    fn on_close(&mut self) {
        self.cancel_inflight();
        self.pending_search = None;
    }
}
