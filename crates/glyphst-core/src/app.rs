use crate::jobs::JobManager;
use crate::keymap::{KeyDispatch, KeymapEngine};
use crate::overlay::{
    ActiveOverlay, BufferSwitcherState, CommandPaletteState, ContextMenuState, JobOverlayState,
    KeyInspectorState, OverlayRenderData,
};
use crate::vfs::{AppIntrospection, AppStateProvider, LocalFsProvider, VfsRouter};
use crate::workspace::{SessionSnapshot, SplitNode, Workspace};
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    ActionId, ActionInvocation, ActionMeta, ActionResult, AppEvent, Axis, BindingPriority,
    BufferId, ContextMenuContributor, DockOverlay, EditRouteOutcome, EditTarget, FocusId,
    GlobalPluginHook, JobStatus, KeyCode, KeyContext, KeyStroke, KeymapBuilder, OpenTarget,
    PluginGroup, PluginRegistrar, PluginView, RenderCtx, ShellChromeConfig, TaskRequest,
    TerminalCaps, Theme, ThemeToken, UiNode, Uri, ViewCommand, ViewCtx, ViewFactory, ViewMessage,
    WindowId, themes,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;

/// Frontend-agnostic render tree handed to Ratatui TUI today or GPUI GUI tomorrow.
#[derive(Debug, Clone)]
pub struct WorkspaceRenderSnapshot {
    pub layout: SplitNode,
    pub active_window: WindowId,
    pub zoomed: bool,
    pub windows: HashMap<WindowId, WindowRenderSnapshot>,
    pub status_bar: StatusBarRenderData,
    pub dock_overlays: Vec<DockOverlay>,
    pub overlay: Option<OverlayRenderData>,
    pub chrome: ShellChromeConfig,
    pub terminal_caps: TerminalCaps,
    pub theme: Theme,
}

#[derive(Debug, Clone)]
pub struct WindowRenderSnapshot {
    pub window_id: WindowId,
    pub buffer_id: BufferId,
    pub title: String,
    pub uri: String,
    pub focused: bool,
    pub dirty: bool,
    pub history_depth: usize,
    pub mode_label: String,
    pub mode_token: ThemeToken,
    pub status_right: Option<String>,
    pub ui: UiNode,
}

#[derive(Debug, Clone)]
pub struct StatusBarRenderData {
    pub mode_label: String,
    pub mode_token: ThemeToken,
    pub edit_scheme: String,
    pub theme_name: String,
    pub active_uri: String,
    pub buffer_count: usize,
    pub active_jobs: usize,
    pub zoomed: bool,
    pub pending_hud: Option<String>,
    pub message: Option<(String, bool)>,
    pub conflict_count: usize,
}

/// Core Headless Application Kernel — pure Rust configuration (XMonad / Bevy style).
pub struct GlyphstApp {
    themes: Vec<Theme>,
    active_theme_idx: usize,
    edit_scheme_id: String,
    chrome: ShellChromeConfig,
    terminal_caps: TerminalCaps,
    plugin_ids: Vec<String>,
    vfs: Arc<VfsRouter>,
    vfs_mut_builder: Option<VfsRouter>,
    introspection: Arc<RwLock<AppIntrospection>>,
    jobs: JobManager,
    view_factories: Vec<Arc<dyn ViewFactory>>,
    hooks: Vec<Box<dyn GlobalPluginHook>>,
    context_menu_contributors: Vec<ContextMenuContributor>,
    actions: Vec<ActionMeta>,
    keymap: KeymapEngine,
    workspace: Option<Workspace>,
    overlay: Option<ActiveOverlay>,
    status_message: Option<(String, bool)>,
    next_focus_id: u64,
    pub should_quit: bool,
}

impl Default for GlyphstApp {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphstApp {
    pub fn new() -> Self {
        let introspection = Arc::new(RwLock::new(AppIntrospection::default()));
        let mut vfs = VfsRouter::new();
        vfs.register_provider(Arc::new(LocalFsProvider));
        vfs.register_provider(Arc::new(AppStateProvider::new(introspection.clone())));

        let mut app = Self {
            themes: vec![themes::catppuccin_mocha(), themes::tokyo_night()],
            active_theme_idx: 0,
            edit_scheme_id: "modern".to_string(),
            chrome: ShellChromeConfig::default(),
            terminal_caps: TerminalCaps::default(),
            plugin_ids: Vec::new(),
            vfs: Arc::new(VfsRouter::new()),
            vfs_mut_builder: Some(vfs),
            introspection,
            jobs: JobManager::new(),
            view_factories: Vec::new(),
            hooks: Vec::new(),
            context_menu_contributors: Vec::new(),
            actions: Vec::new(),
            keymap: KeymapEngine::new(),
            workspace: None,
            overlay: None,
            status_message: None,
            next_focus_id: 1,
            should_quit: false,
        };
        app.register_core_actions_and_bindings();
        app
    }

    pub fn theme(mut self, theme: Theme) -> Self {
        if self.themes.is_empty() {
            self.themes.push(theme);
        } else {
            self.themes[0] = theme;
        }
        self.active_theme_idx = 0;
        self
    }

    pub fn add_theme(mut self, theme: Theme) -> Self {
        self.themes.push(theme);
        self
    }

    pub fn edit_scheme_id(mut self, scheme: impl Into<String>) -> Self {
        self.edit_scheme_id = scheme.into();
        self
    }

    pub fn chrome(mut self, chrome: ShellChromeConfig) -> Self {
        self.chrome = chrome;
        self
    }

    pub fn nerd_icons(mut self, enabled: bool) -> Self {
        self.terminal_caps.nerd_icons = enabled;
        self
    }

    pub fn set_terminal_caps(&mut self, caps: TerminalCaps) {
        let nerd = self.terminal_caps.nerd_icons && caps.nerd_icons;
        self.terminal_caps = TerminalCaps {
            nerd_icons: nerd,
            ..caps
        };
    }

    pub fn add_plugins<G: PluginGroup>(mut self, plugins: G) -> Self {
        plugins.register_all(&mut self);
        self
    }

    /// Pure XMonad-Rust user keymap customization hook (UserOverride priority).
    pub fn keymap(mut self, f: impl FnOnce(&mut KeymapBuilder)) -> Self {
        let mut kb = KeymapBuilder::new(BindingPriority::UserOverride, "user");
        f(&mut kb);
        self.keymap.add_bindings(kb.into_bindings());
        self
    }

    /// Register custom conditional context-menu items directly from Pure Rust user config!
    pub fn context_menu_contributor(
        mut self,
        f: impl Fn(&glyphst_sdk::MenuContext) -> Vec<glyphst_sdk::ContextMenuItem> + Send + Sync + 'static,
    ) -> Self {
        self.context_menu_contributors.push(Box::new(f));
        self
    }

    pub fn active_theme(&self) -> &Theme {
        &self.themes[self.active_theme_idx]
    }

    pub fn vfs_router(&self) -> Arc<VfsRouter> {
        self.vfs.clone()
    }

    pub fn jobs(&self) -> &JobManager {
        &self.jobs
    }

    pub fn chrome_config(&self) -> &ShellChromeConfig {
        &self.chrome
    }

    pub fn active_edit_scheme_id(&self) -> &str {
        &self.edit_scheme_id
    }

    pub fn workspace(&self) -> Option<&Workspace> {
        self.workspace.as_ref()
    }

    pub fn snapshot(&self) -> Option<SessionSnapshot> {
        self.workspace
            .as_ref()
            .map(|w| w.snapshot(&self.edit_scheme_id, &self.active_theme().name))
    }

