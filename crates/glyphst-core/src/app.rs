use crate::home_view::{
    HomeAppCard, HomeHubFactory, HomeHubSnapshot, ACTION_HOME_CYCLE_PLACE, ACTION_HOME_LAUNCH_SLOT,
};
use crate::ipc::{default_runtime_dir, format_ipc_event, write_resume_snapshot, IpcRequest};
use crate::jobs::JobManager;
use crate::keymap::{KeyDispatch, KeymapEngine};
use crate::overlay::{
    ActiveOverlay, BufferSwitcherState, CommandPaletteEntry, CommandPaletteState, ContextMenuState,
    JobOverlayState, KeyInspectorEntry, KeyInspectorState, LivePickerState, LivePreviewController,
    MinibufferRenderData, OverlayRenderData, PickerState, TransientState, VerticoRow,
};
use crate::reload::{ReloadBuildOutcome, ReloadConfig, ReloadExecRequest};
use crate::vfs::{AppIntrospection, AppStateProvider, LocalFsProvider, ScratchFsProvider, VfsRouter};
use crate::workspace::{SessionSnapshot, SplitNode, TabState, TabSummary, WindowState, Workspace};
use chrono::Local;
use glyphst_edit::{
    is_valid_scheme, register_meow_scheme, register_scheme, EditScheme, MeowConfig,
};
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, themes, ActionId, ActionInvocation, ActionMeta, ActionResult, AppEntry, AppEvent, Axis,
    Badge, BindingPriority, BufferId, BufferSummary, ClipboardOp, CompletionMatcher,
    ContextMenuContributor, DefaultPickerLayoutResolver, DockOverlay, EditRouteOutcome, EditTarget,
    FileClipboardState, FocusId, GlobalActionCtx, GlobalPluginHook, IconGlyph, JobStatus, KeyCode,
    KeyContext, KeyStroke, KeymapBuilder, ModelineStyle, OpenTarget, PickerDecision, PickerKeyCtx,
    PickerLayout, PickerLayoutContext, PickerLayoutResolver, PickerSession, PluginGroup,
    PluginRegistrar, PluginView, PreviewMode, PreviewTarget, RawKeyOutcome, RenderCtx,
    ScrollDirection, ScrollEvent, ShellChromeConfig, StreamSender, StyledSpan, SubstringMatcher,
    TaskOutcome, TaskRequest, TerminalCaps, Theme, ThemeToken, TopBarStyle, UiNode, Uri,
    ViewCommand, ViewCtx, ViewFactory, ViewMessage, VirtualBufferSpec, WindowId, PICKER_BUFFER_ID,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio::sync::{broadcast, mpsc::UnboundedSender};

/// Single application/domain pill displayed on the left of the persistent Top Header Bar.
#[derive(Debug, Clone)]
pub struct HeaderAppPill {
    pub id: String,
    pub label: String,
    pub icon: IconGlyph,
    pub accent: ThemeToken,
    pub badge: Option<Badge>,
    pub active: bool,
}

/// Persistent 1-row Top Header Bar render data (macOS menu bar / Noctalia / Waybar style).
#[derive(Debug, Clone, Default)]
pub struct HeaderBarRenderData {
    pub apps: Vec<HeaderAppPill>,
    pub home_active: bool,
    pub tray_badges: Vec<Badge>,
    pub active_jobs: usize,
    pub clipboard_summary: Option<String>,
    pub clock_hm: Option<String>,
}

/// Frontend-agnostic pointer scroll hit-test target resolved by a UI renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrollTarget {
    /// Persistent Top Header / Tab Bar (scroll switches tabs when 2+ tabs exist).
    TopBar,
    /// Active Vertico minibuffer candidate list (Command Palette, Buffer Switcher, Keys, Picker, Consult).
    Vertico,
    /// Active modal popup overlay (Context Menu, Background Job Manager).
    ModalOverlay,
    /// Specific tiling window (focused or unfocused) with optional nested `UiNode::ScrollRegion` and
    /// 0-based `(col, row)` pointer coordinates inside the window's content area.
    Window {
        window_id: WindowId,
        region_id: Option<String>,
        local_pos: Option<(u16, u16)>,
    },
}

/// Frontend-agnostic render tree handed to Ratatui TUI today or GPUI GUI tomorrow.
#[derive(Debug, Clone)]
pub struct WorkspaceRenderSnapshot {
    pub header_bar: HeaderBarRenderData,
    pub tabs: Vec<TabSummary>,
    pub layout: SplitNode,
    pub active_window: WindowId,
    pub zoomed: bool,
    pub windows: HashMap<WindowId, WindowRenderSnapshot>,
    pub status_bar: StatusBarRenderData,
    pub minibuffer: MinibufferRenderData,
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
    pub plugin_badges: Vec<Badge>,
    pub ui: UiNode,
}

#[derive(Debug, Clone)]
pub struct StatusBarRenderData {
    pub mode_label: String,
    pub mode_token: ThemeToken,
    pub edit_scheme: String,
    pub theme_name: String,
    pub active_uri: String,
    pub active_title: String,
    pub active_dirty: bool,
    pub active_history_depth: usize,
    pub status_right: Option<String>,
    pub plugin_badges: Vec<Badge>,
    pub clipboard_summary: Option<String>,
    pub buffer_count: usize,
    pub active_jobs: usize,
    pub zoomed: bool,
    pub conflict_count: usize,
}

/// Core Headless Application Kernel — pure Rust configuration (XMonad / Bevy style).
pub struct GlyphstApp {
    themes: Vec<Theme>,
    active_theme_idx: usize,
    edit_scheme_id: String,
    chrome: ShellChromeConfig,
    terminal_caps: TerminalCaps,
    reload_config: Option<ReloadConfig>,
    reload_requested: bool,
    pending_reload_exec: Option<ReloadExecRequest>,
    ipc_event_tx: Option<broadcast::Sender<String>>,
    plugin_ids: Vec<String>,
    vfs: Arc<VfsRouter>,
    vfs_mut_builder: Option<VfsRouter>,
    scratch_fs: ScratchFsProvider,
    introspection: Arc<RwLock<AppIntrospection>>,
    home_hub: Arc<RwLock<HomeHubSnapshot>>,
    jobs: JobManager,
    clipboard: FileClipboardState,
    completion_matcher: Arc<dyn CompletionMatcher>,
    picker_layout_resolver: Arc<dyn PickerLayoutResolver>,
    view_factories: Vec<Arc<dyn ViewFactory>>,
    hooks: Vec<Box<dyn GlobalPluginHook>>,
    context_menu_contributors: Vec<ContextMenuContributor>,
    actions: Vec<ActionMeta>,
    keymap: KeymapEngine,
    workspace: Option<Workspace>,
    ephemeral_buffers: HashSet<BufferId>,
    pending_system_clipboard: Option<String>,
    last_system_clipboard: Option<String>,
    overlay: Option<ActiveOverlay>,
    status_message: Option<(String, bool)>,
    last_main_area: std::cell::Cell<Option<(u16, u16)>>,
    next_focus_id: u64,
    mouse_enabled: bool,
    cwd_file: Option<PathBuf>,
    suppress_cwd_write: bool,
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
        let home_hub = Arc::new(RwLock::new(HomeHubSnapshot::default()));
        let scratch_fs = ScratchFsProvider::new();
        let mut vfs = VfsRouter::new();
        vfs.register_provider(Arc::new(LocalFsProvider));
        vfs.register_provider(Arc::new(AppStateProvider::new(introspection.clone())));
        vfs.register_provider(Arc::new(scratch_fs.clone()));

