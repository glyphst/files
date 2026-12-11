use crate::diff::{
    build_hunk_patch, build_line_range_patch, diff_row_to_list_row, flatten_diff_rows,
    DiffDisplayRow, FileDiff,
};
use crate::fetcher::RepoSummaryCache;
use crate::git_cli::{
    strip_commit_comments, BranchEntry, CommitEntry, GitRunner, RepoStatus, StashEntry, StashMode,
    StatusFile, TagEntry,
};
use crate::graph::{self, Pipe};
use crate::vfs::RepoRegistry;
use crate::{actions, tokens, GitConfig};
use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, ActionInvocation, ActionResult, AppEvent, Axis, Badge, EditTarget, EditorRenderData,
    FocusId, KeyContext, ListRow, OpenTarget, PickerItem, PickerSpec, PluginView, RenderCtx,
    RowElement, RowMarkStyle, StyledSpan, TaskOutcome, TerminalCaps, ThemeToken, TokenRef,
    TransientAction, TransientFlag, TransientSpec, UiNode, Uri, ViewCtx, ViewMessage,
    VirtualBufferSpec, VirtualSaveOutcome, WindowBorderStyle,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

static NEXT_COMMIT_BUF_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitLens {
    Status,
    Log,
    Branches,
    Stashes,
}

