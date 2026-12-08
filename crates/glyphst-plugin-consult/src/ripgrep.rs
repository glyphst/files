use crate::async_query::{find_detail_highlights, parse_async_query};
use crate::backend::{run_ripgrep, RipgrepHit, RipgrepResult, RipgrepRunOpts};
use crate::ConsultConfig;
use glyphst_sdk::{
    CancelFlag, CompletionCandidate, CompletionMatcher, KeyCode, KeyStroke, LivePickerItem,
    LivePickerView, OpenTarget, PickerDecision, PickerKeyCtx, PickerSession, PreviewMode,
    PreviewTarget, TaskRequest, Uri, ViewCommand, ViewMessage, PICKER_BUFFER_ID,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct RipgrepMsg {
    generation: u64,
    result: RipgrepResult,
}

/// Emacs `consult-ripgrep`: live async two-part search (`#rg_pattern -- flags#orderless_filter`)
/// with debounced live active-window preview, automatic pure-Rust fallback, and Embark-style export.
pub struct ConsultRipgrepSession {
    root: PathBuf,
    root_label: String,
    config: ConsultConfig,
    generation: u64,
    active_cancel: Option<CancelFlag>,
    last_async_key: (String, Vec<String>),
    pending_search: Option<(String, Vec<String>, Instant)>,
    searching: bool,
    hits: Vec<RipgrepHit>,
    truncated: bool,
    used_fallback: bool,
    last_error: Option<String>,
}

impl ConsultRipgrepSession {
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
            searching: false,
            hits: Vec::new(),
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

    fn spawn_search(&mut self, term: String, extra_args: Vec<String>) -> TaskRequest {
        self.cancel_inflight();
        self.generation += 1;
        let generation = self.generation;
        let flag = CancelFlag::new();
        self.active_cancel = Some(flag.clone());
        self.searching = true;
        self.last_error = None;

        let root = self.root.clone();
        let opts = RipgrepRunOpts {
            bin: self.config.ripgrep_bin.clone(),
            max_results: self.config.max_results,
            include_hidden: self.config.include_hidden,
        };

        TaskRequest::RunVfsTask {
            buffer_id: PICKER_BUFFER_ID,
            task: Box::new(move |_vfs| {
                Box::pin(async move {
                    let result = run_ripgrep(root, term, extra_args, opts, flag).await;
                    ViewMessage::Custom(Box::new(RipgrepMsg { generation, result }))
                })
            }),
        }
    }

    fn export_hits(&self, query: &str, items: &[LivePickerItem]) -> PickerDecision {
        let mut out = format!(
            "# Consult Ripgrep Export ({}) — {} hits for `{}`\n\n",
            self.root.display(),
            items.len(),
            query.trim()
        );
        for item in items {
            if let Some(hit) = self.hits.get(item.id) {
                out.push_str(&format!(
                    "{}:{}:{}: {}\n",
                    hit.rel_path,
                    hit.line + 1,
                    hit.col + 1,
                    hit.text.trim()
                ));
            }
        }
        PickerDecision::CommitCommands(vec![ViewCommand::OpenScratchBuffer {
            title: format!("consult-ripgrep-{}.txt", self.root_label),
            content: out,
            language: None,
            target: OpenTarget::SplitHorizontal,
        }])
    }
}

impl PickerSession for ConsultRipgrepSession {
    fn id(&self) -> &'static str {
        "consult.ripgrep"
    }

    fn prompt(&self) -> String {
        format!("Ripgrep ({}): ", self.root_label)
    }

    fn placeholder(&self) -> String {
        format!(
            "{}pattern [-- -t rust]{}orderless  (M-o split, M-e edit, M-E export)",
            self.config.async_split_char, self.config.async_split_char
        )
    }

    fn initial_input(&self) -> String {
        self.config.async_split_char.to_string()
    }

    fn preview_mode(&self) -> PreviewMode {
        self.config.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        self.config.preview_debounce
    }

    fn on_query_changed(
        &mut self,
        query: &str,
        now: Instant,
        _matcher: &dyn CompletionMatcher,
    ) -> Vec<TaskRequest> {
        let parsed = parse_async_query(query, self.config.async_split_char);
        let next_key = (parsed.async_term.clone(), parsed.extra_args.clone());
        if next_key == self.last_async_key {
            // Only the local Orderless filter after the second `#` changed: 0ms local refinement!
            return Vec::new();
        }
        self.last_async_key = next_key.clone();

        if parsed.async_term.chars().count() < self.config.async_min_input {
            self.cancel_inflight();
            self.pending_search = None;
            self.searching = false;
            self.hits.clear();
            self.truncated = false;
            self.last_error = None;
            return Vec::new();
        }

        if self.config.async_debounce.is_zero() {
            self.pending_search = None;
            vec![self.spawn_search(next_key.0, next_key.1)]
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
            return vec![self.spawn_search(term, args)];
        }
        Vec::new()
    }

    fn next_wakeup(&self) -> Option<Instant> {
        self.pending_search.as_ref().map(|(_, _, at)| *at)
    }

    fn on_message(&mut self, msg: ViewMessage, _matcher: &dyn CompletionMatcher) -> bool {
        if let ViewMessage::Custom(payload) = msg
            && let Some(rg_msg) = payload.downcast_ref::<RipgrepMsg>()
        {
            if rg_msg.generation != self.generation {
                return false;
            }
            self.searching = false;
            self.hits = rg_msg.result.hits.clone();
            self.truncated = rg_msg.result.truncated;
            self.used_fallback = rg_msg.result.used_fallback;
            self.last_error = rg_msg.result.error.clone();
            return true;
        }
        false
    }

    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView {
        let parsed = parse_async_query(query, self.config.async_split_char);
        let local_empty = parsed.local_filter.is_empty();

        let mut scored: Vec<(usize, i64, LivePickerItem)> = self
            .hits
            .iter()
            .enumerate()
            .filter_map(|(idx, hit)| {
                let primary = format!("{}:{}", hit.rel_path, hit.line + 1);
                let snippet = hit.text.trim();
                let (score, primary_spans) = if local_empty {
                    (0i64, Vec::new())
                } else {
                    let cand = CompletionCandidate {
                        primary: &primary,
                        tag: "",
                        detail: snippet,
                    };
                    let m = matcher.score(&parsed.local_filter, &cand)?;
                    (m.score, m.primary_spans)
                };
                let detail_hl =
                    find_detail_highlights(snippet, &parsed.async_term, &parsed.local_filter);
                let item = LivePickerItem::new(idx, primary, "", snippet)
                    .with_primary_highlights(primary_spans)
                    .with_detail_highlights(detail_hl)
                    .with_preview(PreviewTarget::Uri {
                        uri: Uri::file(&hit.path),
                        preferred_view: None,
                        line: Some(hit.line),
                    });
                Some((idx, score, item))
            })
            .collect();

        if !local_empty {
            scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        }

        let status_badge = if self.searching {
            Some("searching...".into())
        } else if let Some(ref err) = self.last_error {
            Some(err.chars().take(40).collect())
        } else if parsed.async_term.chars().count() < self.config.async_min_input {
            Some(format!(
                "type {}+ chars after '{}'",
                self.config.async_min_input, self.config.async_split_char
            ))
        } else if self.truncated {
            Some(format!("capped at {}", self.config.max_results))
        } else if self.used_fallback {
            Some("rust-fallback".into())
        } else if !parsed.local_filter.is_empty() {
            Some(format!("filter: {}", parsed.local_filter))
        } else {
            None
        };

        LivePickerView {
            title: format!("Consult Ripgrep · {}", self.root_label),
            status_badge,
            hint: Some(
                "C-n/C-p · Ret open · M-o split · M-e edit · M-. prev · M-E export · C-g cancel"
                    .into(),
            ),
            total_unfiltered: Some(self.hits.len()),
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
            && let Some(hit) = self.hits.get(item.id)
        {
            return PickerDecision::CommitUri {
                uri: Uri::file(&hit.path),
                preferred_view: None,
                target: OpenTarget::SameWindow,
                line: Some(hit.line),
            };
        }
        PickerDecision::Cancel
    }

    fn on_key(&mut self, key: KeyStroke, ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        if key.mods.alt && !key.mods.ctrl && key.mods.shift && key.code == KeyCode::Char('e') {
            return Some(self.export_hits(ctx.query, ctx.items));
        }
        let item = ctx.selected?;
        let hit = self.hits.get(item.id)?;
        if !key.mods.shift
            && key.code == KeyCode::Char('o')
            && ((key.mods.alt && !key.mods.ctrl) || (key.mods.ctrl && !key.mods.alt))
        {
            return Some(PickerDecision::CommitUri {
                uri: Uri::file(&hit.path),
                preferred_view: None,
                target: OpenTarget::SplitHorizontal,
                line: Some(hit.line),
            });
        }
        if key.mods.alt && !key.mods.ctrl && !key.mods.shift && key.code == KeyCode::Char('e') {
            return Some(PickerDecision::CommitUri {
                uri: Uri::file(&hit.path),
                preferred_view: Some("editor".into()),
                target: OpenTarget::SameWindow,
                line: Some(hit.line),
            });
        }
        if key.mods.alt && !key.mods.ctrl && !key.mods.shift && key.code == KeyCode::Char('r') {
            let parent = hit.path.parent().unwrap_or(&self.root);
            return Some(PickerDecision::CommitUri {
                uri: Uri::file(parent),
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
