use crate::diff::{diff_row_to_list_row, flatten_diff_rows, DiffDisplayRow, FileDiff};
use crate::git_cli::{FileHistoryEntry, GitRunner};
use crate::vfs::RepoRegistry;
use crate::{actions, tokens, GitConfig};
use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, ActionInvocation, ActionResult, AppEvent, Axis, Badge, EditTarget, EditorRenderData,
    FocusId, KeyContext, ListRow, OpenTarget, PluginView, RenderCtx, RowElement, RowMarkStyle,
    StyledSpan, ThemeToken, UiNode, Uri, ViewCtx, ViewMessage, WindowBorderStyle,
};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusPane {
    Commits,
    Diff,
}

#[derive(Debug, Clone)]
enum InlinePromptKind {
    Search,
    Filter,
}

struct InlinePrompt {
    kind: InlinePromptKind,
    editor: TextEditorState,
}

struct HistoryLoadedMsg {
    generation: u64,
    entries: Result<Vec<FileHistoryEntry>, String>,
}

struct CommitDiffLoadedMsg {
    generation: u64,
    title: String,
    preamble: Vec<(String, ThemeToken)>,
    diffs: Vec<FileDiff>,
    error: Option<String>,
}

/// Dedicated 2-pane File Git History view (`git://history/<abs-file-path>`):
/// - Left (~42%): `--follow` commit log touching this file (tracking renames cleanly).
/// - Right (~58%): Always-live file-scoped commit diff (`l`/`h` step in/out, `]`/`[` hunk nav).
/// - `Enter` opens the historical file revision in `PagerView` with Tree-sitter highlighting;
///   `b` opens Spatial Git Blame at that commit; `T` opens the full commit tree in `FilesView`.
pub struct GitHistoryView {
    uri: Uri,
    repo_root: PathBuf,
    rel_path: String,
    focus_id: FocusId,
    config: Arc<GitConfig>,
    runner: GitRunner,
    registry: RepoRegistry,
    edit_scheme: String,

    focus_pane: FocusPane,
    entries: Vec<FileHistoryEntry>,
    loading: bool,
    load_gen: u64,
    selected_idx: usize,
    filter_query: String,
    search_query: String,

    diff_gen: u64,
    diff_loaded_sha: String,
    diff_title: String,
    diff_files: Vec<FileDiff>,
    diff_rows: Vec<DiffDisplayRow>,
    diff_selected: usize,
    diff_loading: bool,

    prompt: Option<InlinePrompt>,
}

