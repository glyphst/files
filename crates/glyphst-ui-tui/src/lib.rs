pub mod clipboard;
pub mod image_cache;
pub mod input;
pub mod renderer;
pub mod runner;
pub mod terminal;

pub use image_cache::ImageManager;
pub use renderer::{
    render_workspace, render_workspace_with_images, resolve_vertico_dock, HitTestMap,
    RenderFrameMeta, ResolvedVerticoDock, ScrollRegionArea, WindowHitArea,
};
pub use runner::{run_tui, write_cwd_file, LaunchArgs, TuiExit};
pub use terminal::{
    append_error_log, default_crash_log_path, detect_terminal_caps, install_panic_hook,
};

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

    #[test]
    fn hit_test_map_resolves_top_bar_windows_regions_local_pos_vertico_and_modals() {
        use glyphst_core::ScrollTarget;
        use glyphst_sdk::{
            ContextMenuItem, ContextMenuSpec, MenuContext, WindowBorderStyle, WindowId,
        };

        struct RegionsView {
            focus: FocusId,
        }
        impl PluginView for RegionsView {
            fn view_type(&self) -> &'static str {
                "regions_test"
            }
            fn title(&self) -> String {
                "Regions".into()
            }
            fn uri(&self) -> Uri {
                Uri::file("/tmp")
            }
            fn focus_id(&self) -> FocusId {
                self.focus
            }
            fn key_context(&self) -> KeyContext {
                KeyContext::new().with("view", "regions_test").with("mode", "normal")
            }
            fn mode_badge(&self) -> (String, ThemeToken) {
                ("REG".into(), ThemeToken::ModeNormal)
            }
            fn render(&self, _: &RenderCtx) -> UiNode {
                UiNode::Split {
                    axis: glyphst_sdk::Axis::Horizontal,
                    ratios: vec![40, 60],
                    children: vec![
                        UiNode::RichText {
                            lines: vec![vec![StyledSpan::plain("left")]],
                            scroll_offset: 0,
                            wrap: false,
                            bg: None,
                            border: None,
                            title: None,
                        }
                        .with_scroll_id("left_pane"),
                        UiNode::RichText {
                            lines: vec![vec![StyledSpan::plain("right")]],
                            scroll_offset: 0,
                            wrap: false,
                            bg: None,
                            border: None,
                            title: None,
                        }
                        .with_scroll_id("right_pane"),
                    ],
                }
            }
            fn handle_action(&mut self, inv: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
                if inv.id.as_str() == glyphst_sdk::action::universal::CONTEXT_MENU_OPEN {
                    let items = (0..15)
                        .map(|i| {
                            ContextMenuItem::new(
                                format!("it_{i}"),
                                format!("Menu Item {i:02}"),
                                "noop",
                            )
                        })
                        .collect();
                    ctx.open_context_menu(
                        ContextMenuSpec {
                            title: "Long Menu".into(),
                            items,
                        },
                        MenuContext {
                            view_type: "regions_test".into(),
                            current_uri: Uri::file("/tmp"),
                            entry: None,
                            marked_count: 0,
                            extra: Default::default(),
                        },
                    );
                    return ActionResult::Handled;
                }
                ActionResult::Ignored
            }
        }
        struct RegionsFactory;
        impl ViewFactory for RegionsFactory {
            fn view_type(&self) -> &'static str {
                "regions_test"
            }
            fn supports_uri(&self, _: &Uri, _: Option<bool>) -> Option<u32> {
                Some(1)
            }
            fn create(&self, _: Uri, focus: FocusId, _: &str, _: &mut ViewCtx) -> Box<dyn PluginView> {
                Box::new(RegionsView { focus })
            }
        }
        struct RegionsPlugin;
        impl AppPlugin for RegionsPlugin {
            fn id(&self) -> &'static str {
                "regions_test"
            }
            fn build(&self, reg: &mut dyn PluginRegistrar) {
                reg.register_view_factory(Arc::new(RegionsFactory));
            }
        }

        let mut app = GlyphstApp::new()
            .chrome(glyphst_sdk::ShellChromeConfig {
                borders: WindowBorderStyle::MinimalDividers,
                ..Default::default()
            })
            .add_plugins(RegionsPlugin);
        app.bootstrap(Uri::file("/tmp"));

        let backend = TestBackend::new(100, 14);
        let mut terminal = Terminal::new(backend).unwrap();
        let snap = app.render_snapshot(100, 14);
        let mut meta = RenderFrameMeta::default();
        terminal
            .draw(|f| {
                meta = render_workspace(f, &snap);
            })
            .unwrap();

        // Row 0 is TopBar
        assert_eq!(meta.hit_map.resolve(10, 0), Some(ScrollTarget::TopBar));
        // Left sub-region inside window 1 (content starts at y = 1)
        assert_eq!(
            meta.hit_map.resolve(5, 3),
            Some(ScrollTarget::Window {
                window_id: WindowId(1),
                region_id: Some("left_pane".into()),
                local_pos: Some((5, 2)),
            })
        );
        // Right sub-region inside window 1
        assert_eq!(
            meta.hit_map.resolve(80, 3),
            Some(ScrollTarget::Window {
                window_id: WindowId(1),
                region_id: Some("right_pane".into()),
                local_pos: Some((80, 2)),
            })
        );

        // Open Vertico Command Palette -> bottom area resolves to Vertico!
        app.handle_key(KeyStroke::parse("alt-x").unwrap());
        let snap_v = app.render_snapshot(100, 14);
        terminal
            .draw(|f| {
                meta = render_workspace(f, &snap_v);
            })
            .unwrap();
        assert_eq!(meta.hit_map.resolve(10, 12), Some(ScrollTarget::Vertico));
        app.handle_key(KeyStroke::parse("esc").unwrap());

        // Open long ContextMenu (15 items inside 14-row viewport) -> traps scroll & scrolls visually!
        app.handle_key(KeyStroke::parse("alt-enter").unwrap());
        for _ in 0..14 {
            app.handle_scroll(
                ScrollTarget::ModalOverlay,
                glyphst_sdk::ScrollEvent::new(
                    glyphst_sdk::ScrollDirection::Down,
                    glyphst_sdk::KeyModifiers::NONE,
                ),
            );
        }
        let snap_cm = app.render_snapshot(100, 14);
        terminal
            .draw(|f| {
                meta = render_workspace(f, &snap_cm);
            })
            .unwrap();
        assert_eq!(meta.hit_map.resolve(0, 0), Some(ScrollTarget::ModalOverlay));
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            screen.contains("Menu Item 14"),
            "scrolled context menu must bring bottom item 14 into view!\n{screen}"
        );
    }

    #[test]
    fn launch_args_parses_cwd_file_resume_and_writes_raw_path_without_newline() {
        let args: Vec<String> = vec![
            "--stock".into(),
            "--cwd-file".into(),
            "/tmp/my cwd.txt".into(),
            "/var/tmp".into(),
        ];
        let parsed = LaunchArgs::parse(&args).unwrap();
        assert_eq!(parsed.cwd_file, Some(std::path::PathBuf::from("/tmp/my cwd.txt")));
        assert_eq!(parsed.start_arg.as_deref(), Some("/var/tmp"));

        let eq_args: Vec<String> = vec![
            "--cwd-file=/tmp/eq.txt".into(),
            "--resume=/tmp/snap.json".into(),
        ];
        let parsed_eq = LaunchArgs::parse(&eq_args).unwrap();
        assert_eq!(parsed_eq.cwd_file, Some(std::path::PathBuf::from("/tmp/eq.txt")));
        assert_eq!(parsed_eq.resume_path, Some(std::path::PathBuf::from("/tmp/snap.json")));

        assert!(LaunchArgs::parse(&["--cwd-file".into()]).is_err());
        assert!(LaunchArgs::parse(&["--cwd-file=".into()]).is_err());

        let tmp = std::env::temp_dir().join(format!("glyphst_cwd_write_{}", std::process::id()));
        let target_dir = std::path::PathBuf::from("/tmp/dir with spaces");
        write_cwd_file(&tmp, &target_dir).unwrap();
        let raw = std::fs::read(&tmp).unwrap();
        assert_eq!(raw, b"/tmp/dir with spaces");
        assert!(!raw.ends_with(b"\n"), "Yazi --cwd-file protocol must NOT append a newline");
        let _ = std::fs::remove_file(&tmp);
    }
}
