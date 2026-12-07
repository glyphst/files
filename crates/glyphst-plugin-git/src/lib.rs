pub mod blame;
pub mod diff;
pub mod fetcher;
pub mod git_cli;
pub mod graph;
pub mod history;
pub mod vfs;
pub mod view;

pub use crate::graph::GraphStyle;

use crate::blame::GitBlameView;
use crate::diff::{build_hunk_patch, find_hunk_at_line};
use crate::fetcher::{GitGutterFetcher, GitMetadataFetcher, RepoSummaryCache};
use crate::git_cli::{find_repo_root, GitRunner, ProcessLog, StashMode};
use crate::history::GitHistoryView;
use crate::vfs::{GitVfsProvider, RepoRegistry};
use crate::view::{GitLens, GitView};
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, ActionId, ActionInvocation, ActionMeta, ActionResult, AppEvent, AppPlugin, Badge,
    ContextMenuItem, FocusId, GlobalActionCtx, GlobalPluginHook, OpenTarget, PickerItem,
    PickerSpec, PluginRegistrar, PluginView, StyledSpan, TaskOutcome, ThemeToken, TransientAction,
    TransientSpec, UiNode, Uri, ViewCtx, ViewFactory, ViewMessage,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Domain-specific semantic plugin tokens with mandatory core `ThemeToken` fallbacks.
pub mod tokens {
    use glyphst_sdk::{PluginToken, ThemeToken};

    pub const STAGED: PluginToken = PluginToken::new("git.staged", ThemeToken::DiffAddedFg);
    pub const UNSTAGED: PluginToken = PluginToken::new("git.unstaged", ThemeToken::DiffModifiedFg);
    pub const UNTRACKED: PluginToken = PluginToken::new("git.untracked", ThemeToken::StatusInfo);
    pub const DELETED: PluginToken = PluginToken::new("git.deleted", ThemeToken::DiffDeletedFg);
    pub const CONFLICT: PluginToken = PluginToken::new("git.conflict", ThemeToken::StatusError);
    pub const IGNORED: PluginToken = PluginToken::new("git.ignored", ThemeToken::FgMuted);
    pub const BRANCH: PluginToken = PluginToken::new("git.branch", ThemeToken::AccentSecondary);
    pub const HUNK_HEADER: PluginToken = PluginToken::new("git.hunk_header", ThemeToken::StatusInfo);
}

pub mod actions {
    pub const OPEN_STATUS: &str = "git.status";
    pub const OPEN_STATUS_SPLIT: &str = "git.status_split";
    pub const OPEN_LOG: &str = "git.log";
    pub const OPEN_STASHES: &str = "git.stashes";
    pub const FILE_HISTORY: &str = "git.file_history";
    pub const FILE_BLAME: &str = "git.blame";
    pub const PREVIEW_HUNK: &str = "git.preview_hunk";
    pub const STAGE_HUNK_AT_CURSOR: &str = "git.stage_hunk_at_cursor";
    pub const REVERT_HUNK_AT_CURSOR: &str = "git.revert_hunk_at_cursor";
    pub const BRANCH_PICKER: &str = "git.branch_picker";
    pub const FILE_DIFF: &str = "git.file_diff";
    pub const BROWSE_HEAD: &str = "git.browse_head";
    pub const PROCESS_LOG: &str = "git.process_log";
    pub const REFLOG_UNDO: &str = "git.reflog_undo";
    pub const REFLOG_RESET: &str = "git.reflog_reset";

    // Global Stash operations (usable from Space g z, Command Palette, or any view)
    pub const STASH_MENU: &str = "git.stash_menu";
    pub const STASH_PUSH_ALL: &str = "git.stash_push";
    pub const STASH_PUSH_KEEP_INDEX: &str = "git.stash_keep_index";
    pub const STASH_PUSH_UNTRACKED: &str = "git.stash_include_untracked";
    pub const STASH_PUSH_STAGED: &str = "git.stash_staged";
    pub const STASH_PUSH_UNSTAGED: &str = "git.stash_unstaged";
    pub const STASH_POP_LATEST: &str = "git.stash_pop_latest";
    pub const STASH_APPLY_LATEST: &str = "git.stash_apply_latest";

    // Global / Context-Menu file operations from FilesView
    pub const STAGE_FILES: &str = "git.stage_files";
    pub const UNSTAGE_FILES: &str = "git.unstage_files";
    pub const DISCARD_FILES: &str = "git.discard_files";

    // Branch mutations (dispatched from Orderless Vertico pickers)
    pub const BRANCH_CHECKOUT: &str = "git.branch.checkout";
    pub const BRANCH_CREATE: &str = "git.branch.create";
    pub const BRANCH_MERGE: &str = "git.branch.merge";
    pub const BRANCH_DELETE: &str = "git.branch.delete";
    pub const BRANCH_FORCE_DELETE: &str = "git.branch.force_delete";

    // In-view GitView / GitHistoryView / GitBlameView actions
    pub const LENS_STATUS: &str = "git.lens_status";
    pub const LENS_LOG: &str = "git.lens_log";
    pub const LENS_BRANCHES: &str = "git.lens_branches";
    pub const LENS_STASHES: &str = "git.lens_stashes";
    pub const LOG_TOGGLE_GRAPH: &str = "git.log_toggle_graph";
    pub const LOG_TOGGLE_ALL: &str = "git.log_toggle_all";
    pub const HISTORY_BLAME: &str = "git.history_blame";
    pub const BLAME_PARENT: &str = "git.blame_parent";
    pub const BLAME_POP: &str = "git.blame_pop";
    pub const BLAME_TOGGLE_INSPECTOR: &str = "git.blame_toggle_inspector";
    pub const BLAME_OPEN_HISTORY: &str = "git.blame_open_history";
    pub const TOGGLE_SECTION: &str = "git.toggle_section";
    pub const COLLAPSE_ALL: &str = "git.collapse_all";
    pub const EXPAND_ALL: &str = "git.expand_all";
    pub const VISUAL_SELECT: &str = "git.visual_select";
    pub const HUNK_NEXT: &str = "git.hunk_next";
    pub const HUNK_PREV: &str = "git.hunk_prev";
    pub const TOGGLE_STAGE: &str = "git.toggle_stage";
    pub const TOGGLE_STAGE_ALL: &str = "git.toggle_stage_all";
    pub const STAGE: &str = "git.stage";
    pub const UNSTAGE: &str = "git.unstage";
    pub const STAGE_ALL: &str = "git.stage_all";
    pub const UNSTAGE_ALL: &str = "git.unstage_all";
    pub const DISCARD: &str = "git.discard";
    pub const EDIT_FILE: &str = "git.edit_file";
    pub const BROWSE_TREE: &str = "git.browse_tree";

    // Optional Transients / Option Menus
    pub const TRANSIENT_COMMIT: &str = "git.transient.commit";
    pub const TRANSIENT_BRANCH: &str = "git.transient.branch";
    pub const TRANSIENT_FETCH: &str = "git.transient.fetch";
    pub const TRANSIENT_PULL: &str = "git.transient.pull";
    pub const TRANSIENT_PUSH: &str = "git.transient.push";
    pub const TRANSIENT_STASH: &str = "git.transient.stash";

    pub const COMMIT_EDITOR: &str = "git.commit.editor";
    pub const COMMIT_QUICK: &str = "git.commit.quick";
    pub const COMMIT_NO_HOOKS: &str = "git.commit.no_hooks";
    pub const COMMIT_AMEND: &str = "git.commit.amend";
    pub const COMMIT_EXTEND: &str = "git.commit.extend";
    pub const COMMIT_REWORD: &str = "git.commit.reword";
    pub const COMMIT_REWORD_PROMPT: &str = "git.commit.reword_prompt";
    pub const CHERRY_PICK: &str = "git.commit.cherry_pick";
    pub const REVERT_COMMIT: &str = "git.commit.revert";

    pub const RESET_OPTIONS_MENU: &str = "git.reset.options_menu";
    pub const RESET_SOFT: &str = "git.reset.soft";
    pub const RESET_MIXED: &str = "git.reset.mixed";
    pub const RESET_HARD: &str = "git.reset.hard";

    pub const BRANCH_PICKER_CHECKOUT: &str = "git.branch.picker_checkout";
    pub const BRANCH_PICKER_MERGE: &str = "git.branch.picker_merge";
    pub const BRANCH_PICKER_DELETE: &str = "git.branch.picker_delete";
    pub const BRANCH_PICKER_FORCE_DELETE: &str = "git.branch.picker_force_delete";
    pub const BRANCH_REBASE_HOVERED: &str = "git.branch.rebase";
    pub const BRANCH_CREATE_PROMPT: &str = "git.branch.create_prompt";
    pub const BRANCH_RENAME_PROMPT: &str = "git.branch.rename_prompt";

    pub const FETCH_RUN: &str = "git.fetch.run";
    pub const PULL_RUN: &str = "git.pull.run";
    pub const PUSH_RUN: &str = "git.push.run";

    pub const STASH_OPTIONS_MENU: &str = "git.stash.options_menu";
    pub const STASH_PUSH_PROMPT: &str = "git.stash.push_prompt";
    pub const STASH_PUSH_ALL_PROMPT: &str = "git.stash.push_all_prompt";
    pub const STASH_PUSH_KEEP_INDEX_PROMPT: &str = "git.stash.push_keep_index_prompt";
    pub const STASH_PUSH_UNTRACKED_PROMPT: &str = "git.stash.push_untracked_prompt";
    pub const STASH_PUSH_STAGED_PROMPT: &str = "git.stash.push_staged_prompt";
    pub const STASH_PUSH_UNSTAGED_PROMPT: &str = "git.stash.push_unstaged_prompt";
    pub const STASH_POP: &str = "git.stash.pop";
    pub const STASH_APPLY: &str = "git.stash.apply";
    pub const STASH_DROP: &str = "git.stash.drop";
    pub const STASH_RENAME_PROMPT: &str = "git.stash.rename_prompt";
    pub const STASH_BRANCH_PROMPT: &str = "git.stash.branch_prompt";
}

#[derive(Debug, Clone)]
pub struct GitConfig {
    pub row_badges: bool,
    pub dir_rollup: bool,
    pub show_ignored_badge: bool,
    pub modeline_branch: bool,
    pub diff_context_lines: usize,
    pub nerd_icons: bool,
    pub graph_style: GraphStyle,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            row_badges: true,
            dir_rollup: true,
            show_ignored_badge: false,
            modeline_branch: true,
            diff_context_lines: 3,
            nerd_icons: true,
            graph_style: GraphStyle::BoxDrawing,
        }
    }
}

