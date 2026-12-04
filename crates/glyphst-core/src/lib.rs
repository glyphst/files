pub mod app;
pub mod jobs;
pub mod keymap;
pub mod overlay;
pub mod vfs;
pub mod workspace;

pub use app::{GlyphstApp, StatusBarRenderData, WindowRenderSnapshot, WorkspaceRenderSnapshot};
pub use jobs::JobManager;
pub use keymap::{KeyDispatch, KeymapConflict, KeymapEngine, ResolvedBinding};
pub use overlay::OverlayRenderData;
pub use vfs::{AppIntrospection, AppStateProvider, LocalFsProvider, VfsRouter};
pub use workspace::{
    AxisSerializable, BufferInfo, BufferSnapshot, SessionSnapshot, SplitNode, WindowState,
    Workspace,
};

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{
        ActionInvocation, ActionResult, AppPlugin, FocusId, KeyContext, KeyStroke, OpenTarget,
        PluginRegistrar, PluginView, RenderCtx, ThemeToken, UiNode, Uri, ViewCtx, ViewFactory,
    };
    use std::sync::Arc;

    struct DummyView {
        uri: Uri,
        focus: FocusId,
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
        fn render(&self, _ctx: &RenderCtx) -> UiNode {
            UiNode::Empty
        }
        fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
            if action.id.as_str() == "dummy.open_child" {
                ctx.open_uri(Uri::state("jobs"), Some("dummy".into()), OpenTarget::SameWindow);
                ActionResult::Handled
            } else {
                ActionResult::Ignored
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
            Box::new(DummyView { uri, focus: focus_id })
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
    fn emacs_buffer_stack_window_zoom_and_close_preserves_buffers() {
        let mut app = GlyphstApp::new().add_plugins(DummyPlugin);
        app.bootstrap(Uri::state("/"));
        assert_eq!(app.workspace().unwrap().windows.len(), 1);
        assert_eq!(app.workspace().unwrap().buffers.len(), 1);

        // Open a second buffer ON TOP of the first buffer in the SAME window!
        app.dispatch_action(
            ActionInvocation::new("dummy.open_child"),
            std::time::Instant::now(),
        );
        assert_eq!(app.workspace().unwrap().windows.len(), 1);
        assert_eq!(app.workspace().unwrap().buffers.len(), 2);
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri(),
            Uri::state("jobs")
        );

        // Pop back with protected Alt-[ returns cleanly to original buffer!
        app.handle_key(KeyStroke::parse("alt-[").unwrap());
        assert_eq!(
            app.workspace().unwrap().active_view().unwrap().uri(),
            Uri::state("/")
        );

        // Split side-by-side with protected Alt-v, zoom with Alt-z, close window with Alt-q
        app.handle_key(KeyStroke::parse("alt-v").unwrap());
        assert_eq!(app.workspace().unwrap().windows.len(), 2);
        app.handle_key(KeyStroke::parse("alt-z").unwrap());
        assert!(app.workspace().unwrap().zoomed_window.is_some());
        app.handle_key(KeyStroke::parse("alt-q").unwrap());
        assert_eq!(app.workspace().unwrap().windows.len(), 1);
        // Closing window keeps live buffers intact (Emacs delete-window)!
        assert!(app.workspace().unwrap().buffers.len() >= 2);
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

    #[tokio::test]
    async fn state_vfs_exposes_buffers_windows_and_jobs() {
        let mut app = GlyphstApp::new().add_plugins(DummyPlugin);
        app.bootstrap(Uri::state("/"));
        let router = app.vfs_router();
        let provider = router.provider_for(&Uri::state("/")).unwrap();

        let entries = provider.list(&Uri::state("/")).await.unwrap();
        assert!(entries.iter().any(|e| e.name == "buffers"));
        assert!(entries.iter().any(|e| e.name == "windows"));
        assert!(entries.iter().any(|e| e.name == "jobs"));

        let bufs = String::from_utf8(provider.read(&Uri::state("buffers")).await.unwrap()).unwrap();
        assert!(bufs.contains("buf#1"));
    }
}
