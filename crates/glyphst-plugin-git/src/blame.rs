use crate::diff::{diff_row_to_list_row, flatten_diff_rows, DiffDisplayRow, FileDiff};
use crate::git_cli::{BlameLine, GitRunner};
use crate::vfs::RepoRegistry;
use crate::{actions, GitConfig};
use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, ActionInvocation, ActionResult, AppEvent, Axis, EditTarget, EditorRenderData, FocusId,
    KeyContext, ListRow, OpenTarget, PluginView, RenderCtx, RowElement, RowMarkStyle, StyledSpan,
    ThemeToken, UiNode, Uri, ViewCtx, ViewMessage, WindowBorderStyle,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusPane {
    Blame,
    CommitInspector,
}

struct BlameLoadedMsg {
    generation: u64,
    lines: Result<Vec<BlameLine>, String>,
}

struct CommitPreviewMsg {
    generation: u64,
    sha: String,
    title: String,
    preamble: Vec<(String, ThemeToken)>,
    diffs: Vec<FileDiff>,
    error: Option<String>,
}

/// 2-Pane Spatial Interactive Git Blame view (`git://blame/<abs-file-path>[#<rev>]`):
/// - Left (~58%, or 100% when right pane toggled with `i`): age-colored gutter bar + collapsed commit metadata + code.
/// - Right (~42%): always-live Commit Inspector showing commit message + diff for the line under cursor.
/// - Supports re-blaming parent commit (`p` -> `sha^`) with history stack (`u`/`Backspace`),
///   `e`/`Enter` jump to exact line in `EditorView`/`PagerView`, `T` browse commit tree, `H` file history!
pub struct GitBlameView {
    uri: Uri,
    repo_root: PathBuf,
    rel_path: String,
    current_rev: Option<String>,
    blame_stack: Vec<(Option<String>, String, usize)>,
    focus_id: FocusId,
    config: Arc<GitConfig>,
    runner: GitRunner,
    registry: RepoRegistry,
    edit_scheme: String,

    focus_pane: FocusPane,
    show_inspector: bool,
    lines: Vec<BlameLine>,
    loading: bool,
    load_gen: u64,
    selected_idx: usize,
    pending_jump_line: Option<usize>,

    inspector_gen: u64,
    inspector_sha: String,
    inspector_title: String,
    inspector_diffs: Vec<FileDiff>,
    inspector_rows: Vec<DiffDisplayRow>,
    inspector_selected: usize,
    inspector_loading: bool,

    search_query: String,
    search_prompt: Option<TextEditorState>,
}