/// First-class Git plugin providing:
/// 1. Ambient `FilesView` row & recursive folder rollup badges + `Editor`/`Pager` diff gutters + modeline branch pill
/// 2. Lazygit-inspired 2-pane spatial client (`GitView`) with 1-keystroke staging/commit/stash & single-row commit graph
/// 3. Dedicated 2-pane File History (`GitHistoryView`), Spatial Blame (`GitBlameView`), and Plan 9 `git://` time-travel VFS
#[derive(Debug, Clone, Default)]
pub struct GitPlugin {
    config: GitConfig,
}

impl GitPlugin {
    pub fn row_badges(mut self, enabled: bool) -> Self {
        self.config.row_badges = enabled;
        self
    }

    pub fn dir_rollup(mut self, enabled: bool) -> Self {
        self.config.dir_rollup = enabled;
        self
    }

    pub fn show_ignored_badge(mut self, enabled: bool) -> Self {
        self.config.show_ignored_badge = enabled;
        self
    }

    pub fn modeline_branch(mut self, enabled: bool) -> Self {
        self.config.modeline_branch = enabled;
        self
    }

    pub fn diff_context_lines(mut self, lines: usize) -> Self {
        self.config.diff_context_lines = lines.clamp(1, 20);
        self
    }

    pub fn nerd_icons(mut self, enabled: bool) -> Self {
        self.config.nerd_icons = enabled;
        self
    }

    pub fn graph_style(mut self, style: GraphStyle) -> Self {
        self.config.graph_style = style;
        self
    }
}

impl AppPlugin for GitPlugin {
    fn id(&self) -> &'static str {
        "git"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        let config = Arc::new(self.config.clone());
        let process_log = ProcessLog::default();
        let runner = GitRunner::new(process_log);
        let summary_cache = RepoSummaryCache::default();
        let registry = RepoRegistry::default();

        // 1. Plan 9 `git://` Semantic VFS
        reg.register_vfs(Arc::new(GitVfsProvider::new(
            runner.clone(),
            registry.clone(),
            config.diff_context_lines,
        )));

        // 2. Async `FilesView` row & recursive folder rollup badges + `Editor`/`Pager` gutter marks
        if config.row_badges {
            reg.register_fetcher(Arc::new(GitMetadataFetcher::new(
                runner.clone(),
                summary_cache.clone(),
                config.dir_rollup,
                config.show_ignored_badge,
            )));
        }
        reg.register_line_fetcher(Arc::new(GitGutterFetcher::new(runner.clone())));

        // 3. Hybrid Spatial Magit `GitView`, `GitHistoryView`, and `GitBlameView` factories
        reg.register_view_factory(Arc::new(GitViewFactory {
            config: config.clone(),
            runner: runner.clone(),
            summary_cache: summary_cache.clone(),
            registry: registry.clone(),
        }));
        reg.register_view_factory(Arc::new(GitHistoryViewFactory {
            config: config.clone(),
            runner: runner.clone(),
            registry: registry.clone(),
        }));
        reg.register_view_factory(Arc::new(GitBlameViewFactory {
            config: config.clone(),
            runner: runner.clone(),
            registry: registry.clone(),
        }));

        // 4. Global hook (handles `Space g ...`, picker callbacks, context-menu Git ops, and modeline branch pill!)
        reg.register_hook(Box::new(GitHook {
            config: config.clone(),
            runner,
            summary_cache,
            registry: registry.clone(),
        }));

        // 5. Dynamic Context Menu items inside `FilesView`, `EditorView`, and `PagerView` whenever inside a Git repo
        let menu_registry = registry;
        reg.register_context_menu_contributor(Box::new(move |mctx| {
            let Some(cur_path) = mctx.current_uri.as_file_path() else {
                return Vec::new();
            };
            let Some(repo_root) = find_repo_root(&cur_path) else {
                return Vec::new();
            };
            let _ = menu_registry.register(&repo_root);
            let repo_str = repo_root.to_string_lossy().to_string();

            if mctx.view_type == "editor" || mctx.view_type == "pager" {
                let cursor_line = mctx
                    .extra
                    .get("cursor_line")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let uri_str = mctx.current_uri.to_string();
                let mut items = vec![
                    ContextMenuItem::new(
                        "git_preview_hunk",
                        "Git: Preview Hunk at Cursor",
                        actions::PREVIEW_HUNK,
                    )
                    .key('p')
                    .icon(glyphs::GIT_DIFF)
                    .with_args(json!({ "uri": uri_str, "cursor_line": cursor_line })),
                    ContextMenuItem::new(
                        "git_stage_hunk",
                        "Git: Stage Hunk at Cursor",
                        actions::STAGE_HUNK_AT_CURSOR,
                    )
                    .key('s')
                    .icon(glyphs::PLUS)
                    .with_args(json!({ "uri": uri_str, "cursor_line": cursor_line })),
                    ContextMenuItem::new(
                        "git_revert_hunk",
                        "Git: Revert Hunk at Cursor",
                        actions::REVERT_HUNK_AT_CURSOR,
                    )
                    .key('r')
                    .icon(glyphs::TRASH)
                    .danger()
                    .with_args(json!({ "uri": uri_str, "cursor_line": cursor_line })),
                    ContextMenuItem::new("git_file_diff", "Git: View File Diff", actions::FILE_DIFF)
                        .key('d')
                        .icon(glyphs::GIT_DIFF)
                        .with_args(json!({ "uri": uri_str })),
                    ContextMenuItem::new(
                        "git_file_history",
                        "Git: File History (--follow)",
                        actions::FILE_HISTORY,
                    )
                    .key('h')
                    .icon(glyphs::GIT_COMMIT)
                    .with_args(json!({ "uri": uri_str })),
                    ContextMenuItem::new(
                        "git_file_blame",
                        format!("Git: Interactive Blame (Ln {})", cursor_line + 1),
                        actions::FILE_BLAME,
                    )
                    .key('b')
                    .icon(glyphs::GIT_COMMIT)
                    .with_args(json!({ "uri": uri_str, "cursor_line": cursor_line })),
                    ContextMenuItem::new(
                        "git_status",
                        "Git: Open Status Workbench",
                        actions::OPEN_STATUS,
                    )
                    .key('g')
                    .icon(glyphs::GIT_BRANCH)
                    .with_args(json!({ "repo": repo_str })),
                ];
                if let Some(first) = items.get_mut(2) {
                    first.separator_after = true;
                }
                return items;
            }

            if mctx.view_type != "files" {
                return Vec::new();
            }

            let mut items = vec![
                ContextMenuItem::new(
                    "git_status",
                    "Git Status Workbench",
                    actions::OPEN_STATUS,
                )
                .key('g')
                .icon(glyphs::GIT_BRANCH)
                .with_args(json!({ "repo": repo_str })),
            ];

            if let Some(ref entry) = mctx.entry
                && let Some(entry_path) = entry.uri.as_file_path()
            {
                let path_str = entry_path.to_string_lossy().to_string();
                let uri_str = entry.uri.to_string();
                items.push(
                    ContextMenuItem::new("git_stage", "Git Stage", actions::STAGE_FILES)
                        .key('A')
                        .icon(glyphs::PLUS)
                        .with_args(json!({ "repo": repo_str, "paths": [path_str] })),
                );
                items.push(
                    ContextMenuItem::new("git_unstage", "Git Unstage", actions::UNSTAGE_FILES)
                        .key('U')
                        .icon(glyphs::GIT_DIFF)
                        .with_args(json!({ "repo": repo_str, "paths": [path_str] })),
                );
                if !entry.is_dir() {
                    items.push(
                        ContextMenuItem::new("git_diff", "Git Diff File", actions::FILE_DIFF)
                            .key('G')
                            .icon(glyphs::GIT_DIFF)
                            .with_args(json!({ "uri": uri_str })),
                    );
                    items.push(
                        ContextMenuItem::new(
                            "git_file_history",
                            "Git File History",
                            actions::FILE_HISTORY,
                        )
                        .key('H')
                        .icon(glyphs::GIT_COMMIT)
                        .with_args(json!({ "uri": uri_str })),
                    );
                    items.push(
                        ContextMenuItem::new(
                            "git_file_blame",
                            "Git Interactive Blame",
                            actions::FILE_BLAME,
                        )
                        .key('B')
                        .icon(glyphs::GIT_COMMIT)
                        .with_args(json!({ "uri": uri_str })),
                    );
                }
                items.push(
                    ContextMenuItem::new(
                        "git_browse_head",
                        "Browse HEAD Tree (git://)",
                        actions::BROWSE_HEAD,
                    )
                    .key('T')
                    .icon(glyphs::GIT_COMMIT)
                    .with_args(json!({ "repo": repo_str })),
                );
                items.push(
                    ContextMenuItem::new(
                        "git_discard",
                        "Git Discard Changes",
                        actions::DISCARD_FILES,
                    )
                    .key('X')
                    .icon(glyphs::TRASH)
                    .danger()
                    .with_args(json!({ "repo": repo_str, "paths": [path_str] })),
                );
            }
            items
        }));