        let mut app = Self {
            themes: vec![themes::catppuccin_mocha(), themes::tokyo_night()],
            active_theme_idx: 0,
            edit_scheme_id: "modern".to_string(),
            chrome: ShellChromeConfig::default(),
            terminal_caps: TerminalCaps::default(),
            reload_config: None,
            reload_requested: false,
            pending_reload_exec: None,
            ipc_event_tx: None,
            plugin_ids: Vec::new(),
            vfs: Arc::new(VfsRouter::new()),
            vfs_mut_builder: Some(vfs),
            scratch_fs,
            introspection,
            home_hub: home_hub.clone(),
            jobs: JobManager::new(),
            clipboard: FileClipboardState::default(),
            completion_matcher: Arc::new(SubstringMatcher),
            picker_layout_resolver: Arc::new(DefaultPickerLayoutResolver),
            view_factories: vec![Arc::new(HomeHubFactory::new(home_hub))],
            hooks: Vec::new(),
            context_menu_contributors: Vec::new(),
            actions: Vec::new(),
            keymap: KeymapEngine::new(),
            workspace: None,
            ephemeral_buffers: HashSet::new(),
            pending_system_clipboard: None,
            last_system_clipboard: None,
            overlay: None,
            status_message: None,
            last_main_area: std::cell::Cell::new(None),
            next_focus_id: 1,
            mouse_enabled: true,
            cwd_file: None,
            suppress_cwd_write: false,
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

    /// Pure XMonad-Rust hook to customize the built-in `"meow"` Emacs-Meow scheme
    /// (remap Normal-state keys, register custom `thing` objects, or tune expand hints).
    pub fn meow_config(self, config: MeowConfig) -> Self {
        register_meow_scheme("meow", config);
        self
    }

    /// Pure XMonad-Rust hook to register a custom [`EditScheme`] factory (such as a Colemak/Dvorak
    /// Meow preset or custom modal scheme) and expose `edit.switch_scheme:<id>` in Command Palette.
    pub fn register_edit_scheme(
        mut self,
        id: impl Into<String>,
        description: impl Into<String>,
        factory: impl Fn(bool) -> Box<dyn EditScheme> + Send + Sync + 'static,
    ) -> Self {
        let id_str = id.into();
        register_scheme(id_str.clone(), factory);
        let action_id = format!("edit.switch_scheme:{id_str}");
        if !self.actions.iter().any(|a| a.id.0 == action_id) {
            self.actions.push(ActionMeta {
                id: ActionId::new(action_id),
                description: description.into(),
                category: "edit".to_string(),
            });
        }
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

    pub fn reload_config(mut self, config: ReloadConfig) -> Self {
        self.reload_config = Some(config);
        self
    }

    /// Enable or disable TUI mouse capture for scrolling (default: `true`).
    pub fn mouse(mut self, enabled: bool) -> Self {
        self.mouse_enabled = enabled;
        self
    }

    pub fn mouse_enabled(&self) -> bool {
        self.mouse_enabled
    }

    /// Configure Yazi-compatible `--cwd-file` path written on clean exit for shell integration.
    pub fn cwd_file(mut self, path: Option<PathBuf>) -> Self {
        self.cwd_file = path;
        self
    }

    pub fn set_cwd_file(&mut self, path: Option<PathBuf>) {
        self.cwd_file = path;
    }

    pub fn cwd_file_path(&self) -> Option<&Path> {
        self.cwd_file.as_deref()
    }

    pub fn should_write_cwd(&self) -> bool {
        !self.suppress_cwd_write
    }

    /// Resolve the best local directory representing the user's current position across views
    /// (`FilesView`, `TerminalView` OSC 7, `EditorView`/`PagerView` parent, `DiskUsageView`, `GitView`,
    /// or MRU local `FilesView` fallback for virtual views like `home:///` or `state:///`).
    pub fn active_local_dir(&self) -> Option<PathBuf> {
        let ws = self.workspace.as_ref()?;
        if let Some(view) = ws.active_view()
            && let Some(dir) = local_dir_from_uri(&view.uri())
        {
            return Some(dir);
        }
        ws.find_mru_local_files_buffer()
            .and_then(|bid| ws.buffers.get(&bid))
            .and_then(|v| local_dir_from_uri(&v.uri()))
    }

    pub fn set_terminal_caps(&mut self, caps: TerminalCaps) {
        let nerd = self.terminal_caps.nerd_icons && caps.nerd_icons;
        self.terminal_caps = TerminalCaps {
            nerd_icons: nerd,
            ..caps
        };
    }

    pub fn set_ipc_event_sender(&mut self, tx: broadcast::Sender<String>) {
        self.ipc_event_tx = Some(tx);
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

    pub fn clipboard(&self) -> &FileClipboardState {
        &self.clipboard
    }

    /// Take pending plain text queued for the host OS clipboard / OSC 52 terminal clipboard.
    pub fn take_pending_system_clipboard(&mut self) -> Option<String> {
        self.pending_system_clipboard.take()
    }

    /// Inspect the last text copied via `ViewCommand::CopySystemClipboard` (useful in headless tests).
    pub fn last_system_clipboard(&self) -> Option<&str> {
        self.last_system_clipboard.as_deref()
    }

    /// Surface an error message directly in the shell echo area (never suppressed by background rules).
    pub fn report_error(&mut self, msg: impl Into<String>) {
        self.status_message = Some((msg.into(), true));
    }

    pub fn completion_matcher_id(&self) -> &'static str {
        self.completion_matcher.id()
    }

    pub fn picker_layout_resolver_id(&self) -> &'static str {
        self.picker_layout_resolver.id()
    }

    fn resolve_picker_layout(
        &self,
        picker_id: &str,
        default_layout: PickerLayout,
        viewport_width: u16,
        viewport_height: u16,
    ) -> PickerLayout {
        let ctx = PickerLayoutContext {
            picker_id,
            default_layout,
            viewport_width,
            viewport_height,
            terminal_caps: &self.terminal_caps,
        };
        self.picker_layout_resolver.resolve(&ctx)
    }

    fn active_vertico_layout(&self, width: u16, height: u16) -> Option<PickerLayout> {
        let (id, default_layout) = match self.overlay.as_ref()? {
            ActiveOverlay::CommandPalette(_) => ("cmd.palette", PickerLayout::Bottom),
            ActiveOverlay::BufferSwitcher(_) => ("buffer.switch", PickerLayout::Bottom),
            ActiveOverlay::KeyInspector(_) => ("help.which_key", PickerLayout::Bottom),
            ActiveOverlay::Picker(_) => ("picker", PickerLayout::Bottom),
            ActiveOverlay::LivePicker(lp) => (lp.session.id(), lp.session.layout()),
            ActiveOverlay::ContextMenu(_)
            | ActiveOverlay::JobManager(_)
            | ActiveOverlay::Transient(_) => return None,
        };
        Some(self.resolve_picker_layout(id, default_layout, width, height))
    }

    fn make_view_ctx(&self, buffer_id: BufferId) -> ViewCtx {
        ViewCtx::new(
            buffer_id,
            self.edit_scheme_id.clone(),
            self.terminal_caps.clone(),
        )
        .with_clipboard(self.clipboard.clone())
    }

    /// Predict the exact inner `(width, height)` of the pane that will receive a newly opened view
    /// for `target`, using the most recently rendered `main_area` and current `SplitNode` layout.
    fn predict_target_pane_size(&self, target: OpenTarget) -> Option<(u16, u16)> {
        let (main_w, main_h) = self.last_main_area.get()?;
        let ws = self.workspace.as_ref()?;
        let tab = ws.active_tab_state();
        let active_win = tab.active_window;
        let mut sim_layout = tab.layout.clone();
        let probe_win = match target {
            OpenTarget::SameWindow => active_win,
            OpenTarget::SplitHorizontal => {
                let id = WindowId(u64::MAX);
                sim_layout.split_leaf(active_win, Axis::Horizontal, id);
                id
            }
            OpenTarget::SplitVertical => {
                let id = WindowId(u64::MAX);
                sim_layout.split_leaf(active_win, Axis::Vertical, id);
                id
            }
        };
        let mut sizes = HashMap::new();
        sim_layout.collect_inner_sizes(main_w, main_h, &self.chrome, &mut sizes);
        sizes.get(&probe_win).copied()
    }

    fn predict_new_tab_pane_size(&self) -> Option<(u16, u16)> {
        let (main_w, main_h) = self.last_main_area.get()?;
        let mut sizes = HashMap::new();
        let probe = WindowId(u64::MAX);
        SplitNode::Leaf(probe).collect_inner_sizes(main_w, main_h, &self.chrome, &mut sizes);
        sizes.get(&probe).copied()
    }

    pub fn snapshot(&self) -> Option<SessionSnapshot> {
        self.workspace.as_ref().map(|w| {
            let mut snap = w.snapshot(&self.edit_scheme_id, &self.active_theme().name);
            snap.cwd_file = self.cwd_file.clone();
            snap
        })
    }

    pub fn take_reload_build_request(&mut self) -> Option<ReloadConfig> {
        if self.reload_requested {
            self.reload_requested = false;
            self.reload_config.clone()
        } else {
            None
        }
    }

    pub fn take_pending_reload_exec(&mut self) -> Option<ReloadExecRequest> {
        self.pending_reload_exec.take()
    }

    /// Run plugin shutdown hooks and cleanly tear down live buffers (e.g. PTY/external terminals).
    pub fn shutdown(&mut self) {
        for h in &mut self.hooks {
            h.on_shutdown();
        }
        if let Some(ws) = self.workspace.as_mut() {
            ws.shutdown_all_buffers();
        }
    }

    /// Handle completion of background XMonad `cargo build`.
    pub fn handle_reload_outcome(&mut self, outcome: ReloadBuildOutcome) -> Vec<TaskRequest> {
        match outcome {
            ReloadBuildOutcome::Success { binary_path } => {
                if let Some(snap) = self.snapshot()
                    && let Ok(payload) = serde_json::to_string_pretty(&snap)
                {
                    match write_resume_snapshot(&default_runtime_dir(), &payload) {
                        Ok(snapshot_path) => {
                            self.emit_ipc("reload_exec", json!({ "binary": binary_path }));
                            self.pending_reload_exec = Some(ReloadExecRequest {
                                binary_path,
                                snapshot_path,
                            });
                            self.should_quit = true;
                            return Vec::new();
                        }
                        Err(e) => {
                            self.status_message =
                                Some((format!("Failed to write resume snapshot: {e}"), true));
                        }
                    }
                }
                Vec::new()
            }
            ReloadBuildOutcome::Failed { stderr } => {
                self.status_message = Some(("Reload build failed — opened compiler diagnostics".into(), true));
                self.open_scratch_buffer(
                    "reload-error.txt",
                    stderr,
                    OpenTarget::SplitVertical,
                )
            }
        }
    }

    /// Finalize plugin VFS registrations and open the initial `Uri`.
    pub fn bootstrap(&mut self, initial_uri: Uri) -> Vec<TaskRequest> {
        self.finalize_vfs();
        let win_id = WindowId(1);
        let buf_id = BufferId(1);
        let focus_id = self.alloc_focus_id();
        let mut ctx = self.make_view_ctx(buf_id);
        let view = self
            .instantiate_view(initial_uri, Some(true), None, focus_id, &mut ctx)
            .expect("at least one ViewFactory plugin must be registered");
        self.workspace = Some(Workspace::new(win_id, buf_id, view));
        let mut tasks = self.process_view_commands(ctx.into_commands());
        tasks.extend(self.start_hooks());
        self.emit_active_focus_ipc();
        self.refresh_introspection();
        tasks
    }

    /// Restore a full XMonad `--resume` `SessionSnapshot` (tabs, windows, splits, buffer stacks,
    /// edit scheme, theme, cursor lines, and unsaved dirty buffer contents!).
    pub fn restore_snapshot(&mut self, snap: SessionSnapshot) -> Vec<TaskRequest> {
        self.finalize_vfs();
        if self.cwd_file.is_none() && snap.cwd_file.is_some() {
            self.cwd_file = snap.cwd_file.clone();
        }
        if let Some(idx) = self.themes.iter().position(|t| t.name == snap.theme_name) {
            self.active_theme_idx = idx;
        }
        if is_valid_scheme(&snap.edit_scheme) {
            self.edit_scheme_id = snap.edit_scheme.clone();
        }

        let mut buffers: HashMap<BufferId, Box<dyn PluginView>> = HashMap::new();
        let mut mru = Vec::new();
        let mut all_cmds = Vec::new();

        for bsnap in &snap.buffers {
            let focus_id = self.alloc_focus_id();
            let is_dir_hint = bsnap
                .uri
                .as_file_path()
                .map(|p| p.is_dir())
                .or_else(|| (bsnap.uri.scheme() == "state" && bsnap.uri.path() == "/").then_some(true));
            let mut ctx = self.make_view_ctx(bsnap.id);
            if let Some(mut view) = self.instantiate_view(
                bsnap.uri.clone(),
                is_dir_hint,
                Some(&bsnap.view_type),
                focus_id,
                &mut ctx,
            ) {
                if let Some(line) = bsnap.cursor_line {
                    view.jump_to_line(line);
                }
                if let Some(ref dirty) = bsnap.dirty_content {
                    view.restore_dirty_content(dirty.clone());
                }
                buffers.insert(bsnap.id, view);
                mru.push(bsnap.id);
                all_cmds.extend(ctx.into_commands());
            }
        }

        if buffers.is_empty() {
            return self.bootstrap(Uri::state("/"));
        }

        let mut restored_tabs: Vec<TabState> = Vec::new();
        for tsnap in snap.tabs {
            let mut windows: HashMap<WindowId, WindowState> = HashMap::new();
            for w in tsnap.windows {
                if buffers.contains_key(&w.active_buffer) {
                    windows.insert(w.id, w);
                }
            }
            if windows.is_empty() {
                continue;
            }
            let active = if windows.contains_key(&tsnap.active_window) {
                tsnap.active_window
            } else {
                tsnap.layout.first_leaf()
            };
            let mut tab = TabState::new(tsnap.id, active, windows[&active].active_buffer);
            tab.layout = tsnap.layout;
            tab.active_window = active;
            tab.windows = windows;
            restored_tabs.push(tab);
        }

        if restored_tabs.is_empty() {
            let first_bid = mru[0];
            restored_tabs.push(TabState::new(
                glyphst_sdk::TabId(1),
                WindowId(1),
                first_bid,
            ));
        }

        self.workspace = Some(Workspace::from_restored(
            restored_tabs,
            snap.active_tab,
            buffers,
            mru,
        ));

        self.status_message = Some(("Session resumed after XMonad reload".into(), false));
        let mut tasks = self.process_view_commands(all_cmds);
        tasks.extend(self.start_hooks());
        self.emit_active_focus_ipc();
        self.refresh_introspection();
        tasks
    }

    fn start_hooks(&mut self) -> Vec<TaskRequest> {
        let mut collected = Vec::new();
        let clip = self.clipboard.clone();
        for h in &mut self.hooks {
            let mut ctx = ViewCtx::new(
                BufferId(0),
                self.edit_scheme_id.clone(),
                self.terminal_caps.clone(),
            )
            .with_clipboard(clip.clone());
            h.on_startup(&mut ctx);
            collected.extend(ctx.into_commands());
        }
        self.process_view_commands_for(Some(BufferId(0)), collected)
    }

    fn finalize_vfs(&mut self) {
        if let Some(router) = self.vfs_mut_builder.take() {
            self.vfs = Arc::new(router);
        }
    }

    /// Execute an incoming JSON-RPC request from `cmd.sock` (`glyphst-files ctl` / AI agents).
    pub fn handle_ipc_request(&mut self, req: IpcRequest) -> Vec<TaskRequest> {
        let now = Instant::now();
        match req.method.as_str() {
            "ping" => {
                let _ = req.reply.send(Ok(json!({
                    "pong": true,
                    "theme": self.active_theme().name,
                    "edit_scheme": self.edit_scheme_id,
                    "active_jobs": self.jobs.active_count(),
                })));
                Vec::new()
            }
            "query" => {
                self.refresh_introspection();
                let uri_str = req
                    .params
                    .get("uri")
                    .and_then(Value::as_str)
                    .unwrap_or("state:///buffers");
                let uri = match Uri::parse(uri_str) {
                    Ok(u) => u,
                    Err(e) => {
                        let _ = req.reply.send(Err(e));
                        return Vec::new();
                    }
                };
                let router = self.vfs.clone();
                tokio::spawn(async move {
                    let res = match router.provider_for(&uri) {
                        Ok(p) => p
                            .read(&uri)
                            .await
                            .map(|b| json!({ "uri": uri.to_string(), "content": String::from_utf8_lossy(&b).to_string() }))
                            .map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    };
                    let _ = req.reply.send(res);
                });
                Vec::new()
            }
            "list" => {
                self.refresh_introspection();
                let uri_str = req
                    .params
                    .get("uri")
                    .and_then(Value::as_str)
                    .unwrap_or("state:///");
                let uri = match Uri::parse(uri_str) {
                    Ok(u) => u,
                    Err(e) => {
                        let _ = req.reply.send(Err(e));
                        return Vec::new();
                    }
                };
                let router = self.vfs.clone();
                tokio::spawn(async move {
                    let res = match router.provider_for(&uri) {
                        Ok(p) => p
                            .list(&uri)
                            .await
                            .map(|entries| {
                                let arr: Vec<Value> = entries
                                    .into_iter()
                                    .map(|e| {
                                        json!({
                                            "name": e.name,
                                            "uri": e.uri.to_string(),
                                            "kind": format!("{:?}", e.kind),
                                            "size": e.size,
                                            "hidden": e.is_hidden,
                                        })
                                    })
                                    .collect();
                                json!({ "uri": uri.to_string(), "entries": arr })
                            })
                            .map_err(|e| e.to_string()),
                        Err(e) => Err(e.to_string()),
                    };
                    let _ = req.reply.send(res);
                });
                Vec::new()
            }
            "dispatch" => {
                let Some(action) = req.params.get("action").and_then(Value::as_str) else {
                    let _ = req.reply.send(Err("missing params.action".into()));
                    return Vec::new();
                };
                let args = req.params.get("args").cloned().unwrap_or(Value::Null);
                let tasks = self.dispatch_action(ActionInvocation::with_args(action, args), now);
                let _ = req.reply.send(Ok(json!({ "dispatched": action })));
                tasks
            }
            "open" => {
                let Some(raw) = req.params.get("uri").and_then(Value::as_str) else {
                    let _ = req.reply.send(Err("missing params.uri".into()));
                    return Vec::new();
                };
                let uri = if raw.contains("://") {
                    Uri::parse(raw)
                } else {
                    Ok(Uri::file(raw))
                };
                let uri = match uri {
                    Ok(u) => u,
                    Err(e) => {
                        let _ = req.reply.send(Err(e));
                        return Vec::new();
                    }
                };
                let view = req
                    .params
                    .get("view")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let target = match req.params.get("target").and_then(Value::as_str) {
                    Some("split_h") | Some("split") => OpenTarget::SplitHorizontal,
                    Some("split_v") => OpenTarget::SplitVertical,
                    _ => OpenTarget::SameWindow,
                };
                let tasks = self.open_uri_in_workspace(uri.clone(), view, target, None);
                self.refresh_introspection();
                let _ = req.reply.send(Ok(json!({ "opened": uri.to_string() })));
                tasks
            }
            "reload" => {
                let tasks = self.dispatch_action(ActionInvocation::new(universal::APP_RELOAD), now);
                let _ = req.reply.send(Ok(json!({ "reload_started": self.reload_requested })));
                tasks
            }
            other => {
                let _ = req.reply.send(Err(format!("unknown IPC method: {other}")));
                Vec::new()
            }
        }
    }

    pub fn tick(&mut self, now: Instant) -> (bool, Vec<TaskRequest>) {
        let mut changed = false;
        let mut collected = Vec::new();
        let clip = self.clipboard.clone();
        for h in &mut self.hooks {
            let mut ctx = ViewCtx::new(
                BufferId(0),
                self.edit_scheme_id.clone(),
                self.terminal_caps.clone(),
            )
            .with_clipboard(clip.clone());
            if h.on_tick_ctx(now, &mut ctx) {
                changed = true;
            }
            collected.extend(ctx.into_commands());
        }
        let mut tasks = self.process_view_commands_for(Some(BufferId(0)), collected);

        // Tick active LivePicker session (async search debounce + debounced live preview!)
        let matcher = self.completion_matcher.clone();
        let mut due_preview: Option<PreviewTarget> = None;
        if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() {
            let session_tasks = lp.session.on_tick(now, matcher.as_ref());
            if !session_tasks.is_empty() {
                changed = true;
                tasks.extend(session_tasks);
            }
            if let Some(ref mut prev) = lp.preview
                && let Some((_, at)) = prev.pending
                && now >= at
                && let Some((target, _)) = prev.pending.take()
            {
                due_preview = Some(target);
            }
        }
        if let Some(target) = due_preview {
            changed = true;
            tasks.extend(self.apply_live_preview_target(target));
        }

        (changed || !tasks.is_empty(), tasks)
    }

    pub fn next_wakeup(&self) -> Option<Instant> {
        let hook_wake = self.hooks.iter().filter_map(|h| h.next_wakeup()).min();
        let picker_wake = match self.overlay.as_ref() {
            Some(ActiveOverlay::LivePicker(lp)) => lp.next_wakeup(),
            _ => None,
        };
        match (hook_wake, picker_wake) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn handle_key(&mut self, key: KeyStroke) -> Vec<TaskRequest> {
        self.handle_key_at(key, Instant::now())
    }

    pub fn handle_key_at(&mut self, key: KeyStroke, now: Instant) -> Vec<TaskRequest> {
        self.status_message = None;

        // 1. Active Shell Overlay (Vertico Minibuffer, Context Menu, Jobs, Key Inspector, Transient)
        if self.overlay.is_some() {
            return self.handle_overlay_key(key, now);
        }

        let focus_ctx = self.current_key_context();

        // 2. Protected Shell Escape Hatches (always active across modern/helix/emacs/normal)
        if let Some(action) = self.keymap.match_shell_protected(key, &focus_ctx) {
            self.clear_chord_state(now);
            return self.dispatch_action(action, now);
        }

        // 3. Active Leader / Pending Chord Trie
        if !self.keymap.pending_prefix().is_empty() {
            if key.code == KeyCode::Esc || (key.mods.ctrl && key.code == KeyCode::Char('g')) {
                self.clear_chord_state(now);
                return Vec::new();
            }
            return self.run_keymap_step(key, &focus_ctx, now);
        }

        // 4. Focused Shared `glyphst-edit` target (inline prompt or multi-line editor)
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
                    let clip = self.clipboard.clone();
                    if let Some(ws) = self.workspace.as_mut()
                        && let Some(bid) = ws.active_buffer_id()
                    {
                        let mut ctx = ViewCtx::new(
                            bid,
                            self.edit_scheme_id.clone(),
                            self.terminal_caps.clone(),
                        )
                        .with_clipboard(clip);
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
                    let clip = self.clipboard.clone();
                    if let Some(ws) = self.workspace.as_mut()
                        && let Some(bid) = ws.active_buffer_id()
                    {
                        let mut ctx = ViewCtx::new(
                            bid,
                            self.edit_scheme_id.clone(),
                            self.terminal_caps.clone(),
                        )
                        .with_clipboard(clip);
                        if let Some(v) = ws.active_view_mut() {
                            v.on_editor_cancelled(&mut ctx);
                        }
                        collected = ctx.into_commands();
                    }
                    let tasks = self.process_view_commands(collected);
                    self.refresh_introspection();
                    return tasks;
                }
                EditRouteOutcome::Unhandled => {}
            }
        }

        // 4.5. Raw key passthrough (e.g., embedded PTY terminal in input mode)
        let mut raw_collected = Vec::new();
        let mut raw_consumed = false;
        let clip = self.clipboard.clone();
        if let Some(ws) = self.workspace.as_mut()
            && let Some(bid) = ws.active_buffer_id()
            && let Some(v) = ws.active_view_mut()
        {
            let mut ctx = ViewCtx::new(
                bid,
                self.edit_scheme_id.clone(),
                self.terminal_caps.clone(),
            )
            .with_clipboard(clip);
            if v.handle_raw_key(key, &mut ctx) == RawKeyOutcome::Consumed {
                raw_consumed = true;
                raw_collected = ctx.into_commands();
            }
        }
        if raw_consumed {
            let tasks = self.process_view_commands(raw_collected);
            self.refresh_introspection();
            return tasks;
        }

        // 5. Context-Scored Keymap Lookup -> Focus-Tree Action Bubbling
        self.run_keymap_step(key, &focus_ctx, now)
    }

    pub fn handle_scroll(&mut self, target: ScrollTarget, event: ScrollEvent) -> Vec<TaskRequest> {
        self.handle_scroll_at(target, event, Instant::now())
    }

    /// Route a frontend-agnostic pointer scroll gesture to the appropriate overlay, top tab bar,
    /// or tiling window (focused OR unfocused) without stealing keyboard focus.
    pub fn handle_scroll_at(
        &mut self,
        target: ScrollTarget,
        event: ScrollEvent,
        now: Instant,
    ) -> Vec<TaskRequest> {
        let delta: isize = match event.direction {
            ScrollDirection::Up | ScrollDirection::Left => -(event.ticks.max(1) as isize),
            ScrollDirection::Down | ScrollDirection::Right => event.ticks.max(1) as isize,
        };

        // 1. Active overlays
        if self.overlay.is_some() {
            // Modal popups always capture scroll so scrolling never bleeds into panes underneath.
            if matches!(
                self.overlay,
                Some(ActiveOverlay::ContextMenu(_) | ActiveOverlay::JobManager(_))
            ) {
                match self.overlay.as_mut() {
                    Some(ActiveOverlay::ContextMenu(cm)) => {
                        cm.scroll_selection(delta);
                    }
                    Some(ActiveOverlay::JobManager(jm)) => {
                        let count = self.jobs.list().len();
                        if count > 0 {
                            jm.selected =
                                (jm.selected as isize + delta).clamp(0, (count - 1) as isize)
                                    as usize;
                        }
                    }
                    _ => {}
                }
                return Vec::new();
            }

            // LivePicker supports dual-target scrolling: scrolling over Vertico moves candidates
            // (updating live preview), while scrolling over a workspace window scrolls the preview pane!
            if matches!(self.overlay, Some(ActiveOverlay::LivePicker(_))) {
                if matches!(target, ScrollTarget::Window { .. }) {
                    return self.route_scroll_to_window(target, event);
                }
                let changed = if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() {
                    lp.scroll_selection(delta)
                } else {
                    false
                };
                if changed {
                    return self.schedule_or_apply_live_preview(now, false);
                }
                return Vec::new();
            }

            // Standard Vertico pickers capture scroll anywhere over Vertico or the workspace.
            if !matches!(self.overlay, Some(ActiveOverlay::Transient(_))) {
                let matcher = self.completion_matcher.clone();
                match self.overlay.as_mut() {
                    Some(ActiveOverlay::CommandPalette(cp)) => {
                        cp.scroll_selection(delta, matcher.as_ref());
                    }
                    Some(ActiveOverlay::BufferSwitcher(bs)) => {
                        bs.scroll_selection(delta, matcher.as_ref());
                    }
                    Some(ActiveOverlay::KeyInspector(ki)) => {
                        ki.scroll_selection(delta, matcher.as_ref());
                    }
                    Some(ActiveOverlay::Picker(pk)) => {
                        pk.scroll_selection(delta, matcher.as_ref());
                    }
                    _ => {}
                }
                return Vec::new();
            }
        }

        // 2. Top Header / Tab Bar scroll -> switch workspace tabs when 2+ tabs exist
        if matches!(target, ScrollTarget::TopBar) {
            let has_multi_tabs = self.workspace.as_ref().is_some_and(|ws| ws.tabs.len() > 1);
            if has_multi_tabs {
                let action_id = if delta < 0 {
                    universal::TAB_PREV
                } else {
                    universal::TAB_NEXT
                };
                return self.handle_shell_action(ActionInvocation::new(action_id), now);
            }
            return Vec::new();
        }

        // 3. Tiling Window (focused OR unfocused) -> PluginView::handle_scroll
        self.route_scroll_to_window(target, event)
    }

    fn route_scroll_to_window(
        &mut self,
        target: ScrollTarget,
        event: ScrollEvent,
    ) -> Vec<TaskRequest> {
        let ScrollTarget::Window {
            window_id,
            region_id,
            local_pos,
        } = target
        else {
            return Vec::new();
        };

        let target_ev = event.with_region(region_id).with_local_pos(local_pos);
        let mut collected = Vec::new();
        let mut target_bid: Option<BufferId> = None;
        let clip = self.clipboard.clone();

        if let Some(ws) = self.workspace.as_mut() {
            let bid_opt = ws
                .active_tab_state()
                .windows
                .get(&window_id)
                .map(|w| w.active_buffer);
            if let Some(bid) = bid_opt
                && let Some(view) = ws.buffers.get_mut(&bid)
            {
                let mut ctx = ViewCtx::new(
                    bid,
                    self.edit_scheme_id.clone(),
                    self.terminal_caps.clone(),
                )
                .with_clipboard(clip);
                let _ = view.handle_scroll(&target_ev, &mut ctx);
                collected = ctx.into_commands();
                target_bid = Some(bid);
            }
        }

        if collected.is_empty() {
            return Vec::new();
        }
        let tasks = self.process_view_commands_for(target_bid, collected);
        self.refresh_introspection();
        tasks
    }

