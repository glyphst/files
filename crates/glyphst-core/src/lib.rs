pub mod app;
pub mod home_view;
pub mod ipc;
pub mod jobs;
pub mod keymap;
pub mod overlay;
pub mod reload;
pub mod vfs;
pub mod workspace;

pub use app::{
    GlyphstApp, HeaderAppPill, HeaderBarRenderData, ScrollTarget, StatusBarRenderData,
    WindowRenderSnapshot, WorkspaceRenderSnapshot,
};
pub use glyphst_edit::{EditScheme, MeowCommand, MeowConfig, MeowScheme, ThingSpec};
pub use ipc::{default_runtime_dir, discover_instance_dir, IpcRequest, IpcServerHandle};
pub use jobs::JobManager;
pub use keymap::{KeyDispatch, KeymapConflict, KeymapEngine, ResolvedBinding};
pub use overlay::{MinibufferRenderData, OverlayRenderData, VerticoRow};
pub use reload::{
    compute_config_fingerprint, default_build_stamp_path, default_cache_dir,
    default_cache_target_dir, read_build_stamp, resolve_cache_dir, run_reload_build,
    write_build_stamp, ConfigBuildStamp, ReloadBuildOutcome, ReloadConfig, ReloadExecRequest,
};
pub use vfs::{AppIntrospection, AppStateProvider, LocalFsProvider, ScratchFsProvider, VfsRouter};
pub use workspace::{
    split_two_lengths, AxisSerializable, BufferInfo, BufferSnapshot, SessionSnapshot, SplitNode,
    TabSnapshot, TabState, TabSummary, WindowState, Workspace,
};

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{
        ActionInvocation, ActionResult, AppPlugin, FocusId, KeyContext, KeyStroke, OpenTarget,
        PluginRegistrar, PluginView, RenderCtx, ThemeToken, UiNode, Uri, ViewCtx, ViewFactory,
    };
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;
    use tokio::sync::mpsc;

    struct DummyView {
        uri: Uri,
        focus: FocusId,
        dirty_text: Option<String>,
    }

    impl PluginView for DummyView {
        fn view_type(&self) -> &'static str {
            "dummy"
        }
        fn title(&self) -> String {
            format!("Dummy({})", self.uri.path())
        }
        fn uri(&self) -> Uri {
            self.uri.clone()
        }
        fn focus_id(&self) -> FocusId {
            self.focus
        }
        fn key_context(&self) -> KeyContext {
            KeyContext::new()
                .with("view", "dummy")
                .with("mode", "normal")
        }
        fn mode_badge(&self) -> (String, ThemeToken) {
            ("DUMMY".into(), ThemeToken::ModeNormal)
        }
        fn is_dirty(&self) -> bool {
            self.dirty_text.is_some()
        }
        fn export_dirty_content(&self) -> Option<String> {
            self.dirty_text.clone()
        }
        fn restore_dirty_content(&mut self, content: String) {
            self.dirty_text = Some(content);
        }
        fn render(&self, _ctx: &RenderCtx) -> UiNode {
            UiNode::Empty
        }
        fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
            match action.id.as_str() {
                "dummy.open_child" => {
                    ctx.open_uri(Uri::state("jobs"), Some("dummy".into()), OpenTarget::SameWindow);
                    ActionResult::Handled
                }
                "dummy.make_dirty" => {
                    self.dirty_text = Some("unsaved content!".into());
                    ActionResult::Handled
                }
                _ => ActionResult::Ignored,
            }
        }
    }

    struct DummyFactory;
    impl ViewFactory for DummyFactory {
        fn view_type(&self) -> &'static str {
            "dummy"
        }
        fn supports_uri(&self, _uri: &Uri, _is_dir: Option<bool>) -> Option<u32> {
            Some(10)
        }
        fn create(
            &self,
            uri: Uri,
            focus_id: FocusId,
            _edit_scheme: &str,
            _ctx: &mut ViewCtx,
        ) -> Box<dyn PluginView> {
            Box::new(DummyView {
                uri,
                focus: focus_id,
                dirty_text: None,
            })
        }
    }

    struct DummyPlugin;
    impl AppPlugin for DummyPlugin {
        fn id(&self) -> &'static str {
            "dummy"
        }
        fn build(&self, reg: &mut dyn PluginRegistrar) {
            reg.register_view_factory(Arc::new(DummyFactory));
        }
    }

    #[test]
    fn minibuffer_vertico_ctrl_n_p_navigation_across_all_schemes() {
        for scheme in ["modern", "helix", "emacs", "meow"] {
            let mut app = GlyphstApp::new()
                .edit_scheme_id(scheme)
                .add_plugins(DummyPlugin);
            app.bootstrap(Uri::state("/"));

            // Open Command Palette via protected Alt-x
            app.handle_key(KeyStroke::parse("alt-x").unwrap());
            match app.render_snapshot(100, 30).minibuffer {
                MinibufferRenderData::Vertico { selected, total_count, .. } => {
                    assert_eq!(selected, 0, "{scheme}");
                    assert!(total_count > 5, "{scheme}");
                }
                other => panic!("expected Vertico minibuffer for {scheme}, got {other:?}"),
            }

            // Ctrl-n advances, Ctrl-p retreats!
            app.handle_key(KeyStroke::parse("ctrl-n").unwrap());
            app.handle_key(KeyStroke::parse("ctrl-n").unwrap());
            match app.render_snapshot(100, 30).minibuffer {
                MinibufferRenderData::Vertico { selected, .. } => assert_eq!(selected, 2, "{scheme}"),
                _ => panic!("expected Vertico"),
            }
            app.handle_key(KeyStroke::parse("ctrl-p").unwrap());
            match app.render_snapshot(100, 30).minibuffer {
                MinibufferRenderData::Vertico { selected, .. } => assert_eq!(selected, 1, "{scheme}"),
                _ => panic!("expected Vertico"),
            }

            // Ctrl-g cancels minibuffer cleanly!
            app.handle_key(KeyStroke::parse("ctrl-g").unwrap());
            assert!(matches!(
                app.render_snapshot(100, 30).minibuffer,
                MinibufferRenderData::Echo { .. }
            ));
        }
    }

    #[test]
    fn xmonad_resume_snapshot_preserves_dirty_buffers_and_window_stacks() {
        let mut app = GlyphstApp::new().add_plugins(DummyPlugin);
        app.bootstrap(Uri::state("/"));
        app.dispatch_action(ActionInvocation::new("dummy.make_dirty"), std::time::Instant::now());
        app.dispatch_action(ActionInvocation::new("dummy.open_child"), std::time::Instant::now());
        app.handle_key(KeyStroke::parse("alt-v").unwrap());

        let snap = app.snapshot().unwrap();
        let json = serde_json::to_string(&snap).unwrap();
        let parsed: SessionSnapshot = serde_json::from_str(&json).unwrap();

        let mut restored = GlyphstApp::new().add_plugins(DummyPlugin);
        restored.restore_snapshot(parsed);
        assert_eq!(restored.workspace().unwrap().active_windows().len(), 2);
        assert!(restored
            .workspace()
            .unwrap()
            .buffers
            .values()
            .any(|v| v.export_dirty_content().as_deref() == Some("unsaved content!")));
    }

    #[test]
    fn tabs_dirty_quit_guard_palette_shortcuts_and_searchable_key_inspector() {
        let mut app = GlyphstApp::new().add_plugins(DummyPlugin);
        app.bootstrap(Uri::state("/"));

        // Initially 1 tab (tab bar auto-hides when len == 1)
        assert_eq!(app.render_snapshot(100, 30).tabs.len(), 1);

        // Alt-t creates a 2nd independent tab; Alt-1 switches back to tab 1!
        app.handle_key(KeyStroke::parse("alt-t").unwrap());
        let snap2 = app.render_snapshot(100, 30);
        assert_eq!(snap2.tabs.len(), 2);
        assert!(snap2.tabs[1].active);

        app.handle_key(KeyStroke::parse("alt-1").unwrap());
        assert!(app.render_snapshot(100, 30).tabs[0].active);

        // Command Palette (`alt-x`) exposes active keybinding shortcuts on rows!
        app.handle_key(KeyStroke::parse("alt-x").unwrap());
        match app.render_snapshot(100, 30).minibuffer {
            MinibufferRenderData::Vertico { rows, .. } => {
                let split_row = rows
                    .iter()
                    .find(|r| r.primary == "pane.split_h")
                    .expect("pane.split_h in palette");
                assert!(
                    split_row.shortcut.as_deref() == Some("M-v"),
                    "expected M-v shortcut on pane.split_h, got {:?}",
                    split_row.shortcut
                );
            }
            other => panic!("expected Vertico, got {other:?}"),
        }
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // Searchable Key Inspector (`?` / `F1`) filters live and executes on `Enter`!
        let initial_theme = app.active_theme().name.clone();
        app.handle_key(KeyStroke::parse("f1").unwrap());
        for ch in "theme.cycle".chars() {
            app.handle_key(KeyStroke::char(ch));
        }
        match app.render_snapshot(100, 30).minibuffer {
            MinibufferRenderData::Vertico { rows, .. } => {
                assert!(!rows.is_empty());
                assert!(rows[0].primary.contains("theme.cycle"));
                assert!(!rows[0].primary_highlights.is_empty());
            }
            other => panic!("expected Vertico Key Inspector, got {other:?}"),
        }
        app.handle_key(KeyStroke::parse("enter").unwrap());
        assert_ne!(app.active_theme().name, initial_theme);

        // Dirty-buffer safety guard on `app.quit` (`Ctrl-q` is NO LONGER bound!)
        app.dispatch_action(
            ActionInvocation::new("dummy.make_dirty"),
            std::time::Instant::now(),
        );
        app.handle_key(KeyStroke::parse("ctrl-q").unwrap());
        assert!(!app.should_quit);

        app.dispatch_action(
            ActionInvocation::new(glyphst_sdk::action::universal::APP_QUIT),
            std::time::Instant::now(),
        );
        assert!(!app.should_quit, "app.quit must guard unsaved dirty buffers");

        // Force quit discards dirty edits cleanly
        app.dispatch_action(
            ActionInvocation::new(glyphst_sdk::action::universal::APP_FORCE_QUIT),
            std::time::Instant::now(),
        );
        assert!(app.should_quit);
    }

    #[tokio::test]
    async fn dual_socket_unix_ipc_command_query_and_event_stream() {
        let base = std::env::temp_dir().join(format!("glyphst_ipc_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (ipc_tx, mut ipc_rx) = mpsc::unbounded_channel();
        let server = IpcServerHandle::start(base.clone(), ipc_tx).unwrap();

        let mut app = GlyphstApp::new().add_plugins(DummyPlugin);
        app.set_ipc_event_sender(server.event_sender());
        app.bootstrap(Uri::state("/"));

        // Connect to `events.sock` first
        let ev_stream = UnixStream::connect(&server.events_sock).await.unwrap();
        let mut ev_reader = BufReader::new(ev_stream);

        // Send JSON-RPC `dispatch` (`theme.cycle`) over `cmd.sock`
        let mut cmd_stream = UnixStream::connect(&server.cmd_sock).await.unwrap();
        cmd_stream
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"dispatch\",\"params\":{\"action\":\"theme.cycle\"}}\n")
            .await
            .unwrap();

        // Kernel processes incoming IPC request
        let req = tokio::time::timeout(std::time::Duration::from_secs(2), ipc_rx.recv())
            .await
            .unwrap()
            .unwrap();
        app.handle_ipc_request(req);

        // Read JSON-RPC response on `cmd.sock`
        let mut cmd_reader = BufReader::new(cmd_stream);
        let mut resp_line = String::new();
        cmd_reader.read_line(&mut resp_line).await.unwrap();
        assert!(resp_line.contains("\"dispatched\":\"theme.cycle\""));

        // Read pushed `theme_changed` event on `events.sock`!
        let mut ev_line = String::new();
        tokio::time::timeout(std::time::Duration::from_secs(2), ev_reader.read_line(&mut ev_line))
            .await
            .unwrap()
            .unwrap();
        assert!(ev_line.contains("\"event\":\"theme_changed\""));

        drop(server);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn job_manager_tracks_progress_and_cancellation() {
        let jobs = JobManager::new();
        let (id, flag, _) = jobs.create_job("Copy big dir", "fs", true);
        assert_eq!(jobs.active_count(), 1);
        jobs.update_progress(id, Some(0.5), "50/100 files");
        assert!(!flag.is_cancelled());
        assert!(jobs.cancel(id));
        assert!(flag.is_cancelled());
        assert_eq!(jobs.active_count(), 0);
        jobs.clear_finished();
        assert!(jobs.list().is_empty());
    }

    #[test]
    fn top_bar_home_hub_reusable_tab_mirror_startup_hook_and_background_status_suppression() {
        use glyphst_sdk::{
            glyphs, ActionId, AppEntry, Badge, GlobalPluginHook, StyledSpan, ThemeToken,
        };
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        struct ReusableAppView(Uri, FocusId);
        impl PluginView for ReusableAppView {
            fn view_type(&self) -> &'static str {
                "reusable_app"
            }
            fn uri(&self) -> Uri {
                self.0.clone()
            }
            fn title(&self) -> String {
                "ReusableApp".into()
            }
            fn focus_id(&self) -> FocusId {
                self.1
            }
            fn key_context(&self) -> glyphst_sdk::KeyContext {
                glyphst_sdk::KeyContext::new()
                    .with("view", "reusable_app")
                    .with("mode", "normal")
            }
            fn mode_badge(&self) -> (String, ThemeToken) {
                ("APP".into(), ThemeToken::AccentPrimary)
            }
            fn render(&self, _ctx: &RenderCtx) -> UiNode {
                UiNode::RichText {
                    lines: vec![vec![StyledSpan::plain("Reusable App Body")]],
                    scroll_offset: 0,
                    wrap: false,
                    bg: None,
                    border: None,
                    title: None,
                }
            }
            fn handle_action(&mut self, _: &ActionInvocation, _: &mut ViewCtx) -> ActionResult {
                ActionResult::Ignored
            }
        }

        struct ReusableAppFactory;
        impl ViewFactory for ReusableAppFactory {
            fn view_type(&self) -> &'static str {
                "reusable_app"
            }
            fn reusable(&self) -> bool {
                true
            }
            fn supports_uri(&self, uri: &Uri, _: Option<bool>) -> Option<u32> {
                (uri.scheme() == "myapp").then_some(200)
            }
            fn create(&self, uri: Uri, focus_id: FocusId, _: &str, _: &mut ViewCtx) -> Box<dyn PluginView> {
                Box::new(ReusableAppView(uri, focus_id))
            }
        }

        struct LifecycleHook {
            started: Arc<AtomicBool>,
            ticked: Arc<AtomicBool>,
            due: Option<Instant>,
        }
        impl GlobalPluginHook for LifecycleHook {
            fn id(&self) -> &'static str {
                "lifecycle_test"
            }
            fn on_startup(&mut self, ctx: &mut ViewCtx) {
                self.started.store(true, Ordering::SeqCst);
                self.due = Some(Instant::now() + Duration::from_millis(50));
                // Background startup status must NOT pollute active view echo bar!
                ctx.set_status("NOISY STARTUP STATUS");
            }
            fn next_wakeup(&self) -> Option<Instant> {
                self.due
            }
            fn on_tick_ctx(&mut self, now: Instant, ctx: &mut ViewCtx) -> bool {
                if self.due.is_some_and(|d| now >= d) {
                    self.ticked.store(true, Ordering::SeqCst);
                    self.due = None;
                    ctx.set_status("NOISY BACKGROUND TICK");
                    return true;
                }
                false
            }
            fn app_entry(&self, _: Option<&Uri>, _: Option<&str>) -> Option<AppEntry> {
                Some(AppEntry {
                    id: "myapp".into(),
                    label: "MyApp".into(),
                    icon: glyphs::VIRTUAL,
                    accent: ThemeToken::AccentPrimary,
                    launch_action: ActionId::new("myapp.open"),
                    view_types: vec!["reusable_app".into()],
                    badge: Some(Badge::new("7", ThemeToken::StatusInfo)),
                    summary: "Test app".into(),
                    priority: 15,
                })
            }
            fn header_segment(&self, _: Option<&Uri>) -> Option<Badge> {
                Some(Badge::new("TrayOK", ThemeToken::StatusSuccess))
            }
            fn app_preview(&self, _: Option<&Uri>, _: u16, _: u16) -> Option<UiNode> {
                Some(UiNode::RichText {
                    lines: vec![vec![StyledSpan::plain("LIVE MYAPP PREVIEW")]],
                    scroll_offset: 0,
                    wrap: false,
                    bg: None,
                    border: None,
                    title: None,
                })
            }
        }

        struct LifecyclePlugin {
            started: Arc<AtomicBool>,
            ticked: Arc<AtomicBool>,
        }
        impl AppPlugin for LifecyclePlugin {
            fn id(&self) -> &'static str {
                "lifecycle_plugin"
            }
            fn build(&self, reg: &mut dyn PluginRegistrar) {
                reg.register_view_factory(Arc::new(ReusableAppFactory));
                reg.register_hook(Box::new(LifecycleHook {
                    started: self.started.clone(),
                    ticked: self.ticked.clone(),
                    due: None,
                }));
            }
        }

        let started = Arc::new(AtomicBool::new(false));
        let ticked = Arc::new(AtomicBool::new(false));
        let mut app = GlyphstApp::new()
            .add_plugins(DummyPlugin)
            .add_plugins(LifecyclePlugin {
                started: started.clone(),
                ticked: ticked.clone(),
            });

        // 1. `bootstrap()` invokes `on_startup`, and suppresses background startup status spam!
        let _ = app.bootstrap(Uri::new("myapp", "main", "/"));
        assert!(started.load(Ordering::SeqCst));
        let snap = app.render_snapshot(100, 30);
        assert!(
            matches!(snap.minibuffer, MinibufferRenderData::Echo { message: None, .. }),
            "background startup status must not spam active view echo bar"
        );
        assert!(snap.header_bar.apps.iter().any(|a| a.id == "myapp" && a.active));
        assert!(snap.header_bar.tray_badges.iter().any(|b| b.text == "TrayOK"));

        // 2. `tick()` fires `on_tick_ctx`, returns `(true, _)`, and suppresses background tick status!
        let (changed, _tasks) = app.tick(Instant::now() + Duration::from_secs(1));
        assert!(changed);
        assert!(ticked.load(Ordering::SeqCst));
        assert!(matches!(
            app.render_snapshot(100, 30).minibuffer,
            MinibufferRenderData::Echo { message: None, .. }
        ));

        // 3. `tab.new` (`M-t`) inside a reusable view mirrors split behavior (stays in `reusable_app`!).
        let _ = app.dispatch_action(
            ActionInvocation::new(glyphst_sdk::action::universal::TAB_NEW),
            Instant::now(),
        );
        assert_eq!(app.render_snapshot(100, 30).tabs.len(), 2);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "reusable_app"
        );

        // 4. `app.home` (`Space h` / `Alt-0`) opens the 3-column `home:///` App Hub!
        let _ = app.dispatch_action(
            ActionInvocation::new(glyphst_sdk::action::universal::APP_HOME),
            Instant::now(),
        );
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().view_type(),
            "home"
        );
        let home_snap = app.render_snapshot(120, 32);
        assert!(home_snap.header_bar.home_active);
    }

    #[test]
    fn meow_scheme_switching_space_leader_pending_hud_and_resume_snapshot() {
        use glyphst_edit::TextEditorState;
        use glyphst_sdk::EditTarget;

        struct EdDummyView {
            uri: Uri,
            focus: FocusId,
            editor: TextEditorState,
        }
        impl PluginView for EdDummyView {
            fn view_type(&self) -> &'static str {
                "ed_dummy"
            }
            fn title(&self) -> String {
                "ed_dummy".into()
            }
            fn uri(&self) -> Uri {
                self.uri.clone()
            }
            fn focus_id(&self) -> FocusId {
                self.focus
            }
            fn key_context(&self) -> KeyContext {
                KeyContext::new()
                    .with("view", "ed_dummy")
                    .with("mode", if self.editor.is_insert_like() { "insert" } else { "normal" })
            }
            fn mode_badge(&self) -> (String, ThemeToken) {
                (self.editor.mode_name().to_string(), self.editor.mode_token())
            }
            fn render(&self, ctx: &RenderCtx) -> UiNode {
                UiNode::TextEditor(self.editor.to_render_data(ctx.focused, Vec::new()))
            }
            fn handle_action(&mut self, _: &ActionInvocation, _: &mut ViewCtx) -> ActionResult {
                ActionResult::Ignored
            }
            fn on_event(&mut self, event: &glyphst_sdk::AppEvent, _: &mut ViewCtx) {
                if let glyphst_sdk::AppEvent::EditSchemeChanged { scheme_id } = event {
                    self.editor.switch_scheme_by_id(scheme_id);
                }
            }
            fn active_editor(&self) -> Option<&dyn EditTarget> {
                Some(&self.editor)
            }
            fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
                Some(&mut self.editor)
            }
        }
        struct EdDummyFactory;
        impl ViewFactory for EdDummyFactory {
            fn view_type(&self) -> &'static str {
                "ed_dummy"
            }
            fn supports_uri(&self, _: &Uri, _: Option<bool>) -> Option<u32> {
                Some(50)
            }
            fn create(
                &self,
                uri: Uri,
                focus_id: FocusId,
                edit_scheme: &str,
                _: &mut ViewCtx,
            ) -> Box<dyn PluginView> {
                Box::new(EdDummyView {
                    uri,
                    focus: focus_id,
                    editor: TextEditorState::multi_line("alpha beta gamma", edit_scheme),
                })
            }
        }
        struct EdDummyPlugin;
        impl AppPlugin for EdDummyPlugin {
            fn id(&self) -> &'static str {
                "ed_dummy"
            }
            fn build(&self, reg: &mut dyn PluginRegistrar) {
                reg.register_view_factory(Arc::new(EdDummyFactory));
            }
        }

        let mut app = GlyphstApp::new()
            .edit_scheme_id("meow")
            .add_plugins(EdDummyPlugin);
        app.bootstrap(Uri::file("/tmp/demo.rs"));
        assert_eq!(app.active_edit_scheme_id(), "meow");

        // 1. Pressing `f` in Meow Normal state surfaces `pending_hud()` in Echo Area!
        app.handle_key(KeyStroke::parse("f").unwrap());
        match app.render_snapshot(100, 30).minibuffer {
            MinibufferRenderData::Echo {
                pending_chord: Some(hud),
                ..
            } => assert!(hud.contains("meow: find char"), "unexpected HUD: {hud}"),
            other => panic!("expected Echo pending HUD, got {other:?}"),
        }
        // Cancel pending `f` with Esc
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // 2. Pressing `Space` in Meow Normal state bubbles cleanly to Shell Leader (`SPC-`)!
        app.handle_key(KeyStroke::parse("space").unwrap());
        match app.render_snapshot(100, 30).minibuffer {
            MinibufferRenderData::Echo {
                pending_chord: Some(chord),
                ..
            } => assert_eq!(chord, "SPC-"),
            other => panic!("expected SPC- pending chord, got {other:?}"),
        }
        // Switch scheme live via `space e h` then back via `space e w`!
        app.handle_key(KeyStroke::parse("e").unwrap());
        app.handle_key(KeyStroke::parse("h").unwrap());
        assert_eq!(app.active_edit_scheme_id(), "helix");

        app.handle_key(KeyStroke::parse("space").unwrap());
        app.handle_key(KeyStroke::parse("e").unwrap());
        app.handle_key(KeyStroke::parse("w").unwrap());
        assert_eq!(app.active_edit_scheme_id(), "meow");

        // 3. XMonad `--resume` snapshot preserves `"meow"`!
        let snap = app.snapshot().unwrap();
        assert_eq!(snap.edit_scheme, "meow");
        let mut resumed = GlyphstApp::new().add_plugins(EdDummyPlugin);
        resumed.restore_snapshot(snap);
        assert_eq!(resumed.active_edit_scheme_id(), "meow");
    }

    #[test]
    fn render_snapshot_passes_exact_split_pane_dimensions_to_render_ctx() {
        use std::sync::Mutex;

        struct SizeProbeView {
            uri: Uri,
            focus: FocusId,
            seen: Arc<Mutex<Vec<(u16, u16)>>>,
        }
        impl PluginView for SizeProbeView {
            fn view_type(&self) -> &'static str {
                "size_probe"
            }
            fn title(&self) -> String {
                "Probe".into()
            }
            fn uri(&self) -> Uri {
                self.uri.clone()
            }
            fn focus_id(&self) -> FocusId {
                self.focus
            }
            fn key_context(&self) -> KeyContext {
                KeyContext::new()
                    .with("view", "size_probe")
                    .with("mode", "normal")
            }
            fn mode_badge(&self) -> (String, ThemeToken) {
                ("PROBE".into(), ThemeToken::ModeNormal)
            }
            fn render(&self, ctx: &RenderCtx) -> UiNode {
                self.seen
                    .lock()
                    .unwrap()
                    .push((ctx.viewport_width, ctx.viewport_height));
                UiNode::Empty
            }
            fn handle_action(&mut self, _: &ActionInvocation, _: &mut ViewCtx) -> ActionResult {
                ActionResult::Ignored
            }
        }
        struct SizeProbeFactory(Arc<Mutex<Vec<(u16, u16)>>>);
        impl ViewFactory for SizeProbeFactory {
            fn view_type(&self) -> &'static str {
                "size_probe"
            }
            fn supports_uri(&self, _: &Uri, _: Option<bool>) -> Option<u32> {
                Some(100)
            }
            fn create(
                &self,
                uri: Uri,
                focus_id: FocusId,
                _: &str,
                _: &mut ViewCtx,
            ) -> Box<dyn PluginView> {
                Box::new(SizeProbeView {
                    uri,
                    focus: focus_id,
                    seen: self.0.clone(),
                })
            }
        }
        struct SizeProbePlugin(Arc<Mutex<Vec<(u16, u16)>>>);
        impl AppPlugin for SizeProbePlugin {
            fn id(&self) -> &'static str {
                "size_probe"
            }
            fn build(&self, reg: &mut dyn PluginRegistrar) {
                reg.register_view_factory(Arc::new(SizeProbeFactory(self.0.clone())));
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut app = GlyphstApp::new().add_plugins(SizeProbePlugin(seen.clone()));
        app.bootstrap(Uri::state("/"));

        // 1. Single pane in 100x30 (default chrome: TopBar=1, Minibuffer=1, PerWindow modeline=1 -> inner 100x27)
        let _ = app.render_snapshot(100, 30);
        assert_eq!(*seen.lock().unwrap(), vec![(100, 27)]);

        // 2. Side-by-side split (`alt-v` -> Horizontal with 1-col divider: 49 | 1 | 50, height 27)
        seen.lock().unwrap().clear();
        app.handle_key(KeyStroke::parse("alt-v").unwrap());
        let _ = app.render_snapshot(100, 30);
        let mut h_sizes = seen.lock().unwrap().clone();
        h_sizes.sort();
        assert_eq!(h_sizes, vec![(49, 27), (50, 27)]);

        // 3. Close split, then stacked vertical split (`alt-s` -> 28 main height split 14 / 14, minus 1 modeline each -> 13 / 13)
        app.handle_key(KeyStroke::parse("space").unwrap());
        app.handle_key(KeyStroke::char('w'));
        app.handle_key(KeyStroke::char('q'));
        seen.lock().unwrap().clear();
        app.handle_key(KeyStroke::parse("alt-s").unwrap());
        let _ = app.render_snapshot(100, 30);
        let mut v_sizes = seen.lock().unwrap().clone();
        v_sizes.sort();
        assert_eq!(v_sizes, vec![(100, 13), (100, 13)]);
    }

    #[test]
    fn theme_toggle_transparent_action_and_live_picker_group_navigation() {
        use glyphst_sdk::{
            ColorSpec, CompletionMatcher, LivePickerItem, LivePickerView, PickerDecision,
            PickerSession, ThemeToken,
        };

        struct GroupedSession;
        impl PickerSession for GroupedSession {
            fn id(&self) -> &'static str {
                "test.grouped"
            }
            fn prompt(&self) -> String {
                "Test: ".into()
            }
            fn placeholder(&self) -> String {
                String::new()
            }
            fn view(&self, _query: &str, _matcher: &dyn CompletionMatcher) -> LivePickerView {
                LivePickerView {
                    title: "Grouped".into(),
                    status_badge: None,
                    hint: None,
                    total_unfiltered: Some(5),
                    initial_selected: None,
                    items: vec![
                        LivePickerItem::new(0, "1:", "", "a1").with_group("a.rs"),
                        LivePickerItem::new(1, "2:", "", "a2").with_group("a.rs"),
                        LivePickerItem::new(2, "10:", "", "b1").with_group("b.rs"),
                        LivePickerItem::new(3, "20:", "", "b2").with_group("b.rs"),
                        LivePickerItem::new(4, "5:", "", "c1").with_group("c.rs"),
                    ],
                }
            }
            fn on_submit(
                &mut self,
                _q: &str,
                _sel: Option<&LivePickerItem>,
                _items: &[LivePickerItem],
            ) -> PickerDecision {
                PickerDecision::Cancel
            }
        }

        struct GroupedPlugin;
        impl AppPlugin for GroupedPlugin {
            fn id(&self) -> &'static str {
                "grouped_test"
            }
            fn build(&self, reg: &mut dyn PluginRegistrar) {
                reg.register_hook(Box::new(GroupedHook));
            }
        }
        struct GroupedHook;
        impl glyphst_sdk::GlobalPluginHook for GroupedHook {
            fn id(&self) -> &'static str {
                "grouped_test"
            }
            fn handle_action(
                &mut self,
                action: &ActionInvocation,
                gctx: &mut glyphst_sdk::GlobalActionCtx<'_>,
            ) -> ActionResult {
                if action.id.as_str() == "test.open_grouped" {
                    gctx.ctx.open_live_picker(Box::new(GroupedSession));
                    return ActionResult::Handled;
                }
                ActionResult::Ignored
            }
        }

        let mut app = GlyphstApp::new().add_plugins((DummyPlugin, GroupedPlugin));
        app.bootstrap(Uri::state("/"));

        // Built-in theme starts transparent (`BgCanvas == Reset`), toggle flips to opaque RGB and back.
        assert!(app.active_theme().is_transparent());
        assert_eq!(
            app.active_theme().resolve_core(ThemeToken::BgCanvas),
            ColorSpec::Reset
        );
        app.dispatch_action(
            ActionInvocation::new(glyphst_sdk::action::universal::THEME_TOGGLE_TRANSPARENT),
            std::time::Instant::now(),
        );
        assert!(!app.active_theme().is_transparent());
        assert!(matches!(
            app.active_theme().resolve_core(ThemeToken::BgCanvas),
            ColorSpec::Rgb(_, _, _)
        ));
        app.dispatch_action(
            ActionInvocation::new(glyphst_sdk::action::universal::THEME_TOGGLE_TRANSPARENT),
            std::time::Instant::now(),
        );
        assert!(app.active_theme().is_transparent());

        // Open grouped picker and verify `M-}` / `M-{` & `C-M-n` / `C-M-p` jump across groups!
        app.dispatch_action(
            ActionInvocation::new("test.open_grouped"),
            std::time::Instant::now(),
        );
        let sel = |app: &mut GlyphstApp| match app.render_snapshot(80, 24).minibuffer {
            MinibufferRenderData::Vertico { selected, .. } => selected,
            other => panic!("expected Vertico, got {other:?}"),
        };
        assert_eq!(sel(&mut app), 0);
        // Step inside group `a.rs` (`selected == 1`), then `M-}` jumps to `b.rs` (`selected == 2`)
        app.handle_key(KeyStroke::parse("ctrl-n").unwrap());
        assert_eq!(sel(&mut app), 1);
        app.handle_key(KeyStroke::new(
            glyphst_sdk::KeyCode::Char('}'),
            glyphst_sdk::KeyModifiers {
                alt: true,
                shift: true,
                ..Default::default()
            },
        ));
        assert_eq!(sel(&mut app), 2);
        // `C-M-n` jumps to `c.rs` (`selected == 4`), then wraps back to `a.rs` (`selected == 0`)
        app.handle_key(KeyStroke::parse("ctrl-alt-n").unwrap());
        assert_eq!(sel(&mut app), 4);
        app.handle_key(KeyStroke::parse("ctrl-alt-n").unwrap());
        assert_eq!(sel(&mut app), 0);
        // `M-{` wraps backwards to `c.rs` (`selected == 4`), `C-M-p` jumps to `b.rs` (`selected == 2`)
        app.handle_key(KeyStroke::new(
            glyphst_sdk::KeyCode::Char('{'),
            glyphst_sdk::KeyModifiers {
                alt: true,
                ..Default::default()
            },
        ));
        assert_eq!(sel(&mut app), 4);
        app.handle_key(KeyStroke::parse("ctrl-alt-p").unwrap());
        assert_eq!(sel(&mut app), 2);
    }

    #[tokio::test]
    async fn spawn_tasks_catches_panicking_vfs_task_and_delivers_error_message() {
        let app = GlyphstApp::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.spawn_tasks(
            vec![glyphst_sdk::TaskRequest::RunVfsTask {
                buffer_id: glyphst_sdk::BufferId(7),
                task: Box::new(|_vfs| {
                    Box::pin(async move {
                        panic!("boom inside background vfs task");
                    })
                }),
            }],
            &tx,
        );

        let (bid, msg) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("must not hang on panicking task")
            .expect("channel must receive panic error outcome");
        assert_eq!(bid, glyphst_sdk::BufferId(7));
        match msg {
            glyphst_sdk::ViewMessage::TaskOutcome(out) => {
                let err = out.error.expect("TaskOutcome must carry error string");
                assert!(
                    err.contains("boom inside background vfs task"),
                    "expected panic message in TaskOutcome error, got: {err}"
                );
            }
            _ => panic!("expected ViewMessage::TaskOutcome"),
        }
    }

    #[tokio::test]
    async fn local_fs_read_head_rejects_non_regular_files_without_blocking() {
        use glyphst_sdk::VfsProvider;

        let tmp = std::env::temp_dir().join(format!(
            "glyphst_core_read_head_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let reg = tmp.join("regular.txt");
        std::fs::write(&reg, "hello world").unwrap();

        let vfs = vfs::LocalFsProvider;
        let bytes = vfs.read_head(&Uri::file(&reg), 64).await.unwrap();
        assert_eq!(bytes, b"hello world");

        // Directory must return Err cleanly
        assert!(vfs.read_head(&Uri::file(&tmp), 64).await.is_err());

        // On Unix, a FIFO (named pipe) with no writer would block `File::open` forever if unchecked!
        #[cfg(unix)]
        {
            let fifo = tmp.join("test.fifo");
            let status = std::process::Command::new("mkfifo").arg(&fifo).status();
            if status.is_ok_and(|s| s.success()) {
                let res = tokio::time::timeout(
                    std::time::Duration::from_secs(1),
                    vfs.read_head(&Uri::file(&fifo), 64),
                )
                .await
                .expect("read_head on FIFO must return immediately instead of hanging");
                assert!(res.is_err(), "read_head on FIFO must return Err");
            }
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