        // 6. Introspectable Action Metadata (Command Palette + Key Inspector)
        let meta = [
            (actions::OPEN_STATUS, "Open Git workbench (SameWindow)", "git"),
            (actions::OPEN_STATUS_SPLIT, "Open Git workbench in a side-by-side split", "git"),
            (actions::OPEN_LOG, "Open Git commit log & graph", "git"),
            (actions::OPEN_STASHES, "Open Git stashes lens", "git"),
            (actions::STASH_MENU, "Open Git stash options menu", "git"),
            (actions::STASH_PUSH_ALL, "Stash all tracked working-tree changes", "git"),
            (actions::STASH_PUSH_KEEP_INDEX, "Stash changes while keeping staged index", "git"),
            (actions::STASH_PUSH_UNTRACKED, "Stash changes including untracked files", "git"),
            (actions::STASH_PUSH_STAGED, "Stash staged changes only", "git"),
            (actions::STASH_PUSH_UNSTAGED, "Stash unstaged changes only", "git"),
            (actions::STASH_POP_LATEST, "Pop latest Git stash (stash@{0})", "git"),
            (actions::STASH_APPLY_LATEST, "Apply latest Git stash (stash@{0})", "git"),
            (actions::FILE_HISTORY, "Open File Git History (--follow) with live diffs", "git"),
            (actions::FILE_BLAME, "Open 2-Pane Spatial Interactive Git Blame at cursor line", "git"),
            (actions::PREVIEW_HUNK, "Preview Git diff hunk at cursor line (Editor/Pager)", "git"),
            (actions::STAGE_HUNK_AT_CURSOR, "Stage Git diff hunk at cursor line (Editor/Pager)", "git"),
            (actions::REVERT_HUNK_AT_CURSOR, "Revert Git diff hunk at cursor line (Editor/Pager)", "git"),
            (actions::BRANCH_PICKER, "Switch Git branch via Orderless Vertico picker", "git"),
            (actions::FILE_DIFF, "Open live Git diff of focused file", "git"),
            (actions::BROWSE_HEAD, "Browse HEAD snapshot in FilesView (Plan 9 git:// VFS)", "git"),
            (actions::PROCESS_LOG, "Inspect Git command & process output log ($)", "git"),
            (actions::REFLOG_UNDO, "Undo recent Git state via Orderless Reflog picker", "git"),
            (actions::STAGE_FILES, "Stage selected or hovered file(s) in Git", "git"),
            (actions::UNSTAGE_FILES, "Unstage selected or hovered file(s) in Git", "git"),
            (actions::DISCARD_FILES, "Discard working-tree Git changes for selected file(s)", "git"),
            (actions::LENS_STATUS, "Switch Git workbench to Status lens", "git"),
            (actions::LENS_LOG, "Switch Git workbench to Log & Graph lens", "git"),
            (actions::LENS_BRANCHES, "Switch Git workbench to Branches & Tags lens", "git"),
            (actions::LENS_STASHES, "Switch Git workbench to Stashes lens", "git"),
            (actions::LOG_TOGGLE_GRAPH, "Toggle commit graph in Git Log", "git"),
            (actions::LOG_TOGGLE_ALL, "Toggle --all branches in Git Log", "git"),
            (actions::HISTORY_BLAME, "Open Spatial Blame at selected commit in File History", "git"),
            (actions::BLAME_PARENT, "Re-blame parent commit (sha^) of hovered line", "git"),
            (actions::BLAME_POP, "Pop back to newer revision in Blame stack", "git"),
            (actions::BLAME_TOGGLE_INSPECTOR, "Toggle right Commit Inspector pane in Blame", "git"),
            (actions::BLAME_OPEN_HISTORY, "Open File History for blamed file", "git"),
            (actions::TOGGLE_STAGE, "Toggle stage/unstage item, hunk, or visual lines", "git"),
            (actions::TOGGLE_STAGE_ALL, "Toggle stage/unstage all working-tree files", "git"),
            (actions::COMMIT_QUICK, "Quick commit staged changes (minibuffer prompt)", "git"),
            (actions::COMMIT_EDITOR, "Commit staged changes in split EditorView", "git"),
            (actions::COMMIT_NO_HOOKS, "Commit staged changes bypassing hooks (--no-verify)", "git"),
            (actions::COMMIT_AMEND, "Amend HEAD commit with staged changes", "git"),
            (actions::COMMIT_REWORD_PROMPT, "Reword HEAD commit message (prompt)", "git"),
            (actions::COMMIT_REWORD, "Reword HEAD commit message (split EditorView)", "git"),
            (actions::CHERRY_PICK, "Cherry-pick selected commit onto HEAD", "git"),
            (actions::REVERT_COMMIT, "Revert selected commit", "git"),
            (actions::RESET_OPTIONS_MENU, "Open Git reset options menu (soft/mixed/hard)", "git"),
            (actions::STASH_OPTIONS_MENU, "Open Lazygit stash options menu", "git"),
            (actions::STASH_PUSH_ALL_PROMPT, "Stash all changes (with message prompt)", "git"),
            (actions::STASH_POP, "Pop selected stash entry", "git"),
            (actions::STASH_APPLY, "Apply selected stash entry", "git"),
            (actions::STASH_DROP, "Drop selected stash entry", "git"),
            (actions::STASH_RENAME_PROMPT, "Rename selected stash entry", "git"),
            (actions::STASH_BRANCH_PROMPT, "Create new branch from selected stash", "git"),
            (actions::TOGGLE_SECTION, "Fold or unfold current Git section", "git"),
            (actions::COLLAPSE_ALL, "Collapse all sections in Git workbench", "git"),
            (actions::EXPAND_ALL, "Expand all sections in Git workbench", "git"),
            (actions::VISUAL_SELECT, "Toggle visual range selection (files or diff lines)", "git"),
            (actions::HUNK_NEXT, "Jump to next diff hunk", "git"),
            (actions::HUNK_PREV, "Jump to previous diff hunk", "git"),
            (actions::STAGE, "Stage file, section, hunk, or visual diff lines", "git"),
            (actions::UNSTAGE, "Unstage file, section, hunk, or visual diff lines", "git"),
            (actions::STAGE_ALL, "Stage all working tree changes (git add -A)", "git"),
            (actions::UNSTAGE_ALL, "Unstage all staged changes (git reset)", "git"),
            (actions::DISCARD, "Discard file, hunk, or visual diff lines (with confirmation)", "git"),
            (actions::EDIT_FILE, "Open hovered file or diff line in EditorView", "git"),
            (actions::BROWSE_TREE, "Time-travel browse commit/branch/stash tree in FilesView", "git"),
            (actions::FETCH_RUN, "Fetch from remote (git fetch)", "git"),
            (actions::PULL_RUN, "Pull from upstream (git pull)", "git"),
            (actions::PUSH_RUN, "Push to remote (git push)", "git"),
        ];
        for (id, desc, cat) in meta {
            reg.register_action(ActionMeta {
                id: ActionId::new(id),
                description: desc.into(),
                category: cat.into(),
            });
        }