    pub fn deliver_message(&mut self, buffer_id: BufferId, msg: ViewMessage) -> Vec<TaskRequest> {
        if buffer_id == PICKER_BUFFER_ID {
            let matcher = self.completion_matcher.clone();
            let mut updated = false;
            if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut()
                && lp.session.on_message(msg, matcher.as_ref())
            {
                lp.refresh_view(matcher.as_ref(), false);
                updated = true;
            }
            if updated {
                return self.schedule_or_apply_live_preview(Instant::now(), false);
            }
            return Vec::new();
        }

        if let ViewMessage::VirtualSaveApplied { outcome, .. } = msg {
            let mut tasks = Vec::new();
            for ev in outcome.events {
                tasks.extend(self.broadcast_event(ev));
            }
            if outcome.close_buffer {
                tasks.extend(self.dismiss_buffer_by_id(buffer_id, true));
            }
            if let Some(status) = outcome.status {
                self.status_message = Some((status, false));
            }
            self.refresh_introspection();
            return tasks;
        }

        if let ViewMessage::TaskOutcome(outcome) = msg {
            let mut tasks = Vec::new();
            for ev in outcome.events {
                tasks.extend(self.broadcast_event(ev));
            }
            if let Some(spec) = outcome.open_picker {
                self.overlay = Some(ActiveOverlay::Picker(PickerState::new(
                    spec,
                    &self.edit_scheme_id,
                )));
            }
            if let Some((title, content, target)) = outcome.open_scratch {
                tasks.extend(self.open_scratch_buffer(&title, content, target));
            }
            if outcome.close_buffer {
                tasks.extend(self.dismiss_buffer_by_id(buffer_id, true));
            }
            let suppress_bg = buffer_id == BufferId(0) || !self.is_buffer_active(buffer_id);
            if !suppress_bg {
                if let Some(err) = outcome.error {
                    self.status_message = Some((err, true));
                } else if let Some(status) = outcome.status {
                    self.status_message = Some((status, false));
                }
            }
            self.refresh_introspection();
            return tasks;
        }

        let mut collected = Vec::new();
        let clip = self.clipboard.clone();
        if let Some(ws) = self.workspace.as_mut() {
            let mut ctx = ViewCtx::new(
                buffer_id,
                self.edit_scheme_id.clone(),
                self.terminal_caps.clone(),
            )
            .with_clipboard(clip);
            if let Some(view) = ws.buffers.get_mut(&buffer_id) {
                view.on_message(msg, &mut ctx);
            }
            collected = ctx.into_commands();
        }
        let tasks = self.process_view_commands_for(Some(buffer_id), collected);
        self.refresh_introspection();
        tasks
    }