impl GitLens {
    fn label(self) -> &'static str {
        match self {
            Self::Status => "STATUS",
            Self::Log => "LOG",
            Self::Branches => "BRANCHES",
            Self::Stashes => "STASHES",
        }
    }

    fn key_tag(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Log => "log",
            Self::Branches => "branches",
            Self::Stashes => "stash",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusPane {
    Workbench,
    Inspector,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum SectionId {
    Conflicts,
    Staged,
    Unstaged,
    Untracked,
    Stashes,
    RecentCommits,
    LocalBranches,
    RemoteBranches,
    Tags,
}

#[derive(Debug, Clone)]
enum WorkbenchRow {
    Section {
        id: SectionId,
        title: String,
        count: usize,
        collapsed: bool,
    },
    File {
        section: SectionId,
        file: StatusFile,
    },
    Commit {
        log_index: Option<usize>,
        commit: CommitEntry,
    },
    Branch(BranchEntry),
    Tag(TagEntry),
    Stash(StashEntry),
    Hint(String),
}

impl WorkbenchRow {
    fn is_selectable(&self) -> bool {
        true
    }

    fn section_id(&self) -> Option<SectionId> {
        match self {
            Self::Section { id, .. } => Some(*id),
            Self::File { section, .. } => Some(*section),
            Self::Commit { .. } => Some(SectionId::RecentCommits),
            Self::Branch(b) => Some(if b.is_remote {
                SectionId::RemoteBranches
            } else {
                SectionId::LocalBranches
            }),
            Self::Tag(_) => Some(SectionId::Tags),
            Self::Stash(_) => Some(SectionId::Stashes),
            Self::Hint(_) => None,
        }
    }

    fn search_text(&self) -> String {
        match self {
            Self::Section { title, .. } => title.clone(),
            Self::File { file, .. } => file.path.clone(),
            Self::Commit { commit: c, .. } => {
                format!("{} {} {} {}", c.short_sha, c.author, c.refs, c.subject)
            }
            Self::Branch(b) => format!("{} {}", b.name, b.subject),
            Self::Tag(t) => format!("{} {}", t.name, t.subject),
            Self::Stash(s) => format!("{} {}", s.reference, s.message),
            Self::Hint(s) => s.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InspectorSource {
    None,
    UnstagedFile(String),
    StagedFile(String),
    UntrackedFile(String),
    ConflictFile(String),
    Commit(String),
    Stash(String),
    Branch(String),
}

#[derive(Debug, Clone)]
enum InlinePromptKind {
    QuickCommit { flags: Vec<String>, stage_all: bool },
    ConfirmStageAllAndCommit { use_editor: bool, flags: Vec<String> },
    ConfirmAmendNoEdit,
    CreateBranch,
    RenameBranch { old_name: String },
    ConfirmDeleteBranch { name: String, force: bool },
    StashPush { mode: StashMode },
    ConfirmApplyStash { reference: String },
    ConfirmPopStash { reference: String },
    DropStash { reference: String },
    RenameStash { reference: String },
    NewBranchFromStash { reference: String },
    ConfirmHardReset { target: String },
    DiscardFiles { tracked: Vec<String>, untracked: Vec<String> },
    DiscardPatch { patch: String, label: String },
    Search,
    Filter,
}

struct InlinePrompt {
    kind: InlinePromptKind,
    editor: TextEditorState,
}

struct RepoSnapshotMsg {
    generation: u64,
    status: Result<RepoStatus, String>,
    commits: Vec<CommitEntry>,
    log_commits: Vec<CommitEntry>,
    branches: Vec<BranchEntry>,
    tags: Vec<TagEntry>,
    stashes: Vec<StashEntry>,
}

struct InspectorLoadedMsg {
    generation: u64,
    source: InspectorSource,
    title: String,
    preamble: Vec<(String, ThemeToken)>,
    diffs: Vec<FileDiff>,
    error: Option<String>,
}

/// Lazygit-inspired 2-pane spatial Git client view:
/// - Left (~40%): 4 lenses (`1` Status / `2` Log & Graph / `3` Branches / `4` Stashes) with
///   1-keystroke Lazygit ergonomics (`tab` toggle stage, `a` toggle all, `c`/`C` commit, `s`/`S` stash, `d`/`D` discard/reset).
/// - Right (~60%): Always-live interactive diff/patch Inspector (`l`/`h` spatial focus switch, `]`/`[` hunk nav,
///   `v` visual line selection, `tab` toggle stage/unstage hunk/lines, `d` discard, `Enter`/`e` jump to file:line).
pub struct GitView {
    uri: Uri,
    repo_root: PathBuf,
    focus_id: FocusId,
    config: Arc<GitConfig>,
    runner: GitRunner,
    summary_cache: RepoSummaryCache,
    registry: RepoRegistry,
    edit_scheme: String,
    terminal_caps: TerminalCaps,

    lens: GitLens,
    focus_pane: FocusPane,
    collapsed: HashSet<SectionId>,

    status: RepoStatus,
    commits: Vec<CommitEntry>,
    log_commits: Vec<CommitEntry>,
    pipe_sets: Vec<Vec<Pipe>>,
    graph_enabled: bool,
    log_all_branches: bool,
    branches: Vec<BranchEntry>,
    tags: Vec<TagEntry>,
    stashes: Vec<StashEntry>,
    loading_repo: bool,
    repo_gen: u64,

    list_selected: usize,
    list_visual_anchor: Option<usize>,
    filter_query: String,
    search_query: String,

    inspector_gen: u64,
    inspector_source: InspectorSource,
    inspector_title: String,
    inspector_diffs: Vec<FileDiff>,
    inspector_rows: Vec<DiffDisplayRow>,
    inspector_selected: usize,
    inspector_visual_anchor: Option<usize>,
    inspector_loading: bool,

    prompt: Option<InlinePrompt>,
}

impl GitView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        uri: Uri,
        repo_root: PathBuf,
        initial_lens: GitLens,
        focus_id: FocusId,
        config: Arc<GitConfig>,
        runner: GitRunner,
        summary_cache: RepoSummaryCache,
        registry: RepoRegistry,
        edit_scheme: &str,
    ) -> Self {
        registry.register(&repo_root);
        Self {
            uri,
            repo_root,
            focus_id,
            config,
            runner,
            summary_cache,
            registry,
            edit_scheme: edit_scheme.to_string(),
            terminal_caps: TerminalCaps::default(),
            lens: initial_lens,
            focus_pane: FocusPane::Workbench,
            collapsed: HashSet::new(),
            status: RepoStatus::default(),
            commits: Vec::new(),
            log_commits: Vec::new(),
            pipe_sets: Vec::new(),
            graph_enabled: true,
            log_all_branches: false,
            branches: Vec::new(),
            tags: Vec::new(),
            stashes: Vec::new(),
            loading_repo: true,
            repo_gen: 0,
            list_selected: 0,
            list_visual_anchor: None,
            filter_query: String::new(),
            search_query: String::new(),
            inspector_gen: 0,
            inspector_source: InspectorSource::None,
            inspector_title: "Inspector".to_string(),
            inspector_diffs: Vec::new(),
            inspector_rows: Vec::new(),
            inspector_selected: 0,
            inspector_visual_anchor: None,
            inspector_loading: false,
            prompt: None,
        }
    }

    pub fn request_refresh(&mut self, ctx: &mut ViewCtx) {
        self.terminal_caps = ctx.terminal_caps.clone();
        self.loading_repo = true;
        self.repo_gen = self.repo_gen.wrapping_add(1);
        let generation = self.repo_gen;
        let repo = self.repo_root.clone();
        let runner = self.runner.clone();
        let cache = self.summary_cache.clone();
        let all_branches = self.log_all_branches;

        ctx.run_vfs_task(Box::new(move |_vfs| {
            Box::pin(async move {
                let status = runner.status(&repo, false).await;
                if let Ok(ref st) = status {
                    cache.update(repo.clone(), st);
                }
                let commits = runner.log_commits(&repo, 120).await.unwrap_or_default();
                let log_commits = if all_branches {
                    runner
                        .log_commits_graph(&repo, 150, true)
                        .await
                        .unwrap_or_default()
                } else {
                    commits.clone()
                };
                let branches = runner.list_branches(&repo).await.unwrap_or_default();
                let tags = runner.list_tags(&repo).await.unwrap_or_default();
                let stashes = runner.list_stashes(&repo).await.unwrap_or_default();
                ViewMessage::Custom(Box::new(RepoSnapshotMsg {
                    generation,
                    status,
                    commits,
                    log_commits,
                    branches,
                    tags,
                    stashes,
                }))
            })
        }));
    }

    fn build_workbench_rows(&self) -> Vec<WorkbenchRow> {
        let q = self.filter_query.to_lowercase();
        let matches_filter = |text: &str| q.is_empty() || text.to_lowercase().contains(&q);
        let mut rows = Vec::new();

        match self.lens {
            GitLens::Status => {
                let push_file_section =
                    |rows: &mut Vec<WorkbenchRow>, id: SectionId, title: &str, items: &[StatusFile]| {
                        let filtered: Vec<&StatusFile> =
                            items.iter().filter(|f| matches_filter(&f.path)).collect();
                        if filtered.is_empty() {
                            return;
                        }
                        let is_col = self.collapsed.contains(&id);
                        rows.push(WorkbenchRow::Section {
                            id,
                            title: title.to_string(),
                            count: filtered.len(),
                            collapsed: is_col,
                        });
                        if !is_col {
                            for f in filtered {
                                rows.push(WorkbenchRow::File {
                                    section: id,
                                    file: f.clone(),
                                });
                            }
                        }
                    };

                push_file_section(
                    &mut rows,
                    SectionId::Conflicts,
                    "Conflicts",
                    &self.status.conflicts,
                );
                push_file_section(
                    &mut rows,
                    SectionId::Staged,
                    "Staged Changes",
                    &self.status.staged,
                );
                push_file_section(
                    &mut rows,
                    SectionId::Unstaged,
                    "Unstaged Changes",
                    &self.status.unstaged,
                );
                push_file_section(
                    &mut rows,
                    SectionId::Untracked,
                    "Untracked Files",
                    &self.status.untracked,
                );

                if !self.stashes.is_empty() {
                    let filtered: Vec<&StashEntry> = self
                        .stashes
                        .iter()
                        .filter(|s| matches_filter(&s.message) || matches_filter(&s.reference))
                        .collect();
                    if !filtered.is_empty() {
                        let is_col = self.collapsed.contains(&SectionId::Stashes);
                        rows.push(WorkbenchRow::Section {
                            id: SectionId::Stashes,
                            title: "Stashes".into(),
                            count: filtered.len(),
                            collapsed: is_col,
                        });
                        if !is_col {
                            for s in filtered {
                                rows.push(WorkbenchRow::Stash(s.clone()));
                            }
                        }
                    }
                }

                if !self.commits.is_empty() {
                    let recent: Vec<&CommitEntry> = self
                        .commits
                        .iter()
                        .take(12)
                        .filter(|c| matches_filter(&c.subject) || matches_filter(&c.short_sha))
                        .collect();
                    if !recent.is_empty() {
                        let is_col = self.collapsed.contains(&SectionId::RecentCommits);
                        rows.push(WorkbenchRow::Section {
                            id: SectionId::RecentCommits,
                            title: "Recent Commits".into(),
                            count: recent.len(),
                            collapsed: is_col,
                        });
                        if !is_col {
                            for c in recent {
                                rows.push(WorkbenchRow::Commit {
                                    log_index: None,
                                    commit: c.clone(),
                                });
                            }
                        }
                    }
                }

                if rows.is_empty() {
                    rows.push(WorkbenchRow::Hint(if self.loading_repo {
                        "Loading repository status...".into()
                    } else {
                        "Working tree clean — press 2 for Log, 3 for Branches, 4 for Stashes, or T to browse HEAD"
                            .into()
                    }));
                }
            }
            GitLens::Log => {
                let use_graph = self.graph_enabled && self.filter_query.is_empty();
                for (i, c) in self.log_commits.iter().enumerate() {
                    if matches_filter(&c.subject)
                        || matches_filter(&c.short_sha)
                        || matches_filter(&c.author)
                        || matches_filter(&c.refs)
                    {
                        rows.push(WorkbenchRow::Commit {
                            log_index: use_graph.then_some(i),
                            commit: c.clone(),
                        });
                    }
                }
                if rows.is_empty() {
                    rows.push(WorkbenchRow::Hint("No commits match filter".into()));
                }
            }
            GitLens::Branches => {
                let locals: Vec<&BranchEntry> = self
                    .branches
                    .iter()
                    .filter(|b| !b.is_remote && matches_filter(&b.name))
                    .collect();
                if !locals.is_empty() {
                    let is_col = self.collapsed.contains(&SectionId::LocalBranches);
                    rows.push(WorkbenchRow::Section {
                        id: SectionId::LocalBranches,
                        title: "Local Branches".into(),
                        count: locals.len(),
                        collapsed: is_col,
                    });
                    if !is_col {
                        for b in locals {
                            rows.push(WorkbenchRow::Branch(b.clone()));
                        }
                    }
                }

                let remotes: Vec<&BranchEntry> = self
                    .branches
                    .iter()
                    .filter(|b| b.is_remote && matches_filter(&b.name))
                    .collect();
                if !remotes.is_empty() {
                    let is_col = self.collapsed.contains(&SectionId::RemoteBranches);
                    rows.push(WorkbenchRow::Section {
                        id: SectionId::RemoteBranches,
                        title: "Remote Branches".into(),
                        count: remotes.len(),
                        collapsed: is_col,
                    });
                    if !is_col {
                        for b in remotes {
                            rows.push(WorkbenchRow::Branch(b.clone()));
                        }
                    }
                }

                let tags: Vec<&TagEntry> = self
                    .tags
                    .iter()
                    .filter(|t| matches_filter(&t.name))
                    .collect();
                if !tags.is_empty() {
                    let is_col = self.collapsed.contains(&SectionId::Tags);
                    rows.push(WorkbenchRow::Section {
                        id: SectionId::Tags,
                        title: "Tags".into(),
                        count: tags.len(),
                        collapsed: is_col,
                    });
                    if !is_col {
                        for t in tags {
                            rows.push(WorkbenchRow::Tag(t.clone()));
                        }
                    }
                }

                if rows.is_empty() {
                    rows.push(WorkbenchRow::Hint("No branches or tags found".into()));
                }
            }
            GitLens::Stashes => {
                let stashes: Vec<&StashEntry> = self
                    .stashes
                    .iter()
                    .filter(|s| matches_filter(&s.message) || matches_filter(&s.reference))
                    .collect();
                for s in stashes {
                    rows.push(WorkbenchRow::Stash(s.clone()));
                }
                if rows.is_empty() {
                    rows.push(WorkbenchRow::Hint(
                        "No stashes — press s to stash all changes or S for stash options".into(),
                    ));
                }
            }
        }

        rows
    }

    fn clamp_list_selection(&mut self, rows: &[WorkbenchRow]) {
        if rows.is_empty() {
            self.list_selected = 0;
            self.list_visual_anchor = None;
        } else {
            self.list_selected = self.list_selected.min(rows.len() - 1);
        }
    }

    fn desired_inspector_source(&self, rows: &[WorkbenchRow]) -> InspectorSource {
        let Some(row) = rows.get(self.list_selected) else {
            return InspectorSource::None;
        };
        match row {
            WorkbenchRow::File { section, file } => match section {
                SectionId::Staged => InspectorSource::StagedFile(file.path.clone()),
                SectionId::Unstaged => InspectorSource::UnstagedFile(file.path.clone()),
                SectionId::Untracked => InspectorSource::UntrackedFile(file.path.clone()),
                SectionId::Conflicts => InspectorSource::ConflictFile(file.path.clone()),
                _ => InspectorSource::None,
            },
            WorkbenchRow::Commit { commit: c, .. } => InspectorSource::Commit(c.sha.clone()),
            WorkbenchRow::Stash(s) => InspectorSource::Stash(s.reference.clone()),
            WorkbenchRow::Branch(b) => InspectorSource::Branch(b.name.clone()),
            WorkbenchRow::Tag(t) => InspectorSource::Commit(t.name.clone()),
            WorkbenchRow::Section { id, .. } => match id {
                SectionId::Staged => self
                    .status
                    .staged
                    .first()
                    .map(|f| InspectorSource::StagedFile(f.path.clone()))
                    .unwrap_or(InspectorSource::None),
                SectionId::Unstaged => self
                    .status
                    .unstaged
                    .first()
                    .map(|f| InspectorSource::UnstagedFile(f.path.clone()))
                    .unwrap_or(InspectorSource::None),
                SectionId::Untracked => self
                    .status
                    .untracked
                    .first()
                    .map(|f| InspectorSource::UntrackedFile(f.path.clone()))
                    .unwrap_or(InspectorSource::None),
                SectionId::Conflicts => self
                    .status
                    .conflicts
                    .first()
                    .map(|f| InspectorSource::ConflictFile(f.path.clone()))
                    .unwrap_or(InspectorSource::None),
                SectionId::RecentCommits => self
                    .commits
                    .first()
                    .map(|c| InspectorSource::Commit(c.sha.clone()))
                    .unwrap_or(InspectorSource::None),
                SectionId::Stashes => self
                    .stashes
                    .first()
                    .map(|s| InspectorSource::Stash(s.reference.clone()))
                    .unwrap_or(InspectorSource::None),
                _ => InspectorSource::None,
            },
            WorkbenchRow::Hint(_) => InspectorSource::None,
        }
    }

    fn trigger_inspector_load(&mut self, force: bool, ctx: &mut ViewCtx) {
        let rows = self.build_workbench_rows();
        self.clamp_list_selection(&rows);
        let source = self.desired_inspector_source(&rows);
        if !force && source == self.inspector_source {
            return;
        }
        self.inspector_source = source.clone();
        self.inspector_visual_anchor = None;
        if source == InspectorSource::None {
            self.inspector_title = "Inspector".into();
            self.inspector_diffs.clear();
            self.inspector_rows.clear();
            self.inspector_selected = 0;
            self.inspector_loading = false;
            return;
        }

        self.inspector_loading = true;
        self.inspector_gen = self.inspector_gen.wrapping_add(1);
        let generation = self.inspector_gen;
        let repo = self.repo_root.clone();
        let runner = self.runner.clone();
        let ctx_lines = self.config.diff_context_lines;

        ctx.run_vfs_task(Box::new(move |_vfs| {
            Box::pin(async move {
                let (title, preamble, diffs, error) = match &source {
                    InspectorSource::UnstagedFile(p) => {
                        match runner.diff_file(&repo, p, false, ctx_lines).await {
                            Ok(d) => (format!("Unstaged: {p}"), Vec::new(), d, None),
                            Err(e) => (format!("Unstaged: {p}"), Vec::new(), Vec::new(), Some(e)),
                        }
                    }
                    InspectorSource::StagedFile(p) => {
                        match runner.diff_file(&repo, p, true, ctx_lines).await {
                            Ok(d) => (format!("Staged: {p}"), Vec::new(), d, None),
                            Err(e) => (format!("Staged: {p}"), Vec::new(), Vec::new(), Some(e)),
                        }
                    }
                    InspectorSource::ConflictFile(p) => {
                        match runner.diff_file(&repo, p, false, ctx_lines).await {
                            Ok(d) => (format!("Conflict: {p}"), Vec::new(), d, None),
                            Err(e) => (format!("Conflict: {p}"), Vec::new(), Vec::new(), Some(e)),
                        }
                    }
                    InspectorSource::UntrackedFile(p) => {
                        match runner.diff_untracked(&repo, p).await {
                            Ok(d) => (format!("Untracked: {p}"), Vec::new(), d, None),
                            Err(e) => (format!("Untracked: {p}"), Vec::new(), Vec::new(), Some(e)),
                        }
                    }
                    InspectorSource::Commit(sha) => {
                        match runner.show_commit(&repo, sha, ctx_lines).await {
                            Ok((pre, d)) => {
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
                                let short: String = sha.chars().take(10).collect();
                                (format!("Commit: {short}"), styled_pre, d, None)
                            }
                            Err(e) => (format!("Commit: {sha}"), Vec::new(), Vec::new(), Some(e)),
                        }
                    }
                    InspectorSource::Stash(r) => match runner.show_stash(&repo, r, ctx_lines).await {
                        Ok((pre, d)) => {
                            let styled_pre = pre
                                .into_iter()
                                .map(|l| (l, ThemeToken::AccentSecondary))
                                .collect();
                            (format!("Stash: {r}"), styled_pre, d, None)
                        }
                        Err(e) => (format!("Stash: {r}"), Vec::new(), Vec::new(), Some(e)),
                    },
                    InspectorSource::Branch(name) => {
                        let out = runner
                            .run_read(
                                &repo,
                                &[
                                    "log",
                                    "-n25",
                                    "--format=%h  %ar  %an  %s",
                                    name,
                                ],
                            )
                            .await;
                        match out {
                            Ok(bytes) => {
                                let mut pre = vec![(
                                    format!("Branch: {name}  (Enter to checkout, T to browse tree)"),
                                    ThemeToken::AccentPrimary,
                                )];
                                for line in String::from_utf8_lossy(&bytes).lines() {
                                    pre.push((line.to_string(), ThemeToken::FgPrimary));
                                }
                                (format!("Branch: {name}"), pre, Vec::new(), None)
                            }
                            Err(e) => (format!("Branch: {name}"), Vec::new(), Vec::new(), Some(e)),
                        }
                    }
                    InspectorSource::None => ("Inspector".into(), Vec::new(), Vec::new(), None),
                };

                ViewMessage::Custom(Box::new(InspectorLoadedMsg {
                    generation,
                    source,
                    title,
                    preamble,
                    diffs,
                    error,
                }))
            })
        }));
    }

    fn emit_repo_changed_events(&self) -> Vec<AppEvent> {
        vec![
            AppEvent::VfsInvalidated {
                uri: Uri::file(&self.repo_root),
            },
            AppEvent::Custom {
                kind: "git.changed".into(),
                payload: json!({ "repo": self.repo_root.to_string_lossy() }),
            },
        ]
    }

    fn run_mutation_job(
        &self,
        title: impl Into<String>,
        cancellable: bool,
        work: impl FnOnce(
                GitRunner,
                PathBuf,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<String, String>> + Send>,
            > + Send
            + 'static,
        ctx: &mut ViewCtx,
    ) {
        let runner = self.runner.clone();
        let repo = self.repo_root.clone();
        let events = self.emit_repo_changed_events();
        ctx.run_job(
            title,
            "git",
            cancellable,
            Box::new(move |_job_id, _flag| {
                Box::pin(async move {
                    let msg = work(runner, repo).await?;
                    Ok(ViewMessage::TaskOutcome(TaskOutcome {
                        status: Some(msg),
                        events,
                        ..Default::default()
                    }))
                })
            }),
        );
    }

    fn move_cursor(&mut self, delta: isize, ctx: &mut ViewCtx) {
        match self.focus_pane {
            FocusPane::Workbench => {
                let rows = self.build_workbench_rows();
                if rows.is_empty() {
                    return;
                }
                let mut next = (self.list_selected as isize + delta)
                    .clamp(0, (rows.len() - 1) as isize) as usize;
                let step: isize = if delta >= 0 { 1 } else { -1 };
                while !rows[next].is_selectable() {
                    let cand = next as isize + step;
                    if cand < 0 || cand >= rows.len() as isize {
                        break;
                    }
                    next = cand as usize;
                }
                if rows[next].is_selectable() && next != self.list_selected {
                    self.list_selected = next;
                    self.trigger_inspector_load(false, ctx);
                }
            }
            FocusPane::Inspector => {
                if self.inspector_rows.is_empty() {
                    return;
                }
                let next = (self.inspector_selected as isize + delta)
                    .clamp(0, (self.inspector_rows.len() - 1) as isize)
                    as usize;
                self.inspector_selected = next;
            }
        }
    }

    fn jump_hunk(&mut self, forward: bool) {
        if self.inspector_rows.is_empty() {
            return;
        }
        let hunk_indices: Vec<usize> = self
            .inspector_rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r, DiffDisplayRow::HunkHeader { .. }).then_some(i))
            .collect();
        if hunk_indices.is_empty() {
            return;
        }
        let target = if forward {
            hunk_indices
                .iter()
                .copied()
                .find(|&i| i > self.inspector_selected)
                .unwrap_or(hunk_indices[0])
        } else {
            hunk_indices
                .iter()
                .copied()
                .rfind(|&i| i < self.inspector_selected)
                .unwrap_or(*hunk_indices.last().unwrap())
        };
        self.inspector_selected = target;
    }

    fn list_visual_range(&self) -> Option<(usize, usize)> {
        let a = self.list_visual_anchor?;
        Some((a.min(self.list_selected), a.max(self.list_selected)))
    }

    fn inspector_visual_range(&self) -> Option<(usize, usize)> {
        let a = self.inspector_visual_anchor?;
        Some((
            a.min(self.inspector_selected),
            a.max(self.inspector_selected),
        ))
    }

    fn selected_workbench_files(&self, rows: &[WorkbenchRow], target_sections: &[SectionId]) -> Vec<String> {
        let range = self
            .list_visual_range()
            .unwrap_or((self.list_selected, self.list_selected));
        let mut paths = Vec::new();
        for idx in range.0..=range.1 {
            match rows.get(idx) {
                Some(WorkbenchRow::File { section, file })
                    if target_sections.contains(section) =>
                {
                    if !paths.contains(&file.path) {
                        paths.push(file.path.clone());
                    }
                }
                Some(WorkbenchRow::Section { id, .. }) if target_sections.contains(id) => {
                    let src = match id {
                        SectionId::Staged => &self.status.staged,
                        SectionId::Unstaged => &self.status.unstaged,
                        SectionId::Untracked => &self.status.untracked,
                        SectionId::Conflicts => &self.status.conflicts,
                        _ => &[][..],
                    };
                    for f in src {
                        if !paths.contains(&f.path) {
                            paths.push(f.path.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        paths
    }

    fn handle_toggle_stage(&mut self, ctx: &mut ViewCtx) {
        match self.focus_pane {
            FocusPane::Workbench => {
                let rows = self.build_workbench_rows();
                if self.list_visual_anchor.is_none() {
                    match rows.get(self.list_selected) {
                        Some(WorkbenchRow::Branch(b)) => {
                            let name = b.name.clone();
                            self.run_mutation_job(
                                format!("Checkout {name}"),
                                false,
                                move |runner, repo| {
                                    Box::pin(async move {
                                        runner
                                            .run_mutate(
                                                &repo,
                                                &["checkout".into(), name.clone()],
                                                None,
                                            )
                                            .await?;
                                        Ok(format!("Checked out {name}"))
                                    })
                                },
                                ctx,
                            );
                            return;
                        }
                        Some(WorkbenchRow::Stash(s)) => {
                            let reference = s.reference.clone();
                            let msg = format!("Apply {reference}? (y/N): ");
                            self.open_prompt(
                                InlinePromptKind::ConfirmApplyStash { reference },
                                &msg,
                                "",
                            );
                            return;
                        }
                        _ => {}
                    }
                }
                let unstaged_paths = self.selected_workbench_files(
                    &rows,
                    &[SectionId::Unstaged, SectionId::Untracked, SectionId::Conflicts],
                );
                let staged_paths = self.selected_workbench_files(&rows, &[SectionId::Staged]);
                self.list_visual_anchor = None;
                if !unstaged_paths.is_empty() {
                    let label = format!("Stage {} file(s)", unstaged_paths.len());
                    self.run_mutation_job(
                        label,
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.stage_paths(&repo, &unstaged_paths).await })
                        },
                        ctx,
                    );
                } else if !staged_paths.is_empty() {
                    let label = format!("Unstage {} file(s)", staged_paths.len());
                    self.run_mutation_job(
                        label,
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.unstage_paths(&repo, &staged_paths).await })
                        },
                        ctx,
                    );
                } else {
                    ctx.set_status("Select a file or section to toggle staging");
                }
            }
            FocusPane::Inspector => match self.inspector_source.clone() {
                InspectorSource::UntrackedFile(path) => {
                    self.inspector_visual_anchor = None;
                    self.run_mutation_job(
                        format!("Stage {path}"),
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.stage_paths(&repo, &[path]).await })
                        },
                        ctx,
                    );
                }
                InspectorSource::UnstagedFile(_) => {
                    let Some(patch) = self.build_selected_inspector_patch(false) else {
                        ctx.set_status("Move cursor to a hunk or select diff lines (`v`) to stage");
                        return;
                    };
                    self.inspector_visual_anchor = None;
                    self.run_mutation_job(
                        "Stage hunk/lines",
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.apply_patch(&repo, &patch, true, false).await })
                        },
                        ctx,
                    );
                }
                InspectorSource::StagedFile(_) => {
                    let Some(patch) = self.build_selected_inspector_patch(true) else {
                        ctx.set_status("Move cursor to a hunk or select diff lines (`v`) to unstage");
                        return;
                    };
                    self.inspector_visual_anchor = None;
                    self.run_mutation_job(
                        "Unstage hunk/lines",
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.apply_patch(&repo, &patch, true, true).await })
                        },
                        ctx,
                    );
                }
                _ => {
                    ctx.set_status("Toggle stage is available on staged, unstaged, or untracked diffs");
                }
            },
        }
    }

    fn handle_toggle_stage_all(&mut self, ctx: &mut ViewCtx) {
        let has_unstaged = !self.status.unstaged.is_empty()
            || !self.status.untracked.is_empty()
            || !self.status.conflicts.is_empty();
        if has_unstaged {
            self.run_mutation_job(
                "Stage all changes",
                false,
                |runner, repo| Box::pin(async move { runner.stage_all(&repo).await }),
                ctx,
            );
        } else if !self.status.staged.is_empty() {
            self.run_mutation_job(
                "Unstage all changes",
                false,
                |runner, repo| Box::pin(async move { runner.unstage_all(&repo).await }),
                ctx,
            );
        } else {
            ctx.set_status("Working tree clean — nothing to stage or unstage");
        }
    }

    fn start_commit_flow(&mut self, use_editor: bool, flags: Vec<String>, ctx: &mut ViewCtx) {
        let is_amend = flags.iter().any(|f| f == "--amend");
        if !is_amend && self.status.staged.is_empty() {
            if !self.status.unstaged.is_empty() || !self.status.untracked.is_empty() {
                self.open_prompt(
                    InlinePromptKind::ConfirmStageAllAndCommit { use_editor, flags },
                    "No staged changes — stage all & commit? (y/N): ",
                    "",
                );
            } else {
                ctx.set_status("Nothing to commit (working tree clean)");
            }
            return;
        }
        if use_editor {
            self.open_commit_editor("", flags, false, ctx);
        } else {
            let label = if flags.iter().any(|f| f == "--no-verify") {
                "Commit (--no-verify): "
            } else {
                "Commit: "
            };
            self.open_prompt(
                InlinePromptKind::QuickCommit {
                    flags,
                    stage_all: false,
                },
                label,
                "",
            );
        }
    }

    fn open_stash_options_menu(&self, ctx: &mut ViewCtx) {
        ctx.open_transient(
            TransientSpec::new("git.stash_options", "Git Stash Options")
                .action(TransientAction::new(
                    "a",
                    "Stash all changes",
                    actions::STASH_PUSH_ALL_PROMPT,
                ))
                .action(TransientAction::new(
                    "i",
                    "Stash all changes (keep index)",
                    actions::STASH_PUSH_KEEP_INDEX_PROMPT,
                ))
                .action(TransientAction::new(
                    "U",
                    "Stash including untracked files",
                    actions::STASH_PUSH_UNTRACKED_PROMPT,
                ))
                .action(TransientAction::new(
                    "s",
                    "Stash staged changes only",
                    actions::STASH_PUSH_STAGED_PROMPT,
                ))
                .action(TransientAction::new(
                    "u",
                    "Stash unstaged changes only",
                    actions::STASH_PUSH_UNSTAGED_PROMPT,
                )),
        );
    }

    fn open_reset_options_menu(&self, target: String, label: &str, ctx: &mut ViewCtx) {
        ctx.open_transient(
            TransientSpec::new("git.reset_options", format!("Git Reset → {label}"))
                .action(
                    TransientAction::new("s", "Soft reset (--soft, keep staged)", actions::RESET_SOFT)
                        .with_args(json!({ "target": target })),
                )
                .action(
                    TransientAction::new(
                        "m",
                        "Mixed reset (--mixed, keep worktree)",
                        actions::RESET_MIXED,
                    )
                    .with_args(json!({ "target": target })),
                )
                .action(
                    TransientAction::new(
                        "h",
                        "Hard reset (--hard, discard all)",
                        actions::RESET_HARD,
                    )
                    .with_args(json!({ "target": target }))
                    .danger(),
                ),
        );
    }

    fn handle_stage(&mut self, ctx: &mut ViewCtx) {
        match self.focus_pane {
            FocusPane::Workbench => {
                let rows = self.build_workbench_rows();
                let paths = self.selected_workbench_files(
                    &rows,
                    &[SectionId::Unstaged, SectionId::Untracked, SectionId::Conflicts],
                );
                self.list_visual_anchor = None;
                if paths.is_empty() {
                    ctx.set_status("Select unstaged or untracked file(s) to stage");
                    return;
                }
                let label = format!("Stage {} file(s)", paths.len());
                self.run_mutation_job(
                    label,
                    false,
                    move |runner, repo| Box::pin(async move { runner.stage_paths(&repo, &paths).await }),
                    ctx,
                );
            }
            FocusPane::Inspector => match self.inspector_source.clone() {
                InspectorSource::UntrackedFile(path) => {
                    self.inspector_visual_anchor = None;
                    self.run_mutation_job(
                        format!("Stage {path}"),
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.stage_paths(&repo, &[path]).await })
                        },
                        ctx,
                    );
                }
                InspectorSource::UnstagedFile(_) => {
                    let Some(patch) = self.build_selected_inspector_patch(false) else {
                        ctx.set_status("Move cursor to a hunk or select diff lines (`v`) to stage");
                        return;
                    };
                    self.inspector_visual_anchor = None;
                    self.run_mutation_job(
                        "Stage hunk/lines",
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.apply_patch(&repo, &patch, true, false).await })
                        },
                        ctx,
                    );
                }
                InspectorSource::StagedFile(_) => {
                    ctx.set_status("Already staged — press u to unstage hunk/lines");
                }
                _ => {
                    ctx.set_status("Staging is available on unstaged or untracked diffs");
                }
            },
        }
    }

    fn handle_unstage(&mut self, ctx: &mut ViewCtx) {
        match self.focus_pane {
            FocusPane::Workbench => {
                let rows = self.build_workbench_rows();
                let paths = self.selected_workbench_files(&rows, &[SectionId::Staged]);
                self.list_visual_anchor = None;
                if paths.is_empty() {
                    ctx.set_status("Select staged file(s) to unstage");
                    return;
                }
                let label = format!("Unstage {} file(s)", paths.len());
                self.run_mutation_job(
                    label,
                    false,
                    move |runner, repo| {
                        Box::pin(async move { runner.unstage_paths(&repo, &paths).await })
                    },
                    ctx,
                );
            }
            FocusPane::Inspector => match self.inspector_source {
                InspectorSource::StagedFile(_) => {
                    let Some(patch) = self.build_selected_inspector_patch(true) else {
                        ctx.set_status("Move cursor to a hunk or select diff lines (`v`) to unstage");
                        return;
                    };
                    self.inspector_visual_anchor = None;
                    self.run_mutation_job(
                        "Unstage hunk/lines",
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.apply_patch(&repo, &patch, true, true).await })
                        },
                        ctx,
                    );
                }
                _ => {
                    ctx.set_status("Unstaging is available on staged diffs");
                }
            },
        }
    }

    fn handle_discard(&mut self, ctx: &mut ViewCtx) {
        match self.focus_pane {
            FocusPane::Workbench => {
                let rows = self.build_workbench_rows();
                if let Some(WorkbenchRow::Stash(s)) = rows.get(self.list_selected) {
                    let msg = format!("Drop {}? (y/N): ", s.reference);
                    self.open_prompt(
                        InlinePromptKind::DropStash {
                            reference: s.reference.clone(),
                        },
                        &msg,
                        "",
                    );
                    return;
                }
                let tracked = self.selected_workbench_files(&rows, &[SectionId::Unstaged]);
                let untracked = self.selected_workbench_files(&rows, &[SectionId::Untracked]);
                self.list_visual_anchor = None;
                let total = tracked.len() + untracked.len();
                if total == 0 {
                    ctx.set_status("Select unstaged or untracked file(s) to discard");
                    return;
                }
                let msg = format!("DISCARD changes in {total} file(s)? (y/N): ");
                self.open_prompt(
                    InlinePromptKind::DiscardFiles { tracked, untracked },
                    &msg,
                    "",
                );
            }
            FocusPane::Inspector => match self.inspector_source.clone() {
                InspectorSource::UnstagedFile(path) => {
                    let Some(patch) = self.build_selected_inspector_patch(true) else {
                        ctx.set_status("Move cursor to a hunk or select lines (`v`) to discard");
                        return;
                    };
                    let kind = if self.inspector_visual_anchor.is_some() {
                        format!("selected lines in {path}")
                    } else {
                        format!("hunk in {path}")
                    };
                    self.inspector_visual_anchor = None;
                    let msg = format!("DISCARD {kind}? (y/N): ");
                    self.open_prompt(
                        InlinePromptKind::DiscardPatch { patch, label: kind },
                        &msg,
                        "",
                    );
                }
                InspectorSource::UntrackedFile(path) => {
                    self.inspector_visual_anchor = None;
                    let msg = format!("DELETE untracked file {path}? (y/N): ");
                    self.open_prompt(
                        InlinePromptKind::DiscardFiles {
                            tracked: Vec::new(),
                            untracked: vec![path],
                        },
                        &msg,
                        "",
                    );
                }
                _ => {
                    ctx.set_status("Discard is available on unstaged or untracked files");
                }
            },
        }
    }

    fn build_selected_inspector_patch(&self, reverse: bool) -> Option<String> {
        if let Some((lo_row, hi_row)) = self.inspector_visual_range() {
            // Find the hunk & line range covered by visual selection inside the same (file_idx, hunk_idx).
            let mut target_fh: Option<(usize, usize)> = None;
            let mut min_li: Option<usize> = None;
            let mut max_li: Option<usize> = None;
            for idx in lo_row..=hi_row {
                if let Some((fi, hi, li)) = self.inspector_rows.get(idx).and_then(|r| r.line_ref()) {
                    match target_fh {
                        None => {
                            target_fh = Some((fi, hi));
                            min_li = Some(li);
                            max_li = Some(li);
                        }
                        Some((tfi, thi)) if tfi == fi && thi == hi => {
                            min_li = Some(min_li.map_or(li, |m| m.min(li)));
                            max_li = Some(max_li.map_or(li, |m| m.max(li)));
                        }
                        _ => {}
                    }
                }
            }
            if let (Some((fi, hi)), Some(lo_li), Some(hi_li)) = (target_fh, min_li, max_li) {
                let file = self.inspector_diffs.get(fi)?;
                return build_line_range_patch(file, hi, lo_li, hi_li, reverse);
            }
            return None;
        }

        let (fi, hi) = self
            .inspector_rows
            .get(self.inspector_selected)
            .and_then(|r| r.hunk_ref())?;
        let file = self.inspector_diffs.get(fi)?;
        build_hunk_patch(file, hi)
    }

    fn open_prompt(&mut self, kind: InlinePromptKind, label: &str, initial: &str) {
        let editor = TextEditorState::single_line(initial, &self.edit_scheme).with_prompt(label);
        self.prompt = Some(InlinePrompt { kind, editor });
    }

    fn open_commit_editor(
        &self,
        initial_msg: &str,
        flags: Vec<String>,
        stage_all: bool,
        ctx: &mut ViewCtx,
    ) {
        let id = NEXT_COMMIT_BUF_ID.fetch_add(1, Ordering::Relaxed);
        let mut template = String::new();
        if !initial_msg.is_empty() {
            template.push_str(initial_msg);
            template.push_str("\n\n");
        } else {
            template.push('\n');
        }
        template.push_str("# Enter the commit message above. Lines starting with '#' are ignored.\n");
        template.push_str("# Save (Ctrl-s) to commit; quit (Ctrl-q / Alt-Q) to cancel.\n");
        template.push_str(&format!("# On branch: {}\n", self.status.branch));
        if stage_all {
            template.push_str("# Will stage all working-tree changes on save.\n");
        }
        if !flags.is_empty() {
            template.push_str(&format!("# Active flags: {}\n", flags.join(" ")));
        }
        if !self.status.staged.is_empty() {
            template.push_str("#\n# Staged changes:\n");
            for f in &self.status.staged {
                template.push_str(&format!("#   {}  {}\n", f.index_code, f.path));
            }
        }

        let repo = self.repo_root.clone();
        let runner = self.runner.clone();
        let cache = self.summary_cache.clone();
        let events = self.emit_repo_changed_events();

        ctx.open_virtual_buffer(VirtualBufferSpec {
            name: format!("git-commit-{id}.txt"),
            content: template,
            preferred_view: Some("editor".into()),
            target: OpenTarget::SplitVertical,
            ephemeral: true,
            on_save: Some(Arc::new(move |saved_text, _vfs| {
                let repo = repo.clone();
                let runner = runner.clone();
                let cache = cache.clone();
                let flags = flags.clone();
                let events = events.clone();
                Box::pin(async move {
                    let message = strip_commit_comments(&saved_text);
                    if message.is_empty() {
                        return Err("Aborting commit: empty commit message".into());
                    }
                    if stage_all {
                        runner.stage_all(&repo).await?;
                    }
                    let summary = runner.commit(&repo, Some(&message), &flags).await?;
                    if let Ok(st) = runner.status(&repo, false).await {
                        cache.update(repo.clone(), &st);
                    }
                    Ok(VirtualSaveOutcome {
                        status: Some(summary),
                        close_buffer: true,
                        events,
                    })
                })
            })),
        });
        ctx.set_status("Write commit message — Ctrl-s to commit, Ctrl-q / Alt-Q to abort");
    }

    fn open_branch_picker(&self, mode: &str, ctx: &mut ViewCtx) {
        let (title, prompt, action_id, fallback) = match mode {
            "merge" => (
                "Git Merge Branch",
                "Merge branch: ",
                actions::BRANCH_MERGE,
                None,
            ),
            "delete" => (
                "Git Delete Branch",
                "Delete branch: ",
                actions::BRANCH_DELETE,
                None,
            ),
            "force_delete" => (
                "Git Force-Delete Branch (-D)",
                "Force delete branch: ",
                actions::BRANCH_FORCE_DELETE,
                None,
            ),
            _ => (
                "Git Checkout Branch",
                "Checkout branch: ",
                actions::BRANCH_CHECKOUT,
                Some(actions::BRANCH_CREATE.into()),
            ),
        };

        let items: Vec<PickerItem> = self
            .branches
            .iter()
            .filter(|b| {
                if mode == "delete" || mode == "force_delete" {
                    !b.is_remote && !b.is_current
                } else {
                    true
                }
            })
            .map(|b| {
                let tag = if b.is_current {
                    "HEAD"
                } else if b.is_remote {
                    "remote"
                } else {
                    "local"
                };
                let detail = if b.track.is_empty() {
                    b.subject.clone()
                } else {
                    format!("{}  {}", b.track, b.subject)
                };
                PickerItem::new(
                    b.name.clone(),
                    tag,
                    detail,
                    ActionInvocation::with_args(
                        action_id,
                        json!({
                            "branch": b.name,
                            "repo": self.repo_root.to_string_lossy(),
                        }),
                    ),
                )
                .active(b.is_current)
            })
            .collect();

        ctx.open_picker(PickerSpec {
            title: title.into(),
            prompt: prompt.into(),
            placeholder: "Filter branches (Orderless, C-n/C-p, Ret)".into(),
            items,
            fallback_action: fallback,
        });
    }

    fn open_reflog_undo_picker(&self, ctx: &mut ViewCtx) {
        let runner = self.runner.clone();
        let repo = self.repo_root.clone();
        ctx.run_vfs_task(Box::new(move |_vfs| {
            Box::pin(async move {
                let entries = runner.list_reflog(&repo, 40).await.unwrap_or_default();
                if entries.is_empty() {
                    return ViewMessage::TaskOutcome(TaskOutcome {
                        status: Some("No reflog entries available to undo".into()),
                        ..Default::default()
                    });
                }
                let items: Vec<PickerItem> = entries
                    .into_iter()
                    .enumerate()
                    .map(|(idx, e)| {
                        PickerItem::new(
                            format!("{}  {}  {}", e.selector, e.short_sha, e.action),
                            if idx == 0 { "HEAD" } else { "reflog" },
                            e.subject,
                            ActionInvocation::with_args(
                                actions::REFLOG_RESET,
                                json!({
                                    "target": e.selector,
                                    "repo": repo.to_string_lossy(),
                                }),
                            ),
                        )
                        .active(idx == 0)
                    })
                    .collect();
                ViewMessage::TaskOutcome(TaskOutcome {
                    open_picker: Some(PickerSpec {
                        title: "Git Reflog Undo (safe --mixed reset)".into(),
                        prompt: "Reset HEAD to: ".into(),
                        placeholder: "Pick earlier reflog state (keeps working tree edits)".into(),
                        items,
                        fallback_action: None,
                    }),
                    ..Default::default()
                })
            })
        }));
    }

    fn open_hovered_file(&self, preferred_view: &str, target: OpenTarget, ctx: &mut ViewCtx) {
        match self.focus_pane {
            FocusPane::Workbench => {
                let rows = self.build_workbench_rows();
                if let Some(WorkbenchRow::File { file, .. }) = rows.get(self.list_selected) {
                    let uri = Uri::file(self.repo_root.join(&file.path));
                    ctx.open_uri(uri, Some(preferred_view.into()), target);
                } else if let Some(WorkbenchRow::Commit { commit: c, .. }) =
                    rows.get(self.list_selected)
                {
                    let tree_uri = self.registry.tree_uri(&self.repo_root, &c.sha);
                    ctx.open_uri(tree_uri, Some("files".into()), target);
                }
            }
            FocusPane::Inspector => {
                if let Some((fi, line_zero)) = self
                    .inspector_rows
                    .get(self.inspector_selected)
                    .and_then(|r| r.target_line_zero_based())
                    && let Some(file_diff) = self.inspector_diffs.get(fi)
                {
                    let rel = if !file_diff.new_path.is_empty() && file_diff.new_path != "/dev/null" {
                        &file_diff.new_path
                    } else {
                        &file_diff.old_path
                    };
                    let uri = Uri::file(self.repo_root.join(rel));
                    ctx.open_uri_at_line(uri, Some(preferred_view.into()), target, line_zero);
                }
            }
        }
    }

    fn open_time_travel_tree(&self, target: OpenTarget, ctx: &mut ViewCtx) {
        let rows = self.build_workbench_rows();
        let rev = match rows.get(self.list_selected) {
            Some(WorkbenchRow::Commit { commit: c, .. }) => c.sha.clone(),
            Some(WorkbenchRow::Branch(b)) => b.name.clone(),
            Some(WorkbenchRow::Tag(t)) => t.name.clone(),
            Some(WorkbenchRow::Stash(s)) => s.reference.clone(),
            _ => "HEAD".to_string(),
        };
        let tree_uri = self.registry.tree_uri(&self.repo_root, &rev);
        ctx.open_uri(tree_uri, Some("files".into()), target);
        ctx.set_status(format!("Time-travel browsing {rev} (git:// VFS)"));
    }

    fn jump_search(&mut self, forward: bool, include_current: bool, ctx: &mut ViewCtx) {
        if self.search_query.is_empty() {
            ctx.set_status("No active search (press / to search)");
            return;
        }
        let q = self.search_query.to_lowercase();
        match self.focus_pane {
            FocusPane::Workbench => {
                let rows = self.build_workbench_rows();
                let hits: Vec<usize> = rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, r)| r.search_text().to_lowercase().contains(&q).then_some(i))
                    .collect();
                if hits.is_empty() {
                    ctx.set_status(format!("Pattern not found: {}", self.search_query));
                    return;
                }
                let next = pick_next_hit(&hits, self.list_selected, forward, include_current);
                self.list_selected = next;
                self.trigger_inspector_load(false, ctx);
                ctx.set_status(format!("Match for '{}' ({} hits)", self.search_query, hits.len()));
            }
            FocusPane::Inspector => {
                let hits: Vec<usize> = self
                    .inspector_rows
                    .iter()
                    .enumerate()
                    .filter_map(|(i, r)| {
                        let txt = match r {
                            DiffDisplayRow::Info { text, .. } => text,
                            DiffDisplayRow::FileHeader { path, .. } => path,
                            DiffDisplayRow::HunkHeader { header, .. } => header,
                            DiffDisplayRow::Line { text, .. } => text,
                        };
                        txt.to_lowercase().contains(&q).then_some(i)
                    })
                    .collect();
                if hits.is_empty() {
                    ctx.set_status(format!("Pattern not found: {}", self.search_query));
                    return;
                }
                self.inspector_selected =
                    pick_next_hit(&hits, self.inspector_selected, forward, include_current);
                ctx.set_status(format!("Match for '{}' ({} hits)", self.search_query, hits.len()));
            }
        }
    }

    fn render_header_strip(&self, caps: &TerminalCaps) -> UiNode {
        let branch_icon = glyphs::GIT_BRANCH.resolve(caps.nerd_icons);
        let mut spans = vec![
            StyledSpan::plain(format!(" {branch_icon} {} ", self.status.branch))
                .fg(tokens::BRANCH)
                .bold(),
        ];
        if let Some(ref up) = self.status.upstream {
            spans.push(StyledSpan::plain(format!("⇄ {up} ")).fg(ThemeToken::FgMuted));
        }
        if self.status.ahead > 0 {
            spans.push(
                StyledSpan::plain(format!("↑{} ", self.status.ahead))
                    .fg(ThemeToken::StatusSuccess)
                    .bold(),
            );
        }
        if self.status.behind > 0 {
            spans.push(
                StyledSpan::plain(format!("↓{} ", self.status.behind))
                    .fg(ThemeToken::StatusWarning)
                    .bold(),
            );
        }
        spans.push(StyledSpan::plain("│ ").fg(ThemeToken::BorderSubtle));
        spans.push(
            StyledSpan::plain(format!("+{} ", self.status.staged.len()))
                .fg(tokens::STAGED)
                .bold(),
        );
        spans.push(
            StyledSpan::plain(format!("~{} ", self.status.unstaged.len()))
                .fg(tokens::UNSTAGED)
                .bold(),
        );
        spans.push(
            StyledSpan::plain(format!("?{} ", self.status.untracked.len()))
                .fg(tokens::UNTRACKED)
                .bold(),
        );
        if !self.status.conflicts.is_empty() {
            spans.push(
                StyledSpan::plain(format!("!{} ", self.status.conflicts.len()))
                    .fg(tokens::CONFLICT)
                    .bold(),
            );
        }
        spans.push(StyledSpan::plain("│ ").fg(ThemeToken::BorderSubtle));

        let stash_label = if self.stashes.is_empty() {
            "4:Stashes".to_string()
        } else {
            format!("4:Stashes({})", self.stashes.len())
        };
        for (lens, label) in [
            (GitLens::Status, "1:Status"),
            (GitLens::Log, "2:Log"),
            (GitLens::Branches, "3:Branches"),
            (GitLens::Stashes, stash_label.as_str()),
        ] {
            if self.lens == lens {
                spans.push(
                    StyledSpan::plain(format!(" {label} "))
                        .fg(ThemeToken::FgOnAccent)
                        .bg(ThemeToken::AccentPrimary)
                        .bold(),
                );
            } else {
                spans.push(StyledSpan::plain(format!(" {label} ")).fg(ThemeToken::FgMuted));
            }
            spans.push(StyledSpan::plain(" "));
        }

        UiNode::RichText {
            lines: vec![spans],
            scroll_offset: 0,
            wrap: false,
            bg: Some(ThemeToken::BgHeader.into()),
            border: None,
            title: None,
        }
    }

    fn format_workbench_list_row(
        &self,
        idx: usize,
        row: &WorkbenchRow,
        selected: bool,
        mark_style: RowMarkStyle,
        selected_commit_sha: Option<&str>,
        graph_style: graph::ResolvedGraphStyle,
    ) -> ListRow {
        let elements = match row {
            WorkbenchRow::Section {
                id,
                title,
                count,
                collapsed,
            } => {
                let arrow = if *collapsed { "▸" } else { "▾" };
                let color: TokenRef = match id {
                    SectionId::Conflicts => tokens::CONFLICT.into(),
                    SectionId::Staged => tokens::STAGED.into(),
                    SectionId::Unstaged => tokens::UNSTAGED.into(),
                    SectionId::Untracked => tokens::UNTRACKED.into(),
                    _ => ThemeToken::AccentSecondary.into(),
                };
                vec![
                    RowElement::Text(StyledSpan::plain(format!("{arrow} {title}")).fg(color).bold()),
                    RowElement::Spacer,
                    RowElement::Text(StyledSpan::plain(format!("({count}) ")).fg(ThemeToken::FgMuted)),
                ]
            }
            WorkbenchRow::File { section, file } => {
                let (code, tok) = match section {
                    SectionId::Conflicts => ("U".to_string(), tokens::CONFLICT),
                    SectionId::Staged => (file.index_code.to_string(), tokens::STAGED),
                    SectionId::Unstaged => (file.worktree_code.to_string(), tokens::UNSTAGED),
                    SectionId::Untracked => ("?".to_string(), tokens::UNTRACKED),
                    _ => (" ".to_string(), tokens::UNSTAGED),
                };
                let label = match &file.orig_path {
                    Some(orig) => format!("{orig} → {}", file.path),
                    None => file.path.clone(),
                };
                vec![
                    RowElement::Text(StyledSpan::plain("  ")),
                    RowElement::Badge(Badge::new(code, tok)),
                    RowElement::Text(StyledSpan::plain(label).fg(ThemeToken::FgPrimary)),
                ]
            }
            WorkbenchRow::Commit {
                log_index,
                commit: c,
            } => {
                let mut elems = Vec::new();
                if let Some(li) = log_index
                    && let Some(pipes) = self.pipe_sets.get(*li)
                {
                    // Lazygit-style layout: <short_sha> <rounded graph pipes> [refs] <subject>  <time>
                    elems.push(RowElement::Text(
                        StyledSpan::plain(format!(" {} ", c.short_sha))
                            .fg(ThemeToken::StatusWarning)
                            .bold(),
                    ));
                    let prev_sha = li
                        .checked_sub(1)
                        .and_then(|p| self.log_commits.get(p))
                        .map(|pc| pc.sha.as_str());
                    for sp in graph::render_pipe_set(pipes, selected_commit_sha, prev_sha, graph_style)
                    {
                        elems.push(RowElement::Text(sp));
                    }
                } else {
                    elems.push(RowElement::Text(StyledSpan::plain("  ")));
                    elems.push(RowElement::Icon {
                        glyph: glyphs::GIT_COMMIT,
                        fg: Some(ThemeToken::AccentPrimary.into()),
                    });
                    elems.push(RowElement::Text(
                        StyledSpan::plain(format!("{} ", c.short_sha))
                            .fg(ThemeToken::StatusWarning)
                            .bold(),
                    ));
                }
                if !c.refs.is_empty() {
                    elems.push(RowElement::Badge(Badge::new(
                        format!("[{}]", truncate_inline(&c.refs, 20)),
                        tokens::BRANCH,
                    )));
                }
                elems.push(RowElement::Text(
                    StyledSpan::plain(c.subject.clone()).fg(ThemeToken::FgPrimary),
                ));
                elems.push(RowElement::Spacer);
                elems.push(RowElement::Text(
                    StyledSpan::plain(format!("{} ", c.relative_time)).fg(ThemeToken::FgMuted),
                ));
                elems
            }
            WorkbenchRow::Branch(b) => {
                let mut elems = vec![
                    RowElement::Text(StyledSpan::plain(if b.is_current { "* " } else { "  " })
                        .fg(ThemeToken::StatusSuccess)
                        .bold()),
                    RowElement::Icon {
                        glyph: glyphs::GIT_BRANCH,
                        fg: Some(if b.is_current {
                            ThemeToken::StatusSuccess.into()
                        } else if b.is_remote {
                            ThemeToken::StatusInfo.into()
                        } else {
                            tokens::BRANCH.into()
                        }),
                    },
                    RowElement::Text(
                        StyledSpan::plain(b.name.clone())
                            .fg(if b.is_current {
                                ThemeToken::StatusSuccess
                            } else {
                                ThemeToken::FgPrimary
                            })
                            .bold(),
                    ),
                ];
                if !b.track.is_empty() {
                    elems.push(RowElement::Spacer);
                    elems.push(RowElement::Text(
                        StyledSpan::plain(format!("{} ", b.track)).fg(ThemeToken::StatusInfo),
                    ));
                }
                elems
            }
            WorkbenchRow::Tag(t) => vec![
                RowElement::Text(StyledSpan::plain("  ")),
                RowElement::Icon {
                    glyph: glyphs::GIT_TAG,
                    fg: Some(ThemeToken::StatusWarning.into()),
                },
                RowElement::Text(StyledSpan::plain(t.name.clone()).fg(ThemeToken::FgPrimary)),
                RowElement::Spacer,
                RowElement::Text(StyledSpan::plain(format!("{} ", t.short_sha)).fg(ThemeToken::FgMuted)),
            ],
            WorkbenchRow::Stash(s) => vec![
                RowElement::Text(StyledSpan::plain("  ")),
                RowElement::Icon {
                    glyph: glyphs::GIT_STASH,
                    fg: Some(ThemeToken::AccentSecondary.into()),
                },
                RowElement::Text(
                    StyledSpan::plain(format!("{} ", s.reference))
                        .fg(ThemeToken::AccentSecondary)
                        .bold(),
                ),
                RowElement::Text(StyledSpan::plain(s.message.clone()).fg(ThemeToken::FgPrimary)),
            ],
            WorkbenchRow::Hint(text) => vec![RowElement::Text(
                StyledSpan::plain(format!("  {text}"))
                    .fg(ThemeToken::FgMuted)
                    .italic(),
            )],
        };

        ListRow::from_elements(
            format!("wb-{idx}"),
            elements,
            selected,
            mark_style != RowMarkStyle::None,
        )
        .with_mark_style(mark_style)
    }
}