    /// Finalize plugin VFS registrations and open the initial `Uri`.
    pub fn bootstrap(&mut self, initial_uri: Uri) -> Vec<TaskRequest> {
        if let Some(router) = self.vfs_mut_builder.take() {
            self.vfs = Arc::new(router);
        }

        let win_id = WindowId(1);
        let buf_id = BufferId(1);
        let focus_id = self.alloc_focus_id();
        let mut ctx = ViewCtx::new(buf_id, self.edit_scheme_id.clone(), self.terminal_caps.clone());
        let view = self
            .instantiate_view(initial_uri, Some(true), None, focus_id, &mut ctx)
            .expect("at least one ViewFactory plugin must be registered");
        self.workspace = Some(Workspace::new(win_id, buf_id, view));
        let tasks = self.process_view_commands(ctx.into_commands());
        self.refresh_introspection();
        tasks
    }

    /// Advance plugin timers (e.g., `WhichKeyPlugin` configurable delay). Returns `true` if UI should redraw.
    pub fn tick(&mut self, now: Instant) -> bool {
        let mut dirty = false;
        for h in &mut self.hooks {
            if h.on_tick(now) {
                dirty = true;
            }
        }
        dirty
    }

    /// Earliest next wakeup needed by any registered plugin hook (zero polling when idle!).
    pub fn next_wakeup(&self) -> Option<Instant> {
        self.hooks.iter().filter_map(|h| h.next_wakeup()).min()
    }

    /// Main 5-rule keystroke dispatch pipeline (GPUI focus-bubbling + Protected Shell + Shared Edit).
    pub fn handle_key(&mut self, key: KeyStroke) -> Vec<TaskRequest> {
        self.handle_key_at(key, Instant::now())
    }

    pub fn handle_key_at(&mut self, key: KeyStroke, now: Instant) -> Vec<TaskRequest> {
        self.status_message = None;

        // 1. Active Shell Overlay (Command Palette, Buffer Switcher, Context Menu, Jobs, Key Inspector, Transient)
        if self.overlay.is_some() {
            return self.handle_overlay_key(key, now);
        }

        let focus_ctx = self.current_key_context();

        // 2. Protected Shell Escape Hatches (Alt-h/j/k/l, Alt-q/v/s/b/z/[/]/x, F1, Ctrl-q)
        //    Work identically in `modern`, `emacs`, `insert`, AND `normal` modes!
        if let Some(action) = self.keymap.match_shell_protected(key, &focus_ctx) {
            self.clear_chord_state(now);
            return self.dispatch_action(action, now);
        }

        // 3. Active Leader / Pending Chord Trie takes precedence before editor/single keys.
        if !self.keymap.pending_prefix().is_empty() {
            if key.code == KeyCode::Esc {
                self.clear_chord_state(now);
                return Vec::new();
            }
            return self.run_keymap_step(key, &focus_ctx, now);
        }

        // 4. Focused Shared `glyphst-edit` target (rename prompt, filter bar, or code editor).
        let edit_outcome = self
            .workspace
            .as_mut()
            .and_then(|w| w.active_view_mut())
            .and_then(|v| v.active_editor_mut())
            .map(|ed| ed.handle_key(key));

        if let Some(outcome) = edit_outcome {
            match outcome {
                EditRouteOutcome::Consumed => {
                    self.refresh_introspection();
                    return Vec::new();
                }
                EditRouteOutcome::Submitted(text) => {
                    let mut collected = Vec::new();
                    if let Some(ws) = self.workspace.as_mut()
                        && let Some(bid) = ws.active_buffer_id()
                    {
                        let mut ctx = ViewCtx::new(
                            bid,
                            self.edit_scheme_id.clone(),
                            self.terminal_caps.clone(),
                        );
                        if let Some(v) = ws.active_view_mut() {
                            v.on_editor_submitted(text, &mut ctx);
                        }
                        collected = ctx.into_commands();
                    }
                    let tasks = self.process_view_commands(collected);
                    self.refresh_introspection();
                    return tasks;
                }
                EditRouteOutcome::Cancelled => {
                    let mut collected = Vec::new();
                    if let Some(ws) = self.workspace.as_mut()
                        && let Some(bid) = ws.active_buffer_id()
                    {
                        let mut ctx = ViewCtx::new(
                            bid,
                            self.edit_scheme_id.clone(),
                            self.terminal_caps.clone(),
                        );
                        if let Some(v) = ws.active_view_mut() {
                            v.on_editor_cancelled(&mut ctx);
                        }
                        collected = ctx.into_commands();
                    }
                    let tasks = self.process_view_commands(collected);
                    self.refresh_introspection();
                    return tasks;
                }
                EditRouteOutcome::Unhandled => {
                    // Bubble cleanly outward to Context-Scored Keymap!
                }
            }
        }

        // 5. Context-Scored Keymap Lookup -> Focus-Tree Action Bubbling
        self.run_keymap_step(key, &focus_ctx, now)
    }

    pub fn deliver_message(&mut self, buffer_id: BufferId, msg: ViewMessage) -> Vec<TaskRequest> {
        let mut collected = Vec::new();
        if let Some(ws) = self.workspace.as_mut() {
            let mut ctx = ViewCtx::new(
                buffer_id,
                self.edit_scheme_id.clone(),
                self.terminal_caps.clone(),
            );
            if let Some(view) = ws.buffers.get_mut(&buffer_id) {
                view.on_message(msg, &mut ctx);
            }
            collected = ctx.into_commands();
        }
        let tasks = self.process_view_commands(collected);
        self.refresh_introspection();
        tasks
    }

    pub fn dispatch_action(&mut self, inv: ActionInvocation, now: Instant) -> Vec<TaskRequest> {
        let mut all_tasks = Vec::new();

        // Focus-tree bubble step 1: active Buffer handles it first
        let mut handled = false;
        let mut collected = Vec::new();
        if let Some(ws) = self.workspace.as_mut()
            && let Some(bid) = ws.active_buffer_id()
        {
            let mut ctx = ViewCtx::new(
                bid,
                self.edit_scheme_id.clone(),
                self.terminal_caps.clone(),
            );
            let res = ws
                .active_view_mut()
                .map(|v| v.handle_action(&inv, &mut ctx))
                .unwrap_or(ActionResult::Ignored);
            handled = res == ActionResult::Handled;
            collected = ctx.into_commands();
        }
        all_tasks.extend(self.process_view_commands(collected));
        if handled {
            self.refresh_introspection();
            return all_tasks;
        }

        // Focus-tree bubble step 2: Workspace Shell handles window/buffer/job/chrome/theme actions
        all_tasks.extend(self.handle_shell_action(inv, now));
        self.refresh_introspection();
        all_tasks
    }

