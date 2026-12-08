pub mod clipboard;
pub mod image_cache;
pub mod input;
pub mod renderer;
pub mod runner;
pub mod terminal;

pub use image_cache::ImageManager;
pub use renderer::{
    render_workspace, render_workspace_with_images, resolve_vertico_dock, ResolvedVerticoDock,
};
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

    #[test]
    fn image_manager_decodes_png_and_svg_and_suppresses_over_modal_overlays() {
        let tmp = std::env::temp_dir().join(format!("glyphst_tui_img_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        // Write a real 16x16 PNG image
        let png_path = tmp.join("sample.png");
        let img = image::RgbaImage::from_fn(16, 16, |x, y| {
            image::Rgba([(x * 16) as u8, (y * 16) as u8, 200, 255])
        });
        img.save(&png_path).unwrap();

        // Write a real SVG image
        let svg_path = tmp.join("vector.svg");
        std::fs::write(
            &svg_path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#89b4fa"/></svg>"##,
        )
        .unwrap();

        struct ImageView {
            uri: Uri,
            focus: FocusId,
        }
        impl PluginView for ImageView {
            fn view_type(&self) -> &'static str {
                "img_test"
            }
            fn title(&self) -> String {
                "Image Test".into()
            }
            fn uri(&self) -> Uri {
                self.uri.clone()
            }
            fn focus_id(&self) -> FocusId {
                self.focus
            }
            fn key_context(&self) -> KeyContext {
                KeyContext::new().with("view", "img_test").with("mode", "normal")
            }
            fn mode_badge(&self) -> (String, ThemeToken) {
                ("IMG".into(), ThemeToken::ModeNormal)
            }
            fn render(&self, _ctx: &RenderCtx) -> UiNode {
                UiNode::Image {
                    uri: self.uri.clone(),
                    caption: Some("preview".into()),
                    fallback: vec![vec![StyledSpan::plain("fallback text")]],
                    preload: Vec::new(),
                    bg: Some(ThemeToken::BgPanel.into()),
                    border: None,
                    title: None,
                }
            }
            fn handle_action(&mut self, _: &ActionInvocation, _: &mut ViewCtx) -> ActionResult {
                ActionResult::Ignored
            }
        }
        struct ImageFactory;
        impl ViewFactory for ImageFactory {
            fn view_type(&self) -> &'static str {
                "img_test"
            }
            fn supports_uri(&self, _: &Uri, _: Option<bool>) -> Option<u32> {
                Some(1)
            }
            fn create(&self, uri: Uri, focus: FocusId, _: &str, _: &mut ViewCtx) -> Box<dyn PluginView> {
                Box::new(ImageView { uri, focus })
            }
        }
        struct ImagePlugin;
        impl AppPlugin for ImagePlugin {
            fn id(&self) -> &'static str {
                "img_test"
            }
            fn build(&self, reg: &mut dyn PluginRegistrar) {
                reg.register_view_factory(Arc::new(ImageFactory));
            }
        }

        for (path, expected_meta) in [(&png_path, "16×16 · PNG"), (&svg_path, "32×32 · SVG")] {
            let mut app = GlyphstApp::new().add_plugins(ImagePlugin);
            app.bootstrap(Uri::file(path));
            let mut mgr = ImageManager::halfblocks_for_test();

            let backend = TestBackend::new(80, 24);
            let mut terminal = Terminal::new(backend).unwrap();
            let snap = app.render_snapshot(80, 24);
            terminal
                .draw(|f| {
                    render_workspace_with_images(f, &snap, Some(&mut mgr));
                })
                .unwrap();

            let buf_text: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(
                buf_text.contains(expected_meta),
                "expected caption '{expected_meta}' in rendered buffer"
            );
            // Halfblocks protocol emits '▀' or '▄' cells
            assert!(
                buf_text.contains('▀') || buf_text.contains('▄'),
                "expected halfblock glyphs for rendered image"
            );

            // When a modal overlay (JobManager) is open, image rendering is suppressed to fallback!
            app.handle_key(KeyStroke::parse("space").unwrap());
            app.handle_key(KeyStroke::char('j'));
            let snap_ov = app.render_snapshot(80, 24);
            assert!(snap_ov.overlay.is_some());
            terminal
                .draw(|f| {
                    render_workspace_with_images(f, &snap_ov, Some(&mut mgr));
                })
                .unwrap();
            let ov_text: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            assert!(ov_text.contains("fallback text"));
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn image_manager_debounces_fast_scroll_and_hits_cache_instantly() {
        use crate::image_cache::ImageLookup;
        use ratatui::layout::Size;
        use ratatui_image::picker::Picker;
        use std::time::{Duration, Instant};
        use tokio::sync::mpsc;

        let tmp = std::env::temp_dir().join(format!("glyphst_tui_debounce_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let p1 = tmp.join("one.png");
        let p2 = tmp.join("two.png");
        let p3 = tmp.join("three.png");
        for (i, p) in [&p1, &p2, &p3].iter().enumerate() {
            let img = image::RgbaImage::from_fn(12, 12, |_, _| {
                image::Rgba([40 * (i as u8 + 1), 120, 200, 255])
            });
            img.save(p).unwrap();
        }

        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut mgr = ImageManager::new(Picker::halfblocks(), Some(tx))
            .with_debounce(Duration::from_millis(90), Duration::from_millis(35));

        let size = Size::new(30, 12);
        let t0 = Instant::now();

        // 1. First idle hover on p1 starts at 0ms debounce (adaptive immediate-on-idle!) and queues p2 preload
        assert!(matches!(
            mgr.resolve_or_schedule(&Uri::file(&p1), size, &[Uri::file(&p2)], t0),
            ImageLookup::Loading
        ));
        assert!(mgr.poll_dispatch(t0));
        let msg1 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(msg1.key.uri, Uri::file(&p1));
        // Inserting p1 automatically kicks off proactive background preload for neighbor p2!
        mgr.insert_decoded(msg1, t0 + Duration::from_millis(5));
        let msg2 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(msg2.key.uri, Uri::file(&p2));
        mgr.insert_decoded(msg2, t0 + Duration::from_millis(10));

        // Stepping to p2 is now a 0ms INSTANT cache hit thanks to proactive preloading!
        assert!(matches!(
            mgr.resolve_or_schedule(&Uri::file(&p2), size, &[Uri::file(&p3)], t0 + Duration::from_millis(15)),
            ImageLookup::Ready {
                width: 12,
                height: 12,
                format: "PNG",
                ..
            }
        ));

        // 2. Rapid move to uncached p3 within `< 90ms` applies 35ms debounce!
        let t_rapid = t0 + Duration::from_millis(25);
        assert!(matches!(
            mgr.resolve_or_schedule(&Uri::file(&p3), size, &[], t_rapid),
            ImageLookup::Loading
        ));
        assert!(!mgr.poll_dispatch(t_rapid + Duration::from_millis(20)));
        assert!(mgr.poll_dispatch(t_rapid + Duration::from_millis(40)));
        let msg3 = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(msg3.key.uri, Uri::file(&p3));
        mgr.insert_decoded(msg3, t_rapid + Duration::from_millis(45));

        assert!(matches!(
            mgr.resolve_or_schedule(&Uri::file(&p3), size, &[], t_rapid + Duration::from_millis(50)),
            ImageLookup::Ready {
                width: 12,
                height: 12,
                format: "PNG",
                ..
            }
        ));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn editor_soft_wrap_preserves_left_gutter_on_continuation_lines() {
        use glyphst_sdk::{CursorShape, EditorRenderData};

        struct WrappedEdView {
            focus: FocusId,
        }
        impl PluginView for WrappedEdView {
            fn view_type(&self) -> &'static str {
                "ed_wrap_test"
            }
            fn title(&self) -> String {
                "Wrap".into()
            }
            fn uri(&self) -> Uri {
                Uri::file("/tmp/wrap.txt")
            }
            fn focus_id(&self) -> FocusId {
                self.focus
            }
            fn key_context(&self) -> KeyContext {
                KeyContext::new().with("view", "ed_wrap_test").with("mode", "insert")
            }
            fn mode_badge(&self) -> (String, ThemeToken) {
                ("EDIT".into(), ThemeToken::ModeModern)
            }
            fn render(&self, _ctx: &RenderCtx) -> UiNode {
                UiNode::TextEditor(EditorRenderData {
                    lines: vec![
                        "abcdefghij1234567890".into(),
                        "second".into(),
                    ],
                    scroll_row: 0,
                    scroll_col: 0,
                    cursor: (0, 14),
                    extra_cursors: Vec::new(),
                    cursor_shape: CursorShape::Bar,
                    selections: Vec::new(),
                    secondary_selection: None,
                    highlights: Vec::new(),
                    hints: Vec::new(),
                    gutter_marks: Vec::new(),
                    mode_label: "MODERN".into(),
                    mode_token: ThemeToken::ModeModern,
                    single_line: false,
                    show_line_numbers: true,
                    soft_wrap: true,
                    prompt: None,
                    placeholder: None,
                    focused: true,
                })
            }
            fn handle_action(&mut self, _: &ActionInvocation, _: &mut ViewCtx) -> ActionResult {
                ActionResult::Ignored
            }
        }
        struct WrappedEdFactory;
        impl ViewFactory for WrappedEdFactory {
            fn view_type(&self) -> &'static str {
                "ed_wrap_test"
            }
            fn supports_uri(&self, _: &Uri, _: Option<bool>) -> Option<u32> {
                Some(1)
            }
            fn create(&self, _: Uri, focus: FocusId, _: &str, _: &mut ViewCtx) -> Box<dyn PluginView> {
                Box::new(WrappedEdView { focus })
            }
        }
        struct WrappedEdPlugin;
        impl AppPlugin for WrappedEdPlugin {
            fn id(&self) -> &'static str {
                "ed_wrap_test"
            }
            fn build(&self, reg: &mut dyn PluginRegistrar) {
                reg.register_view_factory(Arc::new(WrappedEdFactory));
            }
        }

        let mut app = GlyphstApp::new().add_plugins(WrappedEdPlugin);
        app.bootstrap(Uri::file("/tmp/wrap.txt"));
        // Width 17 => canonical gutter is 7 ("   1 │ "), text_width is 10.
        // Row 0 is the persistent Top Header Bar (`TopBarStyle::Always`), so editor lines start at row 1!
        let backend = TestBackend::new(17, 7);
        let mut terminal = Terminal::new(backend).unwrap();
        let snap = app.render_snapshot(17, 7);
        terminal
            .draw(|f| {
                render_workspace(f, &snap);
            })
            .unwrap();

        let row_str = |y: u16| -> String {
            (0..17)
                .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                .collect()
        };
        assert_eq!(row_str(1), "   1 │ abcdefghij");
        assert_eq!(row_str(2), "     ┆ 1234567890");
        assert_eq!(row_str(3), "   2 │ second    ");
    }
}