impl GitBlameView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        uri: Uri,
        repo_root: PathBuf,
        rel_path: String,
        initial_rev: Option<String>,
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
            current_rev: initial_rev,
            blame_stack: Vec::new(),
            focus_id,
            config,
            runner,
            registry,
            edit_scheme: edit_scheme.to_string(),
            focus_pane: FocusPane::Blame,
            show_inspector: true,
            lines: Vec::new(),
            loading: true,
            load_gen: 0,
            selected_idx: 0,
            pending_jump_line: None,
            inspector_gen: 0,
            inspector_sha: String::new(),
            inspector_title: "Commit Inspector".into(),
            inspector_diffs: Vec::new(),
            inspector_rows: Vec::new(),
            inspector_selected: 0,
            inspector_loading: false,
            search_query: String::new(),
            search_prompt: None,
        }
    }

    pub fn request_refresh(&mut self, ctx: &mut ViewCtx) {
        self.loading = true;
        self.load_gen = self.load_gen.wrapping_add(1);
        let generation = self.load_gen;
        let runner = self.runner.clone();
        let repo = self.repo_root.clone();
        let rev = self.current_rev.clone();
        let rel = self.rel_path.clone();

        ctx.run_vfs_task(Box::new(move |_vfs| {
            Box::pin(async move {
                let lines = runner.blame_file(&repo, rev.as_deref(), &rel).await;
                ViewMessage::Custom(Box::new(BlameLoadedMsg { generation, lines }))
            })
        }));
    }

    fn trigger_inspector_load(&mut self, force: bool, ctx: &mut ViewCtx) {
        if !self.show_inspector {
            return;
        }
        let Some(bl) = self.lines.get(self.selected_idx) else {
            self.inspector_sha.clear();
            self.inspector_diffs.clear();
            self.inspector_rows.clear();
            return;
        };
        if !force && self.inspector_sha == bl.sha {
            return;
        }
        self.inspector_sha = bl.sha.clone();
        if bl.is_uncommitted {
            self.inspector_loading = false;
            self.inspector_title = "Uncommitted Working Tree".into();
            self.inspector_diffs.clear();
            self.inspector_rows = vec![
                DiffDisplayRow::Info {
                    text: "Line has uncommitted local changes.".into(),
                    token: ThemeToken::DiffAddedFg,
                },
                DiffDisplayRow::Info {
                    text: "Press `Space g s` to inspect & stage in Git Workbench.".into(),
                    token: ThemeToken::FgMuted,
                },
            ];
            self.inspector_selected = 0;
            return;
        }

        self.inspector_loading = true;
        self.inspector_gen = self.inspector_gen.wrapping_add(1);
        let generation = self.inspector_gen;
        let sha = bl.sha.clone();
        let short = bl.short_sha.clone();
        let runner = self.runner.clone();
        let repo = self.repo_root.clone();
        let rel = self.rel_path.clone();
        let ctx_lines = self.config.diff_context_lines;

        ctx.run_vfs_task(Box::new(move |_vfs| {
            Box::pin(async move {
                // Prefer file-scoped commit diff when non-empty; fall back to full commit show if renamed.
                let res = match runner.show_commit_file(&repo, &sha, &rel, ctx_lines).await {
                    Ok((pre, diffs)) if !diffs.is_empty() => Ok((pre, diffs)),
                    _ => runner.show_commit(&repo, &sha, ctx_lines).await,
                };
                match res {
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
                        ViewMessage::Custom(Box::new(CommitPreviewMsg {
                            generation,
                            sha,
                            title: format!("Commit {short}"),
                            preamble: styled_pre,
                            diffs,
                            error: None,
                        }))
                    }
                    Err(e) => ViewMessage::Custom(Box::new(CommitPreviewMsg {
                        generation,
                        sha,
                        title: format!("Commit {short}"),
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
            FocusPane::Blame => {
                if self.lines.is_empty() {
                    return;
                }
                let next = (self.selected_idx as isize + delta)
                    .clamp(0, (self.lines.len() - 1) as isize) as usize;
                if next != self.selected_idx {
                    self.selected_idx = next;
                    self.trigger_inspector_load(false, ctx);
                }
            }
            FocusPane::CommitInspector => {
                if self.inspector_rows.is_empty() {
                    return;
                }
                self.inspector_selected = (self.inspector_selected as isize + delta)
                    .clamp(0, (self.inspector_rows.len() - 1) as isize)
                    as usize;
            }
        }
    }

    fn jump_hunk(&mut self, forward: bool) {
        let hunks: Vec<usize> = self
            .inspector_rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r, DiffDisplayRow::HunkHeader { .. }).then_some(i))
            .collect();
        if hunks.is_empty() {
            return;
        }
        self.inspector_selected = if forward {
            hunks
                .iter()
                .copied()
                .find(|&i| i > self.inspector_selected)
                .unwrap_or(hunks[0])
        } else {
            hunks
                .iter()
                .copied()
                .rfind(|&i| i < self.inspector_selected)
                .unwrap_or(*hunks.last().unwrap())
        };
    }

    fn jump_search(&mut self, forward: bool, include_current: bool, ctx: &mut ViewCtx) {
        if self.search_query.is_empty() {
            ctx.set_status("No active search (press / to search)");
            return;
        }
        let q = self.search_query.to_lowercase();
        let hits: Vec<usize> = self
            .lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                (l.content.to_lowercase().contains(&q)
                    || l.author.to_lowercase().contains(&q)
                    || l.short_sha.to_lowercase().contains(&q)
                    || l.summary.to_lowercase().contains(&q))
                .then_some(i)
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
        self.trigger_inspector_load(false, ctx);
    }
}

impl PluginView for GitBlameView {
    fn view_type(&self) -> &'static str {
        "git-blame"
    }

    fn title(&self) -> String {
        let name = self.rel_path.rsplit('/').next().unwrap_or(&self.rel_path);
        match &self.current_rev {
            Some(r) => {
                let short: String = r.chars().take(7).collect();
                format!("blame:{name}@{short}")
            }
            None => format!("blame:{name}"),
        }
    }

    fn uri(&self) -> Uri {
        self.uri.clone()
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn cursor_line(&self) -> Option<usize> {
        Some(self.selected_idx)
    }

    fn jump_to_line(&mut self, line: usize) {
        if self.loading {
            self.pending_jump_line = Some(line);
        } else if !self.lines.is_empty() {
            self.selected_idx = line.min(self.lines.len() - 1);
        }
    }

    fn key_context(&self) -> KeyContext {
        let mode = if let Some(ref p) = self.search_prompt {
            if p.is_insert_like() {
                "insert"
            } else {
                "prompt"
            }
        } else {
            "normal"
        };
        KeyContext::new()
            .with("view", "git-blame")
            .with("uri.scheme", "git")
            .with("mode", mode)
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if let Some(ref p) = self.search_prompt {
            (format!("BLAME:{}", p.mode_name()), p.mode_token())
        } else {
            let lbl = match self.focus_pane {
                FocusPane::Blame => "BLAME",
                FocusPane::CommitInspector => "BLAME:DIFF",
            };
            (lbl.into(), ThemeToken::StatusWarning)
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let total = self.lines.len();
        let pos = if total == 0 { 0 } else { self.selected_idx + 1 };
        let depth = if self.blame_stack.is_empty() {
            String::new()
        } else {
            format!("depth:{}  ", self.blame_stack.len())
        };
        let hint = match self.focus_pane {
            FocusPane::Blame => "p:parent  u:back  i:panel  l:diff  e:edit  H:hist  T:tree",
            FocusPane::CommitInspector => "h:blame  ]/[:hunk  T:tree",
        };
        Some(format!("{depth}Ln {pos}/{total}  {hint}"))
    }

    fn inline_minibuffer_render(&self, focused: bool) -> Option<EditorRenderData> {
        self.search_prompt
            .as_ref()
            .map(|p| p.to_render_data(focused, Vec::new()))
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        let vis_h = ctx.viewport_height.saturating_sub(4) as usize;
        let sel = self.selected_idx.min(self.lines.len().saturating_sub(1));
        let scroll = compute_scroll(sel, vis_h);
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let rev_label = self
            .current_rev
            .as_deref()
            .map(|r| format!("@{}", truncate_str(r, 10)))
            .unwrap_or_else(|| "@WORKTREE".into());
        let header = UiNode::RichText {
            lines: vec![vec![
                StyledSpan::plain(format!(
                    " {} Blame: {}{rev_label} ",
                    glyphs::GIT_COMMIT.resolve(ctx.terminal_caps.nerd_icons),
                    self.rel_path
                ))
                .fg(ThemeToken::StatusWarning)
                .bold(),
                StyledSpan::plain(if self.blame_stack.is_empty() {
                    String::new()
                } else {
                    format!("(←{} parent hops; u to pop) ", self.blame_stack.len())
                })
                .fg(ThemeToken::AccentSecondary),
            ]],
            scroll_offset: 0,
            wrap: false,
            bg: Some(ThemeToken::BgHeader.into()),
            border: None,
            title: None,
        };

        let digits = self.lines.len().max(1).to_string().len().max(3);
        let blame_rows: Vec<ListRow> = self
            .lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let same_as_prev = i > 0 && self.lines[i - 1].sha == l.sha;
                let age_tok = age_color_token(l.is_uncommitted, now_secs, l.author_time);

                let meta_spans = if same_as_prev {
                    vec![
                        RowElement::Text(StyledSpan::plain("▎ ").fg(age_tok)),
                        RowElement::Text(
                            StyledSpan::plain(format!("{:<26}", "")).fg(ThemeToken::FgMuted),
                        ),
                    ]
                } else {
                    let author = truncate_str(&l.author, 11);
                    let age = if l.is_uncommitted {
                        "local".to_string()
                    } else {
                        format_compact_age(now_secs, l.author_time)
                    };
                    vec![
                        RowElement::Text(StyledSpan::plain("▎ ").fg(age_tok).bold()),
                        RowElement::Text(
                            StyledSpan::plain(format!("{} ", l.short_sha))
                                .fg(age_tok)
                                .bold(),
                        ),
                        RowElement::Text(
                            StyledSpan::plain(format!("{author:<11} "))
                                .fg(ThemeToken::FgSecondary),
                        ),
                        RowElement::Text(
                            StyledSpan::plain(format!("{age:>5} ")).fg(ThemeToken::FgMuted),
                        ),
                    ]
                };

                let mut elems = meta_spans;
                elems.push(RowElement::Text(
                    StyledSpan::plain(format!("{:>digits$} │ ", l.final_line))
                        .fg(ThemeToken::FgMuted),
                ));
                elems.push(RowElement::Text(
                    StyledSpan::plain(l.content.clone()).fg(ThemeToken::FgPrimary),
                ));

                ListRow::from_elements(format!("blame-{i}"), elems, i == sel, false)
            })
            .collect();

        let left_focused = ctx.focused && self.focus_pane == FocusPane::Blame;
        let right_focused = ctx.focused && self.focus_pane == FocusPane::CommitInspector;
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
            items: blame_rows,
            scroll_offset: scroll,
            active: left_focused,
            empty_text: if self.loading {
                "Running git blame...".into()
            } else {
                "No blame lines".into()
            },
            bg: Some(ThemeToken::BgPanel.into()),
            border: border_for(left_focused),
            title: None,
        };

        if !self.show_inspector {
            return glyphst_sdk::col()
                .child_fixed(1, header)
                .child(left_node)
                .build();
        }

        let right_node = if self.inspector_loading {
            UiNode::RichText {
                lines: vec![vec![
                    StyledSpan::plain(format!(" Loading {}...", self.inspector_title))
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
            let isel = self
                .inspector_selected
                .min(self.inspector_rows.len().saturating_sub(1));
            let iscroll = compute_scroll(isel, vis_h);
            let items: Vec<ListRow> = self
                .inspector_rows
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    diff_row_to_list_row(i, r, i == isel && right_focused, RowMarkStyle::None)
                })
                .collect();

            let rheader = UiNode::RichText {
                lines: vec![vec![
                    StyledSpan::plain(if right_focused { "▌ " } else { "  " })
                        .fg(if right_focused {
                            ThemeToken::AccentPrimary
                        } else {
                            ThemeToken::FgMuted
                        })
                        .bold(),
                    StyledSpan::plain(self.inspector_title.clone())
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
                .child_fixed(1, rheader)
                .child(UiNode::VirtualList {
                    items,
                    scroll_offset: iscroll,
                    active: right_focused,
                    empty_text: "Hover a blamed line to inspect its commit".into(),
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
                ratios: vec![58, 42],
                children: vec![
                    left_node.with_scroll_id("blame"),
                    right_node.with_scroll_id("inspector"),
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
                self.move_cursor(16, ctx);
                ActionResult::Handled
            }
            universal::NAV_PAGE_UP => {
                self.move_cursor(-16, ctx);
                ActionResult::Handled
            }
            universal::NAV_TOP => {
                match self.focus_pane {
                    FocusPane::Blame => {
                        self.selected_idx = 0;
                        self.trigger_inspector_load(false, ctx);
                    }
                    FocusPane::CommitInspector => self.inspector_selected = 0,
                }
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                match self.focus_pane {
                    FocusPane::Blame => {
                        if !self.lines.is_empty() {
                            self.selected_idx = self.lines.len() - 1;
                            self.trigger_inspector_load(false, ctx);
                        }
                    }
                    FocusPane::CommitInspector => {
                        if !self.inspector_rows.is_empty() {
                            self.inspector_selected = self.inspector_rows.len() - 1;
                        }
                    }
                }
                ActionResult::Handled
            }
            universal::NAV_RIGHT => {
                if self.focus_pane == FocusPane::Blame {
                    if !self.show_inspector {
                        self.show_inspector = true;
                        self.trigger_inspector_load(true, ctx);
                    }
                    if !self.inspector_rows.is_empty() {
                        self.focus_pane = FocusPane::CommitInspector;
                    }
                }
                ActionResult::Handled
            }
            universal::NAV_LEFT | universal::SELECT_CLEAR => {
                if self.focus_pane == FocusPane::CommitInspector {
                    self.focus_pane = FocusPane::Blame;
                }
                ActionResult::Handled
            }
            actions::BLAME_TOGGLE_INSPECTOR => {
                self.show_inspector = !self.show_inspector;
                if !self.show_inspector {
                    self.focus_pane = FocusPane::Blame;
                } else {
                    self.trigger_inspector_load(true, ctx);
                }
                ActionResult::Handled
            }
            actions::BLAME_PARENT => {
                let Some(bl) = self.lines.get(self.selected_idx).cloned() else {
                    return ActionResult::Handled;
                };
                if bl.is_uncommitted {
                    self.blame_stack.push((
                        self.current_rev.clone(),
                        self.rel_path.clone(),
                        self.selected_idx,
                    ));
                    self.current_rev = Some("HEAD".into());
                    self.pending_jump_line = Some(self.selected_idx);
                    self.request_refresh(ctx);
                    ctx.set_status("Blaming HEAD (u to return)");
                } else if let Some((parent_sha, parent_path)) = bl.previous {
                    let short: String = parent_sha.chars().take(7).collect();
                    self.blame_stack.push((
                        self.current_rev.clone(),
                        self.rel_path.clone(),
                        self.selected_idx,
                    ));
                    self.current_rev = Some(parent_sha);
                    self.rel_path = parent_path;
                    self.pending_jump_line = Some(bl.orig_line.saturating_sub(1));
                    self.request_refresh(ctx);
                    ctx.set_status(format!("Re-blaming parent {short} (u to return)"));
                } else {
                    ctx.set_status("Reached root commit for this line (no parent)");
                }
                ActionResult::Handled
            }
            actions::BLAME_POP => {
                if let Some((prev_rev, prev_path, prev_line)) = self.blame_stack.pop() {
                    self.current_rev = prev_rev;
                    self.rel_path = prev_path;
                    self.pending_jump_line = Some(prev_line);
                    self.request_refresh(ctx);
                    ctx.set_status("Returned to newer blame revision");
                } else {
                    ctx.set_status("Already at latest blame revision");
                }
                ActionResult::Handled
            }
            universal::ITEM_OPEN | actions::EDIT_FILE => {
                let pref = if action.id.as_str() == actions::EDIT_FILE {
                    "editor"
                } else {
                    "pager"
                };
                let line = self.selected_idx;
                if let Some(ref rev) = self.current_rev
                    && pref == "pager"
                {
                    let base = self.registry.tree_uri(&self.repo_root, rev);
                    ctx.open_uri_at_line(
                        base.join(&self.rel_path),
                        Some("pager".into()),
                        OpenTarget::SameWindow,
                        line,
                    );
                } else {
                    let file_uri = Uri::file(self.repo_root.join(&self.rel_path));
                    ctx.open_uri_at_line(
                        file_uri,
                        Some(pref.into()),
                        OpenTarget::SameWindow,
                        line,
                    );
                }
                ActionResult::Handled
            }
            actions::BROWSE_TREE => {
                let rev = self
                    .lines
                    .get(self.selected_idx)
                    .filter(|l| !l.is_uncommitted)
                    .map(|l| l.sha.as_str())
                    .or(self.current_rev.as_deref())
                    .unwrap_or("HEAD");
                let tree_uri = self.registry.tree_uri(&self.repo_root, rev);
                ctx.open_uri(tree_uri, Some("files".into()), OpenTarget::SameWindow);
                ActionResult::Handled
            }
            actions::BLAME_OPEN_HISTORY => {
                let abs = self.repo_root.join(&self.rel_path);
                let hist_uri = Uri::new("git", "history", abs.to_string_lossy());
                ctx.open_uri(hist_uri, Some("git-history".into()), OpenTarget::SameWindow);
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
                self.search_prompt =
                    Some(TextEditorState::single_line(&self.search_query, &self.edit_scheme).with_prompt("/"));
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
        let target_inspector = match event.region() {
            Some("blame") => false,
            Some("inspector") => true,
            _ => self.focus_pane == FocusPane::CommitInspector,
        };

        if target_inspector {
            if !self.inspector_rows.is_empty() {
                let delta = dir * ticks * 3;
                self.inspector_selected = (self.inspector_selected as isize + delta)
                    .clamp(0, (self.inspector_rows.len() - 1) as isize)
                    as usize;
            }
        } else if !self.lines.is_empty() {
            let next = (self.selected_idx as isize + dir * ticks)
                .clamp(0, (self.lines.len() - 1) as isize) as usize;
            if next != self.selected_idx {
                self.selected_idx = next;
                self.trigger_inspector_load(false, ctx);
            }
        }
        ActionResult::Handled
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        if let ViewMessage::Custom(boxed) = msg {
            let boxed = match boxed.downcast::<BlameLoadedMsg>() {
                Ok(loaded) => {
                    if loaded.generation != self.load_gen {
                        return;
                    }
                    self.loading = false;
                    match loaded.lines {
                        Ok(list) => self.lines = list,
                        Err(e) => ctx.set_error(e),
                    }
                    if let Some(target_line) = self.pending_jump_line.take() {
                        self.selected_idx = target_line.min(self.lines.len().saturating_sub(1));
                    } else {
                        self.selected_idx =
                            self.selected_idx.min(self.lines.len().saturating_sub(1));
                    }
                    self.trigger_inspector_load(true, ctx);
                    return;
                }
                Err(b) => b,
            };

            if let Ok(loaded) = boxed.downcast::<CommitPreviewMsg>() {
                if loaded.generation != self.inspector_gen {
                    return;
                }
                self.inspector_loading = false;
                self.inspector_sha = loaded.sha;
                self.inspector_title = loaded.title;
                if let Some(err) = loaded.error {
                    self.inspector_diffs.clear();
                    self.inspector_rows = vec![DiffDisplayRow::Info {
                        text: err,
                        token: ThemeToken::StatusError,
                    }];
                    self.inspector_selected = 0;
                    return;
                }
                self.inspector_diffs = loaded.diffs;
                self.inspector_rows = flatten_diff_rows(&loaded.preamble, &self.inspector_diffs);
                self.inspector_selected = 0;
            }
        }
    }

    fn on_event(&mut self, event: &AppEvent, _ctx: &mut ViewCtx) {
        if let AppEvent::EditSchemeChanged { scheme_id } = event {
            self.edit_scheme = scheme_id.clone();
            if let Some(ref mut p) = self.search_prompt {
                p.switch_scheme_by_id(scheme_id);
            }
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
        self.search_query = text.trim().to_string();
        if !self.search_query.is_empty() {
            self.jump_search(true, true, ctx);
        }
    }

    fn on_editor_cancelled(&mut self, _ctx: &mut ViewCtx) {
        self.search_prompt = None;
    }
}

fn age_color_token(is_uncommitted: bool, now_secs: i64, author_time: i64) -> ThemeToken {
    if is_uncommitted {
        return ThemeToken::DiffAddedFg;
    }
    let age_days = (now_secs - author_time).max(0) / 86_400;
    if age_days <= 7 {
        ThemeToken::StatusWarning
    } else if age_days <= 30 {
        ThemeToken::AccentPrimary
    } else if age_days <= 180 {
        ThemeToken::StatusInfo
    } else {
        ThemeToken::FgMuted
    }
}

fn format_compact_age(now_secs: i64, author_time: i64) -> String {
    let diff = (now_secs - author_time).max(0);
    if diff < 3600 {
        format!("{}m", (diff / 60).max(1))
    } else if diff < 86_400 {
        format!("{}h", diff / 3600)
    } else if diff < 86_400 * 30 {
        format!("{}d", diff / 86_400)
    } else if diff < 86_400 * 365 {
        format!("{}mo", diff / (86_400 * 30))
    } else {
        format!("{}y", diff / (86_400 * 365))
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