impl PluginView for GitView {
    fn view_type(&self) -> &'static str {
        "git"
    }

    fn title(&self) -> String {
        let name = self
            .repo_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("repo");
        format!("git:{name} ({})", self.status.branch)
    }

    fn uri(&self) -> Uri {
        self.uri.clone()
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn focused_item_uri(&self) -> Option<Uri> {
        let rows = self.build_workbench_rows();
        match rows.get(self.list_selected) {
            Some(WorkbenchRow::File { file, .. }) => Some(Uri::file(self.repo_root.join(&file.path))),
            _ => None,
        }
    }

    fn key_context(&self) -> KeyContext {
        let mut ctx = KeyContext::new()
            .with("view", "git")
            .with("uri.scheme", "git")
            .with("git.lens", self.lens.key_tag())
            .with(
                "git.pane",
                match self.focus_pane {
                    FocusPane::Workbench => "workbench",
                    FocusPane::Inspector => "inspector",
                },
            );
        if let Some(ref p) = self.prompt {
            ctx.set(
                "mode",
                if p.editor.is_insert_like() {
                    "insert"
                } else {
                    "prompt"
                },
            );
        } else {
            ctx.set("mode", "normal");
        }
        ctx
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if let Some(ref p) = self.prompt {
            (
                format!("GIT:{}", p.editor.mode_name()),
                p.editor.mode_token(),
            )
        } else if self.list_visual_anchor.is_some() || self.inspector_visual_anchor.is_some() {
            ("GIT:VISUAL".into(), ThemeToken::ModeVisual)
        } else {
            let pane = match self.focus_pane {
                FocusPane::Workbench => self.lens.label(),
                FocusPane::Inspector => "DIFF",
            };
            (format!("GIT:{pane}"), ThemeToken::AccentSecondary)
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.filter_query.is_empty() {
            parts.push(format!("filter:{}", self.filter_query));
        }
        match self.focus_pane {
            FocusPane::Workbench => match self.lens {
                GitLens::Status => {
                    parts.push(
                        "Tab:stage  a:all  c/C:commit  s/S:stash  d/D:discard/reset  p/P:pull/push"
                            .into(),
                    );
                }
                GitLens::Log => {
                    let g = if self.graph_enabled {
                        "graph:on"
                    } else {
                        "graph:off"
                    };
                    let a = if self.log_all_branches {
                        "all"
                    } else {
                        "branch"
                    };
                    parts.push(format!(
                        "[{g} {a}]  t:graph  a:all  r/R:reword  C:cherry  D:reset  T:tree"
                    ));
                }
                GitLens::Branches => {
                    parts.push(
                        "Tab/Ret:checkout  n:new  c:pick  M:merge  r:rebase  R:rename  d/D:del"
                            .into(),
                    );
                }
                GitLens::Stashes => {
                    parts.push("Tab/a:apply  p:pop  d:drop  r:rename  n:branch  T:tree".into());
                }
            },
            FocusPane::Inspector => {
                parts.push("h/Esc:back  Tab:stage  ]/[:hunk  v:lines  d:discard  e:edit".into());
            }
        }
        Some(parts.join("  "))
    }

    fn inline_minibuffer_render(&self, focused: bool) -> Option<EditorRenderData> {
        self.prompt
            .as_ref()
            .map(|p| p.editor.to_render_data(focused, Vec::new()))
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        let vis_h = ctx.viewport_height.saturating_sub(4) as usize;
        let wb_rows = self.build_workbench_rows();
        let wb_sel = self.list_selected.min(wb_rows.len().saturating_sub(1));
        let wb_scroll = compute_scroll(wb_sel, vis_h);
        let wb_vis_range = self.list_visual_range();
        let selected_commit_sha = match wb_rows.get(wb_sel) {
            Some(WorkbenchRow::Commit { commit, .. }) => Some(commit.sha.as_str()),
            _ => None,
        };
        let graph_style = self.config.graph_style.resolve(&ctx.terminal_caps);

        let left_items: Vec<ListRow> = wb_rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let mark = if wb_vis_range.is_some_and(|(lo, hi)| i >= lo && i <= hi) {
                    RowMarkStyle::VisualSelect
                } else {
                    RowMarkStyle::None
                };
                self.format_workbench_list_row(
                    i,
                    row,
                    i == wb_sel,
                    mark,
                    selected_commit_sha,
                    graph_style,
                )
            })
            .collect();

        let wb_focused = ctx.focused && self.focus_pane == FocusPane::Workbench;
        let diff_focused = ctx.focused && self.focus_pane == FocusPane::Inspector;

        let pane_border = |active: bool| match ctx.chrome.borders {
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
            items: left_items,
            scroll_offset: wb_scroll,
            active: wb_focused,
            empty_text: "Empty".into(),
            bg: Some(ThemeToken::BgPanel.into()),
            border: pane_border(wb_focused),
            title: None,
        };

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
                border: pane_border(diff_focused),
                title: None,
            }
        } else {
            let insp_sel = self
                .inspector_selected
                .min(self.inspector_rows.len().saturating_sub(1));
            let insp_scroll = compute_scroll(insp_sel, vis_h);
            let insp_vis_range = self.inspector_visual_range();
            let right_items: Vec<ListRow> = self
                .inspector_rows
                .iter()
                .enumerate()
                .map(|(i, row)| {
                    let mark = if insp_vis_range.is_some_and(|(lo, hi)| i >= lo && i <= hi) {
                        RowMarkStyle::VisualSelect
                    } else {
                        RowMarkStyle::None
                    };
                    diff_row_to_list_row(i, row, i == insp_sel && diff_focused, mark)
                })
                .collect();

            let insp_header = UiNode::RichText {
                lines: vec![vec![
                    StyledSpan::plain(if diff_focused { "▌ " } else { "  " })
                        .fg(if diff_focused {
                            ThemeToken::AccentPrimary
                        } else {
                            ThemeToken::FgMuted
                        })
                        .bold(),
                    StyledSpan::plain(self.inspector_title.clone())
                        .fg(if diff_focused {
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

            let diff_list = UiNode::VirtualList {
                items: right_items,
                scroll_offset: insp_scroll,
                active: diff_focused,
                empty_text: "No diff to display".into(),
                bg: Some(ThemeToken::BgPanel.into()),
                border: pane_border(diff_focused),
                title: None,
            };

            glyphst_sdk::col()
                .child_fixed(1, insp_header)
                .child(diff_list)
                .build()
        };

        let body = UiNode::Split {
            axis: Axis::Horizontal,
            ratios: vec![40, 60],
            children: vec![
                left_node.with_scroll_id("workbench"),
                right_node.with_scroll_id("inspector"),
            ],
        };

        glyphst_sdk::col()
            .child_fixed(1, self.render_header_strip(&ctx.terminal_caps))
            .child(body)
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
                    FocusPane::Workbench => {
                        self.list_selected = 0;
                        self.trigger_inspector_load(false, ctx);
                    }
                    FocusPane::Inspector => self.inspector_selected = 0,
                }
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                match self.focus_pane {
                    FocusPane::Workbench => {
                        let len = self.build_workbench_rows().len();
                        if len > 0 {
                            self.list_selected = len - 1;
                            self.trigger_inspector_load(false, ctx);
                        }
                    }
                    FocusPane::Inspector => {
                        if !self.inspector_rows.is_empty() {
                            self.inspector_selected = self.inspector_rows.len() - 1;
                        }
                    }
                }
                ActionResult::Handled
            }
            universal::NAV_RIGHT => {
                if self.focus_pane == FocusPane::Workbench && !self.inspector_rows.is_empty() {
                    self.focus_pane = FocusPane::Inspector;
                    self.list_visual_anchor = None;
                    // Auto-position on first hunk if currently at top
                    if self.inspector_selected == 0
                        && let Some(pos) = self
                            .inspector_rows
                            .iter()
                            .position(|r| matches!(r, DiffDisplayRow::HunkHeader { .. }))
                    {
                        self.inspector_selected = pos;
                    }
                }
                ActionResult::Handled
            }
            universal::NAV_LEFT => {
                if self.focus_pane == FocusPane::Inspector {
                    self.focus_pane = FocusPane::Workbench;
                    self.inspector_visual_anchor = None;
                }
                ActionResult::Handled
            }
            universal::SELECT_CLEAR => {
                if self.inspector_visual_anchor.is_some() {
                    self.inspector_visual_anchor = None;
                    ctx.set_status("Exited diff visual mode");
                } else if self.list_visual_anchor.is_some() {
                    self.list_visual_anchor = None;
                    ctx.set_status("Exited visual mode");
                } else if self.focus_pane == FocusPane::Inspector {
                    self.focus_pane = FocusPane::Workbench;
                } else if !self.filter_query.is_empty() {
                    self.filter_query.clear();
                    self.list_selected = 0;
                    self.trigger_inspector_load(false, ctx);
                    ctx.set_status("Cleared filter");
                }
                ActionResult::Handled
            }
            universal::ITEM_OPEN => {
                match self.focus_pane {
                    FocusPane::Workbench => {
                        let rows = self.build_workbench_rows();
                        match rows.get(self.list_selected) {
                            Some(WorkbenchRow::Section { id, .. }) => {
                                if !self.collapsed.remove(id) {
                                    self.collapsed.insert(*id);
                                }
                                self.trigger_inspector_load(false, ctx);
                            }
                            Some(WorkbenchRow::Branch(b)) => {
                                let name = b.name.clone();
                                self.run_mutation_job(
                                    format!("Checkout {name}"),
                                    false,
                                    move |runner, repo| {
                                        Box::pin(async move {
                                            runner
                                                .run_mutate(
                                                    &repo,
                                                    &["checkout".into(), name.clone()],
                                                    None,
                                                )
                                                .await?;
                                            Ok(format!("Checked out {name}"))
                                        })
                                    },
                                    ctx,
                                );
                            }
                            Some(WorkbenchRow::File { .. })
                            | Some(WorkbenchRow::Commit { .. })
                            | Some(WorkbenchRow::Stash(_))
                            | Some(WorkbenchRow::Tag(_))
                                if !self.inspector_rows.is_empty() =>
                            {
                                self.focus_pane = FocusPane::Inspector;
                                self.list_visual_anchor = None;
                                if self.inspector_selected == 0
                                    && let Some(pos) = self
                                        .inspector_rows
                                        .iter()
                                        .position(|r| matches!(r, DiffDisplayRow::HunkHeader { .. }))
                                {
                                    self.inspector_selected = pos;
                                }
                            }
                            Some(WorkbenchRow::File { .. }) => {
                                self.open_hovered_file("pager", OpenTarget::SameWindow, ctx);
                            }
                            _ => {}
                        }
                    }
                    FocusPane::Inspector => {
                        self.open_hovered_file("pager", OpenTarget::SameWindow, ctx);
                    }
                }
                ActionResult::Handled
            }
            universal::ITEM_OPEN_SPLIT => {
                self.open_hovered_file("pager", OpenTarget::SplitHorizontal, ctx);
                ActionResult::Handled
            }
            actions::EDIT_FILE => {
                self.open_hovered_file("editor", OpenTarget::SameWindow, ctx);
                ActionResult::Handled
            }
            actions::BROWSE_TREE => {
                self.open_time_travel_tree(OpenTarget::SameWindow, ctx);
                ActionResult::Handled
            }
            actions::LENS_STATUS => {
                self.lens = GitLens::Status;
                self.focus_pane = FocusPane::Workbench;
                self.list_selected = 0;
                self.list_visual_anchor = None;
                self.trigger_inspector_load(true, ctx);
                ActionResult::Handled
            }
            actions::LENS_LOG => {
                self.lens = GitLens::Log;
                self.focus_pane = FocusPane::Workbench;
                self.list_selected = 0;
                self.list_visual_anchor = None;
                self.trigger_inspector_load(true, ctx);
                ActionResult::Handled
            }
            actions::LENS_BRANCHES => {
                self.lens = GitLens::Branches;
                self.focus_pane = FocusPane::Workbench;
                self.list_selected = 0;
                self.list_visual_anchor = None;
                self.trigger_inspector_load(true, ctx);
                ActionResult::Handled
            }
            actions::LENS_STASHES => {
                self.lens = GitLens::Stashes;
                self.focus_pane = FocusPane::Workbench;
                self.list_selected = 0;
                self.list_visual_anchor = None;
                self.trigger_inspector_load(true, ctx);
                ActionResult::Handled
            }
            actions::LOG_TOGGLE_GRAPH => {
                self.graph_enabled = !self.graph_enabled;
                self.list_selected = 0;
                self.trigger_inspector_load(true, ctx);
                ctx.set_status(if self.graph_enabled {
                    "Commit graph: ON"
                } else {
                    "Commit graph: OFF"
                });
                ActionResult::Handled
            }
            actions::LOG_TOGGLE_ALL => {
                self.log_all_branches = !self.log_all_branches;
                self.request_refresh(ctx);
                ctx.set_status(if self.log_all_branches {
                    "Log scope: all branches (--all)"
                } else {
                    "Log scope: current branch"
                });
                ActionResult::Handled
            }
            actions::TOGGLE_SECTION => {
                let rows = self.build_workbench_rows();
                if let Some(sec) = rows.get(self.list_selected).and_then(|r| r.section_id()) {
                    if !self.collapsed.remove(&sec) {
                        self.collapsed.insert(sec);
                    }
                    let new_rows = self.build_workbench_rows();
                    self.clamp_list_selection(&new_rows);
                    self.trigger_inspector_load(false, ctx);
                }
                ActionResult::Handled
            }
            actions::COLLAPSE_ALL => {
                for sec in [
                    SectionId::Conflicts,
                    SectionId::Staged,
                    SectionId::Unstaged,
                    SectionId::Untracked,
                    SectionId::Stashes,
                    SectionId::RecentCommits,
                    SectionId::LocalBranches,
                    SectionId::RemoteBranches,
                    SectionId::Tags,
                ] {
                    self.collapsed.insert(sec);
                }
                let new_rows = self.build_workbench_rows();
                self.clamp_list_selection(&new_rows);
                self.trigger_inspector_load(false, ctx);
                ActionResult::Handled
            }
            actions::EXPAND_ALL => {
                self.collapsed.clear();
                self.trigger_inspector_load(false, ctx);
                ActionResult::Handled
            }
            actions::VISUAL_SELECT => {
                match self.focus_pane {
                    FocusPane::Workbench => {
                        if self.list_visual_anchor.is_some() {
                            self.list_visual_anchor = None;
                        } else {
                            self.list_visual_anchor = Some(self.list_selected);
                            ctx.set_status("Visual select files (j/k extend, Tab toggle stage, d discard)");
                        }
                    }
                    FocusPane::Inspector => {
                        if self.inspector_visual_anchor.is_some() {
                            self.inspector_visual_anchor = None;
                        } else if !self.inspector_rows.is_empty() {
                            self.inspector_visual_anchor = Some(self.inspector_selected);
                            ctx.set_status("Visual select diff lines (j/k extend, Tab toggle stage, d discard)");
                        }
                    }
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
            actions::TOGGLE_STAGE => {
                self.handle_toggle_stage(ctx);
                ActionResult::Handled
            }
            actions::TOGGLE_STAGE_ALL => {
                self.handle_toggle_stage_all(ctx);
                ActionResult::Handled
            }
            actions::STAGE => {
                self.handle_stage(ctx);
                ActionResult::Handled
            }
            actions::UNSTAGE => {
                self.handle_unstage(ctx);
                ActionResult::Handled
            }
            actions::STAGE_ALL => {
                self.run_mutation_job(
                    "Stage all changes",
                    false,
                    |runner, repo| Box::pin(async move { runner.stage_all(&repo).await }),
                    ctx,
                );
                ActionResult::Handled
            }
            actions::UNSTAGE_ALL => {
                self.run_mutation_job(
                    "Unstage all changes",
                    false,
                    |runner, repo| Box::pin(async move { runner.unstage_all(&repo).await }),
                    ctx,
                );
                ActionResult::Handled
            }
            actions::DISCARD => {
                self.handle_discard(ctx);
                ActionResult::Handled
            }
            // ---- Bottom-Docked Magit Transients ----
            actions::TRANSIENT_COMMIT => {
                ctx.open_transient(
                    TransientSpec::new("git.commit", "Git Commit")
                        .flag(TransientFlag::new("-a", "--all", "Stage all tracked modifications"))
                        .flag(TransientFlag::new("-s", "--signoff", "Add Signed-off-by trailer"))
                        .flag(TransientFlag::new("-n", "--no-verify", "Bypass commit hooks"))
                        .action(TransientAction::new(
                            "c",
                            "Commit (Split Editor beside diff)",
                            actions::COMMIT_EDITOR,
                        ))
                        .action(TransientAction::new(
                            "q",
                            "Quick Commit (Minibuffer)",
                            actions::COMMIT_QUICK,
                        ))
                        .action(TransientAction::new(
                            "a",
                            "Amend HEAD (Split Editor)",
                            actions::COMMIT_AMEND,
                        ))
                        .action(TransientAction::new(
                            "e",
                            "Extend HEAD (--amend --no-edit)",
                            actions::COMMIT_EXTEND,
                        ))
                        .action(TransientAction::new(
                            "w",
                            "Reword HEAD (Split Editor)",
                            actions::COMMIT_REWORD,
                        )),
                );
                ActionResult::Handled
            }
            actions::TRANSIENT_BRANCH => {
                ctx.open_transient(
                    TransientSpec::new("git.branch", "Git Branch")
                        .action(TransientAction::new(
                            "b",
                            "Checkout branch (Orderless)",
                            actions::BRANCH_PICKER_CHECKOUT,
                        ))
                        .action(TransientAction::new(
                            "c",
                            "Create & checkout branch",
                            actions::BRANCH_CREATE_PROMPT,
                        ))
                        .action(TransientAction::new(
                            "r",
                            "Rename current branch",
                            actions::BRANCH_RENAME_PROMPT,
                        ))
                        .action(TransientAction::new(
                            "m",
                            "Merge branch (Orderless)",
                            actions::BRANCH_PICKER_MERGE,
                        ))
                        .action(
                            TransientAction::new(
                                "d",
                                "Delete branch (Orderless)",
                                actions::BRANCH_PICKER_DELETE,
                            )
                            .danger(),
                        )
                        .action(
                            TransientAction::new(
                                "D",
                                "Force delete branch (-D)",
                                actions::BRANCH_PICKER_FORCE_DELETE,
                            )
                            .danger(),
                        ),
                );
                ActionResult::Handled
            }
            actions::TRANSIENT_FETCH => {
                ctx.open_transient(
                    TransientSpec::new("git.fetch", "Git Fetch")
                        .flag(TransientFlag::new("-p", "--prune", "Prune deleted remote refs"))
                        .flag(TransientFlag::new("-a", "--all", "Fetch all remotes"))
                        .flag(TransientFlag::new("-t", "--tags", "Fetch all tags"))
                        .action(TransientAction::new("f", "Fetch remote", actions::FETCH_RUN)),
                );
                ActionResult::Handled
            }
            actions::TRANSIENT_PULL => {
                ctx.open_transient(
                    TransientSpec::new("git.pull", "Git Pull")
                        .flag(TransientFlag::new("-r", "--rebase", "Rebase onto upstream"))
                        .flag(TransientFlag::new("-a", "--autostash", "Auto-stash dirty worktree"))
                        .action(TransientAction::new("F", "Pull upstream", actions::PULL_RUN)),
                );
                ActionResult::Handled
            }
            actions::TRANSIENT_PUSH => {
                ctx.open_transient(
                    TransientSpec::new("git.push", "Git Push")
                        .flag(TransientFlag::new(
                            "-f",
                            "--force-with-lease",
                            "Safe force push (lease check)",
                        ))
                        .flag(TransientFlag::new(
                            "-u",
                            "--set-upstream",
                            "Track remote upstream",
                        ))
                        .flag(TransientFlag::new("-t", "--tags", "Push tags"))
                        .action(TransientAction::new("P", "Push to remote", actions::PUSH_RUN)),
                );
                ActionResult::Handled
            }
            actions::TRANSIENT_STASH => {
                ctx.open_transient(
                    TransientSpec::new("git.stash", "Git Stash")
                        .flag(TransientFlag::new(
                            "-u",
                            "--include-untracked",
                            "Include untracked files",
                        ))
                        .flag(TransientFlag::new("-k", "--keep-index", "Keep staged changes"))
                        .action(TransientAction::new(
                            "z",
                            "Push stash (with message)",
                            actions::STASH_PUSH_PROMPT,
                        ))
                        .action(TransientAction::new("p", "Pop stash", actions::STASH_POP))
                        .action(TransientAction::new("a", "Apply stash", actions::STASH_APPLY))
                        .action(
                            TransientAction::new("d", "Drop stash", actions::STASH_DROP).danger(),
                        ),
                );
                ActionResult::Handled
            }
            // ---- Commit Actions (Lazygit 1-keystroke flow) ----
            actions::COMMIT_EDITOR => {
                let flags = extract_flags(&action.args);
                self.start_commit_flow(true, flags, ctx);
                ActionResult::Handled
            }
            actions::COMMIT_QUICK => {
                let flags = extract_flags(&action.args);
                self.start_commit_flow(false, flags, ctx);
                ActionResult::Handled
            }
            actions::COMMIT_NO_HOOKS => {
                self.start_commit_flow(false, vec!["--no-verify".into()], ctx);
                ActionResult::Handled
            }
            actions::COMMIT_AMEND => {
                if self.commits.is_empty() {
                    ctx.set_status("No commit to amend");
                    return ActionResult::Handled;
                }
                self.open_prompt(
                    InlinePromptKind::ConfirmAmendNoEdit,
                    "Amend last commit with staged changes (--amend --no-edit)? (y/N): ",
                    "",
                );
                ActionResult::Handled
            }
            actions::COMMIT_REWORD_PROMPT => {
                let head_msg = self
                    .commits
                    .first()
                    .map(|c| c.subject.clone())
                    .unwrap_or_default();
                self.open_prompt(
                    InlinePromptKind::QuickCommit {
                        flags: vec!["--amend".into(), "--only".into()],
                        stage_all: false,
                    },
                    "Reword HEAD: ",
                    &head_msg,
                );
                ActionResult::Handled
            }
            actions::COMMIT_REWORD => {
                let mut flags = extract_flags(&action.args);
                if !flags.iter().any(|f| f == "--amend") {
                    flags.push("--amend".into());
                }
                flags.push("--only".into());
                let head_msg = self
                    .commits
                    .first()
                    .map(|c| c.subject.clone())
                    .unwrap_or_default();
                self.open_commit_editor(&head_msg, flags, false, ctx);
                ActionResult::Handled
            }
            actions::COMMIT_EXTEND => {
                let mut flags = extract_flags(&action.args);
                if !flags.iter().any(|f| f == "--amend") {
                    flags.push("--amend".into());
                }
                if !flags.iter().any(|f| f == "--no-edit") {
                    flags.push("--no-edit".into());
                }
                self.run_mutation_job(
                    "Extend HEAD commit",
                    false,
                    move |runner, repo| Box::pin(async move { runner.commit(&repo, None, &flags).await }),
                    ctx,
                );
                ActionResult::Handled
            }
            actions::CHERRY_PICK => {
                let rows = self.build_workbench_rows();
                if let Some(WorkbenchRow::Commit { commit, .. }) = rows.get(self.list_selected) {
                    let sha = commit.sha.clone();
                    let short = commit.short_sha.clone();
                    self.run_mutation_job(
                        format!("Cherry-pick {short}"),
                        false,
                        move |runner, repo| Box::pin(async move { runner.cherry_pick(&repo, &sha).await }),
                        ctx,
                    );
                } else {
                    ctx.set_status("Select a commit to cherry-pick");
                }
                ActionResult::Handled
            }
            actions::REVERT_COMMIT => {
                let rows = self.build_workbench_rows();
                if let Some(WorkbenchRow::Commit { commit, .. }) = rows.get(self.list_selected) {
                    let sha = commit.sha.clone();
                    let short = commit.short_sha.clone();
                    self.run_mutation_job(
                        format!("Revert {short}"),
                        false,
                        move |runner, repo| Box::pin(async move { runner.revert_commit(&repo, &sha).await }),
                        ctx,
                    );
                } else {
                    ctx.set_status("Select a commit to revert");
                }
                ActionResult::Handled
            }
            actions::RESET_OPTIONS_MENU => {
                let rows = self.build_workbench_rows();
                let (target, label) = match rows.get(self.list_selected) {
                    Some(WorkbenchRow::Commit { commit, .. }) => {
                        (commit.sha.clone(), commit.short_sha.clone())
                    }
                    _ => ("HEAD".to_string(), "HEAD".to_string()),
                };
                self.open_reset_options_menu(target, &label, ctx);
                ActionResult::Handled
            }
            actions::RESET_SOFT | actions::RESET_MIXED | actions::RESET_HARD => {
                let target = action
                    .args
                    .get("target")
                    .and_then(Value::as_str)
                    .unwrap_or("HEAD")
                    .to_string();
                if action.id.as_str() == actions::RESET_HARD {
                    let short = target.chars().take(8).collect::<String>();
                    self.open_prompt(
                        InlinePromptKind::ConfirmHardReset { target },
                        &format!("HARD reset to {short} (discards all changes)? (y/N): "),
                        "",
                    );
                    return ActionResult::Handled;
                }
                let mode = if action.id.as_str() == actions::RESET_SOFT {
                    "--soft"
                } else {
                    "--mixed"
                };
                self.run_mutation_job(
                    format!("Git reset {mode} {target}"),
                    false,
                    move |runner, repo| {
                        Box::pin(async move { runner.reset_to(&repo, &target, mode).await })
                    },
                    ctx,
                );
                ActionResult::Handled
            }
            // ---- Branch Actions ----
            actions::BRANCH_PICKER_CHECKOUT => {
                self.open_branch_picker("checkout", ctx);
                ActionResult::Handled
            }
            actions::BRANCH_PICKER_MERGE => {
                let rows = self.build_workbench_rows();
                if let Some(WorkbenchRow::Branch(b)) = rows.get(self.list_selected) {
                    if b.is_current {
                        ctx.set_status("Cannot merge current branch into itself");
                    } else {
                        let name = b.name.clone();
                        self.run_mutation_job(
                            format!("Merge {name}"),
                            false,
                            move |runner, repo| {
                                Box::pin(async move { runner.merge_branch(&repo, &name).await })
                            },
                            ctx,
                        );
                    }
                } else {
                    self.open_branch_picker("merge", ctx);
                }
                ActionResult::Handled
            }
            actions::BRANCH_REBASE_HOVERED => {
                let rows = self.build_workbench_rows();
                if let Some(WorkbenchRow::Branch(b)) = rows.get(self.list_selected) {
                    if b.is_current {
                        ctx.set_status("Already on this branch");
                    } else {
                        let name = b.name.clone();
                        self.run_mutation_job(
                            format!("Rebase onto {name}"),
                            false,
                            move |runner, repo| {
                                Box::pin(async move { runner.rebase_onto(&repo, &name).await })
                            },
                            ctx,
                        );
                    }
                } else {
                    ctx.set_status("Select a branch to rebase onto");
                }
                ActionResult::Handled
            }
            actions::BRANCH_PICKER_DELETE | actions::BRANCH_PICKER_FORCE_DELETE => {
                let force = action.id.as_str() == actions::BRANCH_PICKER_FORCE_DELETE;
                let rows = self.build_workbench_rows();
                if let Some(WorkbenchRow::Branch(b)) = rows.get(self.list_selected) {
                    if b.is_current {
                        ctx.set_status("Cannot delete the currently checked-out branch");
                    } else if b.is_remote {
                        ctx.set_status("Switch to a local branch to delete");
                    } else {
                        let name = b.name.clone();
                        let flag = if force { "-D" } else { "-d" };
                        self.open_prompt(
                            InlinePromptKind::ConfirmDeleteBranch {
                                name: name.clone(),
                                force,
                            },
                            &format!("Delete branch '{name}' ({flag})? (y/N): "),
                            "",
                        );
                    }
                } else {
                    self.open_branch_picker(if force { "force_delete" } else { "delete" }, ctx);
                }
                ActionResult::Handled
            }
            actions::BRANCH_CREATE_PROMPT => {
                self.open_prompt(InlinePromptKind::CreateBranch, "New branch: ", "");
                ActionResult::Handled
            }
            actions::BRANCH_RENAME_PROMPT => {
                let rows = self.build_workbench_rows();
                let target = match rows.get(self.list_selected) {
                    Some(WorkbenchRow::Branch(b)) if !b.is_remote => b.name.clone(),
                    _ => self.status.branch.clone(),
                };
                self.open_prompt(
                    InlinePromptKind::RenameBranch {
                        old_name: target.clone(),
                    },
                    "Rename branch: ",
                    &target,
                );
                ActionResult::Handled
            }
            // ---- Fetch / Pull / Push / Stash Actions ----
            actions::FETCH_RUN => {
                let flags = extract_flags(&action.args);
                self.run_mutation_job(
                    "Git Fetch",
                    true,
                    move |runner, repo| {
                        Box::pin(async move {
                            let mut args = vec!["fetch".to_string()];
                            args.extend(flags);
                            let out = runner.run_mutate(&repo, &args, None).await?;
                            Ok(if out.is_empty() {
                                "Fetch complete".into()
                            } else {
                                out
                            })
                        })
                    },
                    ctx,
                );
                ActionResult::Handled
            }
            actions::PULL_RUN => {
                let flags = extract_flags(&action.args);
                self.run_mutation_job(
                    "Git Pull",
                    true,
                    move |runner, repo| {
                        Box::pin(async move {
                            let mut args = vec!["pull".to_string()];
                            args.extend(flags);
                            let out = runner.run_mutate(&repo, &args, None).await?;
                            Ok(if out.is_empty() {
                                "Pull complete".into()
                            } else {
                                out
                            })
                        })
                    },
                    ctx,
                );
                ActionResult::Handled
            }
            actions::PUSH_RUN => {
                let flags = extract_flags(&action.args);
                let branch = self.status.branch.clone();
                let has_upstream = self.status.upstream.is_some();
                self.run_mutation_job(
                    "Git Push",
                    true,
                    move |runner, repo| {
                        Box::pin(async move {
                            let mut args = vec!["push".to_string()];
                            let setting_up = flags.iter().any(|f| f == "--set-upstream");
                            args.extend(flags);
                            if setting_up && !has_upstream && !branch.is_empty() {
                                args.push("origin".into());
                                args.push(branch);
                            }
                            let out = runner.run_mutate(&repo, &args, None).await?;
                            Ok(if out.is_empty() {
                                "Push complete".into()
                            } else {
                                out
                            })
                        })
                    },
                    ctx,
                );
                ActionResult::Handled
            }
            actions::STASH_OPTIONS_MENU => {
                self.open_stash_options_menu(ctx);
                ActionResult::Handled
            }
            actions::STASH_PUSH_PROMPT | actions::STASH_PUSH_ALL_PROMPT => {
                self.open_prompt(
                    InlinePromptKind::StashPush {
                        mode: StashMode::All,
                    },
                    "Stash all (message optional): ",
                    "",
                );
                ActionResult::Handled
            }
            actions::STASH_PUSH_KEEP_INDEX_PROMPT => {
                self.open_prompt(
                    InlinePromptKind::StashPush {
                        mode: StashMode::KeepIndex,
                    },
                    "Stash keep-index (message optional): ",
                    "",
                );
                ActionResult::Handled
            }
            actions::STASH_PUSH_UNTRACKED_PROMPT => {
                self.open_prompt(
                    InlinePromptKind::StashPush {
                        mode: StashMode::IncludeUntracked,
                    },
                    "Stash +untracked (message optional): ",
                    "",
                );
                ActionResult::Handled
            }
            actions::STASH_PUSH_STAGED_PROMPT => {
                self.open_prompt(
                    InlinePromptKind::StashPush {
                        mode: StashMode::Staged,
                    },
                    "Stash staged only (message optional): ",
                    "",
                );
                ActionResult::Handled
            }
            actions::STASH_PUSH_UNSTAGED_PROMPT => {
                self.open_prompt(
                    InlinePromptKind::StashPush {
                        mode: StashMode::Unstaged,
                    },
                    "Stash unstaged only (message optional): ",
                    "",
                );
                ActionResult::Handled
            }
            actions::STASH_POP | actions::STASH_APPLY | actions::STASH_DROP => {
                let rows = self.build_workbench_rows();
                let Some(reference) = (match rows.get(self.list_selected) {
                    Some(WorkbenchRow::Stash(s)) => Some(s.reference.clone()),
                    _ => self.stashes.first().map(|s| s.reference.clone()),
                }) else {
                    ctx.set_status("No stash entries available");
                    return ActionResult::Handled;
                };
                match action.id.as_str() {
                    actions::STASH_DROP => {
                        let msg = format!("Drop {reference}? (y/N): ");
                        self.open_prompt(InlinePromptKind::DropStash { reference }, &msg, "");
                    }
                    actions::STASH_POP => {
                        let msg = format!("Pop {reference}? (y/N): ");
                        self.open_prompt(
                            InlinePromptKind::ConfirmPopStash { reference },
                            &msg,
                            "",
                        );
                    }
                    _ => {
                        let msg = format!("Apply {reference}? (y/N): ");
                        self.open_prompt(
                            InlinePromptKind::ConfirmApplyStash { reference },
                            &msg,
                            "",
                        );
                    }
                }
                ActionResult::Handled
            }
            actions::STASH_RENAME_PROMPT => {
                let rows = self.build_workbench_rows();
                let Some((reference, cur_msg)) = (match rows.get(self.list_selected) {
                    Some(WorkbenchRow::Stash(s)) => Some((s.reference.clone(), s.message.clone())),
                    _ => self
                        .stashes
                        .first()
                        .map(|s| (s.reference.clone(), s.message.clone())),
                }) else {
                    ctx.set_status("No stash selected to rename");
                    return ActionResult::Handled;
                };
                self.open_prompt(
                    InlinePromptKind::RenameStash { reference },
                    "Rename stash: ",
                    &cur_msg,
                );
                ActionResult::Handled
            }
            actions::STASH_BRANCH_PROMPT => {
                let rows = self.build_workbench_rows();
                let Some(reference) = (match rows.get(self.list_selected) {
                    Some(WorkbenchRow::Stash(s)) => Some(s.reference.clone()),
                    _ => self.stashes.first().map(|s| s.reference.clone()),
                }) else {
                    ctx.set_status("No stash selected");
                    return ActionResult::Handled;
                };
                self.open_prompt(
                    InlinePromptKind::NewBranchFromStash { reference },
                    "New branch from stash: ",
                    "",
                );
                ActionResult::Handled
            }
            actions::REFLOG_UNDO => {
                self.open_reflog_undo_picker(ctx);
                ActionResult::Handled
            }
            actions::PROCESS_LOG => {
                ctx.open_scratch_buffer(
                    "git-process-log.txt",
                    self.runner.process_log.format_log(),
                    None,
                    OpenTarget::SplitVertical,
                );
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
                self.open_prompt(InlinePromptKind::Filter, "Git filter: ", &existing);
                ActionResult::Handled
            }
            universal::ITEM_REFRESH => {
                self.request_refresh(ctx);
                ctx.set_status("Refreshed Git status");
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
            Some("workbench") => false,
            Some("inspector") => true,
            _ => self.focus_pane == FocusPane::Inspector,
        };

        if target_inspector {
            if !self.inspector_rows.is_empty() {
                let delta = dir * ticks * 3;
                self.inspector_selected = (self.inspector_selected as isize + delta)
                    .clamp(0, (self.inspector_rows.len() - 1) as isize)
                    as usize;
            }
            return ActionResult::Handled;
        }

        let rows = self.build_workbench_rows();
        if !rows.is_empty() {
            let delta = dir * ticks;
            let mut next = (self.list_selected as isize + delta)
                .clamp(0, (rows.len() - 1) as isize) as usize;
            while !rows[next].is_selectable() {
                let cand = next as isize + dir;
                if cand < 0 || cand >= rows.len() as isize {
                    break;
                }
                next = cand as usize;
            }
            if rows[next].is_selectable() && next != self.list_selected {
                self.list_selected = next;
                self.trigger_inspector_load(false, ctx);
            }
        }
        ActionResult::Handled
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        if let ViewMessage::Custom(boxed) = msg {
            let boxed = match boxed.downcast::<RepoSnapshotMsg>() {
                Ok(snap) => {
                    if snap.generation != self.repo_gen {
                        return;
                    }
                    self.loading_repo = false;
                    match snap.status {
                        Ok(st) => self.status = st,
                        Err(e) => ctx.set_error(e),
                    }
                    self.commits = snap.commits;
                    self.log_commits = snap.log_commits;
                    self.pipe_sets = graph::compute_pipe_sets(&self.log_commits);
                    self.branches = snap.branches;
                    self.tags = snap.tags;
                    self.stashes = snap.stashes;
                    let rows = self.build_workbench_rows();
                    self.clamp_list_selection(&rows);
                    self.trigger_inspector_load(true, ctx);
                    return;
                }
                Err(b) => b,
            };

            if let Ok(loaded) = boxed.downcast::<InspectorLoadedMsg>() {
                if loaded.generation != self.inspector_gen {
                    return;
                }
                self.inspector_loading = false;
                self.inspector_source = loaded.source;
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
                if self.inspector_rows.is_empty() {
                    self.inspector_rows.push(DiffDisplayRow::Info {
                        text: "  (no changes)".into(),
                        token: ThemeToken::FgMuted,
                    });
                }
                self.inspector_selected = self
                    .inspector_selected
                    .min(self.inspector_rows.len().saturating_sub(1));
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
            AppEvent::BufferSaved { uri } => {
                if uri
                    .as_file_path()
                    .is_some_and(|p| p.starts_with(&self.repo_root))
                {
                    self.request_refresh(ctx);
                }
            }
            AppEvent::VfsInvalidated { uri } => {
                if uri
                    .as_file_path()
                    .is_some_and(|p| p.starts_with(&self.repo_root) || self.repo_root.starts_with(&p))
                {
                    self.request_refresh(ctx);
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
            InlinePromptKind::QuickCommit { flags, stage_all } => {
                if trimmed.is_empty() {
                    ctx.set_status("Commit cancelled (empty message)");
                    return;
                }
                let msg = trimmed.to_string();
                self.run_mutation_job(
                    "Git Commit",
                    false,
                    move |runner, repo| {
                        Box::pin(async move {
                            if stage_all {
                                runner.stage_all(&repo).await?;
                            }
                            runner.commit(&repo, Some(&msg), &flags).await
                        })
                    },
                    ctx,
                );
            }
            InlinePromptKind::ConfirmStageAllAndCommit { use_editor, flags } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    if use_editor {
                        self.open_commit_editor("", flags, true, ctx);
                    } else {
                        let label = if flags.iter().any(|f| f == "--no-verify") {
                            "Commit all (--no-verify): "
                        } else {
                            "Commit all: "
                        };
                        self.open_prompt(
                            InlinePromptKind::QuickCommit {
                                flags,
                                stage_all: true,
                            },
                            label,
                            "",
                        );
                    }
                } else {
                    ctx.set_status("Commit cancelled");
                }
            }
            InlinePromptKind::ConfirmAmendNoEdit => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    self.run_mutation_job(
                        "Amend HEAD commit",
                        false,
                        |runner, repo| {
                            Box::pin(async move {
                                runner
                                    .commit(
                                        &repo,
                                        None,
                                        &["--amend".into(), "--no-edit".into()],
                                    )
                                    .await
                            })
                        },
                        ctx,
                    );
                } else {
                    ctx.set_status("Amend cancelled");
                }
            }
            InlinePromptKind::CreateBranch => {
                if trimmed.is_empty() {
                    ctx.set_status("Branch creation cancelled");
                    return;
                }
                let name = trimmed.to_string();
                self.run_mutation_job(
                    format!("Create branch {name}"),
                    false,
                    move |runner, repo| {
                        Box::pin(async move {
                            runner
                                .run_mutate(
                                    &repo,
                                    &["checkout".into(), "-b".into(), name.clone()],
                                    None,
                                )
                                .await?;
                            Ok(format!("Created & checked out {name}"))
                        })
                    },
                    ctx,
                );
            }
            InlinePromptKind::RenameBranch { old_name } => {
                if trimmed.is_empty() || trimmed == old_name {
                    ctx.set_status("Branch rename cancelled");
                    return;
                }
                let new_name = trimmed.to_string();
                self.run_mutation_job(
                    format!("Rename branch {old_name} -> {new_name}"),
                    false,
                    move |runner, repo| {
                        Box::pin(async move {
                            runner
                                .run_mutate(
                                    &repo,
                                    &["branch".into(), "-m".into(), old_name, new_name.clone()],
                                    None,
                                )
                                .await?;
                            Ok(format!("Renamed branch to {new_name}"))
                        })
                    },
                    ctx,
                );
            }
            InlinePromptKind::ConfirmDeleteBranch { name, force } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    let flag = if force { "-D" } else { "-d" };
                    self.run_mutation_job(
                        format!("Delete branch {name}"),
                        false,
                        move |runner, repo| {
                            Box::pin(async move {
                                runner
                                    .run_mutate(
                                        &repo,
                                        &["branch".into(), flag.into(), name.clone()],
                                        None,
                                    )
                                    .await?;
                                Ok(format!("Deleted branch {name}"))
                            })
                        },
                        ctx,
                    );
                } else {
                    ctx.set_status("Branch delete cancelled");
                }
            }
            InlinePromptKind::StashPush { mode } => {
                let msg = trimmed.to_string();
                self.run_mutation_job(
                    "Git Stash Push",
                    false,
                    move |runner, repo| {
                        Box::pin(async move { runner.stash_push(&repo, &msg, mode).await })
                    },
                    ctx,
                );
            }
            InlinePromptKind::ConfirmApplyStash { reference } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    self.run_mutation_job(
                        format!("Apply {reference}"),
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.stash_apply(&repo, &reference).await })
                        },
                        ctx,
                    );
                } else {
                    ctx.set_status("Stash apply cancelled");
                }
            }
            InlinePromptKind::ConfirmPopStash { reference } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    self.run_mutation_job(
                        format!("Pop {reference}"),
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.stash_pop(&repo, &reference).await })
                        },
                        ctx,
                    );
                } else {
                    ctx.set_status("Stash pop cancelled");
                }
            }
            InlinePromptKind::RenameStash { reference } => {
                if trimmed.is_empty() {
                    ctx.set_status("Stash rename cancelled");
                    return;
                }
                let new_msg = trimmed.to_string();
                self.run_mutation_job(
                    format!("Rename {reference}"),
                    false,
                    move |runner, repo| {
                        Box::pin(
                            async move { runner.stash_rename(&repo, &reference, &new_msg).await },
                        )
                    },
                    ctx,
                );
            }
            InlinePromptKind::NewBranchFromStash { reference } => {
                if trimmed.is_empty() {
                    ctx.set_status("New branch from stash cancelled");
                    return;
                }
                let branch = trimmed.to_string();
                self.run_mutation_job(
                    format!("Branch {branch} from {reference}"),
                    false,
                    move |runner, repo| {
                        Box::pin(
                            async move { runner.stash_branch(&repo, &branch, &reference).await },
                        )
                    },
                    ctx,
                );
            }
            InlinePromptKind::ConfirmHardReset { target } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    self.run_mutation_job(
                        format!("Hard reset to {target}"),
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.reset_to(&repo, &target, "--hard").await })
                        },
                        ctx,
                    );
                } else {
                    ctx.set_status("Hard reset cancelled");
                }
            }
            InlinePromptKind::DiscardFiles { tracked, untracked } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    self.run_mutation_job(
                        "Discard changes",
                        false,
                        move |runner, repo| {
                            Box::pin(async move {
                                runner.discard_paths(&repo, &tracked, &untracked).await
                            })
                        },
                        ctx,
                    );
                } else {
                    ctx.set_status("Discard cancelled");
                }
            }
            InlinePromptKind::DiscardPatch { patch, label } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    self.run_mutation_job(
                        format!("Discard {label}"),
                        false,
                        move |runner, repo| {
                            Box::pin(async move {
                                runner.apply_patch(&repo, &patch, false, true).await
                            })
                        },
                        ctx,
                    );
                } else {
                    ctx.set_status("Discard cancelled");
                }
            }
            InlinePromptKind::DropStash { reference } => {
                if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
                    self.run_mutation_job(
                        format!("Drop {reference}"),
                        false,
                        move |runner, repo| {
                            Box::pin(async move { runner.stash_drop(&repo, &reference).await })
                        },
                        ctx,
                    );
                } else {
                    ctx.set_status("Stash drop cancelled");
                }
            }
            InlinePromptKind::Search => {
                self.search_query = trimmed.to_string();
                if self.search_query.is_empty() {
                    ctx.set_status("Cleared search");
                } else {
                    self.jump_search(true, true, ctx);
                }
            }
            InlinePromptKind::Filter => {
                self.filter_query = trimmed.to_string();
                self.list_selected = 0;
                self.trigger_inspector_load(true, ctx);
            }
        }
    }

    fn on_editor_cancelled(&mut self, _ctx: &mut ViewCtx) {
        self.prompt = None;
    }
}

fn extract_flags(args: &Value) -> Vec<String> {
    args.get("flags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn compute_scroll(selected: usize, viewport_height: usize) -> usize {
    if viewport_height == 0 || selected < viewport_height {
        0
    } else {
        selected + 1 - viewport_height
    }
}

fn truncate_inline(s: &str, max_chars: usize) -> String {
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

fn pick_next_hit(hits: &[usize], current: usize, forward: bool, include_current: bool) -> usize {
    if forward {
        hits.iter()
            .copied()
            .find(|&i| if include_current { i >= current } else { i > current })
            .unwrap_or(hits[0])
    } else {
        hits.iter()
            .copied()
            .rfind(|&i| if include_current { i <= current } else { i < current })
            .unwrap_or(*hits.last().unwrap())
    }
}