    pub fn render_snapshot(&self, width: u16, height: u16) -> WorkspaceRenderSnapshot {
        let mut window_renders = HashMap::new();
        let (layout, active_window, zoomed, mode_label, mode_token, active_uri, buffer_count) =
            if let Some(ws) = &self.workspace {
                let eff_layout = ws.effective_layout();
                let mut visible_wins = Vec::new();
                eff_layout.collect_leaves(&mut visible_wins);

                for wid in visible_wins {
                    if let Some(win) = ws.windows.get(&wid)
                        && let Some(view) = ws.buffers.get(&win.active_buffer)
                    {
                        let focused = wid == ws.active_window;
                        let rctx = RenderCtx {
                            window_id: wid,
                            buffer_id: win.active_buffer,
                            focused,
                            viewport_width: width,
                            viewport_height: height,
                            terminal_caps: self.terminal_caps.clone(),
                            chrome: self.chrome.clone(),
                        };
                        let (ml, mt) = view.mode_badge();
                        window_renders.insert(
                            wid,
                            WindowRenderSnapshot {
                                window_id: wid,
                                buffer_id: win.active_buffer,
                                title: view.title(),
                                uri: view.uri().to_string(),
                                focused,
                                dirty: view.is_dirty(),
                                history_depth: win.back_stack.len(),
                                mode_label: ml,
                                mode_token: mt,
                                status_right: view.pane_status_right(),
                                ui: view.render(&rctx),
                            },
                        );
                    }
                }
                let (ml, mt, uri) = ws
                    .active_view()
                    .map(|v| {
                        let (m, t) = v.mode_badge();
                        (m, t, v.uri().to_string())
                    })
                    .unwrap_or_else(|| ("IDLE".into(), ThemeToken::ModeNormal, String::new()));
                (
                    eff_layout,
                    ws.active_window,
                    ws.zoomed_window.is_some(),
                    ml,
                    mt,
                    uri,
                    ws.buffers.len(),
                )
            } else {
                (
                    SplitNode::Leaf(WindowId(0)),
                    WindowId(0),
                    false,
                    "BOOT".into(),
                    ThemeToken::ModeNormal,
                    String::new(),
                    0,
                )
            };

        let overlay = self.overlay.as_ref().map(|ov| match ov {
            ActiveOverlay::CommandPalette(cp) => {
                let items = cp
                    .filtered()
                    .into_iter()
                    .map(|m| (m.id.0.clone(), m.description.clone(), m.category.clone()))
                    .collect();
                OverlayRenderData::CommandPalette {
                    editor: cp.input.to_render_data(true, Vec::new()),
                    items,
                    selected: cp.selected,
                }
            }
            ActiveOverlay::BufferSwitcher(bs) => {
                let buffers = bs.filtered().into_iter().cloned().collect();
                OverlayRenderData::BufferSwitcher {
                    editor: bs.input.to_render_data(true, Vec::new()),
                    buffers,
                    selected: bs.selected,
                }
            }
            ActiveOverlay::ContextMenu(cm) => OverlayRenderData::ContextMenu {
                spec: cm.spec.clone(),
                selected: cm.selected,
            },
            ActiveOverlay::JobManager(jm) => OverlayRenderData::JobManager {
                jobs: self.jobs.list(),
                selected: jm.selected,
            },
            ActiveOverlay::KeyInspector(ki) => OverlayRenderData::KeyInspector {
                context_summary: ki.context_summary.clone(),
                rows: ki
                    .bindings
                    .iter()
                    .map(|b| {
                        (
                            b.chord.to_string(),
                            b.action.id.0.clone(),
                            b.source.clone(),
                            b.context.clone(),
                        )
                    })
                    .collect(),
                scroll: ki.scroll,
            },
            ActiveOverlay::Transient(spec) => OverlayRenderData::Transient(spec.clone()),
        });

        // Plugin-contributed full-width dock overlays (e.g., decoupled `WhichKeyPlugin`!)
        let dock_overlays: Vec<DockOverlay> = self
            .hooks
            .iter()
            .filter_map(|h| h.dock_overlay(width))
            .collect();

        let pending_hud = if !self.keymap.pending_prefix().is_empty() {
            let s: Vec<String> = self
                .keymap
                .pending_prefix()
                .iter()
                .map(ToString::to_string)
                .collect();
            Some(format!("chord: {}", s.join(" ")))
        } else {
            None
        };

        WorkspaceRenderSnapshot {
            layout,
            active_window,
            zoomed,
            windows: window_renders,
            status_bar: StatusBarRenderData {
                mode_label,
                mode_token,
                edit_scheme: self.edit_scheme_id.clone(),
                theme_name: self.active_theme().name.clone(),
                active_uri,
                buffer_count,
                active_jobs: self.jobs.active_count(),
                zoomed,
                pending_hud,
                message: self.status_message.clone(),
                conflict_count: self.keymap.detect_conflicts().len(),
            },
            dock_overlays,
            overlay,
            chrome: self.chrome.clone(),
            terminal_caps: self.terminal_caps.clone(),
            theme: self.active_theme().clone(),
        }
    }

