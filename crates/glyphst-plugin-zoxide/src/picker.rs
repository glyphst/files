use crate::db::{
    abbreviate_home, format_relative_age, now_epoch_secs, ResolvedDb, ZoxideDb, ZoxideDir,
};
use glyphst_sdk::{
    CompletionCandidate, CompletionMatcher, KeyCode, KeyStroke, LivePickerItem, LivePickerView,
    OpenTarget, PickerDecision, PickerKeyCtx, PickerSession, PreviewMode, PreviewTarget,
    TaskRequest, Uri, ViewCommand, ViewMessage, PICKER_BUFFER_ID,
};
use std::path::Path;
use std::time::Duration;

struct DbLoadedMsg {
    dirs: Vec<ZoxideDir>,
    error: Option<String>,
}

/// Live-previewing Emacs Vertico / Orderless directory jump session backed by `db.zo`.
pub struct ZoxideJumpSession {
    resolved: ResolvedDb,
    default_target: OpenTarget,
    preview_mode: PreviewMode,
    preview_debounce: Duration,
    max_age: f64,
    show_missing: bool,
    home_dir: Option<String>,
    now: u64,
    loading: bool,
    load_error: Option<String>,
    dirs: Vec<ZoxideDir>,
}

impl ZoxideJumpSession {
    pub fn new(
        resolved: ResolvedDb,
        default_target: OpenTarget,
        preview_mode: PreviewMode,
        preview_debounce: Duration,
        max_age: f64,
        show_missing: bool,
    ) -> Self {
        let home_dir = std::env::var("HOME").ok().filter(|s| !s.is_empty());
        Self {
            resolved,
            default_target,
            preview_mode,
            preview_debounce,
            max_age,
            show_missing,
            home_dir,
            now: now_epoch_secs(),
            loading: true,
            load_error: None,
            dirs: Vec::new(),
        }
    }

    /// Construct with preloaded directories (useful for deterministic headless unit tests).
    #[cfg(test)]
    pub(crate) fn with_preloaded(
        resolved: ResolvedDb,
        default_target: OpenTarget,
        dirs: Vec<ZoxideDir>,
        now: u64,
    ) -> Self {
        Self {
            resolved,
            default_target,
            preview_mode: PreviewMode::Auto,
            preview_debounce: Duration::ZERO,
            max_age: 10_000.0,
            show_missing: true,
            home_dir: std::env::var("HOME").ok().filter(|s| !s.is_empty()),
            now,
            loading: false,
            load_error: None,
            dirs,
        }
    }

    fn spawn_boost_task(&self, path: String) -> Option<TaskRequest> {
        if self.resolved.read_only {
            return None;
        }
        let db_path = self.resolved.path.clone();
        let max_age = self.max_age;
        Some(TaskRequest::RunVfsTask {
            buffer_id: glyphst_sdk::BufferId(0),
            task: Box::new(move |_vfs| {
                Box::pin(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        let now = now_epoch_secs();
                        let _ = ZoxideDb::update_on_disk(&db_path, |db| {
                            db.add(&path, now, max_age);
                        });
                    })
                    .await;
                    ViewMessage::TaskOutcome(Default::default())
                })
            }),
        })
    }

    fn spawn_remove_task(&self, path: String) -> Option<TaskRequest> {
        if self.resolved.read_only {
            return None;
        }
        let db_path = self.resolved.path.clone();
        Some(TaskRequest::RunVfsTask {
            buffer_id: glyphst_sdk::BufferId(0),
            task: Box::new(move |_vfs| {
                Box::pin(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = ZoxideDb::update_on_disk(&db_path, |db| {
                            db.remove(&path);
                        });
                    })
                    .await;
                    ViewMessage::TaskOutcome(Default::default())
                })
            }),
        })
    }

    fn commit_dir(&self, dir_idx: usize, target: OpenTarget) -> PickerDecision {
        let Some(entry) = self.dirs.get(dir_idx) else {
            return PickerDecision::Cancel;
        };
        let uri = Uri::file(&entry.path);
        if let Some(boost) = self.spawn_boost_task(entry.path.clone()) {
            let mut cmds = vec![
                ViewCommand::OpenUri {
                    uri,
                    preferred_view: Some("files".into()),
                    target,
                    line: None,
                },
                ViewCommand::Task(boost),
            ];
            cmds.push(ViewCommand::SetStatus(format!(
                "Jumped to {}",
                abbreviate_home(&entry.path, self.home_dir.as_deref())
            )));
            PickerDecision::CommitCommands(cmds)
        } else {
            PickerDecision::CommitUri {
                uri,
                preferred_view: Some("files".into()),
                target,
                line: None,
            }
        }
    }
}