    pub fn dispatch_action(&mut self, inv: ActionInvocation, now: Instant) -> Vec<TaskRequest> {
        let mut all_tasks = Vec::new();

        let mut handled = false;
        let mut collected = Vec::new();
        let clip = self.clipboard.clone();
        if let Some(ws) = self.workspace.as_mut()
            && let Some(bid) = ws.active_buffer_id()
        {
            let mut ctx = ViewCtx::new(
                bid,
                self.edit_scheme_id.clone(),
                self.terminal_caps.clone(),
            )
            .with_clipboard(clip);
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

        // Global non-view plugin hooks (e.g., `GitPlugin` or external plugins handling global leader or context-menu actions).
        let (
            active_bid,
            active_view_type,
            active_uri,
            active_hovered_uri,
            active_selected_uris,
            active_cursor_line,
            active_buffer_text,
        ) = if let Some(ws) = self.workspace.as_ref()
            && let Some(bid) = ws.active_buffer_id()
            && let Some(v) = ws.buffers.get(&bid)
        {
            (
                bid,
                Some(v.view_type()),
                Some(v.uri()),
                v.focused_item_uri(),
                v.selected_item_uris(),
                v.cursor_line(),
                v.export_buffer_text(),
            )
        } else {
            (BufferId(0), None, None, None, Vec::new(), None, None)
        };

        let hook_active_uri = if active_view_type == Some("home") {
            self.workspace
                .as_ref()
                .and_then(|ws| ws.find_mru_local_files_buffer())
                .and_then(|bid| self.workspace.as_ref()?.buffers.get(&bid).map(|v| v.uri()))
                .or(active_uri)
        } else {
            active_uri
        };

        let open_buffers: Vec<BufferSummary> = self
            .workspace
            .as_ref()
            .map(|ws| {
                ws.list_buffers()
                    .into_iter()
                    .map(|b| BufferSummary {
                        id: b.id,
                        view_type: b.view_type,
                        title: b.title,
                        uri: b.uri,
                        dirty: b.dirty,
                        active_in_focused_window: b.active_in_focused_window,
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut hook_handled = false;
        let mut hook_cmds = Vec::new();
        let mut hook_ctx = ViewCtx::new(
            active_bid,
            self.edit_scheme_id.clone(),
            self.terminal_caps.clone(),
        )
        .with_clipboard(self.clipboard.clone());
        {
            let mut gctx = GlobalActionCtx {
                active_buffer_id: (active_bid.0 != 0).then_some(active_bid),
                active_view_type,
                active_uri: hook_active_uri.as_ref(),
                active_hovered_uri: active_hovered_uri.as_ref(),
                active_selected_uris: &active_selected_uris,
                active_cursor_line,
                active_buffer_text: active_buffer_text.as_deref(),
                open_buffers: &open_buffers,
                ctx: &mut hook_ctx,
            };
            for hook in &mut self.hooks {
                if hook.handle_action(&inv, &mut gctx) == ActionResult::Handled {
                    hook_handled = true;
                    break;
                }
            }
        }
        hook_cmds.extend(hook_ctx.into_commands());
        all_tasks.extend(self.process_view_commands(hook_cmds));
        if hook_handled {
            self.refresh_introspection();
            return all_tasks;
        }

        all_tasks.extend(self.handle_shell_action(inv, now));
        self.refresh_introspection();
        all_tasks
    }

    pub fn render_snapshot(&self, width: u16, height: u16) -> WorkspaceRenderSnapshot {
        // Resolve the active context URI & MRU local working directory so the Top Header Bar
        // and `home:///` Bento Grid stay context-aware even while viewing non-file plugin views.
        let (active_view_type_opt, active_uri_opt, context_local_dir) =
            if let Some(ws) = &self.workspace {
                let active_v = ws.active_view();
                let vtype = active_v.map(|v| v.view_type().to_string());
                let auri = active_v.map(|v| v.uri());
                let local_dir = auri
                    .as_ref()
                    .and_then(|u| u.as_file_path())
                    .map(|p| if p.is_file() { p.parent().unwrap_or(&p).to_path_buf() } else { p })
                    .or_else(|| {
                        ws.find_mru_local_files_buffer()
                            .and_then(|bid| ws.buffers.get(&bid))
                            .and_then(|v| v.uri().as_file_path())
                    })
                    .or_else(|| std::env::current_dir().ok());
                (vtype, auri, local_dir)
            } else {
                (None, None, std::env::current_dir().ok())
            };

        let context_uri_for_hooks = active_uri_opt
            .as_ref()
            .filter(|u| u.scheme() == "file" || u.scheme() == "git")
            .cloned()
            .or_else(|| context_local_dir.as_ref().map(Uri::file));

        // Collect plugin-registered top-level Application entries (Files, Git, and external plugins)
        let mut raw_entries: Vec<(usize, AppEntry)> = self
            .hooks
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                h.app_entry(
                    context_uri_for_hooks.as_ref(),
                    active_view_type_opt.as_deref(),
                )
                .map(|e| (i, e))
            })
            .collect();
        raw_entries.sort_by_key(|(_, e)| (e.priority, e.label.clone()));

        let header_apps: Vec<HeaderAppPill> = raw_entries
            .iter()
            .map(|(_, e)| {
                let active = active_view_type_opt
                    .as_deref()
                    .is_some_and(|vt| e.view_types.iter().any(|t| t == vt));
                HeaderAppPill {
                    id: e.id.clone(),
                    label: e.label.clone(),
                    icon: e.icon,
                    accent: e.accent,
                    badge: e.badge.clone(),
                    active,
                }
            })
            .collect();

        // Refresh `home:///` live snapshot ONLY when a HomeHubView is actually visible (0ms cost otherwise!)
        let home_visible = self.workspace.as_ref().is_some_and(|ws| {
            let tab = ws.active_tab_state();
            let mut leaves = Vec::new();
            tab.effective_layout().collect_leaves(&mut leaves);
            leaves.into_iter().any(|wid| {
                tab.windows
                    .get(&wid)
                    .and_then(|w| ws.buffers.get(&w.active_buffer))
                    .is_some_and(|v| v.view_type() == "home")
            })
        });
        if home_visible {
            let preview_w = ((width as usize * 41) / 100).max(24) as u16;
            let preview_h = height.saturating_sub(4).max(6);
            let mut cards = Vec::with_capacity(raw_entries.len() + 1);
            for (hook_idx, entry) in &raw_entries {
                let preview = self.hooks[*hook_idx]
                    .app_preview(context_uri_for_hooks.as_ref(), preview_w, preview_h)
                    .unwrap_or_else(|| UiNode::RichText {
                        lines: vec![
                            vec![
                                StyledSpan::plain(format!(" {}", entry.label))
                                    .fg(entry.accent)
                                    .bold(),
                            ],
                            vec![StyledSpan::plain(format!(" {}", entry.summary))
                                .fg(ThemeToken::FgSecondary)],
                            vec![],
                            vec![StyledSpan::plain(" Enter / l: open application")
                                .fg(ThemeToken::FgMuted)],
                        ],
                        scroll_offset: 0,
                        wrap: true,
                        bg: Some(ThemeToken::BgPanel.into()),
                        border: None,
                        title: None,
                    });
                cards.push(HomeAppCard {
                    entry: entry.clone(),
                    preview,
                });
            }
            // Built-in System State Plan 9 introspection entry
            let buf_cnt = self
                .workspace
                .as_ref()
                .map(|w| w.buffers.len())
                .unwrap_or(0);
            let job_cnt = self.jobs.active_count();
            cards.push(HomeAppCard {
                entry: AppEntry {
                    id: "state".into(),
                    label: "State".into(),
                    icon: glyphs::VIRTUAL,
                    accent: ThemeToken::StatusInfo,
                    launch_action: ActionId::new("state.inspect"),
                    view_types: vec![],
                    badge: None,
                    summary: "Plan 9 state:/// runtime inspector".into(),
                    priority: 90,
                },
                preview: UiNode::RichText {
                    lines: vec![
                        vec![
                            StyledSpan::plain(" System State (state:///)")
                                .fg(ThemeToken::StatusInfo)
                                .bold(),
                        ],
                        vec![
                            StyledSpan::plain("────────────────────────────────────")
                                .fg(ThemeToken::BorderSubtle),
                        ],
                        vec![
                            StyledSpan::plain(format!(" Open buffers:  {buf_cnt}"))
                                .fg(ThemeToken::FgPrimary),
                        ],
                        vec![
                            StyledSpan::plain(format!(" Active jobs:   {job_cnt}"))
                                .fg(ThemeToken::FgPrimary),
                        ],
                        vec![
                            StyledSpan::plain(format!(" Edit scheme:   {}", self.edit_scheme_id))
                                .fg(ThemeToken::FgSecondary),
                        ],
                        vec![
                            StyledSpan::plain(format!(
                                " Active theme:  {}",
                                self.active_theme().name
                            ))
                            .fg(ThemeToken::FgSecondary),
                        ],
                        vec![],
                        vec![
                            StyledSpan::plain(" Enter / l: inspect state:/// in FilesView")
                                .fg(ThemeToken::FgMuted),
                        ],
                    ],
                    scroll_offset: 0,
                    wrap: true,
                    bg: Some(ThemeToken::BgPanel.into()),
                    border: None,
                    title: None,
                },
            });
            let mut guard = self.home_hub.write().unwrap();
            guard.active_dir = context_local_dir.clone();
            guard.apps = cards;
        }

        let mut window_renders = HashMap::new();
        let resolved_vertico_layout = self.active_vertico_layout(width, height);
        let inline_prompt = self
            .workspace
            .as_ref()
            .and_then(|ws| ws.active_view())
            .and_then(|v| v.inline_minibuffer_render(self.overlay.is_none()));

        let pending_chord = if !self.keymap.pending_prefix().is_empty() {
            let s: Vec<String> = self
                .keymap
                .pending_prefix()
                .iter()
                .map(ToString::to_string)
                .collect();
            Some(format!("{}-", s.join(" ")))
        } else {
            self.workspace
                .as_ref()
                .and_then(|ws| ws.active_view())
                .and_then(|v| v.active_editor())
                .and_then(|ed| ed.pending_hud())
        };

        let matcher = self.completion_matcher.as_ref();

        // CommandPalette, BufferSwitcher, KeyInspector, Picker, and LivePicker all render bottom-anchored as Vertico Minibuffers!
        let mut modal_overlay = None;
        let minibuffer = match self.overlay.as_ref() {
            Some(ActiveOverlay::CommandPalette(cp)) => {
                let filtered = cp.filtered(matcher);
                let total = filtered.len();
                let rows = filtered
                    .into_iter()
                    .map(|(entry, m)| VerticoRow {
                        primary: entry.meta.id.0.clone(),
                        tag: entry.meta.category.clone(),
                        detail: entry.meta.description.clone(),
                        shortcut: entry.shortcut.clone(),
                        group: None,
                        group_highlights: Vec::new(),
                        primary_highlights: m.primary_spans,
                        detail_highlights: Vec::new(),
                        active_mark: false,
                    })
                    .collect();
                MinibufferRenderData::Vertico {
                    title: format!("Command [{}]", matcher.id()),
                    status_badge: None,
                    hint: None,
                    editor: cp.input.to_render_data(true, Vec::new()),
                    rows,
                    selected: cp.selected,
                    total_count: total,
                    layout: resolved_vertico_layout.unwrap_or(PickerLayout::Bottom),
                }
            }
            Some(ActiveOverlay::BufferSwitcher(bs)) => {
                let filtered = bs.filtered(matcher);
                let total = filtered.len();
                let rows = filtered
                    .into_iter()
                    .map(|(b, m)| {
                        let dirty = if b.dirty { " ●" } else { "" };
                        VerticoRow {
                            primary: format!("{}{dirty}", b.title),
                            tag: b.view_type.clone(),
                            detail: b.uri.to_string(),
                            shortcut: None,
                            group: None,
                            group_highlights: Vec::new(),
                            primary_highlights: m.primary_spans,
                            detail_highlights: Vec::new(),
                            active_mark: b.active_in_focused_window,
                        }
                    })
                    .collect();
                MinibufferRenderData::Vertico {
                    title: format!("Buffers [{}]", matcher.id()),
                    status_badge: None,
                    hint: None,
                    editor: bs.input.to_render_data(true, Vec::new()),
                    rows,
                    selected: bs.selected,
                    total_count: total,
                    layout: resolved_vertico_layout.unwrap_or(PickerLayout::Bottom),
                }
            }
            Some(ActiveOverlay::KeyInspector(ki)) => {
                let filtered = ki.filtered(matcher);
                let total = filtered.len();
                let rows = filtered
                    .into_iter()
                    .map(|(entry, m)| VerticoRow {
                        primary: entry.primary_display.clone(),
                        tag: entry.binding.source.clone(),
                        detail: format!("{}  ({})", entry.description, entry.binding.context),
                        shortcut: None,
                        group: None,
                        group_highlights: Vec::new(),
                        primary_highlights: m.primary_spans,
                        detail_highlights: Vec::new(),
                        active_mark: false,
                    })
                    .collect();
                MinibufferRenderData::Vertico {
                    title: format!("Keys [{}] ({})", matcher.id(), ki.context_summary),
                    status_badge: None,
                    hint: None,
                    editor: ki.input.to_render_data(true, Vec::new()),
                    rows,
                    selected: ki.selected,
                    total_count: total,
                    layout: resolved_vertico_layout.unwrap_or(PickerLayout::Bottom),
                }
            }
            Some(ActiveOverlay::Picker(pk)) => {
                let filtered = pk.filtered(matcher);
                let total = filtered.len();
                let rows = filtered
                    .into_iter()
                    .map(|(item, m)| VerticoRow {
                        primary: item.primary.clone(),
                        tag: item.tag.clone(),
                        detail: item.detail.clone(),
                        shortcut: None,
                        group: None,
                        group_highlights: Vec::new(),
                        primary_highlights: m.primary_spans,
                        detail_highlights: Vec::new(),
                        active_mark: item.active_mark,
                    })
                    .collect();
                MinibufferRenderData::Vertico {
                    title: format!("{} [{}]", pk.spec.title, matcher.id()),
                    status_badge: None,
                    hint: None,
                    editor: pk.input.to_render_data(true, Vec::new()),
                    rows,
                    selected: pk.selected,
                    total_count: total,
                    layout: resolved_vertico_layout.unwrap_or(PickerLayout::Bottom),
                }
            }
            Some(ActiveOverlay::LivePicker(lp)) => {
                let total = lp.cached_view.items.len();
                let rows = lp
                    .cached_view
                    .items
                    .iter()
                    .map(|item| VerticoRow {
                        primary: item.primary.clone(),
                        tag: item.tag.clone(),
                        detail: item.detail.clone(),
                        shortcut: item.annotation.clone(),
                        group: item.group.clone(),
                        group_highlights: item.group_highlights.clone(),
                        primary_highlights: item.primary_highlights.clone(),
                        detail_highlights: item.detail_highlights.clone(),
                        active_mark: item.active_mark,
                    })
                    .collect();
                let preview_tag = match lp.preview_mode {
                    PreviewMode::Auto => None,
                    PreviewMode::Manual => Some("preview:M-."),
                    PreviewMode::Disabled => Some("preview:off"),
                };
                let status_badge = match (&lp.cached_view.status_badge, preview_tag) {
                    (Some(b), Some(p)) => Some(format!("{b} · {p}")),
                    (Some(b), None) => Some(b.clone()),
                    (None, Some(p)) => Some(p.to_string()),
                    (None, None) => None,
                };
                MinibufferRenderData::Vertico {
                    title: format!("{} [{}]", lp.cached_view.title, matcher.id()),
                    status_badge,
                    hint: lp.cached_view.hint.clone(),
                    editor: lp.input.to_render_data(true, Vec::new()),
                    rows,
                    selected: lp.selected,
                    total_count: total,
                    layout: resolved_vertico_layout.unwrap_or(PickerLayout::Bottom),
                }
            }
            other => {
                if let Some(ov) = other {
                    modal_overlay = Some(match ov {
                        ActiveOverlay::ContextMenu(cm) => OverlayRenderData::ContextMenu {
                            spec: cm.spec.clone(),
                            selected: cm.selected,
                        },
                        ActiveOverlay::JobManager(jm) => OverlayRenderData::JobManager {
                            jobs: self.jobs.list(),
                            selected: jm.selected,
                        },
                        ActiveOverlay::Transient(ts) => OverlayRenderData::Transient {
                            spec: ts.spec.clone(),
                            pending_prefix: ts.pending_prefix.clone(),
                        },
                        ActiveOverlay::CommandPalette(_)
                        | ActiveOverlay::BufferSwitcher(_)
                        | ActiveOverlay::KeyInspector(_)
                        | ActiveOverlay::Picker(_)
                        | ActiveOverlay::LivePicker(_) => {
                            unreachable!()
                        }
                    });
                }
                if let Some(ed) = inline_prompt {
                    MinibufferRenderData::InlinePrompt(ed)
                } else {
                    MinibufferRenderData::Echo {
                        message: self.status_message.clone(),
                        pending_chord,
                    }
                }
            }
        };

        let dock_overlays: Vec<DockOverlay> = self
            .hooks
            .iter()
            .filter_map(|h| h.dock_overlay(width))
            .collect();

        // Compute the exact `main_area` (width, height) matching `glyphst-ui-tui`'s layout stack
        // so every split pane receives its exact inner `(cols, rows)` in `RenderCtx`.
        let tab_count = self.workspace.as_ref().map(|ws| ws.tabs.len()).unwrap_or(0);
        let top_bar_h: u16 = match self.chrome.top_bar {
            TopBarStyle::Always => 1,
            TopBarStyle::TabsOnly => u16::from(tab_count > 1),
            TopBarStyle::Hidden => 0,
        };
        let global_modeline_h: u16 = match self.chrome.modeline {
            ModelineStyle::Global | ModelineStyle::Both => 1,
            ModelineStyle::PerWindow => 0,
        };
        let dock_total_h: u16 = dock_overlays
            .iter()
            .map(|d| d.height)
            .sum::<u16>()
            .min(height / 2);
        let transient_dock_h: u16 = match &modal_overlay {
            Some(OverlayRenderData::Transient { spec, .. }) => {
                let cols = ((width as usize) / 34).clamp(1, 3);
                let mut rows = 1usize;
                if !spec.flags.is_empty() {
                    rows += 1 + spec.flags.len().div_ceil(cols);
                }
                if !spec.actions.is_empty() {
                    rows += 1 + spec.actions.len().div_ceil(cols);
                }
                ((rows as u16) + 1).max(4).min(height / 2)
            }
            _ => 0,
        };
        let (side_picker_w, mini_h): (u16, u16) = if !self.chrome.show_minibuffer {
            (0, 0)
        } else {
            match &minibuffer {
                MinibufferRenderData::Echo { .. } | MinibufferRenderData::InlinePrompt(_) => (0, 1),
                MinibufferRenderData::Vertico { rows, layout, .. } => {
                    let can_side_split = width >= 44 && height >= 6;
                    match *layout {
                        PickerLayout::Left { width_percent }
                        | PickerLayout::Right { width_percent }
                            if can_side_split =>
                        {
                            let max_side = width.saturating_sub(19).max(18);
                            let pw = (((u32::from(width) * u32::from(width_percent.clamp(20, 80)))
                                / 100) as u16)
                                .clamp(18.min(max_side), max_side);
                            (pw.saturating_add(1), 0)
                        }
                        PickerLayout::Adaptive {
                            side_width_percent,
                            bottom_height_percent,
                        } => {
                            if can_side_split && self.terminal_caps.is_landscape(width, height) {
                                let max_side = width.saturating_sub(19).max(18);
                                let pw = (((u32::from(width)
                                    * u32::from(side_width_percent.clamp(20, 80)))
                                    / 100) as u16)
                                    .clamp(18.min(max_side), max_side);
                                (pw.saturating_add(1), 0)
                            } else {
                                let target = ((u32::from(height)
                                    * u32::from(bottom_height_percent.clamp(20, 75)))
                                    / 100) as u16;
                                let max_h = height.saturating_sub(4).max(3).min(height);
                                let min_h = 4.min(max_h);
                                (0, target.clamp(min_h, max_h))
                            }
                        }
                        _ => {
                            let mut distinct_groups = 0usize;
                            let mut last_g: Option<&str> = None;
                            for r in rows.iter().take(10) {
                                if let Some(ref g) = r.group
                                    && last_g != Some(g.as_str())
                                {
                                    distinct_groups += 1;
                                    last_g = Some(g.as_str());
                                }
                            }
                            let vis = (rows.len() + distinct_groups).clamp(1, 10) as u16;
                            (0, (vis + 2).min(height / 2).max(3.min(height)))
                        }
                    }
                }
            }
        };
        let main_w = width.saturating_sub(side_picker_w).max(1);
        let chrome_h = top_bar_h
            .saturating_add(transient_dock_h)
            .saturating_add(dock_total_h)
            .saturating_add(global_modeline_h)
            .saturating_add(mini_h);
        let main_h = height.saturating_sub(chrome_h).max(3.min(height));
        self.last_main_area.set(Some((main_w, main_h)));

        let (
            tabs,
            layout,
            active_window,
            zoomed,
            mode_label,
            mode_token,
            active_uri,
            active_title,
            active_dirty,
            active_history_depth,
            status_right,
            buffer_count,
        ) = if let Some(ws) = &self.workspace {
            let tab = ws.active_tab_state();
            let eff_layout = tab.effective_layout();
            let mut visible_wins = Vec::new();
            eff_layout.collect_leaves(&mut visible_wins);
            let mut pane_sizes: HashMap<WindowId, (u16, u16)> = HashMap::new();
            eff_layout.collect_inner_sizes(main_w, main_h, &self.chrome, &mut pane_sizes);

            for wid in visible_wins {
                if let Some(win) = tab.windows.get(&wid)
                    && let Some(view) = ws.buffers.get(&win.active_buffer)
                {
                    let focused = wid == tab.active_window && self.overlay.is_none();
                    let (pane_w, pane_h) = pane_sizes.get(&wid).copied().unwrap_or((main_w, main_h));
                    let rctx = RenderCtx {
                        window_id: wid,
                        buffer_id: win.active_buffer,
                        focused,
                        viewport_width: pane_w,
                        viewport_height: pane_h,
                        terminal_caps: self.terminal_caps.clone(),
                        chrome: self.chrome.clone(),
                        clipboard: self.clipboard.clone(),
                    };
                    let (ml, mt) = view.mode_badge();
                    let view_uri = view.uri();
                    let plugin_badges: Vec<Badge> = self
                        .hooks
                        .iter()
                        .filter_map(|h| h.modeline_segment(Some(&view_uri)))
                        .collect();
                    window_renders.insert(
                        wid,
                        WindowRenderSnapshot {
                            window_id: wid,
                            buffer_id: win.active_buffer,
                            title: view.title(),
                            uri: view_uri.to_string(),
                            focused: wid == tab.active_window,
                            dirty: view.is_dirty(),
                            history_depth: win.back_stack.len(),
                            mode_label: ml,
                            mode_token: mt,
                            status_right: view.pane_status_right(),
                            plugin_badges,
                            ui: view.render(&rctx),
                        },
                    );
                }
            }
            let hist_depth = tab
                .windows
                .get(&tab.active_window)
                .map(|w| w.back_stack.len())
                .unwrap_or(0);
            let (ml, mt, uri, title, dirty, right) = ws
                .active_view()
                .map(|v| {
                    let (m, t) = v.mode_badge();
                    (
                        m,
                        t,
                        v.uri().to_string(),
                        v.title(),
                        v.is_dirty(),
                        v.pane_status_right(),
                    )
                })
                .unwrap_or_else(|| {
                    (
                        "IDLE".into(),
                        ThemeToken::ModeNormal,
                        String::new(),
                        String::new(),
                        false,
                        None,
                    )
                });
            (
                ws.tab_summaries(),
                eff_layout,
                tab.active_window,
                tab.zoomed_window.is_some(),
                ml,
                mt,
                uri,
                title,
                dirty,
                hist_depth,
                right,
                ws.buffers.len(),
            )
        } else {
            (
                Vec::new(),
                SplitNode::Leaf(WindowId(0)),
                WindowId(0),
                false,
                "BOOT".into(),
                ThemeToken::ModeNormal,
                String::new(),
                String::new(),
                false,
                0,
                None,
                0,
            )
        };

        let clipboard_summary = if self.clipboard.is_empty() {
            None
        } else {
            let icon = match self.clipboard.op {
                ClipboardOp::Copy => {
                    if self.terminal_caps.nerd_icons {
                        "󰆏"
                    } else {
                        "CP"
                    }
                }
                ClipboardOp::Cut => {
                    if self.terminal_caps.nerd_icons {
                        "󰆐"
                    } else {
                        "MV"
                    }
                }
            };
            Some(format!("{icon} {}", self.clipboard.len()))
        };

        let active_plugin_badges = window_renders
            .get(&active_window)
            .map(|w| w.plugin_badges.clone())
            .unwrap_or_default();

        let tray_badges: Vec<Badge> = self
            .hooks
            .iter()
            .filter_map(|h| h.header_segment(context_uri_for_hooks.as_ref()))
            .collect();
        let clock_hm = self
            .chrome
            .show_clock
            .then(|| Local::now().format("%H:%M").to_string());
        let header_bar = HeaderBarRenderData {
            apps: header_apps,
            home_active: active_view_type_opt.as_deref() == Some("home"),
            tray_badges,
            active_jobs: self.jobs.active_count(),
            clipboard_summary: clipboard_summary.clone(),
            clock_hm,
        };

        WorkspaceRenderSnapshot {
            header_bar,
            tabs,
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
                active_title,
                active_dirty,
                active_history_depth,
                status_right,
                plugin_badges: active_plugin_badges,
                clipboard_summary,
                buffer_count,
                active_jobs: self.jobs.active_count(),
                zoomed,
                conflict_count: self.keymap.detect_conflicts().len(),
            },
            minibuffer,
            dock_overlays,
            overlay: modal_overlay,
            chrome: self.chrome.clone(),
            terminal_caps: self.terminal_caps.clone(),
            theme: self.active_theme().clone(),
        }
    }

    pub fn spawn_tasks(&self, tasks: Vec<TaskRequest>, tx: &UnboundedSender<(BufferId, ViewMessage)>) {
        for task in tasks {
            let router = self.vfs.clone();
            let scratch = self.scratch_fs.clone();
            let jobs = self.jobs.clone();
            let tx = tx.clone();
            let ev_tx = self.ipc_event_tx.clone();
            let panic_buf = task_buffer_id(&task);
            let panic_op_tag = task_vfs_op_tag(&task);
            let panic_tx = tx.clone();
            let handle = tokio::spawn(async move {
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
                        let ok = res.is_ok();
                        let _ = tx.send((
                            buffer_id,
                            ViewMessage::VfsReadResult {
                                tag,
                                uri: uri.clone(),
                                result: res,
                            },
                        ));
                        if ok {
                            let line_fetchers = router.line_fetchers_for(uri.scheme());
                            if !line_fetchers.is_empty() {
                                let mut marks = Vec::new();
                                for lf in line_fetchers {
                                    marks.extend(lf.fetch_lines(&uri).await);
                                }
                                let _ = tx.send((
                                    buffer_id,
                                    ViewMessage::LineDecorationsReady { uri, marks },
                                ));
                            }
                        }
                    }
                    TaskRequest::WriteFile {
                        buffer_id,
                        tag,
                        uri,
                        data,
                    } => {
                        let (job_id, _, rec) = jobs.create_job(
                            format!("Save {}", uri.file_name().unwrap_or(uri.path())),
                            "fs",
                            false,
                        );
                        if let Some(ref e) = ev_tx {
                            let _ = e.send(format_ipc_event("job_started", json!(rec)));
                        }
                        let mut virtual_outcome = None;
                        let res = if uri.scheme() == "scratch" {
                            match scratch.write_with_handler(&uri, &data, router.clone()).await {
                                Ok(opt) => {
                                    virtual_outcome = opt;
                                    Ok(())
                                }
                                Err(e) => Err(e.to_string()),
                            }
                        } else {
                            match router.provider_for(&uri) {
                                Ok(p) => p.write(&uri, &data).await.map_err(|e| e.to_string()),
                                Err(e) => Err(e.to_string()),
                            }
                        };
                        let finished = match &res {
                            Ok(()) => jobs.complete(job_id, format!("Saved {} bytes", data.len())),
                            Err(e) => jobs.fail(job_id, e.clone()),
                        };
                        if let (Some(e), Some(r)) = (&ev_tx, finished) {
                            let _ = e.send(format_ipc_event("job_finished", json!(r)));
                        }
                        let _ = tx.send((
                            buffer_id,
                            ViewMessage::VfsWriteResult {
                                tag,
                                uri: uri.clone(),
                                result: res,
                            },
                        ));
                        if let Some(outcome) = virtual_outcome {
                            let _ = tx.send((
                                buffer_id,
                                ViewMessage::VirtualSaveApplied { uri, outcome },
                            ));
                        }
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
                    TaskRequest::Trash {
                        buffer_id,
                        tag,
                        uri,
                    } => {
                        let (job_id, flag, _) = jobs.create_job(
                            format!("Trash {}", uri.file_name().unwrap_or(uri.path())),
                            "fs",
                            true,
                        );
                        let res = if flag.is_cancelled() {
                            Err("Cancelled".into())
                        } else {
                            match router.provider_for(&uri) {
                                Ok(p) => p
                                    .trash(&uri)
                                    .await
                                    .map(|_| format!("Trashed {}", uri.file_name().unwrap_or("")))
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
                        let (job_id, flag, rec) = jobs.create_job(title, category, cancellable);
                        if let Some(ref e) = ev_tx {
                            let _ = e.send(format_ipc_event("job_started", json!(rec)));
                        }
                        let fut = task(job_id, flag.clone());
                        match fut.await {
                            Ok(msg) => {
                                if !flag.is_cancelled() {
                                    let finished = match &msg {
                                        ViewMessage::TaskOutcome(out) => {
                                            if let Some(ref err) = out.error {
                                                jobs.fail(job_id, err.clone())
                                            } else {
                                                jobs.complete(
                                                    job_id,
                                                    out.status.clone().unwrap_or_else(|| "Done".into()),
                                                )
                                            }
                                        }
                                        _ => jobs.complete(job_id, "Done"),
                                    };
                                    if let (Some(e), Some(r)) = (&ev_tx, finished) {
                                        let _ = e.send(format_ipc_event("job_finished", json!(r)));
                                    }
                                    let _ = tx.send((buffer_id, msg));
                                }
                            }
                            Err(e) => {
                                let finished = jobs.fail(job_id, e.clone());
                                if let (Some(ev), Some(r)) = (&ev_tx, finished) {
                                    let _ = ev.send(format_ipc_event("job_finished", json!(r)));
                                }
                                let _ = tx.send((
                                    buffer_id,
                                    ViewMessage::TaskOutcome(TaskOutcome {
                                        error: Some(e),
                                        ..Default::default()
                                    }),
                                ));
                            }
                        }
                    }
                    TaskRequest::RunVfsTask { buffer_id, task } => {
                        let msg = task(router.clone()).await;
                        let _ = tx.send((buffer_id, msg));
                    }
                    TaskRequest::RunStream {
                        buffer_id,
                        title,
                        category,
                        cancellable,
                        task,
                    } => {
                        let (job_id, flag) = if let Some(t) = title {
                            let (jid, flag, rec) = jobs.create_job(t, category, cancellable);
                            if let Some(ref e) = ev_tx {
                                let _ = e.send(format_ipc_event("job_started", json!(rec)));
                            }
                            (Some(jid), flag)
                        } else {
                            (None, glyphst_sdk::CancelFlag::new())
                        };
                        let tx_stream = tx.clone();
                        let sender = StreamSender::new(move |msg| tx_stream.send((buffer_id, msg)).is_ok());
                        let res = task(job_id, flag.clone(), sender).await;
                        if let Some(jid) = job_id {
                            let finished = match res {
                                Ok(summary) => {
                                    if flag.is_cancelled() {
                                        None
                                    } else {
                                        jobs.complete(jid, summary.unwrap_or_else(|| "Done".into()))
                                    }
                                }
                                Err(err) => {
                                    let r = jobs.fail(jid, err.clone());
                                    let _ = tx.send((
                                        buffer_id,
                                        ViewMessage::TaskOutcome(TaskOutcome {
                                            error: Some(err),
                                            ..Default::default()
                                        }),
                                    ));
                                    r
                                }
                            };
                            if let (Some(e), Some(r)) = (&ev_tx, finished) {
                                let _ = e.send(format_ipc_event("job_finished", json!(r)));
                            }
                        } else if let Err(err) = res {
                            let _ = tx.send((
                                buffer_id,
                                ViewMessage::TaskOutcome(TaskOutcome {
                                    error: Some(err),
                                    ..Default::default()
                                }),
                            ));
                        }
                    }
                    TaskRequest::FetchLineDecorations { buffer_id, uri } => {
                        let line_fetchers = router.line_fetchers_for(uri.scheme());
                        let mut marks = Vec::new();
                        for lf in line_fetchers {
                            marks.extend(lf.fetch_lines(&uri).await);
                        }
                        let _ = tx.send((
                            buffer_id,
                            ViewMessage::LineDecorationsReady { uri, marks },
                        ));
                    }
                }
            });
            tokio::spawn(async move {
                if let Err(join_err) = handle.await
                    && join_err.is_panic()
                {
                    let panic_msg = format_join_panic(join_err);
                    if let Some(tag) = panic_op_tag {
                        let _ = panic_tx.send((
                            panic_buf,
                            ViewMessage::VfsOpResult {
                                tag,
                                result: Err(format!("Internal task panic: {panic_msg}")),
                            },
                        ));
                    } else {
                        let _ = panic_tx.send((
                            panic_buf,
                            ViewMessage::TaskOutcome(TaskOutcome {
                                error: Some(format!("Internal task panic: {panic_msg}")),
                                ..Default::default()
                            }),
                        ));
                    }
                }
            });
        }
    }

    // ---- Internal helpers ----

    fn emit_ipc(&self, name: &str, data: Value) {
        if let Some(ref tx) = self.ipc_event_tx {
            let _ = tx.send(format_ipc_event(name, data));
        }
    }

    fn emit_active_focus_ipc(&mut self) {
        let event = if let Some(ws) = &self.workspace
            && let Some(bid) = ws.active_buffer_id()
            && let Some(view) = ws.buffers.get(&bid)
        {
            let uri = view.uri();
            self.emit_ipc(
                "window_focused",
                json!({
                    "tab_index": ws.active_tab,
                    "window_id": ws.active_window_id().0,
                    "buffer_id": bid.0,
                    "view_type": view.view_type(),
                    "uri": uri.to_string(),
                }),
            );
            Some(AppEvent::WindowFocused {
                window_id: ws.active_window_id(),
                buffer_id: bid,
                uri,
            })
        } else {
            None
        };
        if let Some(ev) = event {
            self.notify_hooks(&ev, Instant::now());
        }
    }

    fn open_scratch_buffer(
        &mut self,
        name: &str,
        content: String,
        target: OpenTarget,
    ) -> Vec<TaskRequest> {
        let uri = self.scratch_fs.put(name, content.into_bytes());
        self.open_uri_in_workspace_force_new(uri, Some("pager".into()), target, None)
    }

    fn open_virtual_buffer(&mut self, spec: VirtualBufferSpec) -> Vec<TaskRequest> {
        let writable = spec.preferred_view.as_deref() == Some("editor") || spec.on_save.is_some();
        let uri = self.scratch_fs.put_virtual(
            &spec.name,
            spec.content.into_bytes(),
            writable,
            spec.on_save,
        );
        let preferred = spec.preferred_view.or_else(|| Some("editor".into()));
        let tasks = self.open_uri_in_workspace_force_new(uri, preferred, spec.target, None);
        if spec.ephemeral
            && let Some(bid) = self.workspace.as_ref().and_then(|w| w.active_buffer_id())
        {
            self.ephemeral_buffers.insert(bid);
        }
        tasks
    }

    /// Unified 5-step `view.quit` (`q`) unwinding cascade with a persistent bottom-most local `FilesView` floor:
    /// 1. Pop active window `back_stack` if non-empty
    /// 2. Close active split window if current tab has > 1 windows
    /// 3. Close active tab if workspace has > 1 tabs
    /// 4. If active buffer is NOT a local `file://` `FilesView`, reveal/restore the bottom-most local `FilesView` floor
    /// 5. If already on the sole local `FilesView` floor, quit the application (respecting dirty-buffer guard unless `force`)
    fn dismiss_active_view(&mut self, force: bool, force_kill: bool) -> Vec<TaskRequest> {
        let Some((bid, view_type, dirty, uri)) = self.workspace.as_ref().and_then(|w| {
            let bid = w.active_buffer_id()?;
            let view = w.buffers.get(&bid)?;
            Some((bid, view.view_type().to_string(), view.is_dirty(), view.uri()))
        }) else {
            return Vec::new();
        };

        if !force && dirty {
            self.status_message = Some((
                "Unsaved edits — save (Ctrl-s) or force quit (Alt-Q / Q / :view.force_quit)".into(),
                true,
            ));
            return Vec::new();
        }

        let kill = force_kill || self.ephemeral_buffers.remove(&bid);
        if kill {
            self.scratch_fs.remove_entry(&uri);
            let is_local_files = view_type == "files" && uri.scheme() == "file";
            let need_floor = self
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.buffers.len() <= 1)
                && !is_local_files;
            let mut floor_tasks = Vec::new();
            if need_floor {
                let fallback_dir = derive_local_fallback_dir(&uri);
                let focus_id = self.alloc_focus_id();
                if let Some(new_bid) = self.workspace.as_mut().map(|w| w.alloc_buffer_id()) {
                    let mut ctx = self.make_view_ctx(new_bid);
                    let preferred = self
                        .view_factories
                        .iter()
                        .any(|f| f.view_type() == "files")
                        .then_some("files");
                    if let Some(view) =
                        self.instantiate_view(fallback_dir, Some(true), preferred, focus_id, &mut ctx)
                    {
                        if let Some(ws) = self.workspace.as_mut() {
                            ws.register_buffer(new_bid, view);
                            ws.replace_active_window_buffer(new_bid);
                        }
                        floor_tasks = self.process_view_commands(ctx.into_commands());
                    }
                }
            }
            if let Some(ws) = self.workspace.as_mut() {
                if !need_floor {
                    let active_win = ws.active_window_id();
                    let had_back = ws
                        .active_windows()
                        .get(&active_win)
                        .is_some_and(|w| !w.back_stack.is_empty());
                    if !had_back && ws.active_windows().len() > 1 {
                        ws.close_active_window();
                    } else if !had_back && ws.tabs.len() > 1 {
                        ws.close_active_tab();
                    }
                }
                if ws.buffers.len() > 1 {
                    let _ = ws.kill_buffer(bid);
                } else {
                    self.status_message =
                        Some(("Cannot dismiss the last remaining buffer".into(), false));
                    return floor_tasks;
                }
            }
            self.emit_active_focus_ipc();
            return floor_tasks;
        }

        // Steps 1 -> 2 -> 3: pop window stack, close split window, or close extra tab
        if let Some(ws) = self.workspace.as_mut()
            && (ws.pop_buffer_in_active()
                || ws.close_active_window()
                || ws.close_active_tab())
        {
            self.emit_active_focus_ipc();
            return Vec::new();
        }

        // Step 4: Bottom-most local `file://` Files floor!
        let is_local_files = view_type == "files" && uri.scheme() == "file";
        if !is_local_files {
            if let Some(existing_files_bid) = self
                .workspace
                .as_ref()
                .and_then(|w| w.find_mru_local_files_buffer())
            {
                if let Some(ws) = self.workspace.as_mut() {
                    ws.replace_active_window_buffer(existing_files_bid);
                }
                self.emit_active_focus_ipc();
                return Vec::new();
            }

            let fallback_dir = derive_local_fallback_dir(&uri);
            let focus_id = self.alloc_focus_id();
            if let Some(new_bid) = self.workspace.as_mut().map(|w| w.alloc_buffer_id()) {
                let mut ctx = self.make_view_ctx(new_bid);
                let preferred = self
                    .view_factories
                    .iter()
                    .any(|f| f.view_type() == "files")
                    .then_some("files");
                if let Some(view) =
                    self.instantiate_view(fallback_dir, Some(true), preferred, focus_id, &mut ctx)
                {
                    if let Some(ws) = self.workspace.as_mut() {
                        ws.register_buffer(new_bid, view);
                        ws.replace_active_window_buffer(new_bid);
                    }
                    self.emit_active_focus_ipc();
                    return self.process_view_commands(ctx.into_commands());
                }
            }
            return Vec::new();
        }

        // Step 5: Already at the sole single-window, single-tab, bottom-most local `FilesView` -> quit app cleanly!
        let guard_reasons = self
            .workspace
            .as_ref()
            .map(|w| w.quit_guard_reasons())
            .unwrap_or_default();
        if !force && !guard_reasons.is_empty() {
            self.status_message = Some((format_quit_guard_message(&guard_reasons), true));
        } else {
            self.should_quit = true;
        }
        Vec::new()
    }

    fn dismiss_buffer_by_id(&mut self, target_bid: BufferId, kill: bool) -> Vec<TaskRequest> {
        let is_active = self
            .workspace
            .as_ref()
            .and_then(|w| w.active_buffer_id())
            == Some(target_bid);
        if is_active {
            return self.dismiss_active_view(true, kill);
        }
        let uri = self
            .workspace
            .as_ref()
            .and_then(|w| w.buffers.get(&target_bid))
            .map(|v| v.uri());
        let should_kill = kill || self.ephemeral_buffers.remove(&target_bid);
        if should_kill {
            if let Some(u) = uri {
                self.scratch_fs.remove_entry(&u);
            }
            let mut layout_changed = false;
            if let Some(ws) = self.workspace.as_mut()
                && ws.buffers.len() > 1
            {
                layout_changed = ws.close_windows_dedicated_to_buffer(target_bid);
                let _ = ws.kill_buffer(target_bid);
            }
            if layout_changed {
                self.emit_active_focus_ipc();
            }
        }
        Vec::new()
    }

    fn broadcast_event(&mut self, ev: AppEvent) -> Vec<TaskRequest> {
        if let AppEvent::BufferSaved { ref uri } = ev {
            self.emit_ipc("buffer_saved", json!({ "uri": uri.to_string() }));
        }
        self.notify_hooks(&ev, Instant::now());
        let mut collected = Vec::new();
        let clip = self.clipboard.clone();
        if let Some(ws) = self.workspace.as_mut() {
            let ids: Vec<BufferId> = ws.buffers.keys().copied().collect();
            for bid in ids {
                let mut ctx = ViewCtx::new(
                    bid,
                    self.edit_scheme_id.clone(),
                    self.terminal_caps.clone(),
                )
                .with_clipboard(clip.clone());
                if let Some(view) = ws.buffers.get_mut(&bid) {
                    view.on_event(&ev, &mut ctx);
                }
                collected.extend(ctx.into_commands());
            }
        }
        self.process_view_commands(collected)
    }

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
        if matches!(self.overlay, Some(ActiveOverlay::LivePicker(_))) {
            return self.handle_live_picker_key(key, now);
        }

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

        let is_next = (key.mods.ctrl && key.code == KeyCode::Char('n'))
            || key.code == KeyCode::Down
            || key.code == KeyCode::Tab;
        let is_prev = (key.mods.ctrl && key.code == KeyCode::Char('p'))
            || key.code == KeyCode::Up
            || key.code == KeyCode::BackTab;
        let is_page_down =
            key.code == KeyCode::PageDown || (key.mods.ctrl && key.code == KeyCode::Char('v'));
        let is_page_up =
            key.code == KeyCode::PageUp || (key.mods.alt && key.code == KeyCode::Char('v'));
        let is_cancel = key.code == KeyCode::Esc || (key.mods.ctrl && key.code == KeyCode::Char('g'));

        let matcher = self.completion_matcher.clone();
        let mut next = OverlayAction::None;
        if let Some(ov) = self.overlay.as_mut() {
            match ov {
                ActiveOverlay::CommandPalette(cp) => {
                    if is_next {
                        cp.move_selection(1, matcher.as_ref());
                    } else if is_prev {
                        cp.move_selection(-1, matcher.as_ref());
                    } else if is_page_down {
                        cp.move_selection(5, matcher.as_ref());
                    } else if is_page_up {
                        cp.move_selection(-5, matcher.as_ref());
                    } else {
                        match cp.input.handle_key(key) {
                            EditRouteOutcome::Consumed => cp.selected = 0,
                            EditRouteOutcome::Cancelled => next = OverlayAction::Close,
                            EditRouteOutcome::Submitted(raw) => {
                                let trimmed = raw.trim();
                                if let Some(rest) = trimmed.strip_prefix("open ") {
                                    next = OverlayAction::OpenUriStr(rest.trim().to_string());
                                } else if let Some((entry, _)) =
                                    cp.filtered(matcher.as_ref()).get(cp.selected)
                                {
                                    next = OverlayAction::Dispatch(ActionInvocation::new(
                                        entry.meta.id.clone(),
                                    ));
                                } else if !trimmed.is_empty() {
                                    next = OverlayAction::Dispatch(ActionInvocation::new(trimmed));
                                } else {
                                    next = OverlayAction::Close;
                                }
                            }
                            EditRouteOutcome::Unhandled => {
                                if is_cancel {
                                    next = OverlayAction::Close;
                                }
                            }
                        }
                    }
                }
                ActiveOverlay::BufferSwitcher(bs) => {
                    if key.mods.ctrl && key.code == KeyCode::Char('k') {
                        if let Some(bid) = bs.selected_buffer_id(matcher.as_ref()) {
                            next = OverlayAction::KillBuffer(bid);
                        }
                    } else if is_next {
                        bs.move_selection(1, matcher.as_ref());
                    } else if is_prev {
                        bs.move_selection(-1, matcher.as_ref());
                    } else if is_page_down {
                        bs.move_selection(5, matcher.as_ref());
                    } else if is_page_up {
                        bs.move_selection(-5, matcher.as_ref());
                    } else {
                        match bs.input.handle_key(key) {
                            EditRouteOutcome::Consumed => bs.selected = 0,
                            EditRouteOutcome::Cancelled => next = OverlayAction::Close,
                            EditRouteOutcome::Submitted(_) => {
                                if let Some(bid) = bs.selected_buffer_id(matcher.as_ref()) {
                                    next = OverlayAction::SwitchBuffer(bid);
                                } else {
                                    next = OverlayAction::Close;
                                }
                            }
                            EditRouteOutcome::Unhandled => {
                                if is_cancel {
                                    next = OverlayAction::Close;
                                }
                            }
                        }
                    }
                }
                ActiveOverlay::ContextMenu(cm) => {
                    if is_cancel || (key.mods.is_empty() && key.code == KeyCode::Char('q')) {
                        next = OverlayAction::Close;
                    } else if is_next || (key.mods.is_empty() && key.code == KeyCode::Char('j')) {
                        cm.move_selection(1);
                    } else if is_prev || (key.mods.is_empty() && key.code == KeyCode::Char('k')) {
                        cm.move_selection(-1);
                    } else if key.code == KeyCode::Enter
                        || (key.mods.ctrl && key.code == KeyCode::Char('j'))
                    {
                        if let Some(item) = cm.spec.items.get(cm.selected) {
                            next = OverlayAction::Dispatch(item.action.clone());
                        } else {
                            next = OverlayAction::Close;
                        }
                    } else if let KeyCode::Char(c) = key.code
                        && key.mods.is_empty()
                        && let Some(item) = cm.spec.items.iter().find(|i| i.key_hint == Some(c))
                    {
                        next = OverlayAction::Dispatch(item.action.clone());
                    }
                }
                ActiveOverlay::JobManager(jm) => {
                    let count = self.jobs.list().len();
                    if is_cancel || (key.mods.is_empty() && key.code == KeyCode::Char('q')) {
                        next = OverlayAction::Close;
                    } else if (is_next || (key.mods.is_empty() && key.code == KeyCode::Char('j')))
                        && count > 0
                    {
                        jm.selected = (jm.selected + 1) % count;
                    } else if (is_prev || (key.mods.is_empty() && key.code == KeyCode::Char('k')))
                        && count > 0
                    {
                        jm.selected = (jm.selected + count - 1) % count;
                    } else if key.mods.is_empty()
                        && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('x'))
                    {
                        next = OverlayAction::CancelJob(jm.selected);
                    } else if key.mods.is_empty() && key.code == KeyCode::Char('C') {
                        next = OverlayAction::ClearFinishedJobs;
                    }
                }
                ActiveOverlay::KeyInspector(ki) => {
                    if key.code == KeyCode::F(1) {
                        next = OverlayAction::Close;
                    } else if is_next {
                        ki.move_selection(1, matcher.as_ref());
                    } else if is_prev {
                        ki.move_selection(-1, matcher.as_ref());
                    } else if is_page_down {
                        ki.move_selection(5, matcher.as_ref());
                    } else if is_page_up {
                        ki.move_selection(-5, matcher.as_ref());
                    } else {
                        match ki.input.handle_key(key) {
                            EditRouteOutcome::Consumed => ki.selected = 0,
                            EditRouteOutcome::Cancelled => next = OverlayAction::Close,
                            EditRouteOutcome::Submitted(_) => {
                                if let Some((entry, _)) =
                                    ki.filtered(matcher.as_ref()).get(ki.selected)
                                {
                                    next = OverlayAction::Dispatch(entry.binding.action.clone());
                                } else {
                                    next = OverlayAction::Close;
                                }
                            }
                            EditRouteOutcome::Unhandled => {
                                if is_cancel {
                                    next = OverlayAction::Close;
                                }
                            }
                        }
                    }
                }
                ActiveOverlay::Picker(pk) => {
                    if is_next {
                        pk.move_selection(1, matcher.as_ref());
                    } else if is_prev {
                        pk.move_selection(-1, matcher.as_ref());
                    } else if is_page_down {
                        pk.move_selection(5, matcher.as_ref());
                    } else if is_page_up {
                        pk.move_selection(-5, matcher.as_ref());
                    } else {
                        match pk.input.handle_key(key) {
                            EditRouteOutcome::Consumed => pk.selected = 0,
                            EditRouteOutcome::Cancelled => next = OverlayAction::Close,
                            EditRouteOutcome::Submitted(_) => {
                                if let Some(act) = pk.selected_action(matcher.as_ref()) {
                                    next = OverlayAction::Dispatch(act);
                                } else {
                                    next = OverlayAction::Close;
                                }
                            }
                            EditRouteOutcome::Unhandled => {
                                if is_cancel {
                                    next = OverlayAction::Close;
                                }
                            }
                        }
                    }
                }
                ActiveOverlay::LivePicker(_) => unreachable!(),
                ActiveOverlay::Transient(ts) => {
                    if is_cancel {
                        if !ts.pending_prefix.is_empty() {
                            ts.pending_prefix.clear();
                        } else {
                            next = OverlayAction::Close;
                        }
                    } else if !key.mods.ctrl
                        && !key.mods.alt
                        && let KeyCode::Char(c) = key.code
                    {
                        let mut cand = ts.pending_prefix.clone();
                        cand.push(c);
                        if let Some(flag) = ts.spec.flags.iter_mut().find(|f| f.key == cand) {
                            flag.enabled = !flag.enabled;
                            ts.pending_prefix.clear();
                        } else if let Some(act) = ts.spec.actions.iter().find(|a| a.key == cand) {
                            let enabled_flags: Vec<String> = ts
                                .spec
                                .flags
                                .iter()
                                .filter(|f| f.enabled)
                                .map(|f| f.flag.clone())
                                .collect();
                            let merged_args = match &act.args {
                                Value::Object(map) => {
                                    let mut m = map.clone();
                                    m.insert("flags".into(), json!(enabled_flags));
                                    Value::Object(m)
                                }
                                Value::Null => json!({ "flags": enabled_flags }),
                                other => json!({ "flags": enabled_flags, "value": other }),
                            };
                            ts.pending_prefix.clear();
                            next = OverlayAction::Dispatch(ActionInvocation::with_args(
                                act.action.clone(),
                                merged_args,
                            ));
                        } else if ts.spec.flags.iter().any(|f| f.key.starts_with(&cand))
                            || ts.spec.actions.iter().any(|a| a.key.starts_with(&cand))
                        {
                            ts.pending_prefix = cand;
                        } else if ts.pending_prefix.is_empty() && c == 'q' {
                            next = OverlayAction::Close;
                        } else {
                            ts.pending_prefix.clear();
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
                    Ok(u) => self.open_uri_in_workspace(u, None, OpenTarget::SameWindow, None),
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
                self.emit_active_focus_ipc();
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
                        self.status_message = Some((
                            "Job is not cancellable or already finished".into(),
                            false,
                        ));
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

    fn open_live_picker(
        &mut self,
        mut session: Box<dyn PickerSession>,
        now: Instant,
    ) -> Vec<TaskRequest> {
        if matches!(self.overlay, Some(ActiveOverlay::LivePicker(_))) {
            self.close_and_unwind_live_picker(None, None);
        }

        let preview = self.workspace.as_ref().and_then(|ws| {
            let orig_tab = ws.active_tab;
            let orig_window = ws.active_window_id();
            let orig_buffer = ws.active_buffer_id()?;
            let orig_cursor_line = ws.buffers.get(&orig_buffer).and_then(|v| v.cursor_line());
            Some(LivePreviewController::new(
                orig_tab,
                orig_window,
                orig_buffer,
                orig_cursor_line,
            ))
        });

        let matcher = self.completion_matcher.clone();
        let mut tasks = session.on_open(matcher.as_ref());
        let state = LivePickerState::new(session, &self.edit_scheme_id, preview, matcher.as_ref());
        self.overlay = Some(ActiveOverlay::LivePicker(Box::new(state)));
        tasks.extend(self.schedule_or_apply_live_preview(now, false));
        tasks
    }

    fn handle_live_picker_key(&mut self, key: KeyStroke, now: Instant) -> Vec<TaskRequest> {
        let is_next_group = (key.mods.alt && !key.mods.ctrl && key.code == KeyCode::Char('}'))
            || (key.mods.ctrl && key.mods.alt && !key.mods.shift && key.code == KeyCode::Char('n'));
        let is_prev_group = (key.mods.alt && !key.mods.ctrl && key.code == KeyCode::Char('{'))
            || (key.mods.ctrl && key.mods.alt && !key.mods.shift && key.code == KeyCode::Char('p'));
        let is_next = (key.mods.ctrl && !key.mods.alt && key.code == KeyCode::Char('n'))
            || key.code == KeyCode::Down
            || key.code == KeyCode::Tab;
        let is_prev = (key.mods.ctrl && !key.mods.alt && key.code == KeyCode::Char('p'))
            || key.code == KeyCode::Up
            || key.code == KeyCode::BackTab;
        let is_page_down =
            key.code == KeyCode::PageDown || (key.mods.ctrl && key.code == KeyCode::Char('v'));
        let is_page_up =
            key.code == KeyCode::PageUp || (key.mods.alt && key.code == KeyCode::Char('v'));
        let is_cancel =
            key.code == KeyCode::Esc || (key.mods.ctrl && key.code == KeyCode::Char('g'));
        let is_manual_preview =
            key.mods.alt && !key.mods.ctrl && key.code == KeyCode::Char('.');
        let is_toggle_preview =
            key.mods.alt && !key.mods.ctrl && key.code == KeyCode::Char('p');

        if is_next_group || is_prev_group {
            if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() {
                lp.move_group(is_next_group);
            }
            return self.schedule_or_apply_live_preview(now, false);
        }

        if is_next || is_prev || is_page_down || is_page_up {
            let delta = if is_next {
                1
            } else if is_prev {
                -1
            } else if is_page_down {
                5
            } else {
                -5
            };
            if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() {
                lp.move_selection(delta);
            }
            return self.schedule_or_apply_live_preview(now, false);
        }

        if is_manual_preview {
            return self.schedule_or_apply_live_preview(now, true);
        }

        if is_toggle_preview {
            let mut switch_to_auto = false;
            if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() {
                lp.preview_mode = match lp.preview_mode {
                    PreviewMode::Auto => {
                        if let Some(ref mut prev) = lp.preview {
                            prev.pending = None;
                        }
                        PreviewMode::Manual
                    }
                    PreviewMode::Manual | PreviewMode::Disabled => {
                        switch_to_auto = true;
                        PreviewMode::Auto
                    }
                };
            }
            return if switch_to_auto {
                self.schedule_or_apply_live_preview(now, true)
            } else {
                Vec::new()
            };
        }

        let matcher = self.completion_matcher.clone();
        let mut session_decision: Option<PickerDecision> = None;
        let mut query_tasks: Vec<TaskRequest> = Vec::new();
        let mut query_changed = false;

        if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() {
            let cur_query = lp.query();
            let cursor_at_end = lp.cursor_at_end();
            let selected_clone = lp.selected_item().cloned();
            let items_snapshot = lp.cached_view.items.clone();
            let key_ctx = PickerKeyCtx {
                query: &cur_query,
                cursor_at_end,
                selected: selected_clone.as_ref(),
                items: &items_snapshot,
            };
            if let Some(dec) = lp.session.on_key(key, &key_ctx) {
                session_decision = Some(dec);
            } else {
                match lp.input.handle_key(key) {
                    EditRouteOutcome::Consumed => {
                        let new_query = lp.query();
                        if new_query != cur_query {
                            query_changed = true;
                            query_tasks = lp.session.on_query_changed(
                                &new_query,
                                now,
                                matcher.as_ref(),
                            );
                            lp.refresh_view(matcher.as_ref(), true);
                        }
                    }
                    EditRouteOutcome::Cancelled => {
                        session_decision = Some(PickerDecision::Cancel);
                    }
                    EditRouteOutcome::Submitted(_) => {
                        let q = lp.query();
                        let sel = lp.selected_item().cloned();
                        let items = lp.cached_view.items.clone();
                        session_decision = Some(lp.session.on_submit(&q, sel.as_ref(), &items));
                    }
                    EditRouteOutcome::Unhandled => {
                        if is_cancel {
                            session_decision = Some(PickerDecision::Cancel);
                        }
                    }
                }
            }
        }

        if let Some(decision) = session_decision {
            return self.apply_live_picker_decision(decision, now);
        }

        if query_changed {
            query_tasks.extend(self.schedule_or_apply_live_preview(now, false));
        }
        query_tasks
    }

    fn apply_live_picker_decision(
        &mut self,
        decision: PickerDecision,
        now: Instant,
    ) -> Vec<TaskRequest> {
        match decision {
            PickerDecision::Continue {
                mut tasks,
                trigger_preview,
            } => {
                let matcher = self.completion_matcher.clone();
                if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() {
                    lp.refresh_view(matcher.as_ref(), false);
                }
                if trigger_preview {
                    tasks.extend(self.schedule_or_apply_live_preview(now, true));
                }
                tasks
            }
            PickerDecision::Cancel => {
                self.close_and_unwind_live_picker(None, None);
                Vec::new()
            }
            PickerDecision::CommitSameBufferLine(line) => {
                let orig_buf = match self.overlay.as_ref() {
                    Some(ActiveOverlay::LivePicker(lp)) => {
                        lp.preview.as_ref().map(|p| p.orig_buffer)
                    }
                    _ => None,
                };
                self.close_and_unwind_live_picker(None, orig_buf);
                if let Some(bid) = orig_buf
                    && let Some(ws) = self.workspace.as_mut()
                    && let Some(view) = ws.buffers.get_mut(&bid)
                {
                    view.jump_to_line(line);
                }
                self.refresh_introspection();
                Vec::new()
            }
            PickerDecision::CommitBuffer {
                buffer_id,
                target,
                line,
            } => {
                let skip_restore = line.map(|_| buffer_id);
                self.close_and_unwind_live_picker(None, skip_restore);
                if let Some(ws) = self.workspace.as_mut()
                    && ws.buffers.contains_key(&buffer_id)
                {
                    if let Some(l) = line
                        && let Some(v) = ws.buffers.get_mut(&buffer_id)
                    {
                        v.jump_to_line(l);
                    }
                    match target {
                        OpenTarget::SameWindow => {
                            ws.show_buffer_in_active(buffer_id);
                        }
                        OpenTarget::SplitHorizontal => {
                            ws.split_active_with_buffer(Axis::Horizontal, buffer_id);
                        }
                        OpenTarget::SplitVertical => {
                            ws.split_active_with_buffer(Axis::Vertical, buffer_id);
                        }
                    }
                }
                self.emit_active_focus_ipc();
                self.refresh_introspection();
                Vec::new()
            }
            PickerDecision::CommitUri {
                uri,
                preferred_view,
                target,
                line,
            } => {
                // Zero-flicker promotion when committing SameWindow to an already-loaded preview buffer!
                let promote_temp = if target == OpenTarget::SameWindow {
                    match self.overlay.as_ref() {
                        Some(ActiveOverlay::LivePicker(lp)) => lp.preview.as_ref().and_then(|p| {
                            p.temp_by_uri
                                .get(&(uri.clone(), preferred_view.clone()))
                                .copied()
                        }),
                        _ => None,
                    }
                } else {
                    None
                };

                if let Some(temp_bid) = promote_temp
                    && self
                        .workspace
                        .as_ref()
                        .is_some_and(|ws| ws.buffers.contains_key(&temp_bid))
                {
                    self.close_and_unwind_live_picker(Some(temp_bid), None);
                    if let Some(ws) = self.workspace.as_mut() {
                        if let Some(l) = line
                            && let Some(v) = ws.buffers.get_mut(&temp_bid)
                        {
                            v.jump_to_line(l);
                        }
                        ws.show_buffer_in_active(temp_bid);
                    }
                    self.emit_active_focus_ipc();
                    self.refresh_introspection();
                    return Vec::new();
                }

                self.close_and_unwind_live_picker(None, None);
                let tasks = self.open_uri_in_workspace(uri, preferred_view, target, line);
                self.refresh_introspection();
                tasks
            }
            PickerDecision::CommitCommands(cmds) => {
                self.close_and_unwind_live_picker(None, None);
                let tasks = self.process_view_commands(cmds);
                self.refresh_introspection();
                tasks
            }
            PickerDecision::KillBuffer(bid) => {
                let mut killed = false;
                if let Some(ws) = self.workspace.as_mut() {
                    match ws.kill_buffer(bid) {
                        Ok(()) => killed = true,
                        Err(e) => self.status_message = Some((e, true)),
                    }
                }
                if killed {
                    let matcher = self.completion_matcher.clone();
                    let new_active = self.workspace.as_ref().and_then(|ws| {
                        let b = ws.active_buffer_id()?;
                        let line = ws.buffers.get(&b).and_then(|v| v.cursor_line());
                        Some((b, line))
                    });
                    if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() {
                        if let Some(ref mut prev) = lp.preview {
                            prev.saved_buffer_lines.remove(&bid);
                            prev.temp_buffers.retain(|b| *b != bid);
                            prev.temp_by_uri.retain(|_, v| *v != bid);
                            if prev.orig_buffer == bid
                                && let Some((nb, nl)) = new_active
                            {
                                prev.orig_buffer = nb;
                                prev.orig_cursor_line = nl;
                            }
                            prev.applied = None;
                        }
                        lp.session.on_buffer_killed(bid);
                        lp.refresh_view(matcher.as_ref(), false);
                    }
                    self.refresh_introspection();
                    return self.schedule_or_apply_live_preview(now, false);
                }
                Vec::new()
            }
        }
    }

    fn schedule_or_apply_live_preview(
        &mut self,
        now: Instant,
        force_immediate: bool,
    ) -> Vec<TaskRequest> {
        let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() else {
            return Vec::new();
        };
        if !force_immediate && lp.preview_mode != PreviewMode::Auto {
            return Vec::new();
        }
        if lp.preview_mode == PreviewMode::Disabled && !force_immediate {
            return Vec::new();
        }

        let target = lp.selected_preview();
        let debounce = lp.session.preview_debounce();
        let Some(ref mut prev) = lp.preview else {
            return Vec::new();
        };

        let Some(target) = target else {
            prev.pending = None;
            if prev.applied.is_some() {
                prev.applied = None;
                self.restore_preview_window_to_origin();
            }
            return Vec::new();
        };

        if prev.applied.as_ref() == Some(&target) {
            prev.pending = None;
            return Vec::new();
        }

        // In-memory previews (`SameBufferLine`, `Buffer`, or already-cached URI) apply immediately in 0ms!
        let already_in_memory = match &target {
            PreviewTarget::SameBufferLine(_) | PreviewTarget::Buffer { .. } => true,
            PreviewTarget::Uri {
                uri,
                preferred_view,
                ..
            } => {
                prev.temp_by_uri
                    .contains_key(&(uri.clone(), preferred_view.clone()))
                    || self.workspace.as_ref().is_some_and(|ws| {
                        ws.find_real_buffer_by_uri(
                            uri,
                            preferred_view.as_deref(),
                            &prev.temp_buffers,
                        )
                        .is_some()
                    })
            }
        };

        if force_immediate || debounce.is_zero() || already_in_memory {
            prev.pending = None;
            self.apply_live_preview_target(target)
        } else {
            prev.pending = Some((target, now + debounce));
            Vec::new()
        }
    }

    fn restore_preview_window_to_origin(&mut self) {
        let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut() else {
            return;
        };
        let Some(ref mut prev) = lp.preview else {
            return;
        };
        if let Some(ws) = self.workspace.as_mut() {
            for (bid, saved_line) in prev.saved_buffer_lines.drain() {
                if let Some(l) = saved_line
                    && let Some(v) = ws.buffers.get_mut(&bid)
                {
                    v.jump_to_line(l);
                }
            }
            ws.set_window_buffer_raw(prev.orig_tab, prev.orig_window, prev.orig_buffer);
            if let Some(l) = prev.orig_cursor_line
                && let Some(v) = ws.buffers.get_mut(&prev.orig_buffer)
            {
                v.jump_to_line(l);
            }
        }
    }

    fn apply_live_preview_target(&mut self, target: PreviewTarget) -> Vec<TaskRequest> {
        const MAX_PREVIEW_TEMP_BUFFERS: usize = 6;

        let Some((orig_tab, orig_window, orig_buffer, temp_snapshot, cached_temp)) =
            (match self.overlay.as_ref() {
                Some(ActiveOverlay::LivePicker(lp)) => lp.preview.as_ref().map(|p| {
                    let cached = match &target {
                        PreviewTarget::Uri {
                            uri,
                            preferred_view,
                            ..
                        } => p
                            .temp_by_uri
                            .get(&(uri.clone(), preferred_view.clone()))
                            .copied(),
                        _ => None,
                    };
                    (
                        p.orig_tab,
                        p.orig_window,
                        p.orig_buffer,
                        p.temp_buffers.clone(),
                        cached,
                    )
                }),
                _ => None,
            })
        else {
            return Vec::new();
        };

        let mut tasks = Vec::new();
        let mut newly_created: Option<(BufferId, Uri, Option<String>)> = None;
        let mut shifted_existing: Option<(BufferId, Option<usize>)> = None;
        let mut displayed_bid: Option<BufferId> = None;

        match &target {
            PreviewTarget::SameBufferLine(line) => {
                if let Some(ws) = self.workspace.as_mut() {
                    ws.set_window_buffer_raw(orig_tab, orig_window, orig_buffer);
                    if let Some(v) = ws.buffers.get_mut(&orig_buffer) {
                        v.jump_to_line(*line);
                    }
                    displayed_bid = Some(orig_buffer);
                }
            }
            PreviewTarget::Buffer { buffer_id, line } => {
                if let Some(ws) = self.workspace.as_mut()
                    && ws.buffers.contains_key(buffer_id)
                {
                    if let Some(l) = line
                        && let Some(v) = ws.buffers.get_mut(buffer_id)
                    {
                        shifted_existing = Some((*buffer_id, v.cursor_line()));
                        v.jump_to_line(*l);
                    }
                    ws.set_window_buffer_raw(orig_tab, orig_window, *buffer_id);
                    displayed_bid = Some(*buffer_id);
                }
            }
            PreviewTarget::Uri {
                uri,
                preferred_view,
                line,
            } => {
                let real_match = self.workspace.as_ref().and_then(|ws| {
                    ws.find_real_buffer_by_uri(uri, preferred_view.as_deref(), &temp_snapshot)
                });
                if let Some(existing_bid) = real_match {
                    if let Some(ws) = self.workspace.as_mut() {
                        if let Some(l) = line
                            && let Some(v) = ws.buffers.get_mut(&existing_bid)
                        {
                            shifted_existing = Some((existing_bid, v.cursor_line()));
                            v.jump_to_line(*l);
                        }
                        ws.set_window_buffer_raw(orig_tab, orig_window, existing_bid);
                        displayed_bid = Some(existing_bid);
                    }
                } else if let Some(temp_bid) = cached_temp
                    && self
                        .workspace
                        .as_ref()
                        .is_some_and(|ws| ws.buffers.contains_key(&temp_bid))
                {
                    if let Some(ws) = self.workspace.as_mut() {
                        if let Some(l) = line
                            && let Some(v) = ws.buffers.get_mut(&temp_bid)
                        {
                            v.jump_to_line(*l);
                        }
                        ws.set_window_buffer_raw(orig_tab, orig_window, temp_bid);
                        displayed_bid = Some(temp_bid);
                    }
                } else {
                    let is_dir_hint = uri
                        .as_file_path()
                        .map(|p| p.is_dir())
                        .or_else(|| (uri.scheme() == "state" && uri.path() == "/").then_some(true))
                        .or_else(|| {
                            (uri.scheme() == "git"
                                && uri.authority.contains('@')
                                && uri.path() == "/")
                                .then_some(true)
                        })
                        .or_else(|| (uri.scheme() == "scratch").then_some(false));
                    let focus_id = self.alloc_focus_id();
                    if let Some(new_bid) = self.workspace.as_mut().map(|w| w.alloc_buffer_id()) {
                        let mut ctx = self.make_view_ctx(new_bid);
                        if let Some(mut view) = self.instantiate_view(
                            uri.clone(),
                            is_dir_hint,
                            preferred_view.as_deref(),
                            focus_id,
                            &mut ctx,
                        ) {
                            if let Some(l) = line {
                                view.jump_to_line(*l);
                            }
                            if let Some(ws) = self.workspace.as_mut() {
                                ws.insert_preview_buffer(new_bid, view);
                                ws.set_window_buffer_raw(orig_tab, orig_window, new_bid);
                            }
                            displayed_bid = Some(new_bid);
                            newly_created = Some((new_bid, uri.clone(), preferred_view.clone()));
                            tasks.extend(
                                self.process_view_commands_for(Some(new_bid), ctx.into_commands()),
                            );
                        }
                    }
                }
            }
        }

        // Update controller bookkeeping, restore previously shifted non-active open buffers, and enforce LRU cap.
        let mut to_restore: Vec<(BufferId, usize)> = Vec::new();
        let mut to_evict: Vec<BufferId> = Vec::new();
        if let Some(ActiveOverlay::LivePicker(lp)) = self.overlay.as_mut()
            && let Some(ref mut prev) = lp.preview
        {
            if let Some((bid, orig_line)) = shifted_existing {
                prev.saved_buffer_lines.entry(bid).or_insert(orig_line);
            }
            if let Some((new_bid, uri, pref)) = newly_created {
                prev.temp_buffers.push(new_bid);
                prev.temp_by_uri.insert((uri, pref), new_bid);
            }
            // Restore any previously shifted real buffer that is no longer displayed in the preview window.
            let active_now = displayed_bid;
            prev.saved_buffer_lines.retain(|&bid, &mut saved| {
                if Some(bid) != active_now && bid != prev.orig_buffer {
                    if let Some(l) = saved {
                        to_restore.push((bid, l));
                    }
                    false
                } else {
                    true
                }
            });
            // Evict oldest unused temporary preview buffers above LRU cap.
            while prev.temp_buffers.len() > MAX_PREVIEW_TEMP_BUFFERS {
                if let Some(pos) = prev
                    .temp_buffers
                    .iter()
                    .position(|&b| Some(b) != active_now)
                {
                    let evict = prev.temp_buffers.remove(pos);
                    prev.temp_by_uri.retain(|_, v| *v != evict);
                    to_evict.push(evict);
                } else {
                    break;
                }
            }
            prev.applied = Some(target);
        }

        if let Some(ws) = self.workspace.as_mut() {
            for (bid, line) in to_restore {
                if let Some(v) = ws.buffers.get_mut(&bid) {
                    v.jump_to_line(line);
                }
            }
            for evict in to_evict {
                ws.remove_preview_buffer(evict);
            }
        }

        tasks
    }

    fn close_and_unwind_live_picker(
        &mut self,
        keep_temp: Option<BufferId>,
        skip_line_restore_for: Option<BufferId>,
    ) {
        let Some(ActiveOverlay::LivePicker(mut lp)) = self.overlay.take() else {
            return;
        };
        lp.session.on_close();
        if let Some(prev) = lp.preview
            && let Some(ws) = self.workspace.as_mut()
        {
            for (bid, saved_line) in prev.saved_buffer_lines {
                if Some(bid) == skip_line_restore_for {
                    continue;
                }
                if let Some(l) = saved_line
                    && let Some(v) = ws.buffers.get_mut(&bid)
                {
                    v.jump_to_line(l);
                }
            }
            ws.set_window_buffer_raw(prev.orig_tab, prev.orig_window, prev.orig_buffer);
            if Some(prev.orig_buffer) != skip_line_restore_for
                && let Some(l) = prev.orig_cursor_line
                && let Some(v) = ws.buffers.get_mut(&prev.orig_buffer)
            {
                v.jump_to_line(l);
            }
            for temp_bid in prev.temp_buffers {
                if Some(temp_bid) != keep_temp {
                    ws.remove_preview_buffer(temp_bid);
                }
            }
        }
    }

    fn handle_shell_action(&mut self, inv: ActionInvocation, _now: Instant) -> Vec<TaskRequest> {
        match inv.id.as_str() {
            universal::VIEW_QUIT => self.dismiss_active_view(false, false),
            universal::VIEW_FORCE_QUIT => self.dismiss_active_view(true, false),
            universal::APP_QUIT => {
                let guard_reasons = self
                    .workspace
                    .as_ref()
                    .map(|w| w.quit_guard_reasons())
                    .unwrap_or_default();
                if !guard_reasons.is_empty() {
                    self.status_message = Some((format_quit_guard_message(&guard_reasons), true));
                } else {
                    self.should_quit = true;
                }
                Vec::new()
            }
            universal::APP_FORCE_QUIT => {
                self.should_quit = true;
                Vec::new()
            }
            universal::APP_QUIT_NO_CWD => {
                let guard_reasons = self
                    .workspace
                    .as_ref()
                    .map(|w| w.quit_guard_reasons())
                    .unwrap_or_default();
                if !guard_reasons.is_empty() {
                    self.status_message = Some((format_quit_guard_message(&guard_reasons), true));
                } else {
                    self.suppress_cwd_write = true;
                    self.should_quit = true;
                }
                Vec::new()
            }
            universal::APP_RELOAD => {
                if self.reload_config.is_some() {
                    self.reload_requested = true;
                    self.status_message =
                        Some(("Recompiling glyphst-files in background...".into(), false));
                    self.emit_ipc("reload_started", json!({}));
                } else {
                    self.status_message = Some((
                        "ReloadConfig not configured in main.rs".into(),
                        true,
                    ));
                }
                Vec::new()
            }
            universal::CMD_PALETTE => {
                let ctx = self.current_key_context();
                let entries: Vec<CommandPaletteEntry> = self
                    .actions
                    .iter()
                    .cloned()
                    .map(|meta| {
                        let shortcut = self
                            .keymap
                            .shortcuts_for_action(&ctx, meta.id.as_str())
                            .into_iter()
                            .next();
                        CommandPaletteEntry { meta, shortcut }
                    })
                    .collect();
                self.overlay = Some(ActiveOverlay::CommandPalette(CommandPaletteState::new(
                    entries,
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
                let desc_map: HashMap<&str, &str> = self
                    .actions
                    .iter()
                    .map(|a| (a.id.as_str(), a.description.as_str()))
                    .collect();
                let entries: Vec<KeyInspectorEntry> = self
                    .keymap
                    .active_bindings(&ctx)
                    .into_iter()
                    .map(|binding| {
                        let description = binding
                            .label
                            .clone()
                            .or_else(|| {
                                desc_map
                                    .get(binding.action.id.as_str())
                                    .map(|s| (*s).to_string())
                            })
                            .unwrap_or_default();
                        let primary_display =
                            format!("{:<14} → {}", binding.chord, binding.action.id);
                        KeyInspectorEntry {
                            binding,
                            description,
                            primary_display,
                        }
                    })
                    .collect();
                self.overlay = Some(ActiveOverlay::KeyInspector(KeyInspectorState::new(
                    summary,
                    entries,
                    &self.edit_scheme_id,
                )));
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
                if let Some(ws) = self.workspace.as_mut() {
                    if ws.pop_buffer_in_active() {
                        self.emit_active_focus_ipc();
                    } else {
                        self.status_message =
                            Some(("No previous buffer in this window".into(), false));
                    }
                }
                Vec::new()
            }
            universal::BUFFER_NEXT => {
                if let Some(ws) = self.workspace.as_mut() {
                    if ws.forward_buffer_in_active() {
                        self.emit_active_focus_ipc();
                    } else {
                        self.status_message =
                            Some(("No forward buffer in this window".into(), false));
                    }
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
                        self.emit_active_focus_ipc();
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
                if let Some(ws) = self.workspace.as_mut() {
                    if ws.close_active_window() {
                        self.emit_active_focus_ipc();
                    } else {
                        self.status_message = Some(("Cannot close the last window".into(), false));
                    }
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
                if let Some(ws) = self.workspace.as_mut()
                    && ws.focus_direction(-1, 0)
                {
                    self.emit_active_focus_ipc();
                }
                Vec::new()
            }
            universal::PANE_FOCUS_RIGHT => {
                if let Some(ws) = self.workspace.as_mut()
                    && ws.focus_direction(1, 0)
                {
                    self.emit_active_focus_ipc();
                }
                Vec::new()
            }
            universal::PANE_FOCUS_UP => {
                if let Some(ws) = self.workspace.as_mut()
                    && ws.focus_direction(0, -1)
                {
                    self.emit_active_focus_ipc();
                }
                Vec::new()
            }
            universal::PANE_FOCUS_DOWN => {
                if let Some(ws) = self.workspace.as_mut()
                    && ws.focus_direction(0, 1)
                {
                    self.emit_active_focus_ipc();
                }
                Vec::new()
            }
            universal::TAB_NEW => self.open_new_tab(),
            universal::TAB_CLOSE => {
                if let Some(ws) = self.workspace.as_mut() {
                    if ws.close_active_tab() {
                        self.emit_active_focus_ipc();
                    } else {
                        self.status_message = Some(("Cannot close the last tab".into(), false));
                    }
                }
                Vec::new()
            }
            universal::TAB_NEXT => {
                if let Some(ws) = self.workspace.as_mut()
                    && ws.next_tab()
                {
                    self.emit_active_focus_ipc();
                }
                Vec::new()
            }
            universal::TAB_PREV => {
                if let Some(ws) = self.workspace.as_mut()
                    && ws.prev_tab()
                {
                    self.emit_active_focus_ipc();
                }
                Vec::new()
            }
            universal::TAB_SELECT => {
                let idx = inv
                    .args
                    .as_u64()
                    .or_else(|| inv.args.get("index").and_then(Value::as_u64));
                if let Some(i) = idx
                    && let Some(ws) = self.workspace.as_mut()
                    && ws.switch_tab(i as usize)
                {
                    self.emit_active_focus_ipc();
                }
                Vec::new()
            }
            universal::THEME_CYCLE => {
                if !self.themes.is_empty() {
                    self.active_theme_idx = (self.active_theme_idx + 1) % self.themes.len();
                    let name = self.active_theme().name.clone();
                    self.status_message = Some((format!("Theme: {name}"), false));
                    self.emit_ipc("theme_changed", json!({ "theme": name }));
                }
                Vec::new()
            }
            universal::THEME_TOGGLE_TRANSPARENT => {
                if let Some(theme) = self.themes.get_mut(self.active_theme_idx) {
                    let next = !theme.is_transparent();
                    theme.set_transparent(next);
                    let name = theme.name.clone();
                    let mode_lbl = if next { "transparent" } else { "opaque" };
                    self.status_message =
                        Some((format!("Theme '{name}': {mode_lbl} background"), false));
                    self.emit_ipc(
                        "theme_transparency_changed",
                        json!({ "theme": name, "transparent": next }),
                    );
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
            universal::APP_HOME => self.open_uri_in_workspace(
                Uri::new("home", "", "/"),
                Some("home".into()),
                OpenTarget::SameWindow,
                None,
            ),
            "state.inspect" => self.open_uri_in_workspace(
                Uri::state("/"),
                Some("files".into()),
                OpenTarget::SameWindow,
                None,
            ),
            other if other.starts_with("edit.switch_scheme:") => {
                let target = other.trim_start_matches("edit.switch_scheme:").to_string();
                self.switch_edit_scheme(target)
            }
            _ => Vec::new(),
        }
    }

    fn switch_edit_scheme(&mut self, scheme_id: String) -> Vec<TaskRequest> {
        if !is_valid_scheme(&scheme_id) {
            self.status_message = Some((format!("Unknown edit scheme: {scheme_id}"), true));
            return Vec::new();
        }
        self.edit_scheme_id = scheme_id.clone();
        self.status_message = Some((format!("Edit scheme: {scheme_id}"), false));
        self.emit_ipc("edit_scheme_changed", json!({ "scheme": scheme_id }));
        let event = AppEvent::EditSchemeChanged {
            scheme_id: scheme_id.clone(),
        };
        let mut collected = Vec::new();
        let clip = self.clipboard.clone();
        if let Some(ws) = self.workspace.as_mut() {
            let ids: Vec<BufferId> = ws.buffers.keys().copied().collect();
            for bid in ids {
                let mut ctx = ViewCtx::new(
                    bid,
                    self.edit_scheme_id.clone(),
                    self.terminal_caps.clone(),
                )
                .with_clipboard(clip.clone());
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
        let Some((active_bid, uri, vtype)) = self.workspace.as_ref().and_then(|w| {
            let bid = w.active_buffer_id()?;
            let v = w.buffers.get(&bid)?;
            Some((bid, v.uri(), v.view_type().to_string()))
        }) else {
            return Vec::new();
        };

        if self.is_view_reusable(&uri, None, Some(&vtype)) {
            if let Some(ws) = self.workspace.as_mut() {
                ws.split_active_with_buffer(axis, active_bid);
            }
            self.emit_active_focus_ipc();
            return Vec::new();
        }

        let target = match axis {
            Axis::Horizontal => OpenTarget::SplitHorizontal,
            Axis::Vertical => OpenTarget::SplitVertical,
        };
        self.open_uri_in_workspace_force_new(uri, Some(vtype), target, None)
    }

    fn open_new_tab(&mut self) -> Vec<TaskRequest> {
        let Some((active_bid, uri, vtype)) = self.workspace.as_ref().and_then(|w| {
            let bid = w.active_buffer_id()?;
            let v = w.buffers.get(&bid)?;
            Some((bid, v.uri(), v.view_type().to_string()))
        }) else {
            return Vec::new();
        };

        // Mirror `split_active_window`: reusable views (git, editor, home, or external plugin views)
        // open the same view buffer in the new tab instead of forcing `FilesView` onto a non-file URI.
        if self.is_view_reusable(&uri, None, Some(&vtype)) {
            if let Some(ws) = self.workspace.as_mut() {
                ws.new_tab(active_bid);
            }
            self.emit_active_focus_ipc();
            return Vec::new();
        }

        let initial_uri = if uri.as_file_path().is_some_and(|p| p.is_file()) {
            uri.parent().unwrap_or(uri)
        } else if uri.scheme() == "scratch" {
            Uri::state("/")
        } else {
            uri
        };

        let focus_id = self.alloc_focus_id();
        let Some(new_bid) = self.workspace.as_mut().map(|w| w.alloc_buffer_id()) else {
            return Vec::new();
        };
        let mut ctx = self.make_view_ctx(new_bid);
        if let Some((pw, ph)) = self.predict_new_tab_pane_size() {
            ctx = ctx.with_viewport_hint(pw, ph);
        }
        if let Some(view) =
            self.instantiate_view(initial_uri, Some(true), Some(&vtype), focus_id, &mut ctx)
        {
            if let Some(ws) = self.workspace.as_mut() {
                ws.register_buffer(new_bid, view);
                ws.new_tab(new_bid);
            }
            self.emit_active_focus_ipc();
            return self.process_view_commands(ctx.into_commands());
        }
        Vec::new()
    }

    fn is_view_reusable(
        &self,
        uri: &Uri,
        is_dir_hint: Option<bool>,
        preferred_view: Option<&str>,
    ) -> bool {
        if let Some(pref) = preferred_view
            && let Some(f) = self.view_factories.iter().find(|f| f.view_type() == pref)
        {
            return f.reusable();
        }
        self.view_factories
            .iter()
            .filter_map(|f| f.supports_uri(uri, is_dir_hint).map(|score| (score, f)))
            .max_by_key(|(s, _)| *s)
            .map(|(_, f)| f.reusable())
            .unwrap_or(true)
    }

    fn open_uri_in_workspace(
        &mut self,
        uri: Uri,
        preferred_view: Option<String>,
        target: OpenTarget,
        line: Option<usize>,
    ) -> Vec<TaskRequest> {
        let is_dir_hint = uri
            .as_file_path()
            .map(|p| p.is_dir())
            .or_else(|| (uri.scheme() == "state" && uri.path() == "/").then_some(true))
            .or_else(|| {
                (uri.scheme() == "git" && uri.authority.contains('@') && uri.path() == "/")
                    .then_some(true)
            })
            .or_else(|| (uri.scheme() == "scratch").then_some(false));

        if self.is_view_reusable(&uri, is_dir_hint, preferred_view.as_deref())
            && let Some(existing_bid) = self
                .workspace
                .as_ref()
                .and_then(|w| w.find_buffer_by_uri(&uri, preferred_view.as_deref()))
        {
            if let Some(ws) = self.workspace.as_mut() {
                if let Some(l) = line
                    && let Some(v) = ws.buffers.get_mut(&existing_bid)
                {
                    v.jump_to_line(l);
                }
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
            self.emit_active_focus_ipc();
            return Vec::new();
        }
        self.open_uri_in_workspace_force_new(uri, preferred_view, target, line)
    }

    fn open_uri_in_workspace_force_new(
        &mut self,
        uri: Uri,
        preferred_view: Option<String>,
        target: OpenTarget,
        line: Option<usize>,
    ) -> Vec<TaskRequest> {
        let is_dir_hint = uri
            .as_file_path()
            .map(|p| p.is_dir())
            .or_else(|| (uri.scheme() == "state" && uri.path() == "/").then_some(true))
            .or_else(|| {
                (uri.scheme() == "git" && uri.authority.contains('@') && uri.path() == "/")
                    .then_some(true)
            })
            .or_else(|| (uri.scheme() == "scratch").then_some(false));
        let focus_id = self.alloc_focus_id();
        let Some(new_bid) = self.workspace.as_mut().map(|w| w.alloc_buffer_id()) else {
            return Vec::new();
        };
        let mut ctx = self.make_view_ctx(new_bid);
        if let Some((pw, ph)) = self.predict_target_pane_size(target) {
            ctx = ctx.with_viewport_hint(pw, ph);
        }
        if let Some(mut view) =
            self.instantiate_view(uri, is_dir_hint, preferred_view.as_deref(), focus_id, &mut ctx)
        {
            if let Some(l) = line {
                view.jump_to_line(l);
            }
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
            self.emit_active_focus_ipc();
            return self.process_view_commands(ctx.into_commands());
        }
        Vec::new()
    }

    fn is_buffer_active(&self, bid: BufferId) -> bool {
        self.workspace
            .as_ref()
            .and_then(|w| w.active_buffer_id())
            == Some(bid)
    }

    fn process_view_commands(&mut self, commands: Vec<ViewCommand>) -> Vec<TaskRequest> {
        self.process_view_commands_for(None, commands)
    }

    fn process_view_commands_for(
        &mut self,
        source_bid: Option<BufferId>,
        commands: Vec<ViewCommand>,
    ) -> Vec<TaskRequest> {
        let suppress_bg_status = source_bid
            .is_some_and(|bid| bid == BufferId(0) || !self.is_buffer_active(bid));
        let mut tasks = Vec::new();
        for cmd in commands {
            match cmd {
                ViewCommand::OpenUri {
                    uri,
                    preferred_view,
                    target,
                    line,
                } => {
                    tasks.extend(self.open_uri_in_workspace(uri, preferred_view, target, line));
                }
                ViewCommand::OpenScratchBuffer {
                    title,
                    content,
                    target,
                    ..
                } => {
                    tasks.extend(self.open_scratch_buffer(&title, content, target));
                }
                ViewCommand::OpenVirtualBuffer(spec) => {
                    tasks.extend(self.open_virtual_buffer(spec));
                }
                ViewCommand::PopBuffer => {
                    if let Some(ws) = self.workspace.as_mut()
                        && ws.pop_buffer_in_active()
                    {
                        self.emit_active_focus_ipc();
                    }
                }
                ViewCommand::ShowBuffer { buffer_id, target } => {
                    if let Some(ws) = self.workspace.as_mut()
                        && ws.buffers.contains_key(&buffer_id)
                    {
                        match target {
                            OpenTarget::SameWindow => {
                                ws.show_buffer_in_active(buffer_id);
                            }
                            OpenTarget::SplitHorizontal => {
                                ws.split_active_with_buffer(Axis::Horizontal, buffer_id);
                            }
                            OpenTarget::SplitVertical => {
                                ws.split_active_with_buffer(Axis::Vertical, buffer_id);
                            }
                        }
                        self.emit_active_focus_ipc();
                    }
                }
                ViewCommand::KillBuffer(buffer_id) => {
                    tasks.extend(self.dismiss_buffer_by_id(buffer_id, true));
                }
                ViewCommand::DismissView { kill_buffer } => {
                    tasks.extend(self.dismiss_active_view(true, kill_buffer));
                }
                ViewCommand::CopySystemClipboard(text) => {
                    self.last_system_clipboard = Some(text.clone());
                    self.pending_system_clipboard = Some(text);
                }
                ViewCommand::SetStatus(msg) => {
                    if !suppress_bg_status {
                        self.status_message = Some((msg, false));
                    }
                }
                ViewCommand::SetError(msg) => {
                    if !suppress_bg_status {
                        self.status_message = Some((msg, true));
                    }
                }
                ViewCommand::EmitEvent(ev) => {
                    tasks.extend(self.broadcast_event(ev));
                }
                ViewCommand::OpenTransient(spec) => {
                    self.overlay = Some(ActiveOverlay::Transient(TransientState::new(spec)));
                }
                ViewCommand::OpenPicker(spec) => {
                    self.overlay = Some(ActiveOverlay::Picker(PickerState::new(
                        spec,
                        &self.edit_scheme_id,
                    )));
                }
                ViewCommand::OpenLivePicker(session) => {
                    tasks.extend(self.open_live_picker(session, Instant::now()));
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
                ViewCommand::SetClipboard(state) => {
                    self.clipboard = state;
                }
                ViewCommand::ClearClipboard => {
                    self.clipboard = FileClipboardState::default();
                }
                ViewCommand::DispatchAction(inv) => {
                    tasks.extend(self.dispatch_action(inv, Instant::now()));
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

            let mut win_lines = Vec::new();
            for (tidx, tab) in ws.tabs.iter().enumerate() {
                let tmark = if tidx == ws.active_tab { "*" } else { " " };
                let mut win_ids: Vec<WindowId> = tab.windows.keys().copied().collect();
                win_ids.sort_by_key(|w| w.0);
                for wid in win_ids {
                    if let Some(w) = tab.windows.get(&wid) {
                        let wmark = if tidx == ws.active_tab && wid == tab.active_window {
                            "*"
                        } else {
                            " "
                        };
                        win_lines.push(format!(
                            "{tmark}tab#{} {wmark}win#{:<2}  -> buf#{:<2}  (stack depth: {})",
                            tidx + 1,
                            wid.0,
                            w.active_buffer.0,
                            w.back_stack.len()
                        ));
                    }
                }
            }
            guard.windows = win_lines.join("\n");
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
                    format!(
                        "job#{:<3}  [{:<6}]  {:<32}  {}",
                        j.id.0, j.category, j.title, st
                    )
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
            "active_theme = {}\ntransparent_bg = {}\nedit_scheme = {}\ncompletion_matcher = {}\npicker_layout = {}\nmodeline = {:?}\nborders = {:?}\nnerd_icons = {}\nterm = {}",
            self.active_theme().name,
            self.active_theme().is_transparent(),
            self.edit_scheme_id,
            self.completion_matcher.id(),
            self.picker_layout_resolver.id(),
            self.chrome.modeline,
            self.chrome.borders,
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
            (universal::VIEW_QUIT, "Quit/dismiss active plugin view (guards unsaved edits)", "view"),
            (universal::VIEW_FORCE_QUIT, "Force quit/dismiss active plugin view (discard unsaved)", "view"),
            (universal::APP_QUIT, "Quit glyphst-files (guards unsaved edits)", "shell"),
            (universal::APP_FORCE_QUIT, "Force quit glyphst-files immediately", "shell"),
            (universal::APP_QUIT_NO_CWD, "Quit without changing shell directory", "shell"),
            (universal::APP_RELOAD, "Recompile & XMonad --resume hot-reload", "shell"),
            (universal::CMD_PALETTE, "Open Minibuffer Command Palette (M-x)", "shell"),
            (universal::HELP_WHICH_KEY, "Search active keybindings (Key Inspector)", "shell"),
            (universal::CONTEXT_MENU_OPEN, "Open context menu for hovered item", "menu"),
            (universal::SELECT_TOGGLE, "Toggle mark on hovered item and advance", "select"),
            (universal::SELECT_ALL, "Select all visible items", "select"),
            (universal::SELECT_INVERT, "Invert selection among visible items", "select"),
            (universal::SELECT_CLEAR, "Clear visual mode, selections, clipboard, or filter", "select"),
            (universal::ITEM_YANK, "Copy selected/hovered item(s) to shared clipboard", "files"),
            (universal::ITEM_CUT, "Cut selected/hovered item(s) to shared clipboard", "files"),
            (universal::ITEM_PASTE, "Paste/move shared clipboard items into directory", "files"),
            (universal::ITEM_TRASH, "Move selected/hovered item(s) to OS Trash", "files"),
            (universal::ITEM_DELETE, "Permanently delete selected/hovered item(s)", "files"),
            (universal::SEARCH_START, "Highlight search in active view (n/N to jump)", "search"),
            (universal::SEARCH_NEXT, "Jump to next search match", "search"),
            (universal::SEARCH_PREV, "Jump to previous search match", "search"),
            (universal::FILTER_START, "Filter visible entries in active view", "search"),
            (universal::TAB_NEW, "Open a new independent workspace tab", "tab"),
            (universal::TAB_CLOSE, "Close active workspace tab", "tab"),
            (universal::TAB_NEXT, "Switch to next workspace tab", "tab"),
            (universal::TAB_PREV, "Switch to previous workspace tab", "tab"),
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
            (universal::THEME_CYCLE, "Cycle between registered Rust themes", "theme"),
            (
                universal::THEME_TOGGLE_TRANSPARENT,
                "Toggle transparent vs opaque terminal background for active theme",
                "theme",
            ),
            ("edit.switch_scheme:modern", "Switch shared editor scheme to Modern (CUA/micro)", "edit"),
            ("edit.switch_scheme:helix", "Switch shared editor scheme to Helix (selection-first)", "edit"),
            ("edit.switch_scheme:emacs", "Switch shared editor scheme to Emacs (chorded)", "edit"),
            ("edit.switch_scheme:meow", "Switch shared editor scheme to Emacs-Meow (modal)", "edit"),
            (universal::APP_HOME, "Open Home Bento Grid (Files, Git & Places)", "shell"),
            (ACTION_HOME_LAUNCH_SLOT, "Launch Home Bento card by slot number (1-9)", "shell"),
            (ACTION_HOME_CYCLE_PLACE, "Cycle highlighted place or card inside Home Bento Grid", "shell"),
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
            .bind("global", "alt-t", universal::TAB_NEW)
            .bind("global", "alt-0", universal::APP_HOME)
            .bind("global", "alt-enter", universal::CONTEXT_MENU_OPEN);
        for idx in 1..=9usize {
            shell.bind_with_args(
                "global",
                &format!("alt-{idx}"),
                universal::TAB_SELECT,
                json!(idx - 1),
            );
        }
        self.keymap.add_bindings(shell.into_bindings());

        // Universal Action Vocabulary (Normal mode + Space Leader; NO default chrome bindings!)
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
            .bind("mode == 'normal'", "g t", universal::TAB_NEXT)
            .bind("mode == 'normal'", "g T", universal::TAB_PREV)
            .bind("mode == 'normal'", "G", universal::NAV_BOTTOM)
            .bind("mode == 'normal'", "ctrl-d", universal::NAV_PAGE_DOWN)
            .bind("mode == 'normal'", "ctrl-u", universal::NAV_PAGE_UP)
            .bind("mode == 'normal'", "enter", universal::ITEM_OPEN)
            .bind("mode == 'normal'", "o", universal::ITEM_OPEN_SPLIT)
            .bind("mode == 'normal'", ".", universal::CONTEXT_MENU_OPEN)
            .bind("mode == 'normal'", "m", universal::SELECT_TOGGLE)
            .bind("mode == 'normal'", "ctrl-a", universal::SELECT_ALL)
            .bind("mode == 'normal'", "ctrl-r", universal::SELECT_INVERT)
            .bind("mode == 'normal'", "esc", universal::SELECT_CLEAR)
            .bind("mode == 'normal'", "y", universal::ITEM_YANK)
            .bind("mode == 'normal'", "p", universal::ITEM_PASTE)
            .bind("mode == 'normal'", "d", universal::ITEM_TRASH)
            .bind("mode == 'normal'", "D", universal::ITEM_DELETE)
            .bind("mode == 'normal'", "a", universal::ITEM_CREATE)
            .bind("mode == 'normal'", "r", universal::ITEM_RENAME)
            .bind("mode == 'normal'", "R", universal::ITEM_REFRESH)
            .bind("mode == 'normal'", "/", universal::SEARCH_START)
            .bind("mode == 'normal'", "n", universal::SEARCH_NEXT)
            .bind("mode == 'normal'", "N", universal::SEARCH_PREV)
            .bind("mode == 'normal'", "f", universal::FILTER_START)
            .bind("mode == 'normal'", "?", universal::HELP_WHICH_KEY)
            .bind("mode == 'normal'", ":", universal::CMD_PALETTE)
            .bind("mode == 'normal'", "q", universal::VIEW_QUIT)
            .bind("mode == 'normal'", "Q", universal::VIEW_FORCE_QUIT)
            // Global Leader (`Space`) — Emacs/Spacemacs hierarchy
            .bind_labeled(
                "mode == 'normal'",
                "space tab n",
                universal::TAB_NEW,
                Value::Null,
                Some("New workspace tab".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space tab q",
                universal::TAB_CLOSE,
                Value::Null,
                Some("Close active tab".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space tab l",
                universal::TAB_NEXT,
                Value::Null,
                Some("Next workspace tab".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space tab h",
                universal::TAB_PREV,
                Value::Null,
                Some("Previous workspace tab".into()),
            )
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
                "space r r",
                universal::APP_RELOAD,
                Value::Null,
                Some("XMonad compile & reload".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space h",
                universal::APP_HOME,
                Value::Null,
                Some("Home Bento Grid".into()),
            )
            // Home Bento Grid (`home:///`) direct 1-9 card launch & Tab place/card cycling
            .bind("view == 'home' && mode == 'normal'", "tab", ACTION_HOME_CYCLE_PLACE)
            .bind_with_args("view == 'home' && mode == 'normal'", "1", ACTION_HOME_LAUNCH_SLOT, json!({ "slot": 1 }))
            .bind_with_args("view == 'home' && mode == 'normal'", "2", ACTION_HOME_LAUNCH_SLOT, json!({ "slot": 2 }))
            .bind_with_args("view == 'home' && mode == 'normal'", "3", ACTION_HOME_LAUNCH_SLOT, json!({ "slot": 3 }))
            .bind_with_args("view == 'home' && mode == 'normal'", "4", ACTION_HOME_LAUNCH_SLOT, json!({ "slot": 4 }))
            .bind_with_args("view == 'home' && mode == 'normal'", "5", ACTION_HOME_LAUNCH_SLOT, json!({ "slot": 5 }))
            .bind_with_args("view == 'home' && mode == 'normal'", "6", ACTION_HOME_LAUNCH_SLOT, json!({ "slot": 6 }))
            .bind_with_args("view == 'home' && mode == 'normal'", "7", ACTION_HOME_LAUNCH_SLOT, json!({ "slot": 7 }))
            .bind_with_args("view == 'home' && mode == 'normal'", "8", ACTION_HOME_LAUNCH_SLOT, json!({ "slot": 8 }))
            .bind_with_args("view == 'home' && mode == 'normal'", "9", ACTION_HOME_LAUNCH_SLOT, json!({ "slot": 9 }))
            .bind_labeled(
                "mode == 'normal'",
                "space j",
                universal::JOBS_OPEN,
                Value::Null,
                Some("Background Jobs".into()),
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
                "space S",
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
                "space e w",
                "edit.switch_scheme:meow",
                Value::Null,
                Some("Edit scheme: Meow (modal)".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space q",
                universal::APP_QUIT,
                Value::Null,
                Some("Quit".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space Q",
                universal::APP_FORCE_QUIT,
                Value::Null,
                Some("Force quit (discard unsaved)".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space ctrl-q",
                universal::APP_QUIT_NO_CWD,
                Value::Null,
                Some("Quit (keep shell cwd)".into()),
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

    fn register_line_fetcher(&mut self, fetcher: Arc<dyn glyphst_sdk::LineDecorationFetcher>) {
        if let Some(ref mut router) = self.vfs_mut_builder {
            router.register_line_fetcher(fetcher);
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

    fn register_completion_matcher(&mut self, matcher: Arc<dyn CompletionMatcher>) {
        if !self.plugin_ids.iter().any(|p| p == matcher.id()) {
            self.plugin_ids.push(matcher.id().to_string());
        }
        self.completion_matcher = matcher;
    }

    fn register_picker_layout_resolver(&mut self, resolver: Arc<dyn PickerLayoutResolver>) {
        if !self.plugin_ids.iter().any(|p| p == resolver.id()) {
            self.plugin_ids.push(resolver.id().to_string());
        }
        self.picker_layout_resolver = resolver;
    }
}

fn format_quit_guard_message(reasons: &[String]) -> String {
    let mut dirty_cnt = 0usize;
    let mut other: Vec<&str> = Vec::new();
    for r in reasons {
        if r == "unsaved edits" {
            dirty_cnt += 1;
        } else {
            other.push(r.as_str());
        }
    }
    if other.is_empty() {
        format!(
            "Unsaved edits in {dirty_cnt} buffer(s) — save (Ctrl-s) or press Q / :app.force_quit"
        )
    } else if dirty_cnt == 0 {
        format!(
            "{} active session(s) ({}) — close/kill them or press Q / Space Q (:app.force_quit)",
            other.len(),
            other[0]
        )
    } else {
        format!(
            "{dirty_cnt} unsaved buffer(s) and {} active session(s) — press Q / Space Q (:app.force_quit)",
            other.len()
        )
    }
}

fn local_dir_from_uri(uri: &Uri) -> Option<PathBuf> {
    if let Some(p) = uri.as_file_path() {
        if p.is_dir() {
            return Some(p);
        }
        if let Some(parent) = p.parent()
            && parent.is_dir()
        {
            return Some(parent.to_path_buf());
        }
        return None;
    }
    if matches!(uri.scheme(), "du" | "term")
        || (uri.scheme() == "git"
            && matches!(
                uri.authority.as_str(),
                "status" | "log" | "history" | "blame" | "diff"
            ))
    {
        let p = PathBuf::from(uri.path());
        if p.is_dir() {
            return Some(p);
        }
        if let Some(parent) = p.parent()
            && parent.is_dir()
        {
            return Some(parent.to_path_buf());
        }
    }
    None
}

fn derive_local_fallback_dir(uri: &Uri) -> Uri {
    if let Some(dir) = local_dir_from_uri(uri) {
        return Uri::file(dir);
    }
    std::env::current_dir()
        .map(Uri::file)
        .unwrap_or_else(|_| Uri::file("/"))
}

fn task_buffer_id(task: &TaskRequest) -> BufferId {
    match task {
        TaskRequest::ListDir { buffer_id, .. }
        | TaskRequest::ReadFile { buffer_id, .. }
        | TaskRequest::WriteFile { buffer_id, .. }
        | TaskRequest::CreateFile { buffer_id, .. }
        | TaskRequest::CreateDir { buffer_id, .. }
        | TaskRequest::Remove { buffer_id, .. }
        | TaskRequest::Trash { buffer_id, .. }
        | TaskRequest::Rename { buffer_id, .. }
        | TaskRequest::Copy { buffer_id, .. }
        | TaskRequest::RunJob { buffer_id, .. }
        | TaskRequest::RunVfsTask { buffer_id, .. }
        | TaskRequest::RunStream { buffer_id, .. }
        | TaskRequest::FetchLineDecorations { buffer_id, .. } => *buffer_id,
    }
}

fn task_vfs_op_tag(task: &TaskRequest) -> Option<String> {
    match task {
        TaskRequest::CreateFile { tag, .. }
        | TaskRequest::CreateDir { tag, .. }
        | TaskRequest::Remove { tag, .. }
        | TaskRequest::Trash { tag, .. }
        | TaskRequest::Rename { tag, .. }
        | TaskRequest::Copy { tag, .. } => Some(tag.clone()),
        TaskRequest::ListDir { .. }
        | TaskRequest::ReadFile { .. }
        | TaskRequest::WriteFile { .. }
        | TaskRequest::RunJob { .. }
        | TaskRequest::RunVfsTask { .. }
        | TaskRequest::RunStream { .. }
        | TaskRequest::FetchLineDecorations { .. } => None,
    }
}

fn format_join_panic(err: tokio::task::JoinError) -> String {
    let payload = err.into_panic();
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected background task panic".to_string()
    }
}