impl GitHistoryView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        uri: Uri,
        repo_root: PathBuf,
        rel_path: String,
        focus_id: FocusId,
        config: Arc<GitConfig>,
        runner: GitRunner,
        registry: RepoRegistry,
        edit_scheme: &str,
    ) -> Self {
        registry.register(&repo_root);
        Self {
            uri,
            repo_root,
            rel_path,
            focus_id,
            config,
            runner,
            registry,
            edit_scheme: edit_scheme.to_string(),
            focus_pane: FocusPane::Commits,
            entries: Vec::new(),
            loading: true,
            load_gen: 0,
            selected_idx: 0,
            filter_query: String::new(),
            search_query: String::new(),
            diff_gen: 0,
            diff_loaded_sha: String::new(),
            diff_title: "File Diff".into(),
            diff_files: Vec::new(),
            diff_rows: Vec::new(),
            diff_selected: 0,
            diff_loading: false,
            prompt: None,
        }
    }

    pub fn request_refresh(&mut self, ctx: &mut ViewCtx) {
        self.loading = true;
        self.load_gen = self.load_gen.wrapping_add(1);
        let generation = self.load_gen;
        let runner = self.runner.clone();
        let repo = self.repo_root.clone();
        let rel = self.rel_path.clone();

        ctx.run_vfs_task(Box::new(move |_vfs| {
            Box::pin(async move {
                let entries = runner.file_history(&repo, &rel, 200).await;
                ViewMessage::Custom(Box::new(HistoryLoadedMsg {
                    generation,
                    entries,
                }))
            })
        }));
    }

    fn visible_entries(&self) -> Vec<&FileHistoryEntry> {
        let q = self.filter_query.to_lowercase();
        self.entries
            .iter()
            .filter(|e| {
                q.is_empty()
                    || e.commit.subject.to_lowercase().contains(&q)
                    || e.commit.short_sha.to_lowercase().contains(&q)
                    || e.commit.author.to_lowercase().contains(&q)
                    || e.path_at_commit.to_lowercase().contains(&q)
            })
            .collect()
    }

    fn trigger_diff_load(&mut self, force: bool, ctx: &mut ViewCtx) {
        let vis = self.visible_entries();
        if vis.is_empty() {
            self.diff_loaded_sha.clear();
            self.diff_files.clear();
            self.diff_rows.clear();
            self.diff_selected = 0;
            self.diff_loading = false;
            return;
        }
        let idx = self.selected_idx.min(vis.len() - 1);
        let entry = vis[idx];
        let sha = entry.commit.sha.clone();
        let short = entry.commit.short_sha.clone();
        let path_at = entry.path_at_commit.clone();
        self.selected_idx = idx;

        if !force && self.diff_loaded_sha == sha {
            return;
        }
        self.diff_loaded_sha = sha.clone();
        self.diff_loading = true;
        self.diff_gen = self.diff_gen.wrapping_add(1);
        let generation = self.diff_gen;
        let runner = self.runner.clone();
        let repo = self.repo_root.clone();
        let ctx_lines = self.config.diff_context_lines;

        ctx.run_vfs_task(Box::new(move |_vfs| {
            Box::pin(async move {
                match runner.show_commit_file(&repo, &sha, &path_at, ctx_lines).await {
                    Ok((pre, diffs)) => {
                        let styled_pre = pre
                            .into_iter()
                            .map(|l| {
                                let tok = if l.starts_with("Commit:")
                                    || l.starts_with("Author:")
                                    || l.starts_with("Date:")
                                    || l.starts_with("Refs:")
                                {
                                    ThemeToken::AccentSecondary
                                } else {
                                    ThemeToken::FgPrimary
                                };
                                (l, tok)
                            })
                            .collect();
                        ViewMessage::Custom(Box::new(CommitDiffLoadedMsg {
                            generation,
                            title: format!("{short} — {path_at}"),
                            preamble: styled_pre,
                            diffs,
                            error: None,
                        }))
                    }
                    Err(e) => ViewMessage::Custom(Box::new(CommitDiffLoadedMsg {
                        generation,
                        title: format!("{short} — {path_at}"),
                        preamble: Vec::new(),
                        diffs: Vec::new(),
                        error: Some(e),
                    })),
                }
            })
        }));
    }

    fn move_cursor(&mut self, delta: isize, ctx: &mut ViewCtx) {
        match self.focus_pane {
            FocusPane::Commits => {
                let len = self.visible_entries().len();
                if len == 0 {
                    return;
                }
                let next =
                    (self.selected_idx as isize + delta).clamp(0, (len - 1) as isize) as usize;
                if next != self.selected_idx {
                    self.selected_idx = next;
                    self.trigger_diff_load(false, ctx);
                }
            }
            FocusPane::Diff => {
                if self.diff_rows.is_empty() {
                    return;
                }
                self.diff_selected = (self.diff_selected as isize + delta)
                    .clamp(0, (self.diff_rows.len() - 1) as isize)
                    as usize;
            }
        }
    }

    fn jump_hunk(&mut self, forward: bool) {
        let hunks: Vec<usize> = self
            .diff_rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r, DiffDisplayRow::HunkHeader { .. }).then_some(i))
            .collect();
        if hunks.is_empty() {
            return;
        }
        self.diff_selected = if forward {
            hunks
                .iter()
                .copied()
                .find(|&i| i > self.diff_selected)
                .unwrap_or(hunks[0])
        } else {
            hunks
                .iter()
                .copied()
                .rfind(|&i| i < self.diff_selected)
                .unwrap_or(*hunks.last().unwrap())
        };
    }

    fn open_prompt(&mut self, kind: InlinePromptKind, label: &str, initial: &str) {
        let editor = TextEditorState::single_line(initial, &self.edit_scheme).with_prompt(label);
        self.prompt = Some(InlinePrompt { kind, editor });
    }

    fn jump_search(&mut self, forward: bool, include_current: bool, ctx: &mut ViewCtx) {
        if self.search_query.is_empty() {
            ctx.set_status("No active search (press / to search)");
            return;
        }
        let q = self.search_query.to_lowercase();
        let vis = self.visible_entries();
        let hits: Vec<usize> = vis
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let s = format!(
                    "{} {} {} {}",
                    e.commit.short_sha, e.commit.author, e.commit.subject, e.path_at_commit
                );
                s.to_lowercase().contains(&q).then_some(i)
            })
            .collect();
        if hits.is_empty() {
            ctx.set_status(format!("Pattern not found: {}", self.search_query));
            return;
        }
        let target = if forward {
            hits.iter()
                .copied()
                .find(|&i| if include_current { i >= self.selected_idx } else { i > self.selected_idx })
                .unwrap_or(hits[0])
        } else {
            hits.iter()
                .copied()
                .rfind(|&i| if include_current { i <= self.selected_idx } else { i < self.selected_idx })
                .unwrap_or(*hits.last().unwrap())
        };
        self.selected_idx = target;
        self.trigger_diff_load(false, ctx);
    }
}