    /// Execute background VFS and custom futures on Tokio, tracking mutating & custom jobs in `JobManager`.
    pub fn spawn_tasks(&self, tasks: Vec<TaskRequest>, tx: &UnboundedSender<(BufferId, ViewMessage)>) {
        for task in tasks {
            let router = self.vfs.clone();
            let jobs = self.jobs.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                match task {
                    TaskRequest::ListDir {
                        buffer_id,
                        tag,
                        uri,
                    } => {
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p.list(&uri).await.map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let uris_for_badges: Vec<Uri> = res
                            .as_ref()
                            .map(|entries| entries.iter().map(|e| e.uri.clone()).collect())
                            .unwrap_or_default();
                        let _ = tx.send((
                            buffer_id,
                            ViewMessage::VfsListResult {
                                tag,
                                uri: uri.clone(),
                                result: res,
                            },
                        ));

                        if !uris_for_badges.is_empty() {
                            for fetcher in router.fetchers_for(uri.scheme()) {
                                let updates = fetcher.fetch_batch(&uris_for_badges).await;
                                if !updates.is_empty() {
                                    let _ = tx.send((
                                        buffer_id,
                                        ViewMessage::BadgesReady {
                                            parent: uri.clone(),
                                            updates,
                                        },
                                    ));
                                }
                            }
                        }
                    }
                    TaskRequest::ReadFile {
                        buffer_id,
                        tag,
                        uri,
                    } => {
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p.read(&uri).await.map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let _ = tx.send((
                            buffer_id,
                            ViewMessage::VfsReadResult { tag, uri, result: res },
                        ));
                    }
                    TaskRequest::WriteFile {
                        buffer_id,
                        tag,
                        uri,
                        data,
                    } => {
                        let (job_id, _, _) = jobs.create_job(
                            format!("Save {}", uri.file_name().unwrap_or(uri.path())),
                            "fs",
                            false,
                        );
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p.write(&uri, &data).await.map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        match &res {
                            Ok(()) => {
                                jobs.complete(job_id, format!("Saved {} bytes", data.len()));
                            }
                            Err(e) => {
                                jobs.fail(job_id, e.clone());
                            }
                        }
                        let _ = tx.send((
                            buffer_id,
                            ViewMessage::VfsWriteResult { tag, uri, result: res },
                        ));
                    }
                    TaskRequest::CreateFile {
                        buffer_id,
                        tag,
                        uri,
                    } => {
                        let (job_id, _, _) = jobs.create_job(
                            format!("Create {}", uri.file_name().unwrap_or(uri.path())),
                            "fs",
                            false,
                        );
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p
                                .create_file(&uri)
                                .await
                                .map(|_| format!("Created {}", uri.file_name().unwrap_or("")))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        match &res {
                            Ok(m) => {
                                jobs.complete(job_id, m.clone());
                            }
                            Err(e) => {
                                jobs.fail(job_id, e.clone());
                            }
                        }
                        let _ = tx.send((buffer_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::CreateDir {
                        buffer_id,
                        tag,
                        uri,
                    } => {
                        let (job_id, _, _) = jobs.create_job(
                            format!("Mkdir {}", uri.file_name().unwrap_or(uri.path())),
                            "fs",
                            false,
                        );
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p
                                .create_dir(&uri)
                                .await
                                .map(|_| format!("Created dir {}", uri.file_name().unwrap_or("")))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        match &res {
                            Ok(m) => {
                                jobs.complete(job_id, m.clone());
                            }
                            Err(e) => {
                                jobs.fail(job_id, e.clone());
                            }
                        }
                        let _ = tx.send((buffer_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::Remove {
                        buffer_id,
                        tag,
                        uri,
                    } => {
                        let (job_id, flag, _) = jobs.create_job(
                            format!("Delete {}", uri.file_name().unwrap_or(uri.path())),
                            "fs",
                            true,
                        );
                        let res = if flag.is_cancelled() {
                            Err("Cancelled".into())
                        } else {
                            match router.provider_for(&uri) {
                                Ok(p) => p
                                    .remove(&uri)
                                    .await
                                    .map(|_| format!("Deleted {}", uri.file_name().unwrap_or("")))
                                    .map_err(|e| e.to_string()),
                                Err(e) => Err(e.to_string()),
                            }
                        };
                        match &res {
                            Ok(m) => {
                                jobs.complete(job_id, m.clone());
                            }
                            Err(e) => {
                                jobs.fail(job_id, e.clone());
                            }
                        }
                        let _ = tx.send((buffer_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::Rename {
                        buffer_id,
                        tag,
                        from,
                        to,
                    } => {
                        let (job_id, _, _) = jobs.create_job(
                            format!(
                                "Rename {} -> {}",
                                from.file_name().unwrap_or(""),
                                to.file_name().unwrap_or("")
                            ),
                            "fs",
                            false,
                        );
                        let res = match router.provider_for(&from) {
                            Ok(p) => p
                                .rename(&from, &to)
                                .await
                                .map(|_| format!("Renamed to {}", to.file_name().unwrap_or("")))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        match &res {
                            Ok(m) => {
                                jobs.complete(job_id, m.clone());
                            }
                            Err(e) => {
                                jobs.fail(job_id, e.clone());
                            }
                        }
                        let _ = tx.send((buffer_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::Copy {
                        buffer_id,
                        tag,
                        from,
                        to,
                    } => {
                        let (job_id, flag, _) = jobs.create_job(
                            format!(
                                "Copy {} -> {}",
                                from.file_name().unwrap_or(""),
                                to.file_name().unwrap_or("")
                            ),
                            "fs",
                            true,
                        );
                        let res = if flag.is_cancelled() {
                            Err("Cancelled".into())
                        } else {
                            match router.provider_for(&from) {
                                Ok(p) => p
                                    .copy(&from, &to)
                                    .await
                                    .map(|_| format!("Copied to {}", to.file_name().unwrap_or("")))
                                    .map_err(|e| e.to_string()),
                                Err(e) => Err(e.to_string()),
                            }
                        };
                        match &res {
                            Ok(m) => {
                                jobs.complete(job_id, m.clone());
                            }
                            Err(e) => {
                                jobs.fail(job_id, e.clone());
                            }
                        }
                        let _ = tx.send((buffer_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::RunJob {
                        buffer_id,
                        title,
                        category,
                        cancellable,
                        task,
                    } => {
                        let (job_id, flag, _) = jobs.create_job(title, category, cancellable);
                        let fut = task(job_id, flag.clone());
                        match fut.await {
                            Ok(msg) => {
                                if !flag.is_cancelled() {
                                    jobs.complete(job_id, "Done");
                                    let _ = tx.send((buffer_id, msg));
                                }
                            }
                            Err(e) => {
                                jobs.fail(job_id, e);
                            }
                        }
                    }
                }
            });
        }
    }

    // ---- Internal helpers ----

    fn notify_hooks(&mut self, event: &AppEvent, now: Instant) {
        for h in &mut self.hooks {
            h.on_event(event, now);
        }
    }

    fn clear_chord_state(&mut self, now: Instant) {
        if !self.keymap.pending_prefix().is_empty() {
            self.keymap.clear_pending();
        }
        self.notify_hooks(&AppEvent::ChordCleared, now);
    }

    fn run_keymap_step(
        &mut self,
        key: KeyStroke,
        focus_ctx: &KeyContext,
        now: Instant,
    ) -> Vec<TaskRequest> {
        match self.keymap.step(key, focus_ctx) {
            KeyDispatch::Matched(inv) => {
                self.notify_hooks(&AppEvent::ChordCleared, now);
                self.dispatch_action(inv, now)
            }
            KeyDispatch::Pending { prefix, hints } => {
                self.notify_hooks(&AppEvent::ChordPending { prefix, hints }, now);
                Vec::new()
            }
            KeyDispatch::Unbound | KeyDispatch::NoMatch => {
                self.notify_hooks(&AppEvent::ChordCleared, now);
                Vec::new()
            }
        }
    }

    fn handle_overlay_key(&mut self, key: KeyStroke, now: Instant) -> Vec<TaskRequest> {
        enum OverlayAction {
            None,
            Close,
            Dispatch(ActionInvocation),
            OpenUriStr(String),
            SwitchBuffer(BufferId),
            KillBuffer(BufferId),
            CancelJob(usize),
            ClearFinishedJobs,
        }

        let mut next = OverlayAction::None;
        if let Some(ov) = self.overlay.as_mut() {
            match ov {
                ActiveOverlay::CommandPalette(cp) => match key.code {
                    KeyCode::Up => cp.move_selection(-1),
                    KeyCode::Down | KeyCode::Tab => cp.move_selection(1),
                    _ => match cp.input.handle_key(key) {
                        EditRouteOutcome::Consumed => cp.selected = 0,
                        EditRouteOutcome::Cancelled => next = OverlayAction::Close,
                        EditRouteOutcome::Submitted(raw) => {
                            let trimmed = raw.trim();
                            if let Some(rest) = trimmed.strip_prefix("open ") {
                                next = OverlayAction::OpenUriStr(rest.trim().to_string());
                            } else if let Some(item) = cp.filtered().get(cp.selected) {
                                next = OverlayAction::Dispatch(ActionInvocation::new(item.id.clone()));
                            } else if !trimmed.is_empty() {
                                next = OverlayAction::Dispatch(ActionInvocation::new(trimmed));
                            } else {
                                next = OverlayAction::Close;
                            }
                        }
                        EditRouteOutcome::Unhandled => {
                            if key.code == KeyCode::Esc {
                                next = OverlayAction::Close;
                            }
                        }
                    },
                },
                ActiveOverlay::BufferSwitcher(bs) => {
                    if key.mods.ctrl && key.code == KeyCode::Char('k') {
                        if let Some(bid) = bs.selected_buffer_id() {
                            next = OverlayAction::KillBuffer(bid);
                        }
                    } else {
                        match key.code {
                            KeyCode::Up => bs.move_selection(-1),
                            KeyCode::Down | KeyCode::Tab => bs.move_selection(1),
                            _ => match bs.input.handle_key(key) {
                                EditRouteOutcome::Consumed => bs.selected = 0,
                                EditRouteOutcome::Cancelled => next = OverlayAction::Close,
                                EditRouteOutcome::Submitted(_) => {
                                    if let Some(bid) = bs.selected_buffer_id() {
                                        next = OverlayAction::SwitchBuffer(bid);
                                    } else {
                                        next = OverlayAction::Close;
                                    }
                                }
                                EditRouteOutcome::Unhandled => {
                                    if key.code == KeyCode::Esc {
                                        next = OverlayAction::Close;
                                    }
                                }
                            },
                        }
                    }
                }
                ActiveOverlay::ContextMenu(cm) => match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => next = OverlayAction::Close,
                    KeyCode::Down | KeyCode::Char('j') => cm.move_selection(1),
                    KeyCode::Up | KeyCode::Char('k') => cm.move_selection(-1),
                    KeyCode::Enter => {
                        if let Some(item) = cm.spec.items.get(cm.selected) {
                            next = OverlayAction::Dispatch(item.action.clone());
                        } else {
                            next = OverlayAction::Close;
                        }
                    }
                    KeyCode::Char(c) if key.mods.is_empty() => {
                        if let Some(item) = cm.spec.items.iter().find(|i| i.key_hint == Some(c)) {
                            next = OverlayAction::Dispatch(item.action.clone());
                        }
                    }
                    _ => {}
                },
                ActiveOverlay::JobManager(jm) => {
                    let count = self.jobs.list().len();
                    match key.code {
                        KeyCode::Esc | KeyCode::Char('q') => next = OverlayAction::Close,
                        KeyCode::Down | KeyCode::Char('j') if count > 0 => {
                            jm.selected = (jm.selected + 1) % count;
                        }
                        KeyCode::Up | KeyCode::Char('k') if count > 0 => {
                            jm.selected = (jm.selected + count - 1) % count;
                        }
                        KeyCode::Char('c') | KeyCode::Char('x') => {
                            next = OverlayAction::CancelJob(jm.selected);
                        }
                        KeyCode::Char('C') => {
                            next = OverlayAction::ClearFinishedJobs;
                        }
                        _ => {}
                    }
                }
                ActiveOverlay::KeyInspector(ki) => match key.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::F(1) => {
                        next = OverlayAction::Close;
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        ki.scroll = (ki.scroll + 1).min(ki.bindings.len().saturating_sub(1));
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        ki.scroll = ki.scroll.saturating_sub(1);
                    }
                    _ => {}
                },
                ActiveOverlay::Transient(spec) => {
                    if key.code == KeyCode::Esc || key.code == KeyCode::Char('q') {
                        next = OverlayAction::Close;
                    } else if let KeyCode::Char(c) = key.code {
                        let s = c.to_string();
                        if let Some(flag) = spec.flags.iter_mut().find(|f| f.key == s) {
                            flag.enabled = !flag.enabled;
                        } else if let Some(act) = spec.actions.iter().find(|a| a.key == s) {
                            let enabled_flags: Vec<String> = spec
                                .flags
                                .iter()
                                .filter(|f| f.enabled)
                                .map(|f| f.flag.clone())
                                .collect();
                            next = OverlayAction::Dispatch(ActionInvocation::with_args(
                                act.action.clone(),
                                json!({ "flags": enabled_flags }),
                            ));
                        }
                    }
                }
            }
        }

        match next {
            OverlayAction::None => Vec::new(),
            OverlayAction::Close => {
                self.overlay = None;
                Vec::new()
            }
            OverlayAction::Dispatch(inv) => {
                self.overlay = None;
                self.dispatch_action(inv, now)
            }
            OverlayAction::OpenUriStr(raw) => {
                self.overlay = None;
                let uri = if raw.contains("://") {
                    Uri::parse(&raw)
                } else {
                    Ok(Uri::file(raw))
                };
                match uri {
                    Ok(u) => self.open_uri_in_workspace(u, None, OpenTarget::SameWindow),
                    Err(e) => {
                        self.status_message = Some((e, true));
                        Vec::new()
                    }
                }
            }
            OverlayAction::SwitchBuffer(bid) => {
                self.overlay = None;
                if let Some(ws) = self.workspace.as_mut() {
                    ws.show_buffer_in_active(bid);
                }
                self.refresh_introspection();
                Vec::new()
            }
            OverlayAction::KillBuffer(bid) => {
                if let Some(ws) = self.workspace.as_mut() {
                    match ws.kill_buffer(bid) {
                        Ok(()) => {
                            let remaining = ws.list_buffers();
                            self.overlay = Some(ActiveOverlay::BufferSwitcher(
                                BufferSwitcherState::new(remaining, &self.edit_scheme_id),
                            ));
                        }
                        Err(e) => self.status_message = Some((e, true)),
                    }
                }
                self.refresh_introspection();
                Vec::new()
            }
            OverlayAction::CancelJob(idx) => {
                let list = self.jobs.list();
                if let Some(job) = list.get(idx) {
                    if self.jobs.cancel(job.id) {
                        self.status_message = Some((format!("Cancelled job #{}", job.id.0), false));
                    } else {
                        self.status_message = Some(("Job is not cancellable or already finished".into(), false));
                    }
                }
                self.refresh_introspection();
                Vec::new()
            }
            OverlayAction::ClearFinishedJobs => {
                self.jobs.clear_finished();
                if let Some(ActiveOverlay::JobManager(jm)) = self.overlay.as_mut() {
                    jm.selected = 0;
                }
                self.refresh_introspection();
                Vec::new()
            }
        }
    }

    fn handle_shell_action(&mut self, inv: ActionInvocation, _now: Instant) -> Vec<TaskRequest> {
        match inv.id.as_str() {
            universal::APP_QUIT => {
                self.should_quit = true;
                Vec::new()
            }
            universal::CMD_PALETTE => {
                self.overlay = Some(ActiveOverlay::CommandPalette(CommandPaletteState::new(
                    self.actions.clone(),
                    &self.edit_scheme_id,
                )));
                Vec::new()
            }
            universal::HELP_WHICH_KEY => {
                let ctx = self.current_key_context();
                let summary = ctx
                    .tags()
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("  ");
                let bindings = self.keymap.active_bindings(&ctx);
                self.overlay = Some(ActiveOverlay::KeyInspector(KeyInspectorState {
                    context_summary: summary,
                    bindings,
                    scroll: 0,
                }));
                Vec::new()
            }
            universal::BUFFER_SWITCH => {
                if let Some(ws) = &self.workspace {
                    self.overlay = Some(ActiveOverlay::BufferSwitcher(BufferSwitcherState::new(
                        ws.list_buffers(),
                        &self.edit_scheme_id,
                    )));
                }
                Vec::new()
            }
            universal::BUFFER_PREV => {
                if let Some(ws) = self.workspace.as_mut()
                    && !ws.pop_buffer_in_active()
                {
                    self.status_message = Some(("No previous buffer in this window".into(), false));
                }
                Vec::new()
            }
            universal::BUFFER_NEXT => {
                if let Some(ws) = self.workspace.as_mut()
                    && !ws.forward_buffer_in_active()
                {
                    self.status_message = Some(("No forward buffer in this window".into(), false));
                }
                Vec::new()
            }
            universal::BUFFER_KILL => {
                if let Some(ws) = self.workspace.as_mut()
                    && let Some(bid) = ws.active_buffer_id()
                {
                    if let Err(e) = ws.kill_buffer(bid) {
                        self.status_message = Some((e, true));
                    } else {
                        self.status_message = Some(("Killed buffer".into(), false));
                    }
                }
                Vec::new()
            }
            universal::JOBS_OPEN => {
                self.overlay = Some(ActiveOverlay::JobManager(JobOverlayState { selected: 0 }));
                Vec::new()
            }
            universal::PANE_SPLIT_H => self.split_active_window(Axis::Horizontal),
            universal::PANE_SPLIT_V => self.split_active_window(Axis::Vertical),
            universal::PANE_CLOSE => {
                if let Some(ws) = self.workspace.as_mut()
                    && !ws.close_active_window()
                {
                    self.status_message = Some(("Cannot close the last window".into(), false));
                }
                Vec::new()
            }
            universal::PANE_ZOOM => {
                if let Some(ws) = self.workspace.as_mut() {
                    let zoomed = ws.toggle_zoom();
                    self.status_message = Some((
                        if zoomed {
                            "Window zoomed (Alt-z to restore)"
                        } else {
                            "Window layout restored"
                        }
                        .into(),
                        false,
                    ));
                }
                Vec::new()
            }
            universal::PANE_LAYOUT_UNDO => {
                if let Some(ws) = self.workspace.as_mut()
                    && !ws.undo_layout()
                {
                    self.status_message = Some(("No earlier window layout".into(), false));
                }
                Vec::new()
            }
            universal::PANE_FOCUS_LEFT => {
                if let Some(ws) = self.workspace.as_mut() {
                    ws.focus_direction(-1, 0);
                }
                Vec::new()
            }
            universal::PANE_FOCUS_RIGHT => {
                if let Some(ws) = self.workspace.as_mut() {
                    ws.focus_direction(1, 0);
                }
                Vec::new()
            }
            universal::PANE_FOCUS_UP => {
                if let Some(ws) = self.workspace.as_mut() {
                    ws.focus_direction(0, -1);
                }
                Vec::new()
            }
            universal::PANE_FOCUS_DOWN => {
                if let Some(ws) = self.workspace.as_mut() {
                    ws.focus_direction(0, 1);
                }
                Vec::new()
            }
            universal::CHROME_TOGGLE_GLOBAL_STATUS => {
                self.chrome.show_global_status_bar = !self.chrome.show_global_status_bar;
                Vec::new()
            }
            universal::CHROME_TOGGLE_PANE_BORDERS => {
                self.chrome.show_window_borders = !self.chrome.show_window_borders;
                Vec::new()
            }
            universal::CHROME_TOGGLE_PANE_MODE_LINE => {
                self.chrome.show_window_mode_line = !self.chrome.show_window_mode_line;
                Vec::new()
            }
            universal::THEME_CYCLE => {
                if !self.themes.is_empty() {
                    self.active_theme_idx = (self.active_theme_idx + 1) % self.themes.len();
                    self.status_message =
                        Some((format!("Theme: {}", self.active_theme().name), false));
                }
                Vec::new()
            }
            universal::EDIT_SWITCH_SCHEME => {
                let target = inv
                    .args
                    .as_str()
                    .or_else(|| inv.args.get("scheme").and_then(Value::as_str))
                    .unwrap_or("modern")
                    .to_string();
                self.switch_edit_scheme(target)
            }
            "state.inspect" => self.open_uri_in_workspace(
                Uri::state("/"),
                Some("miller".into()),
                OpenTarget::SameWindow,
            ),
            other if other.starts_with("edit.switch_scheme:") => {
                let target = other.trim_start_matches("edit.switch_scheme:").to_string();
                self.switch_edit_scheme(target)
            }
            _ => Vec::new(),
        }
    }

    fn switch_edit_scheme(&mut self, scheme_id: String) -> Vec<TaskRequest> {
        if !matches!(scheme_id.as_str(), "modern" | "helix" | "emacs") {
            self.status_message = Some((format!("Unknown edit scheme: {scheme_id}"), true));
            return Vec::new();
        }
        self.edit_scheme_id = scheme_id.clone();
        self.status_message = Some((format!("Edit scheme switched to: {scheme_id}"), false));
        let event = AppEvent::EditSchemeChanged {
            scheme_id: scheme_id.clone(),
        };
        let mut collected = Vec::new();
        if let Some(ws) = self.workspace.as_mut() {
            let ids: Vec<BufferId> = ws.buffers.keys().copied().collect();
            for bid in ids {
                let mut ctx = ViewCtx::new(
                    bid,
                    self.edit_scheme_id.clone(),
                    self.terminal_caps.clone(),
                );
                if let Some(view) = ws.buffers.get_mut(&bid) {
                    if let Some(ed) = view.active_editor_mut() {
                        ed.switch_scheme_by_id(&scheme_id);
                    }
                    view.on_event(&event, &mut ctx);
                }
                collected.extend(ctx.into_commands());
            }
        }
        self.process_view_commands(collected)
    }

    fn split_active_window(&mut self, axis: Axis) -> Vec<TaskRequest> {
        let Some((uri, vtype)) = self
            .workspace
            .as_ref()
            .and_then(|w| w.active_view())
            .map(|v| (v.uri(), v.view_type().to_string()))
        else {
            return Vec::new();
        };
        let target = match axis {
            Axis::Horizontal => OpenTarget::SplitHorizontal,
            Axis::Vertical => OpenTarget::SplitVertical,
        };
        self.open_uri_in_workspace_force_new(uri, Some(vtype), target)
    }

    /// Open a URI using Emacs buffer reuse: if an identical live buffer exists, reuse it!
    fn open_uri_in_workspace(
        &mut self,
        uri: Uri,
        preferred_view: Option<String>,
        target: OpenTarget,
    ) -> Vec<TaskRequest> {
        if let Some(existing_bid) = self
            .workspace
            .as_ref()
            .and_then(|w| w.find_buffer_by_uri(&uri, preferred_view.as_deref()))
        {
            if let Some(ws) = self.workspace.as_mut() {
                match target {
                    OpenTarget::SameWindow => {
                        ws.show_buffer_in_active(existing_bid);
                    }
                    OpenTarget::SplitHorizontal => {
                        ws.split_active_with_buffer(Axis::Horizontal, existing_bid);
                    }
                    OpenTarget::SplitVertical => {
                        ws.split_active_with_buffer(Axis::Vertical, existing_bid);
                    }
                }
            }
            return Vec::new();
        }
        self.open_uri_in_workspace_force_new(uri, preferred_view, target)
    }

    fn open_uri_in_workspace_force_new(
        &mut self,
        uri: Uri,
        preferred_view: Option<String>,
        target: OpenTarget,
    ) -> Vec<TaskRequest> {
        let is_dir_hint = uri
            .as_file_path()
            .map(|p| p.is_dir())
            .or_else(|| (uri.scheme() == "state" && uri.path() == "/").then_some(true));
        let focus_id = self.alloc_focus_id();
        let Some(new_bid) = self.workspace.as_mut().map(|w| w.alloc_buffer_id()) else {
            return Vec::new();
        };
        let mut ctx = ViewCtx::new(
            new_bid,
            self.edit_scheme_id.clone(),
            self.terminal_caps.clone(),
        );
        if let Some(view) =
            self.instantiate_view(uri, is_dir_hint, preferred_view.as_deref(), focus_id, &mut ctx)
        {
            if let Some(ws) = self.workspace.as_mut() {
                ws.register_buffer(new_bid, view);
                match target {
                    OpenTarget::SameWindow => {
                        ws.show_buffer_in_active(new_bid);
                    }
                    OpenTarget::SplitHorizontal => {
                        ws.split_active_with_buffer(Axis::Horizontal, new_bid);
                    }
                    OpenTarget::SplitVertical => {
                        ws.split_active_with_buffer(Axis::Vertical, new_bid);
                    }
                }
            }
            return self.process_view_commands(ctx.into_commands());
        }
        Vec::new()
    }

    fn process_view_commands(&mut self, commands: Vec<ViewCommand>) -> Vec<TaskRequest> {
        let mut tasks = Vec::new();
        for cmd in commands {
            match cmd {
                ViewCommand::OpenUri {
                    uri,
                    preferred_view,
                    target,
                } => {
                    tasks.extend(self.open_uri_in_workspace(uri, preferred_view, target));
                }
                ViewCommand::PopBuffer => {
                    if let Some(ws) = self.workspace.as_mut() {
                        ws.pop_buffer_in_active();
                    }
                }
                ViewCommand::SetStatus(msg) => self.status_message = Some((msg, false)),
                ViewCommand::SetError(msg) => self.status_message = Some((msg, true)),
                ViewCommand::EmitEvent(ev) => {
                    self.notify_hooks(&ev, Instant::now());
                    let mut collected = Vec::new();
                    if let Some(ws) = self.workspace.as_mut() {
                        let ids: Vec<BufferId> = ws.buffers.keys().copied().collect();
                        for bid in ids {
                            let mut ctx = ViewCtx::new(
                                bid,
                                self.edit_scheme_id.clone(),
                                self.terminal_caps.clone(),
                            );
                            if let Some(view) = ws.buffers.get_mut(&bid) {
                                view.on_event(&ev, &mut ctx);
                            }
                            collected.extend(ctx.into_commands());
                        }
                    }
                    tasks.extend(self.process_view_commands(collected));
                }
                ViewCommand::OpenTransient(spec) => {
                    self.overlay = Some(ActiveOverlay::Transient(spec));
                }
                ViewCommand::OpenContextMenu { mut base, context } => {
                    for contrib in &self.context_menu_contributors {
                        let extra = contrib(&context);
                        if !extra.is_empty() {
                            if let Some(last) = base.items.last_mut() {
                                last.separator_after = true;
                            }
                            base.items.extend(extra);
                        }
                    }
                    self.overlay = Some(ActiveOverlay::ContextMenu(ContextMenuState::new(base)));
                }
                ViewCommand::Task(t) => tasks.push(t),
            }
        }
        tasks
    }

    fn instantiate_view(
        &self,
        uri: Uri,
        is_dir_hint: Option<bool>,
        preferred_view: Option<&str>,
        focus_id: FocusId,
        ctx: &mut ViewCtx,
    ) -> Option<Box<dyn PluginView>> {
        if let Some(pref) = preferred_view
            && let Some(f) = self.view_factories.iter().find(|f| f.view_type() == pref)
        {
            return Some(f.create(uri, focus_id, &self.edit_scheme_id, ctx));
        }
        let best = self
            .view_factories
            .iter()
            .filter_map(|f| f.supports_uri(&uri, is_dir_hint).map(|score| (score, f)))
            .max_by_key(|(s, _)| *s)
            .map(|(_, f)| f);
        best.map(|f| f.create(uri, focus_id, &self.edit_scheme_id, ctx))
    }

    fn current_key_context(&self) -> KeyContext {
        let mut ctx = KeyContext::new()
            .with("edit.scheme", &self.edit_scheme_id)
            .with("theme", &self.active_theme().name);
        if let Some(view) = self.workspace.as_ref().and_then(|w| w.active_view()) {
            ctx.merge(&view.key_context());
        }
        ctx
    }

    fn alloc_focus_id(&mut self) -> FocusId {
        let id = FocusId(self.next_focus_id);
        self.next_focus_id += 1;
        id
    }

    fn refresh_introspection(&self) {
        let Ok(mut guard) = self.introspection.write() else {
            return;
        };
        if let Some(ws) = &self.workspace {
            guard.buffers = ws
                .list_buffers()
                .into_iter()
                .map(|b| {
                    let cur = if b.active_in_focused_window { "*" } else { " " };
                    let dirty = if b.dirty { "[modified]" } else { "" };
                    format!(
                        "{cur} buf#{:<2}  [{:<8}]  {}  {}  {}",
                        b.id.0, b.view_type, b.uri, b.title, dirty
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");

            let mut win_ids: Vec<WindowId> = ws.windows.keys().copied().collect();
            win_ids.sort_by_key(|w| w.0);
            guard.windows = win_ids
                .into_iter()
                .filter_map(|wid| {
                    let w = ws.windows.get(&wid)?;
                    let cur = if wid == ws.active_window { "*" } else { " " };
                    Some(format!(
                        "{cur} win#{:<2}  -> buf#{:<2}  (stack depth: {})",
                        wid.0,
                        w.active_buffer.0,
                        w.back_stack.len()
                    ))
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        let job_list = self.jobs.list();
        guard.jobs = if job_list.is_empty() {
            "No background jobs recorded.".to_string()
        } else {
            job_list
                .into_iter()
                .map(|j| {
                    let st = match j.status {
                        JobStatus::Pending => "PENDING".to_string(),
                        JobStatus::Running { progress, detail } => {
                            let pct = progress
                                .map(|p| format!("{}% ", (p * 100.0) as u32))
                                .unwrap_or_default();
                            format!("RUNNING {pct}{detail}")
                        }
                        JobStatus::Completed { summary } => format!("DONE ({summary})"),
                        JobStatus::Failed { error } => format!("FAILED ({error})"),
                        JobStatus::Cancelled => "CANCELLED".to_string(),
                    };
                    format!("job#{:<3}  [{:<6}]  {:<32}  {}", j.id.0, j.category, j.title, st)
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let ctx = self.current_key_context();
        guard.keybindings = self
            .keymap
            .active_bindings(&ctx)
            .into_iter()
            .map(|b| {
                format!(
                    "{:<16} -> {:<28} [{} | {}]",
                    b.chord, b.action.id, b.source, b.context
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        guard.commands = self
            .actions
            .iter()
            .map(|a| format!("{:<28} ({})  {}", a.id, a.category, a.description))
            .collect::<Vec<_>>()
            .join("\n");
        guard.plugins = self.plugin_ids.join("\n");
        guard.theme = format!(
            "active_theme = {}\nedit_scheme = {}\nnerd_icons = {}\nterm = {}",
            self.active_theme().name,
            self.edit_scheme_id,
            self.terminal_caps.nerd_icons,
            self.terminal_caps.term_program
        );
        let conflicts = self.keymap.detect_conflicts();
        guard.conflicts = if conflicts.is_empty() {
            "No keybinding conflicts detected.".to_string()
        } else {
            conflicts
                .into_iter()
                .map(|c| {
                    format!(
                        "CONFLICT on '{}' in [{}]: {} ({}) vs {} ({})",
                        c.chord,
                        c.context,
                        c.first_action,
                        c.first_source,
                        c.second_action,
                        c.second_source
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
    }

    fn register_core_actions_and_bindings(&mut self) {
        let core_actions = [
            (universal::APP_QUIT, "Quit glyphst-files", "shell"),
            (universal::CMD_PALETTE, "Open Command Palette", "shell"),
            (universal::HELP_WHICH_KEY, "Inspect active keybindings for current focus", "shell"),
            (universal::CONTEXT_MENU_OPEN, "Open context menu for hovered item", "menu"),
            (universal::BUFFER_SWITCH, "Switch buffer in active window (Emacs)", "buffer"),
            (universal::BUFFER_PREV, "Pop back to previous buffer in active window", "buffer"),
            (universal::BUFFER_NEXT, "Step forward in window buffer history", "buffer"),
            (universal::BUFFER_KILL, "Kill active buffer", "buffer"),
            (universal::PANE_SPLIT_H, "Split window side-by-side", "window"),
            (universal::PANE_SPLIT_V, "Split window stacked", "window"),
            (universal::PANE_CLOSE, "Close active window (buffers remain alive)", "window"),
            (universal::PANE_ZOOM, "Toggle window zoom (solo maximize)", "window"),
            (universal::PANE_LAYOUT_UNDO, "Undo window split layout (winner-undo)", "window"),
            (universal::PANE_FOCUS_LEFT, "Focus window to the left", "window"),
            (universal::PANE_FOCUS_RIGHT, "Focus window to the right", "window"),
            (universal::PANE_FOCUS_UP, "Focus window above", "window"),
            (universal::PANE_FOCUS_DOWN, "Focus window below", "window"),
            (universal::JOBS_OPEN, "Open Background Job Manager", "jobs"),
            (universal::CHROME_TOGGLE_GLOBAL_STATUS, "Toggle global bottom status bar", "chrome"),
            (universal::CHROME_TOGGLE_PANE_BORDERS, "Toggle shell window borders", "chrome"),
            (universal::CHROME_TOGGLE_PANE_MODE_LINE, "Toggle per-window mode line", "chrome"),
            (universal::THEME_CYCLE, "Cycle between registered Rust themes", "theme"),
            ("edit.switch_scheme:modern", "Switch shared editor scheme to Modern (CUA/micro)", "edit"),
            ("edit.switch_scheme:helix", "Switch shared editor scheme to Helix (selection-first)", "edit"),
            ("edit.switch_scheme:emacs", "Switch shared editor scheme to Emacs (chorded)", "edit"),
            ("state.inspect", "Browse live Plan 9 state:/// introspection VFS", "shell"),
        ];
        for (id, desc, cat) in core_actions {
            self.actions.push(ActionMeta {
                id: ActionId::new(id),
                description: desc.to_string(),
                category: cat.to_string(),
            });
        }

        // Protected Shell Escape Hatches: ALWAYS work in `modern`, `emacs`, `insert`, AND `normal`!
        let mut shell = KeymapBuilder::new(BindingPriority::ShellProtected, "shell");
        shell
            .bind("global", "ctrl-q", universal::APP_QUIT)
            .bind("global", "alt-x", universal::CMD_PALETTE)
            .bind("global", "f1", universal::HELP_WHICH_KEY)
            .bind("global", "alt-h", universal::PANE_FOCUS_LEFT)
            .bind("global", "alt-l", universal::PANE_FOCUS_RIGHT)
            .bind("global", "alt-k", universal::PANE_FOCUS_UP)
            .bind("global", "alt-j", universal::PANE_FOCUS_DOWN)
            .bind("global", "alt-q", universal::PANE_CLOSE)
            .bind("global", "alt-v", universal::PANE_SPLIT_H)
            .bind("global", "alt-s", universal::PANE_SPLIT_V)
            .bind("global", "alt-z", universal::PANE_ZOOM)
            .bind("global", "alt-b", universal::BUFFER_SWITCH)
            .bind("global", "alt-[", universal::BUFFER_PREV)
            .bind("global", "alt-]", universal::BUFFER_NEXT)
            .bind("global", "alt-enter", universal::CONTEXT_MENU_OPEN);
        self.keymap.add_bindings(shell.into_bindings());

        // Universal Action Vocabulary (Normal mode + Space Leader)
        let mut univ = KeymapBuilder::new(BindingPriority::Universal, "universal");
        univ.bind("mode == 'normal'", "j", universal::NAV_DOWN)
            .bind("mode == 'normal'", "down", universal::NAV_DOWN)
            .bind("mode == 'normal'", "k", universal::NAV_UP)
            .bind("mode == 'normal'", "up", universal::NAV_UP)
            .bind("mode == 'normal'", "h", universal::NAV_LEFT)
            .bind("mode == 'normal'", "left", universal::NAV_LEFT)
            .bind("mode == 'normal'", "l", universal::NAV_RIGHT)
            .bind("mode == 'normal'", "right", universal::NAV_RIGHT)
            .bind("mode == 'normal'", "g g", universal::NAV_TOP)
            .bind("mode == 'normal'", "G", universal::NAV_BOTTOM)
            .bind("mode == 'normal'", "ctrl-d", universal::NAV_PAGE_DOWN)
            .bind("mode == 'normal'", "ctrl-u", universal::NAV_PAGE_UP)
            .bind("mode == 'normal'", "enter", universal::ITEM_OPEN)
            .bind("mode == 'normal'", "o", universal::ITEM_OPEN_SPLIT)
            .bind("mode == 'normal'", "m", universal::CONTEXT_MENU_OPEN)
            .bind("mode == 'normal'", "v", universal::SELECT_TOGGLE)
            .bind("mode == 'normal'", "y", universal::ITEM_YANK)
            .bind("mode == 'normal'", "p", universal::ITEM_PASTE)
            .bind("mode == 'normal'", "d", universal::ITEM_DELETE)
            .bind("mode == 'normal'", "a", universal::ITEM_CREATE)
            .bind("mode == 'normal'", "r", universal::ITEM_RENAME)
            .bind("mode == 'normal'", "R", universal::ITEM_REFRESH)
            .bind("mode == 'normal'", "/", universal::FILTER_START)
            .bind("mode == 'normal'", "?", universal::HELP_WHICH_KEY)
            .bind("mode == 'normal'", ":", universal::CMD_PALETTE)
            // Global Leader (`Space`) — full Emacs-style hierarchy
            .bind_labeled(
                "mode == 'normal'",
                "space w v",
                universal::PANE_SPLIT_H,
                Value::Null,
                Some("Split window side-by-side".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space w s",
                universal::PANE_SPLIT_V,
                Value::Null,
                Some("Split window stacked".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space w q",
                universal::PANE_CLOSE,
                Value::Null,
                Some("Close active window".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space w z",
                universal::PANE_ZOOM,
                Value::Null,
                Some("Zoom / restore window".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space w u",
                universal::PANE_LAYOUT_UNDO,
                Value::Null,
                Some("Undo window layout".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space b b",
                universal::BUFFER_SWITCH,
                Value::Null,
                Some("Switch buffer".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space b p",
                universal::BUFFER_PREV,
                Value::Null,
                Some("Previous buffer in window".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space b n",
                universal::BUFFER_NEXT,
                Value::Null,
                Some("Next buffer in window".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space b k",
                universal::BUFFER_KILL,
                Value::Null,
                Some("Kill active buffer".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space j",
                universal::JOBS_OPEN,
                Value::Null,
                Some("Background Jobs".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space u g",
                universal::CHROME_TOGGLE_GLOBAL_STATUS,
                Value::Null,
                Some("Toggle global status bar".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space u b",
                universal::CHROME_TOGGLE_PANE_BORDERS,
                Value::Null,
                Some("Toggle window borders".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space u m",
                universal::CHROME_TOGGLE_PANE_MODE_LINE,
                Value::Null,
                Some("Toggle per-window mode line".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space t",
                universal::THEME_CYCLE,
                Value::Null,
                Some("Cycle theme".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space s",
                "state.inspect",
                Value::Null,
                Some("Inspect Plan 9 state:///".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space e m",
                "edit.switch_scheme:modern",
                Value::Null,
                Some("Edit scheme: Modern (CUA)".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space e h",
                "edit.switch_scheme:helix",
                Value::Null,
                Some("Edit scheme: Helix".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space e e",
                "edit.switch_scheme:emacs",
                Value::Null,
                Some("Edit scheme: Emacs".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space q",
                universal::APP_QUIT,
                Value::Null,
                Some("Quit".into()),
            );
        self.keymap.add_bindings(univ.into_bindings());
    }
}

impl PluginRegistrar for GlyphstApp {
    fn register_vfs(&mut self, provider: Arc<dyn glyphst_sdk::VfsProvider>) {
        if let Some(ref mut router) = self.vfs_mut_builder {
            router.register_provider(provider);
        }
    }

    fn register_fetcher(&mut self, fetcher: Arc<dyn glyphst_sdk::MetadataFetcher>) {
        if let Some(ref mut router) = self.vfs_mut_builder {
            router.register_fetcher(fetcher);
        }
    }

    fn register_view_factory(&mut self, factory: Arc<dyn ViewFactory>) {
        self.view_factories.push(factory);
    }

    fn register_action(&mut self, meta: ActionMeta) {
        self.actions.push(meta);
    }

    fn register_keybindings(
        &mut self,
        plugin_id: &'static str,
        f: Box<dyn FnOnce(&mut KeymapBuilder)>,
    ) {
        if !self.plugin_ids.iter().any(|p| p == plugin_id) {
            self.plugin_ids.push(plugin_id.to_string());
        }
        let mut kb = KeymapBuilder::new(BindingPriority::PluginDefault, plugin_id);
        f(&mut kb);
        self.keymap.add_bindings(kb.into_bindings());
    }

    fn register_hook(&mut self, hook: Box<dyn GlobalPluginHook>) {
        if !self.plugin_ids.iter().any(|p| p == hook.id()) {
            self.plugin_ids.push(hook.id().to_string());
        }
        self.hooks.push(hook);
    }

    fn register_context_menu_contributor(&mut self, contributor: ContextMenuContributor) {
        self.context_menu_contributors.push(contributor);
    }
}