        // 7. Clean Context-Scoped Keybindings (`Space g ...` + Lazygit lens-scoped `GitView` bindings)
        reg.register_keybindings(
            "git",
            Box::new(|km| {
                // Repo-wide `Space g` Git leader (`Space g s` & `Space g g` open SameWindow; `Space g v` opens split)
                km.bind_labeled(
                    "mode == 'normal'",
                    "space g s",
                    actions::OPEN_STATUS,
                    Value::Null,
                    Some("Git status".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space g g",
                    actions::OPEN_STATUS,
                    Value::Null,
                    Some("Git status".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space g v",
                    actions::OPEN_STATUS_SPLIT,
                    Value::Null,
                    Some("Git status (split)".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space g l",
                    actions::OPEN_LOG,
                    Value::Null,
                    Some("Git log & graph".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space g b",
                    actions::BRANCH_PICKER,
                    Value::Null,
                    Some("Switch Git branch".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space g z",
                    actions::STASH_MENU,
                    Value::Null,
                    Some("Git stash options".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space g Z",
                    actions::OPEN_STASHES,
                    Value::Null,
                    Some("Git stashes".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space g u",
                    actions::REFLOG_UNDO,
                    Value::Null,
                    Some("Git reflog undo".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space g t",
                    actions::BROWSE_HEAD,
                    Value::Null,
                    Some("Browse HEAD tree (git://)".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space g $",
                    actions::PROCESS_LOG,
                    Value::Null,
                    Some("Git process log".into()),
                );

                // File-targeted `Space g` commands — only in views targeting a local `file://` path!
                for file_ctx in [
                    "view == 'files' && uri.scheme == 'file' && mode == 'normal'",
                    "view == 'editor' && uri.scheme == 'file' && mode == 'normal'",
                    "view == 'pager' && uri.scheme == 'file' && mode == 'normal'",
                ] {
                    km.bind_labeled(
                        file_ctx,
                        "space g d",
                        actions::FILE_DIFF,
                        Value::Null,
                        Some("Git diff file".into()),
                    )
                    .bind_labeled(
                        file_ctx,
                        "space g h",
                        actions::FILE_HISTORY,
                        Value::Null,
                        Some("Git file history".into()),
                    )
                    .bind_labeled(
                        file_ctx,
                        "space g a",
                        actions::FILE_BLAME,
                        Value::Null,
                        Some("Git blame file".into()),
                    );
                }
                km.bind_labeled(
                    "view == 'git' && mode == 'normal'",
                    "space g h",
                    actions::FILE_HISTORY,
                    Value::Null,
                    Some("Git file history".into()),
                )
                .bind_labeled(
                    "view == 'git' && mode == 'normal'",
                    "space g a",
                    actions::FILE_BLAME,
                    Value::Null,
                    Some("Git blame file".into()),
                );

                // Hunk-targeted `Space g` commands — ONLY in Editor/Pager on local `file://` buffers WITH actual diff hunks!
                for hunk_ctx in [
                    "view == 'editor' && uri.scheme == 'file' && buffer.has_gutter_marks == 'true' && mode == 'normal'",
                    "view == 'pager' && uri.scheme == 'file' && buffer.has_gutter_marks == 'true' && mode == 'normal'",
                ] {
                    km.bind_labeled(
                        hunk_ctx,
                        "space g p",
                        actions::PREVIEW_HUNK,
                        Value::Null,
                        Some("Preview hunk at cursor".into()),
                    )
                    .bind_labeled(
                        hunk_ctx,
                        "space g H",
                        actions::STAGE_HUNK_AT_CURSOR,
                        Value::Null,
                        Some("Stage hunk at cursor".into()),
                    )
                    .bind_labeled(
                        hunk_ctx,
                        "space g r",
                        actions::REVERT_HUNK_AT_CURSOR,
                        Value::Null,
                        Some("Revert hunk at cursor".into()),
                    );
                }

                // Lazygit-inspired 1-keystroke bindings inside `GitView` (shared across lenses)
                km.bind("view == 'git' && mode == 'normal'", "1", actions::LENS_STATUS)
                    .bind("view == 'git' && mode == 'normal'", "2", actions::LENS_LOG)
                    .bind("view == 'git' && mode == 'normal'", "3", actions::LENS_BRANCHES)
                    .bind("view == 'git' && mode == 'normal'", "4", actions::LENS_STASHES)
                    .bind("view == 'git' && mode == 'normal'", "tab", actions::TOGGLE_STAGE)
                    .bind("view == 'git' && mode == 'normal'", "v", actions::VISUAL_SELECT)
                    .bind("view == 'git' && mode == 'normal'", "e", actions::EDIT_FILE)
                    .bind("view == 'git' && mode == 'normal'", "T", actions::BROWSE_TREE)
                    .bind("view == 'git' && mode == 'normal'", "H", actions::FILE_HISTORY)
                    .bind("view == 'git' && mode == 'normal'", "B", actions::FILE_BLAME)
                    .bind("view == 'git' && mode == 'normal'", "s", actions::STASH_PUSH_ALL_PROMPT)
                    .bind("view == 'git' && mode == 'normal'", "S", actions::STASH_OPTIONS_MENU)
                    .bind("view == 'git' && mode == 'normal'", "f", actions::FETCH_RUN)
                    .bind("view == 'git' && mode == 'normal'", "P", actions::PUSH_RUN)
                    .bind("view == 'git' && mode == 'normal'", "b", actions::BRANCH_PICKER)
                    .bind("view == 'git' && mode == 'normal'", "z", actions::REFLOG_UNDO)
                    .bind("view == 'git' && mode == 'normal'", "Z", actions::REFLOG_UNDO)
                    .bind("view == 'git' && mode == 'normal'", "$", actions::PROCESS_LOG)
                    .bind("view == 'git' && mode == 'normal'", "]", actions::HUNK_NEXT)
                    .bind("view == 'git' && mode == 'normal'", "[", actions::HUNK_PREV)
                    .bind("view == 'git' && mode == 'normal'", "-", actions::COLLAPSE_ALL)
                    .bind("view == 'git' && mode == 'normal'", "=", actions::EXPAND_ALL)
                    .bind(
                        "view == 'git' && mode == 'normal'",
                        "ctrl-f",
                        universal::FILTER_START,
                    )
                    // Lens 1: Status (Lazygit Files panel)
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "a",
                        actions::TOGGLE_STAGE_ALL,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "c",
                        actions::COMMIT_QUICK,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "C",
                        actions::COMMIT_EDITOR,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "w",
                        actions::COMMIT_NO_HOOKS,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "A",
                        actions::COMMIT_AMEND,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "d",
                        actions::DISCARD,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "x",
                        actions::DISCARD,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "D",
                        actions::RESET_OPTIONS_MENU,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "p",
                        actions::PULL_RUN,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "u",
                        actions::UNSTAGE,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'status' && mode == 'normal'",
                        "r",
                        universal::ITEM_REFRESH,
                    )
                    // Lens 2: Log & Graph (Lazygit Commits panel)
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "a",
                        actions::LOG_TOGGLE_ALL,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "t",
                        actions::LOG_TOGGLE_GRAPH,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "c",
                        actions::COMMIT_QUICK,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "r",
                        actions::COMMIT_REWORD_PROMPT,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "R",
                        actions::COMMIT_REWORD,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "A",
                        actions::COMMIT_AMEND,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "C",
                        actions::CHERRY_PICK,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "X",
                        actions::REVERT_COMMIT,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "D",
                        actions::RESET_OPTIONS_MENU,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'log' && mode == 'normal'",
                        "p",
                        actions::PULL_RUN,
                    )
                    // Lens 3: Branches & Tags (Lazygit Branches panel)
                    .bind(
                        "view == 'git' && git.lens == 'branches' && mode == 'normal'",
                        "n",
                        actions::BRANCH_CREATE_PROMPT,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'branches' && mode == 'normal'",
                        "c",
                        actions::BRANCH_PICKER_CHECKOUT,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'branches' && mode == 'normal'",
                        "R",
                        actions::BRANCH_RENAME_PROMPT,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'branches' && mode == 'normal'",
                        "M",
                        actions::BRANCH_PICKER_MERGE,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'branches' && mode == 'normal'",
                        "r",
                        actions::BRANCH_REBASE_HOVERED,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'branches' && mode == 'normal'",
                        "d",
                        actions::BRANCH_PICKER_DELETE,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'branches' && mode == 'normal'",
                        "D",
                        actions::BRANCH_PICKER_FORCE_DELETE,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'branches' && mode == 'normal'",
                        "p",
                        actions::PULL_RUN,
                    )
                    // Lens 4: Stashes (Lazygit Stash panel)
                    .bind(
                        "view == 'git' && git.lens == 'stash' && mode == 'normal'",
                        "a",
                        actions::STASH_APPLY,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'stash' && mode == 'normal'",
                        "p",
                        actions::STASH_POP,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'stash' && mode == 'normal'",
                        "d",
                        actions::STASH_DROP,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'stash' && mode == 'normal'",
                        "r",
                        actions::STASH_RENAME_PROMPT,
                    )
                    .bind(
                        "view == 'git' && git.lens == 'stash' && mode == 'normal'",
                        "n",
                        actions::STASH_BRANCH_PROMPT,
                    )
                    // `GitHistoryView` bindings
                    .bind("view == 'git-history' && mode == 'normal'", "e", actions::EDIT_FILE)
                    .bind("view == 'git-history' && mode == 'normal'", "b", actions::HISTORY_BLAME)
                    .bind("view == 'git-history' && mode == 'normal'", "T", actions::BROWSE_TREE)
                    .bind("view == 'git-history' && mode == 'normal'", "]", actions::HUNK_NEXT)
                    .bind("view == 'git-history' && mode == 'normal'", "[", actions::HUNK_PREV)
                    .bind(
                        "view == 'git-history' && mode == 'normal'",
                        "ctrl-f",
                        universal::FILTER_START,
                    )
                    // `GitBlameView` bindings
                    .bind("view == 'git-blame' && mode == 'normal'", "p", actions::BLAME_PARENT)
                    .bind("view == 'git-blame' && mode == 'normal'", "u", actions::BLAME_POP)
                    .bind("view == 'git-blame' && mode == 'normal'", "backspace", actions::BLAME_POP)
                    .bind(
                        "view == 'git-blame' && mode == 'normal'",
                        "i",
                        actions::BLAME_TOGGLE_INSPECTOR,
                    )
                    .bind("view == 'git-blame' && mode == 'normal'", "e", actions::EDIT_FILE)
                    .bind("view == 'git-blame' && mode == 'normal'", "T", actions::BROWSE_TREE)
                    .bind(
                        "view == 'git-blame' && mode == 'normal'",
                        "H",
                        actions::BLAME_OPEN_HISTORY,
                    )
                    .bind("view == 'git-blame' && mode == 'normal'", "]", actions::HUNK_NEXT)
                    .bind("view == 'git-blame' && mode == 'normal'", "[", actions::HUNK_PREV);
            }),
        );
    }
}

struct GitViewFactory {
    config: Arc<GitConfig>,
    runner: GitRunner,
    summary_cache: RepoSummaryCache,
    registry: RepoRegistry,
}

impl ViewFactory for GitViewFactory {
    fn view_type(&self) -> &'static str {
        "git"
    }

    fn reusable(&self) -> bool {
        true
    }

    fn supports_uri(&self, uri: &Uri, _is_dir_hint: Option<bool>) -> Option<u32> {
        if uri.scheme() == "git" && matches!(uri.authority.as_str(), "status" | "log" | "stashes") {
            Some(200)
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
        let initial_lens = match uri.authority.as_str() {
            "log" => GitLens::Log,
            "stashes" => GitLens::Stashes,
            _ => GitLens::Status,
        };
        let path = PathBuf::from(uri.path());
        let repo_root = find_repo_root(&path).unwrap_or(path);
        let mut view = GitView::new(
            uri,
            repo_root,
            initial_lens,
            focus_id,
            self.config.clone(),
            self.runner.clone(),
            self.summary_cache.clone(),
            self.registry.clone(),
            edit_scheme,
        );
        view.request_refresh(ctx);
        Box::new(view)
    }
}

struct GitHistoryViewFactory {
    config: Arc<GitConfig>,
    runner: GitRunner,
    registry: RepoRegistry,
}

impl ViewFactory for GitHistoryViewFactory {
    fn view_type(&self) -> &'static str {
        "git-history"
    }

    fn reusable(&self) -> bool {
        true
    }

    fn supports_uri(&self, uri: &Uri, _is_dir_hint: Option<bool>) -> Option<u32> {
        if uri.scheme() == "git" && uri.authority == "history" {
            Some(200)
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
        let abs = PathBuf::from(uri.path());
        let repo_root = find_repo_root(&abs).unwrap_or_else(|| {
            abs.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| abs.clone())
        });
        let rel_path = abs
            .strip_prefix(&repo_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| abs.to_string_lossy().to_string());
        let mut view = GitHistoryView::new(
            uri,
            repo_root,
            rel_path,
            focus_id,
            self.config.clone(),
            self.runner.clone(),
            self.registry.clone(),
            edit_scheme,
        );
        view.request_refresh(ctx);
        Box::new(view)
    }
}

struct GitBlameViewFactory {
    config: Arc<GitConfig>,
    runner: GitRunner,
    registry: RepoRegistry,
}

impl ViewFactory for GitBlameViewFactory {
    fn view_type(&self) -> &'static str {
        "git-blame"
    }

    fn reusable(&self) -> bool {
        true
    }

    fn supports_uri(&self, uri: &Uri, _is_dir_hint: Option<bool>) -> Option<u32> {
        if uri.scheme() == "git" && uri.authority == "blame" {
            Some(200)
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
        let abs = PathBuf::from(uri.path());
        let repo_root = find_repo_root(&abs).unwrap_or_else(|| {
            abs.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| abs.clone())
        });
        let rel_path = abs
            .strip_prefix(&repo_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| abs.to_string_lossy().to_string());
        let initial_rev = uri.fragment.clone();
        let mut view = GitBlameView::new(
            uri,
            repo_root,
            rel_path,
            initial_rev,
            focus_id,
            self.config.clone(),
            self.runner.clone(),
            self.registry.clone(),
            edit_scheme,
        );
        view.request_refresh(ctx);
        Box::new(view)
    }
}

struct GitHook {
    config: Arc<GitConfig>,
    runner: GitRunner,
    summary_cache: RepoSummaryCache,
    registry: RepoRegistry,
}

impl GitHook {
    fn resolve_repo_from_ctx(&self, action: &ActionInvocation, gctx: &GlobalActionCtx<'_>) -> Option<PathBuf> {
        if let Some(p) = action.args.get("repo").and_then(Value::as_str) {
            let pb = PathBuf::from(p);
            return find_repo_root(&pb).or(Some(pb));
        }
        if let Some(u) = gctx.active_uri {
            if let Some(p) = u.as_file_path()
                && let Some(root) = find_repo_root(&p)
            {
                return Some(root);
            }
            if u.scheme() == "git" {
                if matches!(
                    u.authority.as_str(),
                    "status" | "log" | "stashes" | "diff" | "history" | "blame"
                ) {
                    let p = PathBuf::from(u.path());
                    return find_repo_root(&p).or(Some(p));
                }
                if let Some((slug, _)) = u.authority.split_once('@')
                    && let Some(root) = self.registry.resolve(slug)
                {
                    return Some(root);
                }
            }
        }
        if let Some(u) = gctx.active_hovered_uri
            && let Some(p) = u.as_file_path()
            && let Some(root) = find_repo_root(&p)
        {
            return Some(root);
        }
        None
    }

    fn resolve_target_paths(
        &self,
        action: &ActionInvocation,
        gctx: &GlobalActionCtx<'_>,
        repo_root: &Path,
    ) -> Vec<String> {
        let mut abs_paths: Vec<PathBuf> = Vec::new();
        if !gctx.active_selected_uris.is_empty() {
            for u in gctx.active_selected_uris {
                if let Some(p) = u.as_file_path() {
                    abs_paths.push(p);
                }
            }
        } else if let Some(arr) = action.args.get("paths").and_then(Value::as_array) {
            for v in arr {
                if let Some(s) = v.as_str() {
                    abs_paths.push(PathBuf::from(s));
                }
            }
        } else if let Some(u) = gctx.active_hovered_uri
            && let Some(p) = u.as_file_path()
        {
            abs_paths.push(p);
        } else if let Some(u) = gctx.active_uri
            && let Some(p) = u.as_file_path()
            && p.is_file()
        {
            abs_paths.push(p);
        }

        let mut rels = Vec::new();
        for p in abs_paths {
            if let Ok(r) = p.strip_prefix(repo_root) {
                let s = r.to_string_lossy().replace('\\', "/");
                if !s.is_empty() && !rels.contains(&s) {
                    rels.push(s);
                }
            }
        }
        rels
    }

    fn run_global_git_job(
        &self,
        title: impl Into<String>,
        repo_root: PathBuf,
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
        let cache = self.summary_cache.clone();
        let events = vec![
            AppEvent::VfsInvalidated {
                uri: Uri::file(&repo_root),
            },
            AppEvent::Custom {
                kind: "git.changed".into(),
                payload: json!({ "repo": repo_root.to_string_lossy() }),
            },
        ];
        ctx.run_job(
            title,
            "git",
            false,
            Box::new(move |_id, _flag| {
                Box::pin(async move {
                    let msg = work(runner.clone(), repo_root.clone()).await?;
                    if let Ok(st) = runner.status(&repo_root, false).await {
                        cache.update(repo_root, &st);
                    }
                    Ok(ViewMessage::TaskOutcome(TaskOutcome {
                        status: Some(msg),
                        events,
                        ..Default::default()
                    }))
                })
            }),
        );
    }
}

impl GlobalPluginHook for GitHook {
    fn id(&self) -> &'static str {
        "git"
    }

    fn modeline_segment(&self, active_uri: Option<&Uri>) -> Option<Badge> {
        if !self.config.modeline_branch {
            return None;
        }
        let uri = active_uri?;
        let path = if let Some(p) = uri.as_file_path() {
            p
        } else if uri.scheme() == "git" {
            if matches!(
                uri.authority.as_str(),
                "status" | "log" | "stashes" | "diff" | "history" | "blame"
            ) {
                PathBuf::from(uri.path())
            } else if let Some((slug, _)) = uri.authority.split_once('@') {
                self.registry.resolve(slug)?
            } else {
                return None;
            }
        } else {
            return None;
        };
        let summary = self.summary_cache.get_for_path(&path)?;
        Some(summary.format_modeline_badge(self.config.nerd_icons))
    }

    fn app_entry(
        &self,
        active_uri: Option<&Uri>,
        _active_view_type: Option<&str>,
    ) -> Option<glyphst_sdk::AppEntry> {
        let repo_path = active_uri
            .and_then(|u| u.as_file_path())
            .and_then(|p| find_repo_root(&p));
        let cached = repo_path
            .as_deref()
            .and_then(|p| self.summary_cache.get_for_path(p));
        let (badge, summary) = if let Some(ref s) = cached {
            let dirty = s.staged + s.unstaged + s.untracked + s.conflicts;
            let badge_txt = if dirty > 0 {
                format!("{} ±{dirty}", s.branch)
            } else {
                s.branch.clone()
            };
            let tok = if s.conflicts > 0 {
                ThemeToken::StatusError
            } else if dirty > 0 {
                ThemeToken::StatusWarning
            } else {
                ThemeToken::StatusSuccess
            };
            let repo_name = repo_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "repo".into());
            (
                Some(Badge::new(badge_txt, tok)),
                format!("{repo_name} ({})", s.branch),
            )
        } else if let Some(ref root) = repo_path {
            let repo_name = root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "repo".into());
            (None, format!("{repo_name} · status & commits"))
        } else {
            (None, "Repository status, graph & diffs".into())
        };

        Some(glyphst_sdk::AppEntry {
            id: "git".into(),
            label: "Git".into(),
            icon: glyphs::GIT,
            accent: ThemeToken::AccentSecondary,
            launch_action: ActionId::new(actions::OPEN_STATUS),
            view_types: vec!["git".into()],
            badge,
            summary,
            priority: 20,
        })
    }

    fn header_segment(&self, _active_uri: Option<&Uri>) -> Option<Badge> {
        // Git branch & dirty count are already rendered on the `Git` App Switcher pill.
        None
    }

    fn app_preview(&self, active_uri: Option<&Uri>, _width: u16, _height: u16) -> Option<UiNode> {
        let repo_path = active_uri
            .and_then(|u| u.as_file_path())
            .and_then(|p| find_repo_root(&p));
        let mut lines: Vec<Vec<StyledSpan>> = Vec::new();
        if let Some(ref root) = repo_path {
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| root.display().to_string());
            lines.push(vec![
                StyledSpan::plain(" Repo:     ").fg(ThemeToken::FgMuted),
                StyledSpan::plain(name).fg(ThemeToken::FgPrimary).bold(),
            ]);
            if let Some(s) = self.summary_cache.get_for_path(root) {
                lines.push(vec![
                    StyledSpan::plain(" Branch:   ").fg(ThemeToken::FgMuted),
                    StyledSpan::plain(format!("{} (↑{} ↓{})", s.branch, s.ahead, s.behind))
                        .fg(ThemeToken::AccentPrimary)
                        .bold(),
                ]);
                lines.push(vec![
                    StyledSpan::plain(" Staged:   ").fg(ThemeToken::FgMuted),
                    StyledSpan::plain(format!("{}", s.staged)).fg(if s.staged > 0 {
                        ThemeToken::StatusSuccess
                    } else {
                        ThemeToken::FgSecondary
                    }),
                    StyledSpan::plain("   Unstaged: ").fg(ThemeToken::FgMuted),
                    StyledSpan::plain(format!("{}", s.unstaged)).fg(if s.unstaged > 0 {
                        ThemeToken::StatusWarning
                    } else {
                        ThemeToken::FgSecondary
                    }),
                ]);
                lines.push(vec![
                    StyledSpan::plain(" Untrack:  ").fg(ThemeToken::FgMuted),
                    StyledSpan::plain(format!("{}", s.untracked)).fg(ThemeToken::FgSecondary),
                ]);
                if s.conflicts > 0 {
                    lines.push(vec![
                        StyledSpan::plain(" Conflict: ").fg(ThemeToken::FgMuted),
                        StyledSpan::plain(format!("{}", s.conflicts))
                            .fg(ThemeToken::StatusError)
                            .bold(),
                    ]);
                }
            } else {
                lines.push(vec![
                    StyledSpan::plain(" Open Git to inspect live status & commit graph.")
                        .fg(ThemeToken::FgMuted)
                        .italic(),
                ]);
            }
        } else {
            lines.push(vec![
                StyledSpan::plain(" Active directory is not a Git repository.")
                    .fg(ThemeToken::FgMuted),
            ]);
            lines.push(vec![
                StyledSpan::plain(" Navigate into a repo in Files or hover `.git`.")
                    .fg(ThemeToken::FgMuted)
                    .italic(),
            ]);
        }
        lines.push(Vec::new());
        lines.push(vec![
            StyledSpan::plain(" Space g s: status · Space g l: commit graph")
                .fg(ThemeToken::FgMuted),
        ]);
        Some(UiNode::RichText {
            lines,
            scroll_offset: 0,
            wrap: true,
            bg: Some(ThemeToken::BgPanel.into()),
            border: None,
            title: None,
        })
    }

