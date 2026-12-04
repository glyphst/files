pub mod app;
pub mod keymap;
pub mod overlay;
pub mod vfs;
pub mod workspace;

pub use app::{GlyphstApp, PaneRenderSnapshot, StatusBarRenderData, WorkspaceRenderSnapshot};
pub use keymap::{KeyDispatch, KeymapConflict, KeymapEngine, ResolvedBinding};
pub use overlay::OverlayRenderData;
pub use vfs::{AppIntrospection, AppStateProvider, LocalFsProvider, VfsRouter};
pub use workspace::{AxisSerializable, PaneSnapshot, SessionSnapshot, SplitNode, Workspace};

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{
        ActionInvocation, ActionResult, AppPlugin, FocusId, KeyContext, KeyStroke, PluginRegistrar,
        PluginView, RenderCtx, ThemeToken, UiNode, Uri, ViewCtx, ViewFactory,
    };
    use std::sync::Arc;

    struct DummyView {
        uri: Uri,
        focus: FocusId,
        handled: Vec<String>,
    }

    impl PluginView for DummyView {
        fn view_type(&self) -> &'static str {
            "dummy"
        }
        fn title(&self) -> String {
            "Dummy".into()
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
        fn handle_action(&mut self, action: &ActionInvocation, _ctx: &mut ViewCtx) -> ActionResult {
            if action.id.as_str() == "nav.down" {
                self.handled.push("nav.down".into());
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
            Box::new(DummyView {
                uri,
                focus: focus_id,
                handled: Vec::new(),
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
    fn focus_bubbling_splits_and_session_snapshot_roundtrip() {
        let mut app = GlyphstApp::new().add_plugins(DummyPlugin);
        app.bootstrap(Uri::state("/"));
        assert_eq!(app.workspace().unwrap().panes.len(), 1);

        // Leader `space w v` bubbles to Shell -> splits horizontally into 2 panes!
        app.handle_key(KeyStroke::parse("space").unwrap());
        app.handle_key(KeyStroke::parse("w").unwrap());
        app.handle_key(KeyStroke::parse("v").unwrap());
        assert_eq!(app.workspace().unwrap().panes.len(), 2);

        // Protected Shell Alt-h switches focus back to Pane 1
        let active_before = app.workspace().unwrap().active_pane;
        app.handle_key(KeyStroke::parse("alt-h").unwrap());
        assert_ne!(app.workspace().unwrap().active_pane, active_before);

        // Serializable snapshot for Phase D XMonad `--resume`
        let snap = app.snapshot().unwrap();
        let json = serde_json::to_string(&snap).unwrap();
        let restored: SessionSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.panes.len(), 2);
        assert_eq!(restored.edit_scheme, "modern");
    }

    #[tokio::test]
    async fn state_vfs_exposes_live_panes_and_keybindings() {
        let mut app = GlyphstApp::new().add_plugins(DummyPlugin);
        app.bootstrap(Uri::state("/"));
        let router = app.vfs_router();
        let provider = router.provider_for(&Uri::state("/")).unwrap();

        let entries = provider.list(&Uri::state("/")).await.unwrap();
        assert!(entries.iter().any(|e| e.name == "panes"));
        assert!(entries.iter().any(|e| e.name == "keybindings"));

        let panes_bytes = provider.read(&Uri::state("panes")).await.unwrap();
        let panes_txt = String::from_utf8(panes_bytes).unwrap();
        assert!(panes_txt.contains("pane#1"));
        assert!(panes_txt.contains("dummy"));
    }
}
