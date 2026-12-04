use crate::keymap::{KeyDispatch, KeymapEngine};
use crate::overlay::{ActiveOverlay, CommandPaletteState, KeyInspectorState, OverlayRenderData};
use crate::vfs::{AppIntrospection, AppStateProvider, LocalFsProvider, VfsRouter};
use crate::workspace::{SessionSnapshot, SplitNode, Workspace};
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    ActionId, ActionInvocation, ActionMeta, ActionResult, AppEvent, Axis, BindingPriority,
    EditRouteOutcome, EditTarget, FocusId, KeyCode, KeyContext, KeyStroke, KeymapBuilder, PaneId,
    PluginGroup, PluginRegistrar, PluginView, RenderCtx, TaskRequest, Theme, ThemeToken, UiNode,
    Uri, ViewCommand, ViewCtx, ViewFactory, ViewMessage, themes,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc::UnboundedSender;

/// Frontend-agnostic render tree handed to Ratatui TUI today or GPUI GUI tomorrow.
#[derive(Debug, Clone)]
pub struct WorkspaceRenderSnapshot {
    pub layout: SplitNode,
    pub active_pane: PaneId,
    pub panes: HashMap<PaneId, PaneRenderSnapshot>,
    pub status_bar: StatusBarRenderData,
    pub overlay: Option<OverlayRenderData>,
    pub theme: Theme,
}

#[derive(Debug, Clone)]
pub struct PaneRenderSnapshot {
    pub title: String,
    pub uri: String,
    pub focused: bool,
    pub ui: UiNode,
}

#[derive(Debug, Clone)]
pub struct StatusBarRenderData {
    pub mode_label: String,
    pub mode_token: ThemeToken,
    pub edit_scheme: String,
    pub theme_name: String,
    pub active_uri: String,
    pub pending_hud: Option<String>,
    pub message: Option<(String, bool)>,
    pub conflict_count: usize,
}

/// Core Headless Application Kernel — pure Rust configuration (XMonad / Bevy style).
pub struct GlyphstApp {
    themes: Vec<Theme>,
    active_theme_idx: usize,
    edit_scheme_id: String,
    plugin_ids: Vec<String>,
    vfs: Arc<VfsRouter>,
    vfs_mut_builder: Option<VfsRouter>,
    introspection: Arc<RwLock<AppIntrospection>>,
    view_factories: Vec<Arc<dyn ViewFactory>>,
    actions: Vec<ActionMeta>,
    keymap: KeymapEngine,
    workspace: Option<Workspace>,
    overlay: Option<ActiveOverlay>,
    which_key_hints: Option<(String, Vec<(String, String)>)>,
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
            plugin_ids: Vec::new(),
            vfs: Arc::new(VfsRouter::new()),
            vfs_mut_builder: Some(vfs),
            introspection,
            view_factories: Vec::new(),
            actions: Vec::new(),
            keymap: KeymapEngine::new(),
            workspace: None,
            overlay: None,
            which_key_hints: None,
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

    pub fn active_theme(&self) -> &Theme {
        &self.themes[self.active_theme_idx]
    }

    pub fn vfs_router(&self) -> Arc<VfsRouter> {
        self.vfs.clone()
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

        let pane_id = PaneId(1);
        let focus_id = self.alloc_focus_id();
        let mut ctx = ViewCtx::new(pane_id, self.edit_scheme_id.clone());
        let view = self
            .instantiate_view(initial_uri, Some(true), None, focus_id, &mut ctx)
            .expect("at least one ViewFactory plugin must be registered");
        self.workspace = Some(Workspace::new(pane_id, view));
        let tasks = self.process_view_commands(ctx.into_commands());
        self.refresh_introspection();
        tasks
    }