    fn handle_action(
        &mut self,
        action: &ActionInvocation,
        gctx: &mut GlobalActionCtx<'_>,
    ) -> ActionResult {
        match action.id.as_str() {
            actions::OPEN_STATUS
            | actions::OPEN_STATUS_SPLIT
            | actions::OPEN_LOG
            | actions::OPEN_STASHES => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                self.registry.register(&repo);
                let authority = match action.id.as_str() {
                    actions::OPEN_LOG => "log",
                    actions::OPEN_STASHES => "stashes",
                    _ => "status",
                };
                let target = if action.id.as_str() == actions::OPEN_STATUS_SPLIT {
                    OpenTarget::SplitHorizontal
                } else {
                    OpenTarget::SameWindow
                };
                let uri = Uri::new("git", authority, repo.to_string_lossy());
                gctx.ctx.open_uri(uri, Some("git".into()), target);
                ActionResult::Handled
            }
            actions::STASH_MENU => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let repo_str = repo.to_string_lossy().to_string();
                gctx.ctx.open_transient(
                    TransientSpec::new("git.stash_global", "Git Stash Options")
                        .action(
                            TransientAction::new("a", "Stash all changes", actions::STASH_PUSH_ALL)
                                .with_args(json!({ "repo": repo_str })),
                        )
                        .action(
                            TransientAction::new(
                                "i",
                                "Stash all changes (keep index)",
                                actions::STASH_PUSH_KEEP_INDEX,
                            )
                            .with_args(json!({ "repo": repo_str })),
                        )
                        .action(
                            TransientAction::new(
                                "U",
                                "Stash including untracked files",
                                actions::STASH_PUSH_UNTRACKED,
                            )
                            .with_args(json!({ "repo": repo_str })),
                        )
                        .action(
                            TransientAction::new(
                                "s",
                                "Stash staged changes only",
                                actions::STASH_PUSH_STAGED,
                            )
                            .with_args(json!({ "repo": repo_str })),
                        )
                        .action(
                            TransientAction::new(
                                "u",
                                "Stash unstaged changes only",
                                actions::STASH_PUSH_UNSTAGED,
                            )
                            .with_args(json!({ "repo": repo_str })),
                        )
                        .action(
                            TransientAction::new(
                                "p",
                                "Pop latest stash (stash@{0})",
                                actions::STASH_POP_LATEST,
                            )
                            .with_args(json!({ "repo": repo_str })),
                        )
                        .action(
                            TransientAction::new(
                                "y",
                                "Apply latest stash (stash@{0})",
                                actions::STASH_APPLY_LATEST,
                            )
                            .with_args(json!({ "repo": repo_str })),
                        )
                        .action(
                            TransientAction::new("l", "Open Stashes lens", actions::OPEN_STASHES)
                                .with_args(json!({ "repo": repo_str })),
                        ),
                );
                ActionResult::Handled
            }
            actions::STASH_PUSH_ALL
            | actions::STASH_PUSH_KEEP_INDEX
            | actions::STASH_PUSH_UNTRACKED
            | actions::STASH_PUSH_STAGED
            | actions::STASH_PUSH_UNSTAGED => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let mode = match action.id.as_str() {
                    actions::STASH_PUSH_KEEP_INDEX => StashMode::KeepIndex,
                    actions::STASH_PUSH_UNTRACKED => StashMode::IncludeUntracked,
                    actions::STASH_PUSH_STAGED => StashMode::Staged,
                    actions::STASH_PUSH_UNSTAGED => StashMode::Unstaged,
                    _ => StashMode::All,
                };
                let msg = action
                    .args
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.run_global_git_job(
                    "Git Stash",
                    repo,
                    move |runner, r| {
                        Box::pin(async move { runner.stash_push(&r, &msg, mode).await })
                    },
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::STASH_POP_LATEST | actions::STASH_APPLY_LATEST => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let is_pop = action.id.as_str() == actions::STASH_POP_LATEST;
                self.run_global_git_job(
                    if is_pop { "Pop latest stash" } else { "Apply latest stash" },
                    repo,
                    move |runner, r| {
                        Box::pin(async move {
                            if is_pop {
                                runner.stash_pop(&r, "stash@{0}").await
                            } else {
                                runner.stash_apply(&r, "stash@{0}").await
                            }
                        })
                    },
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::BROWSE_HEAD => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let tree_uri = self.registry.tree_uri(&repo, "HEAD");
                gctx.ctx
                    .open_uri(tree_uri, Some("files".into()), OpenTarget::SameWindow);
                gctx.ctx.set_status("Browsing HEAD snapshot (git:// VFS)");
                ActionResult::Handled
            }
            actions::FILE_DIFF => {
                let target_uri = action
                    .args
                    .get("uri")
                    .and_then(Value::as_str)
                    .and_then(|s| Uri::parse(s).ok())
                    .or_else(|| gctx.active_hovered_uri.cloned())
                    .or_else(|| gctx.active_uri.cloned());
                let Some(u) = target_uri else {
                    gctx.ctx.set_error("No file focused for Git diff");
                    return ActionResult::Handled;
                };
                let Some(path) = u.as_file_path() else {
                    gctx.ctx.set_error("Git diff requires a local file:// target");
                    return ActionResult::Handled;
                };
                if find_repo_root(&path).is_none() {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                }
                let diff_uri = Uri::new("git", "diff", path.to_string_lossy());
                gctx.ctx
                    .open_uri(diff_uri, Some("pager".into()), OpenTarget::SameWindow);
                ActionResult::Handled
            }
            actions::FILE_HISTORY => {
                let target_uri = action
                    .args
                    .get("uri")
                    .and_then(Value::as_str)
                    .and_then(|s| Uri::parse(s).ok())
                    .or_else(|| gctx.active_hovered_uri.cloned())
                    .or_else(|| gctx.active_uri.cloned());
                let Some(u) = target_uri else {
                    gctx.ctx.set_error("No file focused for Git history");
                    return ActionResult::Handled;
                };
                let Some(path) = u.as_file_path() else {
                    gctx.ctx.set_error("Git file history requires a local file:// target");
                    return ActionResult::Handled;
                };
                if path.is_dir() {
                    gctx.ctx.set_error("Select a file to inspect its Git history");
                    return ActionResult::Handled;
                }
                let Some(repo) = find_repo_root(&path) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                self.registry.register(&repo);
                let hist_uri = Uri::new("git", "history", path.to_string_lossy());
                gctx.ctx
                    .open_uri(hist_uri, Some("git-history".into()), OpenTarget::SameWindow);
                ActionResult::Handled
            }
            actions::FILE_BLAME => {
                let target_uri = action
                    .args
                    .get("uri")
                    .and_then(Value::as_str)
                    .and_then(|s| Uri::parse(s).ok())
                    .or_else(|| gctx.active_hovered_uri.cloned())
                    .or_else(|| gctx.active_uri.cloned());
                let Some(u) = target_uri else {
                    gctx.ctx.set_error("No file focused for Git blame");
                    return ActionResult::Handled;
                };
                let Some(path) = u.as_file_path() else {
                    gctx.ctx.set_error("Git blame requires a local file:// target");
                    return ActionResult::Handled;
                };
                if path.is_dir() {
                    gctx.ctx.set_error("Select a file to run Git blame");
                    return ActionResult::Handled;
                }
                let Some(repo) = find_repo_root(&path) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                self.registry.register(&repo);
                let line = action
                    .args
                    .get("cursor_line")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .or(gctx.active_cursor_line)
                    .unwrap_or(0);
                let blame_uri = Uri::new("git", "blame", path.to_string_lossy());
                gctx.ctx.open_uri_at_line(
                    blame_uri,
                    Some("git-blame".into()),
                    OpenTarget::SameWindow,
                    line,
                );
                ActionResult::Handled
            }
            actions::PREVIEW_HUNK
            | actions::STAGE_HUNK_AT_CURSOR
            | actions::REVERT_HUNK_AT_CURSOR => {
                let target_uri = action
                    .args
                    .get("uri")
                    .and_then(Value::as_str)
                    .and_then(|s| Uri::parse(s).ok())
                    .or_else(|| gctx.active_uri.cloned())
                    .or_else(|| gctx.active_hovered_uri.cloned());
                let Some(path) = target_uri.and_then(|u| u.as_file_path()) else {
                    gctx.ctx.set_error("Hunk action requires a local file:// buffer");
                    return ActionResult::Handled;
                };
                let Some(repo) = find_repo_root(&path) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let Ok(rel) = path.strip_prefix(&repo) else {
                    return ActionResult::Handled;
                };
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                let line = action
                    .args
                    .get("cursor_line")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .or(gctx.active_cursor_line)
                    .unwrap_or(0);
                let ctx_lines = self.config.diff_context_lines;

                if action.id.as_str() == actions::PREVIEW_HUNK {
                    let runner = self.runner.clone();
                    gctx.ctx.run_vfs_task(Box::new(move |_vfs| {
                        Box::pin(async move {
                            let unstaged = runner
                                .diff_file(&repo, &rel_str, false, ctx_lines)
                                .await
                                .unwrap_or_default();
                            if let Some((fi, hi)) = find_hunk_at_line(&unstaged, line)
                                && let Some(patch) = build_hunk_patch(&unstaged[fi], hi)
                            {
                                return ViewMessage::TaskOutcome(TaskOutcome {
                                    status: Some(format!("Previewing unstaged hunk at Ln {}", line + 1)),
                                    open_scratch: Some((
                                        "git-hunk-preview.diff".into(),
                                        patch,
                                        OpenTarget::SplitVertical,
                                    )),
                                    ..Default::default()
                                });
                            }
                            let staged = runner
                                .diff_file(&repo, &rel_str, true, ctx_lines)
                                .await
                                .unwrap_or_default();
                            if let Some((fi, hi)) = find_hunk_at_line(&staged, line)
                                && let Some(patch) = build_hunk_patch(&staged[fi], hi)
                            {
                                return ViewMessage::TaskOutcome(TaskOutcome {
                                    status: Some(format!("Previewing staged hunk at Ln {}", line + 1)),
                                    open_scratch: Some((
                                        "git-hunk-preview.diff".into(),
                                        patch,
                                        OpenTarget::SplitVertical,
                                    )),
                                    ..Default::default()
                                });
                            }
                            ViewMessage::TaskOutcome(TaskOutcome {
                                status: Some(format!("No changed hunk at Ln {}", line + 1)),
                                ..Default::default()
                            })
                        })
                    }));
                    return ActionResult::Handled;
                }

                let is_stage = action.id.as_str() == actions::STAGE_HUNK_AT_CURSOR;
                let title = if is_stage {
                    format!("Stage hunk at Ln {}", line + 1)
                } else {
                    format!("Revert hunk at Ln {}", line + 1)
                };
                self.run_global_git_job(
                    title,
                    repo,
                    move |runner, r| {
                        Box::pin(async move {
                            let diffs = runner.diff_file(&r, &rel_str, false, ctx_lines).await?;
                            let Some((fi, hi)) = find_hunk_at_line(&diffs, line) else {
                                return Err(format!("No unstaged hunk at Ln {}", line + 1));
                            };
                            let patch = build_hunk_patch(&diffs[fi], hi)
                                .ok_or_else(|| "Failed to build hunk patch".to_string())?;
                            if is_stage {
                                runner.apply_patch(&r, &patch, true, false).await?;
                                Ok(format!("Staged hunk at Ln {}", line + 1))
                            } else {
                                runner.apply_patch(&r, &patch, false, true).await?;
                                Ok(format!("Reverted hunk at Ln {}", line + 1))
                            }
                        })
                    },
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::PROCESS_LOG => {
                gctx.ctx.open_scratch_buffer(
                    "git-process-log.txt",
                    self.runner.process_log.format_log(),
                    None,
                    OpenTarget::SplitVertical,
                );
                ActionResult::Handled
            }
            actions::BRANCH_PICKER => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let runner = self.runner.clone();
                gctx.ctx.run_vfs_task(Box::new(move |_vfs| {
                    Box::pin(async move {
                        let branches = runner.list_branches(&repo).await.unwrap_or_default();
                        let items: Vec<PickerItem> = branches
                            .into_iter()
                            .map(|b| {
                                let tag = if b.is_current {
                                    "HEAD"
                                } else if b.is_remote {
                                    "remote"
                                } else {
                                    "local"
                                };
                                let detail = if b.track.is_empty() {
                                    b.subject
                                } else {
                                    format!("{}  {}", b.track, b.subject)
                                };
                                PickerItem::new(
                                    b.name.clone(),
                                    tag,
                                    detail,
                                    ActionInvocation::with_args(
                                        actions::BRANCH_CHECKOUT,
                                        json!({
                                            "branch": b.name,
                                            "repo": repo.to_string_lossy(),
                                        }),
                                    ),
                                )
                                .active(b.is_current)
                            })
                            .collect();
                        ViewMessage::TaskOutcome(TaskOutcome {
                            open_picker: Some(PickerSpec {
                                title: "Git Checkout Branch".into(),
                                prompt: "Branch: ".into(),
                                placeholder: "Filter branches or type new name to create".into(),
                                items,
                                fallback_action: Some(actions::BRANCH_CREATE.into()),
                            }),
                            ..Default::default()
                        })
                    })
                }));
                ActionResult::Handled
            }
            actions::REFLOG_UNDO => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let runner = self.runner.clone();
                gctx.ctx.run_vfs_task(Box::new(move |_vfs| {
                    Box::pin(async move {
                        let entries = runner.list_reflog(&repo, 40).await.unwrap_or_default();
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
                                placeholder: "Select earlier reflog target".into(),
                                items,
                                fallback_action: None,
                            }),
                            ..Default::default()
                        })
                    })
                }));
                ActionResult::Handled
            }
            actions::BRANCH_CHECKOUT => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let Some(branch) = action
                    .args
                    .get("branch")
                    .or_else(|| action.args.get("input"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    return ActionResult::Handled;
                };
                self.run_global_git_job(
                    format!("Checkout {branch}"),
                    repo,
                    move |runner, r| {
                        Box::pin(async move {
                            runner
                                .run_mutate(&r, &["checkout".into(), branch.clone()], None)
                                .await?;
                            Ok(format!("Checked out {branch}"))
                        })
                    },
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::BRANCH_CREATE => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let Some(branch) = action
                    .args
                    .get("branch")
                    .or_else(|| action.args.get("input"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    return ActionResult::Handled;
                };
                self.run_global_git_job(
                    format!("Create branch {branch}"),
                    repo,
                    move |runner, r| {
                        Box::pin(async move {
                            runner
                                .run_mutate(
                                    &r,
                                    &["checkout".into(), "-b".into(), branch.clone()],
                                    None,
                                )
                                .await?;
                            Ok(format!("Created & checked out {branch}"))
                        })
                    },
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::BRANCH_MERGE => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    return ActionResult::Handled;
                };
                let Some(branch) = action
                    .args
                    .get("branch")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    return ActionResult::Handled;
                };
                self.run_global_git_job(
                    format!("Merge {branch}"),
                    repo,
                    move |runner, r| {
                        Box::pin(async move {
                            let out = runner
                                .run_mutate(&r, &["merge".into(), branch.clone()], None)
                                .await?;
                            Ok(if out.is_empty() {
                                format!("Merged {branch}")
                            } else {
                                out
                            })
                        })
                    },
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::BRANCH_DELETE | actions::BRANCH_FORCE_DELETE => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    return ActionResult::Handled;
                };
                let Some(branch) = action
                    .args
                    .get("branch")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    return ActionResult::Handled;
                };
                let flag = if action.id.as_str() == actions::BRANCH_FORCE_DELETE {
                    "-D"
                } else {
                    "-d"
                };
                self.run_global_git_job(
                    format!("Delete branch {branch}"),
                    repo,
                    move |runner, r| {
                        Box::pin(async move {
                            runner
                                .run_mutate(
                                    &r,
                                    &["branch".into(), flag.into(), branch.clone()],
                                    None,
                                )
                                .await?;
                            Ok(format!("Deleted branch {branch}"))
                        })
                    },
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::REFLOG_RESET => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    return ActionResult::Handled;
                };
                let Some(target) = action
                    .args
                    .get("target")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    return ActionResult::Handled;
                };
                self.run_global_git_job(
                    format!("Reset HEAD to {target}"),
                    repo,
                    move |runner, r| {
                        Box::pin(async move {
                            runner
                                .run_mutate(
                                    &r,
                                    &["reset".into(), "--mixed".into(), target.clone()],
                                    None,
                                )
                                .await?;
                            Ok(format!("Undid to {target} (--mixed)"))
                        })
                    },
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::STAGE_FILES => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let paths = self.resolve_target_paths(action, gctx, &repo);
                if paths.is_empty() {
                    gctx.ctx.set_status("No files selected to stage");
                    return ActionResult::Handled;
                }
                self.run_global_git_job(
                    format!("Git stage {} item(s)", paths.len()),
                    repo,
                    move |runner, r| Box::pin(async move { runner.stage_paths(&r, &paths).await }),
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::UNSTAGE_FILES => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let paths = self.resolve_target_paths(action, gctx, &repo);
                if paths.is_empty() {
                    gctx.ctx.set_status("No files selected to unstage");
                    return ActionResult::Handled;
                }
                self.run_global_git_job(
                    format!("Git unstage {} item(s)", paths.len()),
                    repo,
                    move |runner, r| Box::pin(async move { runner.unstage_paths(&r, &paths).await }),
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            actions::DISCARD_FILES => {
                let Some(repo) = self.resolve_repo_from_ctx(action, gctx) else {
                    gctx.ctx.set_error("Not inside a Git repository");
                    return ActionResult::Handled;
                };
                let paths = self.resolve_target_paths(action, gctx, &repo);
                if paths.is_empty() {
                    gctx.ctx.set_status("No files selected to discard");
                    return ActionResult::Handled;
                }
                self.run_global_git_job(
                    format!("Git discard {} item(s)", paths.len()),
                    repo,
                    move |runner, r| {
                        Box::pin(async move {
                            let st = runner.status(&r, false).await?;
                            let mut tracked = Vec::new();
                            let mut untracked = Vec::new();
                            for p in paths {
                                if st.untracked.iter().any(|u| u.path == p) {
                                    untracked.push(p);
                                } else {
                                    tracked.push(p);
                                }
                            }
                            runner.discard_paths(&r, &tracked, &untracked).await
                        })
                    },
                    gctx.ctx,
                );
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::build_line_range_patch;
    use glyphst_sdk::{MetadataFetcher, VfsProvider};
    use std::process::Command;

    fn run_git_sync(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Glyphst Test")
            .env("GIT_AUTHOR_EMAIL", "test@glyphst.dev")
            .env("GIT_COMMITTER_NAME", "Glyphst Test")
            .env("GIT_COMMITTER_EMAIL", "test@glyphst.dev")
            .output()
            .expect("git binary must be installed for tests");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_temp_repo(tag: &str) -> PathBuf {
        let tmp = std::env::temp_dir().join(format!(
            "glyphst_git_unit_{tag}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        run_git_sync(&tmp, &["init", "-b", "main"]);
        std::fs::write(tmp.join("README.md"), "# Hello\n").unwrap();
        std::fs::write(
            tmp.join("src").join("lib.rs"),
            "line1\nline2\nline3\nline4\nline5\n",
        )
        .unwrap();
        run_git_sync(&tmp, &["add", "."]);
        run_git_sync(&tmp, &["commit", "-m", "initial commit"]);
        tmp
    }

    #[tokio::test]
    async fn surgical_line_range_stage_and_unstage_against_real_git() {
        let repo = init_temp_repo("surgical");
        let runner = GitRunner::default();

        // Modify line2 -> add three new lines
        std::fs::write(
            repo.join("src").join("lib.rs"),
            "line1\nnew_a\nnew_b\nnew_c\nline3\nline4\nline5\n",
        )
        .unwrap();

        let diffs = runner.diff_file(&repo, "src/lib.rs", false, 3).await.unwrap();
        assert_eq!(diffs.len(), 1);
        let hunk = &diffs[0].hunks[0];
        let new_b_idx = hunk
            .lines
            .iter()
            .position(|l| l.text == "new_b")
            .expect("new_b line present");

        // Stage ONLY `new_b` (leaving `line2` deletion, `new_a`, and `new_c` unstaged!)
        let patch = build_line_range_patch(&diffs[0], 0, new_b_idx, new_b_idx, false).unwrap();
        runner.apply_patch(&repo, &patch, true, false).await.unwrap();

        let staged = runner.diff_file(&repo, "src/lib.rs", true, 3).await.unwrap();
        assert_eq!(staged.len(), 1);
        let staged_added: Vec<&str> = staged[0].hunks[0]
            .lines
            .iter()
            .filter(|l| l.kind == diff::DiffLineKind::Added)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(staged_added, vec!["new_b"]);

        // Now reverse-unstage ONLY `new_b` -> index becomes clean again!
        let rev_idx = staged[0].hunks[0]
            .lines
            .iter()
            .position(|l| l.text == "new_b")
            .unwrap();
        let unstage_patch =
            build_line_range_patch(&staged[0], 0, rev_idx, rev_idx, true).unwrap();
        runner
            .apply_patch(&repo, &unstage_patch, true, true)
            .await
            .unwrap();
        let staged_after = runner.diff_file(&repo, "src/lib.rs", true, 3).await.unwrap();
        assert!(staged_after.is_empty());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn metadata_fetcher_computes_file_and_folder_rollup_badges_and_clears_when_clean() {
        let repo = init_temp_repo("badges");
        let runner = GitRunner::default();
        let cache = RepoSummaryCache::default();
        let fetcher = GitMetadataFetcher::new(runner.clone(), cache.clone(), true, false);

        std::fs::write(repo.join("src").join("lib.rs"), "changed\n").unwrap();
        std::fs::write(repo.join("untracked.txt"), "hello\n").unwrap();

        let uris = vec![
            Uri::file(repo.join("README.md")),
            Uri::file(repo.join("src")),
            Uri::file(repo.join("src").join("lib.rs")),
            Uri::file(repo.join("untracked.txt")),
        ];
        let res = fetcher.fetch_batch(&uris).await;
        let map: std::collections::HashMap<Uri, Vec<Badge>> = res.into_iter().collect();

        assert!(map[&Uri::file(repo.join("README.md"))].is_empty());
        assert_eq!(map[&Uri::file(repo.join("src"))][0].text, "~"); // recursive folder rollup!
        assert_eq!(map[&Uri::file(repo.join("src").join("lib.rs"))][0].text, "M");
        assert_eq!(map[&Uri::file(repo.join("untracked.txt"))][0].text, "?");

        // Modeline summary cache is hot right after fetch_batch!
        let summary = cache.get_for_path(&repo).expect("cached summary");
        assert_eq!(summary.branch, "main");
        assert_eq!(summary.unstaged, 1);
        assert_eq!(summary.untracked, 1);

        // Clean working tree -> fetcher returns empty badges to clear stale entries!
        run_git_sync(&repo, &["checkout", "--", "src/lib.rs"]);
        std::fs::remove_file(repo.join("untracked.txt")).unwrap();
        let res2 = fetcher.fetch_batch(&uris).await;
        let map2: std::collections::HashMap<Uri, Vec<Badge>> = res2.into_iter().collect();
        assert!(map2[&Uri::file(repo.join("src"))].is_empty());
        assert!(map2[&Uri::file(repo.join("src").join("lib.rs"))].is_empty());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn git_vfs_time_travel_list_read_diff_and_copy_to_disk() {
        let repo = init_temp_repo("vfs");
        let runner = GitRunner::default();
        let registry = RepoRegistry::default();
        let vfs = GitVfsProvider::new(runner, registry.clone(), 3);

        // Mutate working tree so HEAD differs from disk
        std::fs::write(repo.join("README.md"), "# Modified\n").unwrap();

        // 1. `git://diff/<abs-path>` returns live unified diff
        let diff_uri = Uri::new("git", "diff", repo.join("README.md").to_string_lossy());
        let diff_bytes = vfs.read(&diff_uri).await.unwrap();
        let diff_str = String::from_utf8_lossy(&diff_bytes);
        assert!(diff_str.contains("-# Hello"));
        assert!(diff_str.contains("+# Modified"));

        // 2. `git://<slug>@HEAD/` lists historical root and reads historical blob
        let head_root = registry.tree_uri(&repo, "HEAD");
        let entries = vfs.list(&head_root).await.unwrap();
        assert!(entries.iter().any(|e| e.name == "README.md"));
        assert!(entries.iter().any(|e| e.name == "src" && e.is_dir()));

        let old_readme = vfs.read(&head_root.join("README.md")).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&old_readme), "# Hello\n");

        // 3. `copy` from `git://<slug>@HEAD/README.md` extracts directly to a `file://` path!
        let restored = repo.join("README.restored.md");
        vfs.copy(&head_root.join("README.md"), &Uri::file(&restored))
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&restored).unwrap(), "# Hello\n");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn gutter_marks_for_file_reports_added_modified_and_deleted_lines() {
        use glyphst_sdk::{GutterMarkKind, LineDecorationFetcher};

        let repo = init_temp_repo("gutter");
        let lib_path = repo.join("src").join("lib.rs");
        std::fs::write(
            &lib_path,
            "L1\nL2\nL3\nL4\nL5\nL6\nL7\nL8\nL9\nL10\n",
        )
        .unwrap();
        run_git_sync(&repo, &["add", "."]);
        run_git_sync(&repo, &["commit", "-m", "ten lines"]);

        // 0: L2 (L1 deleted above -> DeletedAbove at 0)
        // 1: L3
        // 2: L4_mod (Modified — replaced L4)
        // 3: L4_extra (Added — extra line beyond old_count)
        // 4: L5
        // 5: L6 (L7 deleted below -> DeletedBelow at 5)
        // 6: L8
        // 7: L9
        // 8: L10
        // 9: L11_added (Added)
        std::fs::write(
            &lib_path,
            "L2\nL3\nL4_mod\nL4_extra\nL5\nL6\nL8\nL9\nL10\nL11_added\n",
        )
        .unwrap();

        let runner = GitRunner::default();
        let fetcher = GitGutterFetcher::new(runner);
        let marks: std::collections::BTreeMap<usize, GutterMarkKind> = fetcher
            .fetch_lines(&Uri::file(&lib_path))
            .await
            .into_iter()
            .collect();

        assert_eq!(marks.get(&0), Some(&GutterMarkKind::DeletedAbove));
        assert_eq!(marks.get(&1), None);
        assert_eq!(marks.get(&2), Some(&GutterMarkKind::Modified));
        assert_eq!(marks.get(&3), Some(&GutterMarkKind::Added));
        assert_eq!(marks.get(&5), Some(&GutterMarkKind::DeletedBelow));
        assert_eq!(marks.get(&9), Some(&GutterMarkKind::Added));

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn log_commits_graph_and_lazygit_pipe_engine_against_real_git() {
        let repo = init_temp_repo("graph");
        run_git_sync(&repo, &["checkout", "-b", "feat"]);
        std::fs::write(repo.join("feat.txt"), "feature\n").unwrap();
        run_git_sync(&repo, &["add", "."]);
        run_git_sync(&repo, &["commit", "-m", "feat commit"]);

        run_git_sync(&repo, &["checkout", "main"]);
        std::fs::write(repo.join("main.txt"), "main work\n").unwrap();
        run_git_sync(&repo, &["add", "."]);
        run_git_sync(&repo, &["commit", "-m", "main commit"]);

        run_git_sync(&repo, &["merge", "--no-ff", "feat", "-m", "merge feat"]);

        let runner = GitRunner::default();
        let commits = runner.log_commits_graph(&repo, 20, true).await.unwrap();
        assert!(commits.len() >= 4, "expected >=4 commits, got {commits:?}");
        assert_eq!(commits[0].subject, "merge feat");
        assert_eq!(commits[0].parents.len(), 2, "merge commit should expose 2 parent SHAs");

        let pipe_sets = graph::compute_pipe_sets(&commits);
        assert_eq!(pipe_sets.len(), commits.len());
        let merge_line: String = graph::render_pipe_set(
            &pipe_sets[0],
            Some(&commits[0].sha),
            None,
            graph::ResolvedGraphStyle::BoxDrawing,
        )
        .into_iter()
        .map(|s| s.text)
        .collect();
        assert!(
            merge_line.contains('◎') && merge_line.contains('╮'),
            "expected rounded lazygit merge graph row, got: {merge_line:?}"
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn stash_modes_apply_pop_rename_and_drop_against_real_git() {
        let repo = init_temp_repo("stash");
        let runner = GitRunner::default();

        // 1. Stash all with message
        std::fs::write(repo.join("README.md"), "# Stashed v1\n").unwrap();
        runner
            .stash_push(&repo, "wip-one", StashMode::All)
            .await
            .unwrap();
        let stashes = runner.list_stashes(&repo).await.unwrap();
        assert_eq!(stashes.len(), 1);
        assert!(stashes[0].message.contains("wip-one"));
        assert_eq!(std::fs::read_to_string(repo.join("README.md")).unwrap(), "# Hello\n");

        // 2. Rename stash
        runner
            .stash_rename(&repo, "stash@{0}", "wip-renamed")
            .await
            .unwrap();
        let stashes2 = runner.list_stashes(&repo).await.unwrap();
        assert_eq!(stashes2.len(), 1);
        assert!(stashes2[0].message.contains("wip-renamed"));

        // 3. Apply keeps stash, restores worktree
        runner.stash_apply(&repo, "stash@{0}").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join("README.md")).unwrap(),
            "# Stashed v1\n"
        );
        assert_eq!(runner.list_stashes(&repo).await.unwrap().len(), 1);

        // 4. Drop removes stash
        runner.stash_drop(&repo, "stash@{0}").await.unwrap();
        assert!(runner.list_stashes(&repo).await.unwrap().is_empty());

        // 5. Stash include-untracked + pop restores untracked file
        std::fs::write(repo.join("brand_new.txt"), "hello\n").unwrap();
        runner
            .stash_push(&repo, "with-untracked", StashMode::IncludeUntracked)
            .await
            .unwrap();
        assert!(!repo.join("brand_new.txt").exists());
        runner.stash_pop(&repo, "stash@{0}").await.unwrap();
        assert!(repo.join("brand_new.txt").exists());
        assert!(runner.list_stashes(&repo).await.unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn file_history_follows_renames_and_loads_commit_diff() {
        let repo = init_temp_repo("history");
        let old_p = repo.join("src").join("old.rs");
        let new_p = repo.join("src").join("new.rs");
        std::fs::write(&old_p, "fn v1() {}\n").unwrap();
        run_git_sync(&repo, &["add", "."]);
        run_git_sync(&repo, &["commit", "-m", "add old.rs"]);

        std::fs::write(&old_p, "fn v1() {}\nfn v2() {}\n").unwrap();
        run_git_sync(&repo, &["add", "."]);
        run_git_sync(&repo, &["commit", "-m", "modify old.rs"]);

        run_git_sync(&repo, &["mv", "src/old.rs", "src/new.rs"]);
        std::fs::write(&new_p, "fn v1() {}\nfn v2() {}\nfn v3() {}\n").unwrap();
        run_git_sync(&repo, &["add", "."]);
        run_git_sync(&repo, &["commit", "-m", "rename to new.rs"]);

        let runner = GitRunner::default();
        let hist = runner.file_history(&repo, "src/new.rs", 50).await.unwrap();
        assert_eq!(hist.len(), 3, "expected 3 commits across rename: {hist:?}");
        assert_eq!(hist[0].commit.subject, "rename to new.rs");
        assert_eq!(hist[0].path_at_commit, "src/new.rs");
        assert_eq!(hist[2].commit.subject, "add old.rs");
        assert_eq!(hist[2].path_at_commit, "src/old.rs");

        let (pre, diffs) = runner
            .show_commit_file(&repo, &hist[2].commit.sha, &hist[2].path_at_commit, 3)
            .await
            .unwrap();
        assert!(!pre.is_empty());
        assert!(!diffs.is_empty());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn blame_file_parses_porcelain_commits_and_previous_parent_links() {
        let repo = init_temp_repo("blame");
        let lib_p = repo.join("src").join("lib.rs");
        std::fs::write(&lib_p, "alpha\nbeta_v1\ngamma\n").unwrap();
        run_git_sync(&repo, &["add", "."]);
        run_git_sync(&repo, &["commit", "-m", "commit one"]);

        std::fs::write(&lib_p, "alpha\nbeta_v2\ngamma\n").unwrap();
        run_git_sync(&repo, &["add", "."]);
        run_git_sync(&repo, &["commit", "-m", "commit two"]);

        std::fs::write(&lib_p, "alpha\nbeta_v3\ngamma\n").unwrap();
        run_git_sync(&repo, &["add", "."]);
        run_git_sync(&repo, &["commit", "-m", "commit three"]);

        let runner = GitRunner::default();
        let blame = runner.blame_file(&repo, None, "src/lib.rs").await.unwrap();
        assert_eq!(blame.len(), 3);
        assert_eq!(blame[0].summary, "commit one");
        assert_eq!(blame[1].summary, "commit three");
        assert_eq!(blame[2].summary, "commit one");
        let (prev_sha, prev_path) = blame[1]
            .previous
            .clone()
            .expect("commit three should point to parent commit two");
        assert_eq!(prev_path, "src/lib.rs");

        // Re-blaming at parent commit shows commit two on line 2!
        let parent_blame = runner
            .blame_file(&repo, Some(&prev_sha), &prev_path)
            .await
            .unwrap();
        assert_eq!(parent_blame[1].summary, "commit two");
        assert_eq!(parent_blame[1].content, "beta_v2");

        let _ = std::fs::remove_dir_all(&repo);
    }
}
