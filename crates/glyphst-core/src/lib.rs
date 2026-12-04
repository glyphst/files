pub mod app;
pub mod ipc;
pub mod jobs;
pub mod keymap;
pub mod overlay;
pub mod reload;
pub mod vfs;
pub mod workspace;

pub use app::{GlyphstApp, StatusBarRenderData, WindowRenderSnapshot, WorkspaceRenderSnapshot};
pub use ipc::{default_runtime_dir, discover_instance_dir, IpcRequest, IpcServerHandle};
pub use jobs::JobManager;
pub use keymap::{KeyDispatch, KeymapConflict, KeymapEngine, ResolvedBinding};
pub use overlay::{MinibufferRenderData, OverlayRenderData, VerticoRow};
pub use reload::{run_reload_build, ReloadBuildOutcome, ReloadConfig, ReloadExecRequest};
pub use vfs::{AppIntrospection, AppStateProvider, LocalFsProvider, ScratchFsProvider, VfsRouter};
pub use workspace::{
    AxisSerializable, BufferInfo, BufferSnapshot, SessionSnapshot, SplitNode, TabSnapshot,
    TabState, TabSummary, WindowState, Workspace,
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
        for scheme in ["modern", "helix", "emacs"] {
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
}