impl PickerSession for ZoxideJumpSession {
    fn id(&self) -> &'static str {
        "zoxide.jump"
    }

    fn prompt(&self) -> String {
        match self.default_target {
            OpenTarget::SplitHorizontal | OpenTarget::SplitVertical => "z (split)> ".to_string(),
            OpenTarget::SameWindow => "z> ".to_string(),
        }
    }

    fn placeholder(&self) -> String {
        "jump to visited directory (orderless tokens)...".to_string()
    }

    fn preview_mode(&self) -> PreviewMode {
        self.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        self.preview_debounce
    }

    fn on_open(&mut self, _matcher: &dyn CompletionMatcher) -> Vec<TaskRequest> {
        let db_path = self.resolved.path.clone();
        let show_missing = self.show_missing;
        let now = self.now;
        vec![TaskRequest::RunVfsTask {
            buffer_id: PICKER_BUFFER_ID,
            task: Box::new(move |_vfs| {
                Box::pin(async move {
                    let loaded = tokio::task::spawn_blocking(move || {
                        let db = ZoxideDb::load(&db_path)?;
                        let mut dirs = db.sorted_by_frecency(now);
                        if !show_missing {
                            dirs.retain(|d| Path::new(&d.path).is_dir());
                        }
                        Ok::<Vec<ZoxideDir>, String>(dirs)
                    })
                    .await;
                    let msg = match loaded {
                        Ok(Ok(dirs)) => DbLoadedMsg { dirs, error: None },
                        Ok(Err(e)) => DbLoadedMsg {
                            dirs: Vec::new(),
                            error: Some(e),
                        },
                        Err(e) => DbLoadedMsg {
                            dirs: Vec::new(),
                            error: Some(format!("zoxide load join error: {e}")),
                        },
                    };
                    ViewMessage::Custom(Box::new(msg))
                })
            }),
        }]
    }

    fn on_message(&mut self, msg: ViewMessage, _matcher: &dyn CompletionMatcher) -> bool {
        if let ViewMessage::Custom(payload) = msg
            && let Some(loaded) = payload.downcast_ref::<DbLoadedMsg>()
        {
            self.loading = false;
            self.dirs = loaded.dirs.clone();
            self.load_error = loaded.error.clone();
            return true;
        }
        false
    }

    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView {
        let status_badge = if self.loading {
            Some("loading...".to_string())
        } else if let Some(ref err) = self.load_error {
            Some(format!("error: {err}"))
        } else {
            let ro = if self.resolved.read_only { " RO" } else { "" };
            Some(format!("{}{ro}", self.resolved.origin.label()))
        };

        let mut scored: Vec<(i64, f64, LivePickerItem)> = Vec::new();
        let trimmed = query.trim();

        for (idx, d) in self.dirs.iter().enumerate() {
            let display = abbreviate_home(&d.path, self.home_dir.as_deref());
            let score = d.frecency_score(self.now);
            let age = format_relative_age(d.last_accessed, self.now);
            let exists = !self.show_missing || Path::new(&d.path).is_dir();
            let detail = if exists {
                age
            } else {
                format!("{age} · [missing]")
            };
            let tag = if score >= 100.0 {
                format!("{score:.0}")
            } else {
                format!("{score:.1}")
            };

            if trimmed.is_empty() {
                let item = LivePickerItem::new(idx, display, tag, detail).with_preview(
                    PreviewTarget::Uri {
                        uri: Uri::file(&d.path),
                        preferred_view: Some("files".into()),
                        line: None,
                    },
                );
                scored.push((0, score, item));
            } else {
                let cand = CompletionCandidate {
                    primary: &display,
                    detail: &d.path,
                    tag: &tag,
                };
                if let Some(m) = matcher.score(trimmed, &cand) {
                    let item = LivePickerItem::new(idx, display, tag, detail)
                        .with_primary_highlights(m.primary_spans)
                        .with_preview(PreviewTarget::Uri {
                            uri: Uri::file(&d.path),
                            preferred_view: Some("files".into()),
                            line: None,
                        });
                    scored.push((m.score, score, item));
                }
            }
        }

        if !trimmed.is_empty() {
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.total_cmp(&a.1))
                    .then_with(|| a.2.primary.len().cmp(&b.2.primary.len()))
            });
        }

        let items = scored.into_iter().map(|(_, _, item)| item).collect();
        LivePickerView {
            title: "Zoxide Jump".to_string(),
            status_badge,
            hint: Some("Ret: jump · M-o: split · C-d: forget · C-g: cancel".to_string()),
            items,
            total_unfiltered: Some(self.dirs.len()),
            initial_selected: None,
        }
    }

    fn on_submit(
        &mut self,
        _query: &str,
        selected: Option<&LivePickerItem>,
        _items: &[LivePickerItem],
    ) -> PickerDecision {
        let Some(sel) = selected else {
            return PickerDecision::Cancel;
        };
        self.commit_dir(sel.id, self.default_target)
    }

    fn on_key(&mut self, key: KeyStroke, ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        // `M-o` or `C-o`: open highlighted directory in a side-by-side split
        if (key.mods.alt || key.mods.ctrl)
            && key.code == KeyCode::Char('o')
            && let Some(sel) = ctx.selected
        {
            return Some(self.commit_dir(sel.id, OpenTarget::SplitHorizontal));
        }

        // `C-d` or `M-k`: forget/remove highlighted directory from active db.zo
        if ((key.mods.ctrl && key.code == KeyCode::Char('d'))
            || (key.mods.alt && key.code == KeyCode::Char('k')))
            && let Some(sel) = ctx.selected
            && sel.id < self.dirs.len()
        {
            if self.resolved.read_only {
                return Some(PickerDecision::stay());
            }
            let removed = self.dirs.remove(sel.id);
            let tasks = self.spawn_remove_task(removed.path).into_iter().collect();
            return Some(PickerDecision::Continue {
                tasks,
                trigger_preview: true,
            });
        }

        None
    }
}