    /// Main 5-rule keystroke dispatch pipeline (GPUI focus-bubbling + Protected Shell + Shared Edit).
    pub fn handle_key(&mut self, key: KeyStroke) -> Vec<TaskRequest> {
        self.status_message = None;

        // 1. If a Shell Overlay (Command Palette, Key Inspector, Transient) is active, route to it first.
        if self.overlay.is_some() {
            return self.handle_overlay_key(key);
        }

        let focus_ctx = self.current_key_context();

        // 2. Protected Shell Escape Hatches (Alt+h/j/k/l, Ctrl-q, Alt-x) cannot be trapped by plugins!
        if let Some(action) = self.keymap.match_shell_protected(key, &focus_ctx) {
            self.keymap.clear_pending();
            self.which_key_hints = None;
            return self.dispatch_action(action);
        }

        // 3. Active Leader / Pending Chord Trie takes precedence before editor/single keys.
        if !self.keymap.pending_prefix().is_empty() {
            if key.code == KeyCode::Esc {
                self.keymap.clear_pending();
                self.which_key_hints = None;
                return Vec::new();
            }
            return self.run_keymap_step(key, &focus_ctx);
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
                    if let Some(ws) = self.workspace.as_mut() {
                        let pid = ws.active_pane;
                        let mut ctx = ViewCtx::new(pid, self.edit_scheme_id.clone());
                        if let Some(v) = ws.active_view_mut() {
                            v.on_editor_submitted(text, &mut ctx);
                        }
                        let tasks = self.process_view_commands(ctx.into_commands());
                        self.refresh_introspection();
                        return tasks;
                    }
                    return Vec::new();
                }
                EditRouteOutcome::Cancelled => {
                    if let Some(ws) = self.workspace.as_mut() {
                        let pid = ws.active_pane;
                        let mut ctx = ViewCtx::new(pid, self.edit_scheme_id.clone());
                        if let Some(v) = ws.active_view_mut() {
                            v.on_editor_cancelled(&mut ctx);
                        }
                        let tasks = self.process_view_commands(ctx.into_commands());
                        self.refresh_introspection();
                        return tasks;
                    }
                    return Vec::new();
                }
                EditRouteOutcome::Unhandled => {
                    // Fall through cleanly to Context-Scored Keymap + Focus Bubbling!
                }
            }
        }

        // 5. Context-Scored Keymap Lookup -> Focus-Tree Action Bubbling
        self.run_keymap_step(key, &focus_ctx)
    }

    pub fn deliver_message(&mut self, pane_id: PaneId, msg: ViewMessage) -> Vec<TaskRequest> {
        let Some(ws) = self.workspace.as_mut() else {
            return Vec::new();
        };
        let mut ctx = ViewCtx::new(pane_id, self.edit_scheme_id.clone());
        if let Some(view) = ws.panes.get_mut(&pane_id) {
            view.on_message(msg, &mut ctx);
        }
        let tasks = self.process_view_commands(ctx.into_commands());
        self.refresh_introspection();
        tasks
    }

    pub fn dispatch_action(&mut self, inv: ActionInvocation) -> Vec<TaskRequest> {
        let mut all_tasks = Vec::new();

        // Focus-tree bubble step 1: let active PluginView handle it first
        if let Some(ws) = self.workspace.as_mut() {
            let pid = ws.active_pane;
            let mut ctx = ViewCtx::new(pid, self.edit_scheme_id.clone());
            let res = ws
                .active_view_mut()
                .map(|v| v.handle_action(&inv, &mut ctx))
                .unwrap_or(ActionResult::Ignored);
            all_tasks.extend(self.process_view_commands(ctx.into_commands()));
            if res == ActionResult::Handled {
                self.refresh_introspection();
                return all_tasks;
            }
        }

        // Focus-tree bubble step 2: Workspace Shell handles global/pane/theme/scheme actions
        all_tasks.extend(self.handle_shell_action(inv));
        self.refresh_introspection();
        all_tasks
    }

    pub fn render_snapshot(&self, width: u16, height: u16) -> WorkspaceRenderSnapshot {
        let mut pane_renders = HashMap::new();
        let (layout, active_pane, mode_label, mode_token, active_uri, pending_hud) =
            if let Some(ws) = &self.workspace {
                for (&pid, view) in &ws.panes {
                    let focused = pid == ws.active_pane;
                    let rctx = RenderCtx {
                        pane_id: pid,
                        focused,
                        viewport_width: width,
                        viewport_height: height,
                    };
                    pane_renders.insert(
                        pid,
                        PaneRenderSnapshot {
                            title: view.title(),
                            uri: view.uri().to_string(),
                            focused,
                            ui: view.render(&rctx),
                        },
                    );
                }
                let (ml, mt, uri) = ws
                    .active_view()
                    .map(|v| {
                        let (m, t) = v.mode_badge();
                        (m, t, v.uri().to_string())
                    })
                    .unwrap_or_else(|| ("IDLE".into(), ThemeToken::ModeNormal, String::new()));
                (ws.layout.clone(), ws.active_pane, ml, mt, uri, None)
            } else {
                (
                    SplitNode::Leaf(PaneId(0)),
                    PaneId(0),
                    "BOOT".into(),
                    ThemeToken::ModeNormal,
                    String::new(),
                    None,
                )
            };

        let overlay = if let Some(ov) = &self.overlay {
            Some(match ov {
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
            })
        } else if let Some((prefix, hints)) = &self.which_key_hints {
            Some(OverlayRenderData::WhichKey {
                prefix: prefix.clone(),
                hints: hints.clone(),
            })
        } else {
            None
        };

        let pending_hud = pending_hud.or_else(|| {
            if !self.keymap.pending_prefix().is_empty() {
                let s: Vec<String> = self
                    .keymap
                    .pending_prefix()
                    .iter()
                    .map(ToString::to_string)
                    .collect();
                Some(format!("chord: {}", s.join(" ")))
            } else {
                None
            }
        });

        WorkspaceRenderSnapshot {
            layout,
            active_pane,
            panes: pane_renders,
            status_bar: StatusBarRenderData {
                mode_label,
                mode_token,
                edit_scheme: self.edit_scheme_id.clone(),
                theme_name: self.active_theme().name.clone(),
                active_uri,
                pending_hud,
                message: self.status_message.clone(),
                conflict_count: self.keymap.detect_conflicts().len(),
            },
            overlay,
            theme: self.active_theme().clone(),
        }
    }

    /// Execute background VFS and custom futures on Tokio, sending `ViewMessage`s back to the UI loop.
    pub fn spawn_tasks(&self, tasks: Vec<TaskRequest>, tx: &UnboundedSender<(PaneId, ViewMessage)>) {
        for task in tasks {
            let router = self.vfs.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                match task {
                    TaskRequest::ListDir { pane_id, tag, uri } => {
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p.list(&uri).await.map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let uris_for_badges: Vec<Uri> = res
                            .as_ref()
                            .map(|entries| entries.iter().map(|e| e.uri.clone()).collect())
                            .unwrap_or_default();
                        let _ = tx.send((
                            pane_id,
                            ViewMessage::VfsListResult {
                                tag,
                                uri: uri.clone(),
                                result: res,
                            },
                        ));

                        // Fire Yazi-style async MetadataFetchers in background without blocking listing!
                        if !uris_for_badges.is_empty() {
                            for fetcher in router.fetchers_for(uri.scheme()) {
                                let updates = fetcher.fetch_batch(&uris_for_badges).await;
                                if !updates.is_empty() {
                                    let _ = tx.send((
                                        pane_id,
                                        ViewMessage::BadgesReady {
                                            parent: uri.clone(),
                                            updates,
                                        },
                                    ));
                                }
                            }
                        }
                    }
                    TaskRequest::ReadFile { pane_id, tag, uri } => {
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p.read(&uri).await.map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let _ = tx.send((pane_id, ViewMessage::VfsReadResult { tag, uri, result: res }));
                    }
                    TaskRequest::WriteFile {
                        pane_id,
                        tag,
                        uri,
                        data,
                    } => {
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p.write(&uri, &data).await.map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let _ = tx.send((pane_id, ViewMessage::VfsWriteResult { tag, uri, result: res }));
                    }
                    TaskRequest::CreateFile { pane_id, tag, uri } => {
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p
                                .create_file(&uri)
                                .await
                                .map(|_| format!("Created {}", uri.file_name().unwrap_or("")))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let _ = tx.send((pane_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::CreateDir { pane_id, tag, uri } => {
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p
                                .create_dir(&uri)
                                .await
                                .map(|_| format!("Created dir {}", uri.file_name().unwrap_or("")))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let _ = tx.send((pane_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::Remove { pane_id, tag, uri } => {
                        let res = match router.provider_for(&uri) {
                            Ok(p) => p
                                .remove(&uri)
                                .await
                                .map(|_| format!("Deleted {}", uri.file_name().unwrap_or("")))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let _ = tx.send((pane_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::Rename {
                        pane_id,
                        tag,
                        from,
                        to,
                    } => {
                        let res = match router.provider_for(&from) {
                            Ok(p) => p
                                .rename(&from, &to)
                                .await
                                .map(|_| format!("Renamed to {}", to.file_name().unwrap_or("")))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let _ = tx.send((pane_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::Copy {
                        pane_id,
                        tag,
                        from,
                        to,
                    } => {
                        let res = match router.provider_for(&from) {
                            Ok(p) => p
                                .copy(&from, &to)
                                .await
                                .map(|_| format!("Copied to {}", to.file_name().unwrap_or("")))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e.to_string()),
                        };
                        let _ = tx.send((pane_id, ViewMessage::VfsOpResult { tag, result: res }));
                    }
                    TaskRequest::RunFuture { pane_id, future } => {
                        let msg = future.await;
                        let _ = tx.send((pane_id, msg));
                    }
                }
            });
        }
    }

    // ---- Internal helpers ----

    fn run_keymap_step(&mut self, key: KeyStroke, focus_ctx: &KeyContext) -> Vec<TaskRequest> {
        match self.keymap.step(key, focus_ctx) {
            KeyDispatch::Matched(inv) => {
                self.which_key_hints = None;
                self.dispatch_action(inv)
            }
            KeyDispatch::Pending { prefix, hints } => {
                let p = prefix
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                let h = hints
                    .into_iter()
                    .map(|(k, d)| (k.to_string(), d))
                    .collect();
                self.which_key_hints = Some((p, h));
                Vec::new()
            }
            KeyDispatch::Unbound | KeyDispatch::NoMatch => {
                self.which_key_hints = None;
                Vec::new()
            }
        }
    }

    fn handle_overlay_key(&mut self, key: KeyStroke) -> Vec<TaskRequest> {
        enum OverlayAction {
            None,
            Close,
            Dispatch(ActionInvocation),
            OpenUriStr(String),
        }

        let mut next = OverlayAction::None;
        if let Some(ov) = self.overlay.as_mut() {
            match ov {
                ActiveOverlay::CommandPalette(cp) => match key.code {
                    KeyCode::Up => cp.move_selection(-1),
                    KeyCode::Down => cp.move_selection(1),
                    KeyCode::Tab => cp.move_selection(1),
                    _ => match cp.input.handle_key(key) {
                        EditRouteOutcome::Consumed => {
                            cp.selected = 0;
                        }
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
                ActiveOverlay::KeyInspector(ki) => match key.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') => {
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
                self.dispatch_action(inv)
            }
            OverlayAction::OpenUriStr(raw) => {
                self.overlay = None;
                let uri = if raw.contains("://") {
                    Uri::parse(&raw)
                } else {
                    Ok(Uri::file(raw))
                };
                match uri {
                    Ok(u) => self.open_uri_in_workspace(u, None, Some(Axis::Horizontal)),
                    Err(e) => {
                        self.status_message = Some((e, true));
                        Vec::new()
                    }
                }
            }
        }
    }

    fn handle_shell_action(&mut self, inv: ActionInvocation) -> Vec<TaskRequest> {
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
            universal::PANE_SPLIT_H => self.split_duplicate_active(Axis::Horizontal),
            universal::PANE_SPLIT_V => self.split_duplicate_active(Axis::Vertical),
            universal::PANE_CLOSE => {
                if let Some(ws) = self.workspace.as_mut()
                    && !ws.close_active() {
                        self.status_message = Some(("Cannot close last pane".into(), false));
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
            universal::THEME_CYCLE => {
                if !self.themes.is_empty() {
                    self.active_theme_idx = (self.active_theme_idx + 1) % self.themes.len();
                    self.status_message = Some((
                        format!("Theme: {}", self.active_theme().name),
                        false,
                    ));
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
            "state.inspect" => self.open_uri_in_workspace(Uri::state("/"), Some("miller".into()), Some(Axis::Horizontal)),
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
            let ids: Vec<PaneId> = ws.panes.keys().copied().collect();
            for pid in ids {
                let mut ctx = ViewCtx::new(pid, self.edit_scheme_id.clone());
                if let Some(view) = ws.panes.get_mut(&pid) {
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

    fn split_duplicate_active(&mut self, axis: Axis) -> Vec<TaskRequest> {
        let Some(uri) = self
            .workspace
            .as_ref()
            .and_then(|w| w.active_view())
            .map(|v| v.uri())
        else {
            return Vec::new();
        };
        self.open_uri_in_workspace(uri, None, Some(axis))
    }

    fn open_uri_in_workspace(
        &mut self,
        uri: Uri,
        preferred_view: Option<String>,
        split: Option<Axis>,
    ) -> Vec<TaskRequest> {
        let is_dir_hint = uri
            .as_file_path()
            .map(|p| p.is_dir())
            .or_else(|| (uri.scheme() == "state" && uri.path() == "/").then_some(true));
        let focus_id = self.alloc_focus_id();

        if let Some(axis) = split {
            let Some(new_id) = self.workspace.as_mut().map(|w| w.alloc_pane_id()) else {
                return Vec::new();
            };
            let mut ctx = ViewCtx::new(new_id, self.edit_scheme_id.clone());
            if let Some(view) =
                self.instantiate_view(uri, is_dir_hint, preferred_view.as_deref(), focus_id, &mut ctx)
            {
                if let Some(ws) = self.workspace.as_mut() {
                    ws.split_active(axis, new_id, view);
                }
                return self.process_view_commands(ctx.into_commands());
            }
        } else if let Some(pid) = self.workspace.as_ref().map(|w| w.active_pane) {
            let mut ctx = ViewCtx::new(pid, self.edit_scheme_id.clone());
            if let Some(view) =
                self.instantiate_view(uri, is_dir_hint, preferred_view.as_deref(), focus_id, &mut ctx)
            {
                if let Some(ws) = self.workspace.as_mut() {
                    ws.panes.insert(pid, view);
                }
                return self.process_view_commands(ctx.into_commands());
            }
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
                    split,
                } => {
                    tasks.extend(self.open_uri_in_workspace(uri, preferred_view, split));
                }
                ViewCommand::ReplacePaneUri {
                    pane_id,
                    uri,
                    preferred_view,
                } => {
                    let is_dir_hint = uri.as_file_path().map(|p| p.is_dir());
                    let focus_id = self.alloc_focus_id();
                    let mut ctx = ViewCtx::new(pane_id, self.edit_scheme_id.clone());
                    if let Some(view) = self.instantiate_view(
                        uri,
                        is_dir_hint,
                        preferred_view.as_deref(),
                        focus_id,
                        &mut ctx,
                    ) {
                        if let Some(ws) = self.workspace.as_mut() {
                            ws.panes.insert(pane_id, view);
                        }
                        tasks.extend(self.process_view_commands(ctx.into_commands()));
                    }
                }
                ViewCommand::SetStatus(msg) => self.status_message = Some((msg, false)),
                ViewCommand::SetError(msg) => self.status_message = Some((msg, true)),
                ViewCommand::EmitEvent(ev) => {
                    let mut collected = Vec::new();
                    if let Some(ws) = self.workspace.as_mut() {
                        let ids: Vec<PaneId> = ws.panes.keys().copied().collect();
                        for pid in ids {
                            let mut ctx = ViewCtx::new(pid, self.edit_scheme_id.clone());
                            if let Some(view) = ws.panes.get_mut(&pid) {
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
            && let Some(f) = self.view_factories.iter().find(|f| f.view_type() == pref) {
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
            let mut lines = Vec::new();
            let mut ids: Vec<PaneId> = ws.panes.keys().copied().collect();
            ids.sort_by_key(|p| p.0);
            for pid in ids {
                if let Some(v) = ws.panes.get(&pid) {
                    let marker = if pid == ws.active_pane { "*" } else { " " };
                    lines.push(format!(
                        "{marker} pane#{:<2}  [{:<8}]  {}  ({})",
                        pid.0,
                        v.view_type(),
                        v.uri(),
                        v.title()
                    ));
                }
            }
            guard.panes = lines.join("\n");
        }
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
            "active_theme = {}\nedit_scheme = {}",
            self.active_theme().name,
            self.edit_scheme_id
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
            (universal::PANE_SPLIT_H, "Split active pane horizontally (side-by-side)", "pane"),
            (universal::PANE_SPLIT_V, "Split active pane vertically (stacked)", "pane"),
            (universal::PANE_CLOSE, "Close active pane", "pane"),
            (universal::PANE_FOCUS_LEFT, "Focus pane to the left", "pane"),
            (universal::PANE_FOCUS_RIGHT, "Focus pane to the right", "pane"),
            (universal::PANE_FOCUS_UP, "Focus pane above", "pane"),
            (universal::PANE_FOCUS_DOWN, "Focus pane below", "pane"),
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

        // Protected Shell Escape Hatches (cannot be trapped by any plugin!)
        let mut shell = KeymapBuilder::new(BindingPriority::ShellProtected, "shell");
        shell
            .bind("global", "ctrl-q", universal::APP_QUIT)
            .bind("global", "alt-x", universal::CMD_PALETTE)
            .bind("global", "alt-h", universal::PANE_FOCUS_LEFT)
            .bind("global", "alt-l", universal::PANE_FOCUS_RIGHT)
            .bind("global", "alt-k", universal::PANE_FOCUS_UP)
            .bind("global", "alt-j", universal::PANE_FOCUS_DOWN);
        self.keymap.add_bindings(shell.into_bindings());

        // Universal Action Vocabulary (mode == 'normal' so text editing stays clean!)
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
            // Global Leader (`Space`) cross-plugin navigation & shell ergonomics
            .bind_labeled(
                "mode == 'normal'",
                "space w v",
                universal::PANE_SPLIT_H,
                Value::Null,
                Some("Split pane vertically (side-by-side)".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space w s",
                universal::PANE_SPLIT_V,
                Value::Null,
                Some("Split pane horizontally (stacked)".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space w q",
                universal::PANE_CLOSE,
                Value::Null,
                Some("Close active pane".into()),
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
                Some("Inspect live state:/// VFS".into()),
            )
            .bind_labeled(
                "mode == 'normal'",
                "space e m",
                "edit.switch_scheme:modern",
                Value::Null,
                Some("Edit scheme: Modern (CUA/micro)".into()),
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
}