impl PluginView for GitHistoryView {
    fn view_type(&self) -> &'static str {
        "git-history"
    }

    fn title(&self) -> String {
        let name = self.rel_path.rsplit('/').next().unwrap_or(&self.rel_path);
        format!("history:{name}")
    }

    fn uri(&self) -> Uri {
        self.uri.clone()
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn key_context(&self) -> KeyContext {
        let mode = if let Some(ref p) = self.prompt {
            if p.editor.is_insert_like() {
                "insert"
            } else {
                "prompt"
            }
        } else {
            "normal"
        };
        KeyContext::new()
            .with("view", "git-history")
            .with("uri.scheme", "git")
            .with("mode", mode)
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if let Some(ref p) = self.prompt {
            (
                format!("HIST:{}", p.editor.mode_name()),
                p.editor.mode_token(),
            )
        } else {
            let pane = match self.focus_pane {
                FocusPane::Commits => "HISTORY",
                FocusPane::Diff => "HIST:DIFF",
            };
            (pane.into(), ThemeToken::AccentPrimary)
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let total = self.visible_entries().len();
        let pos = if total == 0 { 0 } else { self.selected_idx + 1 };
        let hint = match self.focus_pane {
            FocusPane::Commits => "Ret:view rev  l:diff  b:blame  T:tree  e:edit",
            FocusPane::Diff => "h:commits  ]/[:hunk  e:edit at line",
        };
        Some(format!("{pos}/{total}  {hint}"))
    }

    fn inline_minibuffer_render(&self, focused: bool) -> Option<EditorRenderData> {
        self.prompt
            .as_ref()
            .map(|p| p.editor.to_render_data(focused, Vec::new()))
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        let vis_h = ctx.viewport_height.saturating_sub(4) as usize;
        let vis = self.visible_entries();
        let sel = self.selected_idx.min(vis.len().saturating_sub(1));
        let scroll = compute_scroll(sel, vis_h);

        let header = UiNode::RichText {
            lines: vec![vec![
                StyledSpan::plain(format!(
                    " {} History: {} ",
                    glyphs::GIT_COMMIT.resolve(ctx.terminal_caps.nerd_icons),
                    self.rel_path
                ))
                .fg(ThemeToken::AccentPrimary)
                .bold(),
                StyledSpan::plain(format!("({} commits, --follow) ", vis.len()))
                    .fg(ThemeToken::FgMuted),
            ]],
            scroll_offset: 0,
            wrap: false,
            bg: Some(ThemeToken::BgHeader.into()),
            border: None,
            title: None,
        };

        let left_rows: Vec<ListRow> = vis
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut elems = vec![
                    RowElement::Icon {
                        glyph: glyphs::GIT_COMMIT,
                        fg: Some(ThemeToken::AccentPrimary.into()),
                    },
                    RowElement::Text(
                        StyledSpan::plain(format!("{} ", e.commit.short_sha))
                            .fg(ThemeToken::StatusWarning)
                            .bold(),
                    ),
                ];
                if e.path_at_commit != self.rel_path {
                    elems.push(RowElement::Badge(Badge::new(
                        format!("←{}", e.path_at_commit),
                        tokens::UNSTAGED,
                    )));
                }
                if !e.commit.refs.is_empty() {
                    elems.push(RowElement::Badge(Badge::new(
                        format!("[{}]", truncate_str(&e.commit.refs, 18)),
                        tokens::BRANCH,
                    )));
                }
                elems.push(RowElement::Text(
                    StyledSpan::plain(e.commit.subject.clone()).fg(ThemeToken::FgPrimary),
                ));
                elems.push(RowElement::Spacer);
                elems.push(RowElement::Text(
                    StyledSpan::plain(format!("{} ", e.commit.relative_time))
                        .fg(ThemeToken::FgMuted),
                ));
                ListRow::from_elements(format!("hist-{i}"), elems, i == sel, false)
            })
            .collect();

        let left_focused = ctx.focused && self.focus_pane == FocusPane::Commits;
        let right_focused = ctx.focused && self.focus_pane == FocusPane::Diff;
        let border_for = |active: bool| match ctx.chrome.borders {
            WindowBorderStyle::MinimalDividers => None,
            WindowBorderStyle::RoundedBorders => Some(
                if active {
                    ThemeToken::BorderFocusActive
                } else {
                    ThemeToken::BorderSubtle
                }
                .into(),
            ),
        };

        let left_node = UiNode::VirtualList {
            items: left_rows,
            scroll_offset: scroll,
            active: left_focused,
            empty_text: if self.loading {
                "Loading file history...".into()
            } else {
                "No commits found for this file".into()
            },
            bg: Some(ThemeToken::BgPanel.into()),
            border: border_for(left_focused),
            title: None,
        };

        let right_node = if self.diff_loading {
            UiNode::RichText {
                lines: vec![vec![
                    StyledSpan::plain(format!(" Loading {}...", self.diff_title))
                        .fg(ThemeToken::FgMuted)
                        .italic(),
                ]],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: border_for(right_focused),
                title: None,
            }
        } else {
            let dsel = self
                .diff_selected
                .min(self.diff_rows.len().saturating_sub(1));
            let dscroll = compute_scroll(dsel, vis_h);
            let items: Vec<ListRow> = self
                .diff_rows
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    diff_row_to_list_row(i, r, i == dsel && right_focused, RowMarkStyle::None)
                })
                .collect();

            let dheader = UiNode::RichText {
                lines: vec![vec![
                    StyledSpan::plain(if right_focused { "▌ " } else { "  " })
                        .fg(if right_focused {
                            ThemeToken::AccentPrimary
                        } else {
                            ThemeToken::FgMuted
                        })
                        .bold(),
                    StyledSpan::plain(self.diff_title.clone())
                        .fg(if right_focused {
                            ThemeToken::AccentPrimary
                        } else {
                            ThemeToken::FgSecondary
                        })
                        .bold(),
                ]],
                scroll_offset: 0,
                wrap: false,
                bg: Some(ThemeToken::BgHeader.into()),
                border: None,
                title: None,
            };

            glyphst_sdk::col()
                .child_fixed(1, dheader)
                .child(UiNode::VirtualList {
                    items,
                    scroll_offset: dscroll,
                    active: right_focused,
                    empty_text: "No diff".into(),
                    bg: Some(ThemeToken::BgPanel.into()),
                    border: border_for(right_focused),
                    title: None,
                })
                .build()
        };

        glyphst_sdk::col()
            .child_fixed(1, header)
            .child(UiNode::Split {
                axis: Axis::Horizontal,
                ratios: vec![42, 58],
                children: vec![
                    left_node.with_scroll_id("commits"),
                    right_node.with_scroll_id("diff"),
                ],
            })
            .build()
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
                self.move_cursor(14, ctx);
                ActionResult::Handled
            }
            universal::NAV_PAGE_UP => {
                self.move_cursor(-14, ctx);
                ActionResult::Handled
            }
            universal::NAV_TOP => {
                match self.focus_pane {
                    FocusPane::Commits => {
                        self.selected_idx = 0;
                        self.trigger_diff_load(false, ctx);
                    }
                    FocusPane::Diff => self.diff_selected = 0,
                }
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                match self.focus_pane {
                    FocusPane::Commits => {
                        let len = self.visible_entries().len();
                        if len > 0 {
                            self.selected_idx = len - 1;
                            self.trigger_diff_load(false, ctx);
                        }
                    }
                    FocusPane::Diff => {
                        if !self.diff_rows.is_empty() {
                            self.diff_selected = self.diff_rows.len() - 1;
                        }
                    }
                }
                ActionResult::Handled
            }
            universal::NAV_RIGHT => {
                if self.focus_pane == FocusPane::Commits && !self.diff_rows.is_empty() {
                    self.focus_pane = FocusPane::Diff;
                    if self.diff_selected == 0
                        && let Some(pos) = self
                            .diff_rows
                            .iter()
                            .position(|r| matches!(r, DiffDisplayRow::HunkHeader { .. }))
                    {
                        self.diff_selected = pos;
                    }
                }
                ActionResult::Handled
            }
            universal::NAV_LEFT => {
                if self.focus_pane == FocusPane::Diff {
                    self.focus_pane = FocusPane::Commits;
                }
                ActionResult::Handled
            }
            universal::SELECT_CLEAR => {
                if self.focus_pane == FocusPane::Diff {
                    self.focus_pane = FocusPane::Commits;
                } else if !self.filter_query.is_empty() {
                    self.filter_query.clear();
                    self.selected_idx = 0;
                    self.trigger_diff_load(true, ctx);
                }
                ActionResult::Handled
            }
            universal::ITEM_OPEN | universal::ITEM_OPEN_SPLIT => {
                let target = if action.id.as_str() == universal::ITEM_OPEN_SPLIT {
                    OpenTarget::SplitHorizontal
                } else {
                    OpenTarget::SameWindow
                };
                match self.focus_pane {
                    FocusPane::Commits => {
                        let vis = self.visible_entries();
                        if let Some(entry) = vis.get(self.selected_idx) {
                            let base = self.registry.tree_uri(&self.repo_root, &entry.commit.sha);
                            let file_uri = base.join(&entry.path_at_commit);
                            ctx.open_uri(file_uri, Some("pager".into()), target);
                        }
                    }
                    FocusPane::Diff => {
                        let line = self
                            .diff_rows
                            .get(self.diff_selected)
                            .and_then(|r| r.target_line_zero_based())
                            .map(|(_, ln)| ln)
                            .unwrap_or(0);
                        let file_uri = Uri::file(self.repo_root.join(&self.rel_path));
                        ctx.open_uri_at_line(file_uri, Some("pager".into()), target, line);
                    }
                }
                ActionResult::Handled
            }
            actions::EDIT_FILE => {
                let line = if self.focus_pane == FocusPane::Diff {
                    self.diff_rows
                        .get(self.diff_selected)
                        .and_then(|r| r.target_line_zero_based())
                        .map(|(_, ln)| ln)
                        .unwrap_or(0)
                } else {
                    0
                };
                let file_uri = Uri::file(self.repo_root.join(&self.rel_path));
                ctx.open_uri_at_line(file_uri, Some("editor".into()), OpenTarget::SameWindow, line);
                ActionResult::Handled
            }
            actions::BROWSE_TREE => {
                let vis = self.visible_entries();
                let rev = vis
                    .get(self.selected_idx)
                    .map(|e| e.commit.sha.as_str())
                    .unwrap_or("HEAD");
                let tree_uri = self.registry.tree_uri(&self.repo_root, rev);
                ctx.open_uri(tree_uri, Some("files".into()), OpenTarget::SameWindow);
                ActionResult::Handled
            }
            actions::HISTORY_BLAME => {
                let vis = self.visible_entries();
                if let Some(entry) = vis.get(self.selected_idx) {
                    let abs = self.repo_root.join(&entry.path_at_commit);
                    let blame_uri = Uri::new("git", "blame", abs.to_string_lossy())
                        .with_fragment(entry.commit.sha.clone());
                    ctx.open_uri(blame_uri, Some("git-blame".into()), OpenTarget::SameWindow);
                }
                ActionResult::Handled
            }
            actions::HUNK_NEXT => {
                self.jump_hunk(true);
                ActionResult::Handled
            }
            actions::HUNK_PREV => {
                self.jump_hunk(false);
                ActionResult::Handled
            }
            universal::SEARCH_START => {
                self.open_prompt(InlinePromptKind::Search, "/", "");
                ActionResult::Handled
            }
            universal::SEARCH_NEXT => {
                self.jump_search(true, false, ctx);
                ActionResult::Handled
            }
            universal::SEARCH_PREV => {
                self.jump_search(false, false, ctx);
                ActionResult::Handled
            }
            universal::FILTER_START => {
                let existing = self.filter_query.clone();
                self.open_prompt(InlinePromptKind::Filter, "Filter commits: ", &existing);
                ActionResult::Handled
            }
            universal::ITEM_REFRESH => {
                self.request_refresh(ctx);
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn handle_scroll(
        &mut self,
        event: &glyphst_sdk::ScrollEvent,
        ctx: &mut ViewCtx,
    ) -> ActionResult {
        use glyphst_sdk::ScrollDirection;
        let dir: isize = match event.direction {
            ScrollDirection::Up => -1,
            ScrollDirection::Down => 1,
            ScrollDirection::Left | ScrollDirection::Right => return ActionResult::Ignored,
        };
        let ticks = event.ticks.max(1) as isize;
        let target_diff = match event.region() {
            Some("commits") => false,
            Some("diff") => true,
            _ => self.focus_pane == FocusPane::Diff,
        };

        if target_diff {
            if !self.diff_rows.is_empty() {
                let delta = dir * ticks * 3;
                self.diff_selected = (self.diff_selected as isize + delta)
                    .clamp(0, (self.diff_rows.len() - 1) as isize)
                    as usize;
            }
        } else {
            let len = self.visible_entries().len();
            if len > 0 {
                let next = (self.selected_idx as isize + dir * ticks)
                    .clamp(0, (len - 1) as isize) as usize;
                if next != self.selected_idx {
                    self.selected_idx = next;
                    self.trigger_diff_load(false, ctx);
                }
            }
        }
        ActionResult::Handled
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        if let ViewMessage::Custom(boxed) = msg {
            let boxed = match boxed.downcast::<HistoryLoadedMsg>() {
                Ok(loaded) => {
                    if loaded.generation != self.load_gen {
                        return;
                    }
                    self.loading = false;
                    match loaded.entries {
                        Ok(list) => self.entries = list,
                        Err(e) => ctx.set_error(e),
                    }
                    self.selected_idx = self
                        .selected_idx
                        .min(self.visible_entries().len().saturating_sub(1));
                    self.trigger_diff_load(true, ctx);
                    return;
                }
                Err(b) => b,
            };

            if let Ok(loaded) = boxed.downcast::<CommitDiffLoadedMsg>() {
                if loaded.generation != self.diff_gen {
                    return;
                }
                self.diff_loading = false;
                self.diff_title = loaded.title;
                if let Some(err) = loaded.error {
                    self.diff_files.clear();
                    self.diff_rows = vec![DiffDisplayRow::Info {
                        text: err,
                        token: ThemeToken::StatusError,
                    }];
                    self.diff_selected = 0;
                    return;
                }
                self.diff_files = loaded.diffs;
                self.diff_rows = flatten_diff_rows(&loaded.preamble, &self.diff_files);
                self.diff_selected = 0;
            }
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
            AppEvent::Custom { kind, .. } if kind == "git.changed" => {
                self.request_refresh(ctx);
            }
            _ => {}
        }
    }

    fn active_editor(&self) -> Option<&dyn EditTarget> {
        self.prompt
            .as_ref()
            .map(|p| &p.editor as &dyn EditTarget)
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
            InlinePromptKind::Search => {
                self.search_query = trimmed.to_string();
                if !self.search_query.is_empty() {
                    self.jump_search(true, true, ctx);
                }
            }
            InlinePromptKind::Filter => {
                self.filter_query = trimmed.to_string();
                self.selected_idx = 0;
                self.trigger_diff_load(true, ctx);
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

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else if max_chars <= 1 {
        "…".into()
    } else {
        let mut out: String = s.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
}
