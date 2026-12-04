pub mod input;
pub mod renderer;
pub mod runner;
pub mod terminal;

pub use renderer::render_workspace;
pub use runner::{run_tui, TuiExit};
pub use terminal::detect_terminal_caps;

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_core::GlyphstApp;
    use glyphst_sdk::{
        ActionInvocation, ActionResult, AppPlugin, FocusId, KeyContext, KeyStroke, PluginRegistrar,
        PluginView, RenderCtx, StyledSpan, ThemeToken, UiNode, Uri, ViewCtx, ViewFactory,
    };
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::sync::Arc;

    struct SampleView {
        uri: Uri,
        focus: FocusId,
    }
    impl PluginView for SampleView {
        fn view_type(&self) -> &'static str {
            "sample"
        }
        fn title(&self) -> String {
            "Sample Pane".into()
        }
        fn uri(&self) -> Uri {
            self.uri.clone()
        }
        fn focus_id(&self) -> FocusId {
            self.focus
        }
        fn key_context(&self) -> KeyContext {
            KeyContext::new().with("view", "sample").with("mode", "normal")
        }
        fn mode_badge(&self) -> (String, ThemeToken) {
            ("SAMPLE".into(), ThemeToken::ModeNormal)
        }
        fn render(&self, _ctx: &RenderCtx) -> UiNode {
            UiNode::RichText {
                lines: vec![vec![StyledSpan::plain("Hello glyphst-files!")]],
                scroll_offset: 0,
                wrap: false,
                bg: None,
                border: None,
                title: None,
            }
        }
        fn handle_action(&mut self, _a: &ActionInvocation, _c: &mut ViewCtx) -> ActionResult {
            ActionResult::Ignored
        }
    }
    struct SampleFactory;
    impl ViewFactory for SampleFactory {
        fn view_type(&self) -> &'static str {
            "sample"
        }
        fn supports_uri(&self, _: &Uri, _: Option<bool>) -> Option<u32> {
            Some(1)
        }
        fn create(&self, uri: Uri, focus: FocusId, _: &str, _: &mut ViewCtx) -> Box<dyn PluginView> {
            Box::new(SampleView { uri, focus })
        }
    }
    struct SamplePlugin;
    impl AppPlugin for SamplePlugin {
        fn id(&self) -> &'static str {
            "sample"
        }
        fn build(&self, reg: &mut dyn PluginRegistrar) {
            reg.register_view_factory(Arc::new(SampleFactory));
        }
    }

    #[test]
    fn renders_workspace_per_window_mode_line_and_overlays_headlessly() {
        let mut app = GlyphstApp::new().add_plugins(SamplePlugin);
        app.bootstrap(Uri::state("/"));

        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let snap = app.render_snapshot(100, 24);
        terminal
            .draw(|f| {
                render_workspace(f, &snap);
            })
            .unwrap();

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Hello glyphst-files!"));
        assert!(rendered.contains("SAMPLE"));

        // Protected F1 opens Key Inspector from any mode!
        app.handle_key(KeyStroke::parse("f1").unwrap());
        let snap2 = app.render_snapshot(100, 24);
        terminal
            .draw(|f| {
                render_workspace(f, &snap2);
            })
            .unwrap();
        let rendered2: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered2.contains("Key Inspector"));

        // Close inspector, open Buffer Switcher via protected Alt-b
        app.handle_key(KeyStroke::parse("esc").unwrap());
        app.handle_key(KeyStroke::parse("alt-b").unwrap());
        let snap3 = app.render_snapshot(100, 24);
        terminal
            .draw(|f| {
                render_workspace(f, &snap3);
            })
            .unwrap();
        let rendered3: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered3.contains("Buffers"));
    }
}
