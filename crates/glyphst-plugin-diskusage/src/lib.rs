pub mod scanner;
pub mod tree;
pub mod view;

pub use scanner::{
    scan_directory_streaming, scan_directory_streaming_arc, scan_directory_sync, ScanOptions,
    ScanSnapshotMsg,
};
pub use tree::{
    format_bytes, format_count, DiskNode, DiskSortBy, DiskTree, DiskUsageCache, ExtensionBucket,
    LastScanSummary, NodeId, SizeMetric,
};
pub use view::{DiskLens, DiskUsageView};

use async_trait::async_trait;
use glyphst_sdk::{
    glyphs, ActionId, ActionInvocation, ActionMeta, ActionResult, AppEntry, AppPlugin, Badge,
    ContextMenuItem, FocusId, GlobalActionCtx, GlobalPluginHook, MetadataFetcher, OpenTarget,
    PluginRegistrar, PluginView, StyledSpan, ThemeToken, UiNode, Uri, ViewCtx, ViewFactory,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub mod actions {
    pub const OPEN: &str = "diskusage.open";
    pub const OPEN_SPLIT: &str = "diskusage.open_split";
    pub const OPEN_HOVERED: &str = "diskusage.open_hovered";
    pub const OPEN_HOME: &str = "diskusage.open_home";

    // In-view DiskUsageView actions
    pub const LENS_TREE: &str = "diskusage.lens_tree";
    pub const LENS_LARGEST: &str = "diskusage.lens_largest";
    pub const LENS_TYPES: &str = "diskusage.lens_types";
    pub const CYCLE_SORT: &str = "diskusage.cycle_sort";
    pub const TOGGLE_METRIC: &str = "diskusage.toggle_metric";
    pub const TOGGLE_SAME_FS: &str = "diskusage.toggle_same_fs";
    pub const TOGGLE_HIDDEN: &str = "diskusage.toggle_hidden";
    pub const VISUAL_SELECT: &str = "diskusage.visual_select";
    pub const OPEN_IN_FILES: &str = "diskusage.open_in_files";
    pub const CANCEL_SCAN: &str = "diskusage.cancel_scan";
}

/// Pure XMonad-Rust configuration for `DiskUsagePlugin`.
#[derive(Debug, Clone)]
pub struct DiskUsageConfig {
    /// Stay on the same filesystem (`-x` / `one-file-system`, default `true`).
    pub same_filesystem: bool,
    /// Include hidden dotfiles in views by default (default `true` so `.git` / `.cache` hogs are visible!).
    pub show_hidden: bool,
    /// Initial size accounting metric (`DiskUsage` allocated blocks vs `Apparent` byte size).
    pub default_metric: SizeMetric,
    /// Maximum number of entries listed in Lens 2 (`Largest Files`).
    pub largest_files_limit: usize,
    /// Attach zero-I/O cached directory size badges to `FilesView` for previously scanned directories.
    pub files_size_badges: bool,
}

impl Default for DiskUsageConfig {
    fn default() -> Self {
        Self {
            same_filesystem: true,
            show_hidden: true,
            default_metric: SizeMetric::DiskUsage,
            largest_files_limit: 500,
            files_size_badges: true,
        }
    }
}

/// Native 2-Pane Spatial Disk Usage Workbench plugin (`du:///path`).
#[derive(Debug, Clone, Default)]
pub struct DiskUsagePlugin {
    pub config: DiskUsageConfig,
}

impl DiskUsagePlugin {
    pub fn new(config: DiskUsageConfig) -> Self {
        Self { config }
    }

    pub fn same_filesystem(mut self, enabled: bool) -> Self {
        self.config.same_filesystem = enabled;
        self
    }

    pub fn show_hidden(mut self, show: bool) -> Self {
        self.config.show_hidden = show;
        self
    }

    pub fn default_metric(mut self, metric: SizeMetric) -> Self {
        self.config.default_metric = metric;
        self
    }

    pub fn largest_files_limit(mut self, limit: usize) -> Self {
        self.config.largest_files_limit = limit.max(20);
        self
    }

    pub fn files_size_badges(mut self, enabled: bool) -> Self {
        self.config.files_size_badges = enabled;
        self
    }
}

impl AppPlugin for DiskUsagePlugin {
    fn id(&self) -> &'static str {
        "diskusage"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        let config = Arc::new(self.config.clone());
        let cache = DiskUsageCache::default();

        reg.register_view_factory(Arc::new(DiskUsageViewFactory {
            config: config.clone(),
            cache: cache.clone(),
        }));

        if config.files_size_badges {
            reg.register_fetcher(Arc::new(DiskSizeMetadataFetcher {
                cache: cache.clone(),
            }));
        }

        reg.register_hook(Box::new(DiskUsageHook { cache }));

        let meta = [
            (
                actions::OPEN,
                "Disk Usage: analyze current directory in Spatial Disk Workbench",
                "diskusage",
            ),
            (
                actions::OPEN_SPLIT,
                "Disk Usage (Split): analyze current directory in side-by-side split",
                "diskusage",
            ),
            (
                actions::OPEN_HOVERED,
                "Disk Usage: analyze hovered directory (or current directory)",
                "diskusage",
            ),
            (
                actions::OPEN_HOME,
                "Disk Usage: analyze home directory (~)",
                "diskusage",
            ),
            (actions::LENS_TREE, "Disk Usage Lens: Folder Tree breakdown", "diskusage"),
            (
                actions::LENS_LARGEST,
                "Disk Usage Lens: Largest Files (Top Offenders)",
                "diskusage",
            ),
            (
                actions::LENS_TYPES,
                "Disk Usage Lens: Breakdown by File Extension / Type",
                "diskusage",
            ),
            (actions::CYCLE_SORT, "Disk Usage: cycle sort order", "diskusage"),
            (
                actions::TOGGLE_METRIC,
                "Disk Usage: toggle Disk Blocks vs Apparent Size",
                "diskusage",
            ),
            (
                actions::TOGGLE_SAME_FS,
                "Disk Usage: toggle same-filesystem filter & rescan",
                "diskusage",
            ),
            (actions::TOGGLE_HIDDEN, "Disk Usage: toggle hidden dotfiles", "diskusage"),
            (
                actions::VISUAL_SELECT,
                "Disk Usage: toggle Visual range selection",
                "diskusage",
            ),
            (
                actions::OPEN_IN_FILES,
                "Disk Usage: open hovered directory in Files or file in Editor",
                "diskusage",
            ),
            (actions::CANCEL_SCAN, "Disk Usage: cancel active scan", "diskusage"),
        ];
        for (id, desc, cat) in meta {
            reg.register_action(ActionMeta {
                id: ActionId::new(id),
                description: desc.into(),
                category: cat.into(),
            });
        }

        reg.register_keybindings(
            "diskusage",
            Box::new(|km| {
                km.bind_labeled(
                    "mode == 'normal'",
                    "space d u",
                    actions::OPEN,
                    Value::Null,
                    Some("Disk usage (current dir)".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space d v",
                    actions::OPEN_SPLIT,
                    Value::Null,
                    Some("Disk usage (split)".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space d h",
                    actions::OPEN_HOME,
                    Value::Null,
                    Some("Disk usage (home ~)".into()),
                )
                .bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "z u",
                    actions::OPEN_HOVERED,
                    Value::Null,
                    Some("Analyze disk usage".into()),
                )
                .bind("view == 'diskusage' && mode == 'normal'", "1", actions::LENS_TREE)
                .bind("view == 'diskusage' && mode == 'normal'", "2", actions::LENS_LARGEST)
                .bind("view == 'diskusage' && mode == 'normal'", "3", actions::LENS_TYPES)
                .bind("view == 'diskusage' && mode == 'normal'", ",", actions::CYCLE_SORT)
                .bind("view == 'diskusage' && mode == 'normal'", "a", actions::TOGGLE_METRIC)
                .bind("view == 'diskusage' && mode == 'normal'", "x", actions::TOGGLE_SAME_FS)
                .bind("view == 'diskusage' && mode == 'normal'", "H", actions::TOGGLE_HIDDEN)
                .bind("view == 'diskusage' && mode == 'normal'", "ctrl-h", actions::TOGGLE_HIDDEN)
                .bind("view == 'diskusage' && mode == 'normal'", "v", actions::VISUAL_SELECT)
                .bind("view == 'diskusage' && mode == 'normal'", "e", actions::OPEN_IN_FILES)
                .bind("view == 'diskusage' && mode == 'normal'", "c", actions::CANCEL_SCAN);
            }),
        );

        reg.register_context_menu_contributor(Box::new(|mctx| {
            if mctx.view_type != "files" || mctx.current_uri.scheme() != "file" {
                return Vec::new();
            }
            vec![
                ContextMenuItem::new(
                    "diskusage_here",
                    "Analyze Disk Usage Here",
                    actions::OPEN_HOVERED,
                )
                .key('u')
                .icon(glyphs::DISK),
            ]
        }));
    }
}

struct DiskUsageViewFactory {
    config: Arc<DiskUsageConfig>,
    cache: DiskUsageCache,
}

impl ViewFactory for DiskUsageViewFactory {
    fn view_type(&self) -> &'static str {
        "diskusage"
    }

    fn reusable(&self) -> bool {
        true
    }

    fn supports_uri(&self, uri: &Uri, _is_dir_hint: Option<bool>) -> Option<u32> {
        (uri.scheme() == "du").then_some(250)
    }

    fn create(
        &self,
        uri: Uri,
        focus_id: FocusId,
        edit_scheme: &str,
        ctx: &mut ViewCtx,
    ) -> Box<dyn PluginView> {
        let path = PathBuf::from(uri.path());
        let root = if path.is_dir() {
            path
        } else {
            path.parent()
                .map(Path::to_path_buf)
                .filter(|p| p.is_dir())
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from("/"))
        };
        Box::new(DiskUsageView::new(
            root,
            focus_id,
            self.config.clone(),
            self.cache.clone(),
            edit_scheme,
            ctx,
        ))
    }
}

/// Zero-I/O metadata fetcher attaching cached directory sizes to `FilesView` for already-analyzed folders.
struct DiskSizeMetadataFetcher {
    cache: DiskUsageCache,
}

#[async_trait]
impl MetadataFetcher for DiskSizeMetadataFetcher {
    fn id(&self) -> &'static str {
        "diskusage.cached_size"
    }

    fn target_schemes(&self) -> &[&'static str] {
        &["file"]
    }

    async fn fetch_batch(&self, uris: &[Uri]) -> Vec<(Uri, Vec<Badge>)> {
        let mut out = Vec::new();
        for uri in uris {
            if let Some(p) = uri.as_file_path()
                && let Some(bytes) = self.cache.lookup_dir_disk_bytes(&p)
            {
                out.push((
                    uri.clone(),
                    vec![Badge::new(format_bytes(bytes), ThemeToken::FgMuted)],
                ));
            }
        }
        out
    }
}

struct DiskUsageHook {
    cache: DiskUsageCache,
}

impl GlobalPluginHook for DiskUsageHook {
    fn id(&self) -> &'static str {
        "diskusage"
    }

    fn handle_action(
        &mut self,
        action: &ActionInvocation,
        gctx: &mut GlobalActionCtx<'_>,
    ) -> ActionResult {
        let open_dir = |dir: PathBuf, target: OpenTarget, ctx: &mut ViewCtx| {
            let du_uri = Uri::new("du", "", dir.to_string_lossy().to_string());
            ctx.open_uri(du_uri, Some("diskusage".into()), target);
        };
        match action.id.as_str() {
            actions::OPEN => {
                let dir = resolve_target_dir(gctx.active_uri);
                open_dir(dir, OpenTarget::SameWindow, gctx.ctx);
                ActionResult::Handled
            }
            actions::OPEN_SPLIT => {
                let dir = resolve_target_dir(gctx.active_uri);
                open_dir(dir, OpenTarget::SplitHorizontal, gctx.ctx);
                ActionResult::Handled
            }
            actions::OPEN_HOVERED => {
                let dir = gctx
                    .active_hovered_uri
                    .and_then(|u| u.as_file_path())
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| resolve_target_dir(gctx.active_uri));
                open_dir(dir, OpenTarget::SameWindow, gctx.ctx);
                ActionResult::Handled
            }
            actions::OPEN_HOME => {
                let dir = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| resolve_target_dir(gctx.active_uri));
                open_dir(dir, OpenTarget::SameWindow, gctx.ctx);
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn app_entry(
        &self,
        _active_uri: Option<&Uri>,
        _active_view_type: Option<&str>,
    ) -> Option<AppEntry> {
        let active_scans = self.cache.active_scans();
        let badge = if active_scans > 0 {
            Some(Badge::new(format!("scan:{active_scans}"), ThemeToken::StatusWarning))
        } else {
            self.cache
                .last_summary()
                .map(|s| Badge::new(format_bytes(s.disk_bytes), ThemeToken::FgMuted))
        };
        Some(AppEntry {
            id: "diskusage".into(),
            label: "Disk".into(),
            icon: glyphs::DISK,
            accent: ThemeToken::StatusWarning,
            launch_action: ActionId::new(actions::OPEN),
            view_types: vec!["diskusage".into()],
            badge,
            summary: "Spatial disk usage workbench (Tree / Largest / Types)".into(),
            priority: 30,
        })
    }

    fn app_preview(&self, active_uri: Option<&Uri>, _width: u16, _height: u16) -> Option<UiNode> {
        let mut lines = Vec::new();
        if let Some(summary) = self.cache.last_summary() {
            lines.push(vec![
                StyledSpan::plain(format!(" Last Scan: {}", summary.root.display()))
                    .fg(ThemeToken::StatusWarning)
                    .bold(),
            ]);
            lines.push(vec![
                StyledSpan::plain(format!(
                    " {} disk · {} apparent · {} items",
                    format_bytes(summary.disk_bytes),
                    format_bytes(summary.apparent_bytes),
                    format_count(summary.total_items)
                ))
                .fg(ThemeToken::FgSecondary),
            ]);
            lines.push(Vec::new());
            for (name, sz, is_dir) in summary.top_children.iter().take(5) {
                let suffix = if *is_dir { "/" } else { "" };
                lines.push(vec![
                    StyledSpan::plain(format!(" {:>9}  ", format_bytes(*sz)))
                        .fg(ThemeToken::FgPrimary)
                        .bold(),
                    StyledSpan::plain(format!("{name}{suffix}")).fg(if *is_dir {
                        ThemeToken::AccentPrimary
                    } else {
                        ThemeToken::FgSecondary
                    }),
                ]);
            }
        } else {
            let target = resolve_target_dir(active_uri);
            lines.push(vec![
                StyledSpan::plain(" Spatial Disk Usage Analyzer")
                    .fg(ThemeToken::StatusWarning)
                    .bold(),
            ]);
            lines.push(vec![
                StyledSpan::plain(format!(" Target: {}", target.display()))
                    .fg(ThemeToken::FgSecondary),
            ]);
            lines.push(Vec::new());
            lines.push(vec![
                StyledSpan::plain(" • Non-blocking parallel streaming scan")
                    .fg(ThemeToken::FgMuted),
            ]);
            lines.push(vec![
                StyledSpan::plain(" • Lenses: Folder Tree · Largest Files · By Type")
                    .fg(ThemeToken::FgMuted),
            ]);
            lines.push(vec![
                StyledSpan::plain(" • Safe Trash / Delete with live byte reclamation")
                    .fg(ThemeToken::FgMuted),
            ]);
        }

        Some(UiNode::RichText {
            lines,
            scroll_offset: 0,
            wrap: true,
            bg: Some(ThemeToken::BgPanel.into()),
            border: None,
            title: None,
        })
    }
}

fn resolve_target_dir(active_uri: Option<&Uri>) -> PathBuf {
    if let Some(uri) = active_uri {
        if let Some(p) = uri.as_file_path() {
            if p.is_dir() {
                return p;
            }
            if let Some(parent) = p.parent()
                && parent.is_dir()
            {
                return parent.to_path_buf();
            }
        }
        if matches!(uri.scheme(), "du" | "term") {
            let p = PathBuf::from(uri.path());
            if p.is_dir() {
                return p;
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{BufferId, TerminalCaps, ViewMessage};

    #[test]
    fn scanner_handles_nested_dirs_hardlinks_symlinks_and_reclamation() {
        let tmp = std::env::temp_dir().join(format!("glyphst_du_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sub = tmp.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let big = sub.join("big.bin");
        let small = tmp.join("small.rs");
        std::fs::write(&big, vec![b'A'; 8192]).unwrap();
        std::fs::write(&small, "fn main() {}\n").unwrap();
        // Hardlink to big.bin — should NOT double-count!
        let _ = std::fs::hard_link(&big, tmp.join("big_hardlink.bin"));
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&sub, tmp.join("loop_link"));
        }

        let mut tree = scan_directory_sync(&tmp, true);
        let root_apparent = tree.node(tree.root()).unwrap().apparent_bytes;
        // Apparent bytes should include big.bin ONCE (8192) + small.rs (13) + dir metadata, NOT 16384+!
        assert!(root_apparent >= 8192 + 13);
        assert!(root_apparent < 16384);

        // Largest files & extension breakdown
        let largest = tree.largest_files(tree.root(), true, SizeMetric::Apparent, 10);
        assert!(!largest.is_empty());
        assert_eq!(largest[0].1, 8192);

        let exts = tree.breakdown_by_extension(tree.root(), true, SizeMetric::Apparent);
        assert!(exts.iter().any(|b| b.key == "bin" && b.bytes == 8192));
        assert!(exts.iter().any(|b| b.key == "rs" && b.bytes == 13));

        // Removing `big.bin` immediately reclaims 8192 bytes up to root!
        let big_id = largest[0].0;
        let before = tree.node(tree.root()).unwrap().apparent_bytes;
        assert!(tree.remove_node(big_id));
        let after = tree.node(tree.root()).unwrap().apparent_bytes;
        assert_eq!(before - after, 8192);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn disk_usage_view_switches_lenses_metrics_and_renders() {
        let tmp = std::env::temp_dir().join(format!("glyphst_du_view_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("assets")).unwrap();
        std::fs::write(tmp.join("assets/video.mp4"), vec![0u8; 4096]).unwrap();
        std::fs::write(tmp.join("notes.md"), "# notes\n").unwrap();

        let tree = scan_directory_sync(&tmp, true);
        let cache = DiskUsageCache::default();
        let cfg = Arc::new(DiskUsageConfig::default());
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        let mut view = DiskUsageView::new(
            tmp.clone(),
            FocusId(1),
            cfg,
            cache,
            "modern",
            &mut ctx,
        );
        // Deliver final snapshot directly
        view.on_message(
            ViewMessage::Custom(Box::new(ScanSnapshotMsg {
                generation: 1,
                target_node: None,
                tree: Arc::new(tree),
                scanned_items: 3,
                scanning: false,
                cancelled: false,
                elapsed_ms: 5,
            })),
            &mut ctx,
        );

        assert_eq!(view.mode_badge().0, "DISK·TREE");
        view.handle_action(&ActionInvocation::new(actions::LENS_LARGEST), &mut ctx);
        assert_eq!(view.mode_badge().0, "DISK·LARGEST");
        view.handle_action(&ActionInvocation::new(actions::LENS_TYPES), &mut ctx);
        assert_eq!(view.mode_badge().0, "DISK·TYPES");
        view.handle_action(&ActionInvocation::new(actions::TOGGLE_METRIC), &mut ctx);

        let rctx = glyphst_sdk::RenderCtx {
            window_id: glyphst_sdk::WindowId(1),
            buffer_id: BufferId(1),
            focused: true,
            viewport_width: 110,
            viewport_height: 30,
            terminal_caps: TerminalCaps::default(),
            chrome: glyphst_sdk::ShellChromeConfig::default(),
            clipboard: glyphst_sdk::FileClipboardState::default(),
        };
        let ui = view.render(&rctx);
        assert!(matches!(ui, UiNode::Container { .. }));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn largest_file_hints_match_full_scan_across_metrics_hidden_remove_and_replace() {
        let tmp = std::env::temp_dir().join(format!("glyphst_du_hints_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("a/sub")).unwrap();
        std::fs::create_dir_all(tmp.join(".hidden_dir")).unwrap();

        std::fs::write(tmp.join("a/sub/huge.BIN"), vec![b'X'; 32_768]).unwrap();
        std::fs::write(tmp.join("a/medium.bin"), vec![b'Y'; 12_288]).unwrap();
        std::fs::write(tmp.join("a/.dot_giant.log"), vec![b'Z'; 49_152]).unwrap();
        std::fs::write(tmp.join(".hidden_dir/secret.dat"), vec![b'S'; 65_536]).unwrap();
        std::fs::write(tmp.join("README"), vec![b'R'; 1024]).unwrap();

        let mut tree = scan_directory_sync(&tmp, true);

        let verify_all_hints = |t: &DiskTree| {
            for idx in 0..t.nodes.len() {
                let nid = NodeId(idx);
                if !t.is_attached(nid) {
                    continue;
                }
                for show_hidden in [false, true] {
                    for metric in [SizeMetric::DiskUsage, SizeMetric::Apparent] {
                        let hint = t.largest_file_in_subtree(nid, show_hidden, metric);
                        let top2 = t.largest_files(nid, show_hidden, metric, 2);
                        assert_eq!(
                            hint,
                            top2.first().copied(),
                            "O(1) hint mismatch for node {:?} (show_hidden={}, metric={:?})",
                            t.path_of(nid),
                            show_hidden,
                            metric
                        );
                    }
                }
            }
        };

        verify_all_hints(&tree);

        // Verify extension breakdown case-insensitivity and no-ext bucket
        let exts = tree.breakdown_by_extension(tree.root(), true, SizeMetric::Apparent);
        let bin_bucket = exts.iter().find(|b| b.key == "bin").expect("bin bucket");
        assert_eq!(bin_bucket.count, 2);
        assert_eq!(bin_bucket.bytes, 32_768 + 12_288);
        assert!(exts.iter().any(|b| b.key == "__none__" && b.bytes == 1024));

        // Remove the largest visible file (`huge.BIN`) -> ancestor hints must fall back to `medium.bin`!
        let huge_id = tree
            .find_node_by_path(&tmp.join("a/sub/huge.BIN"))
            .expect("huge.BIN node");
        assert!(tree.remove_node(huge_id));
        verify_all_hints(&tree);
        let vis_top = tree
            .largest_file_in_subtree(tree.root(), false, SizeMetric::Apparent)
            .expect("visible top after removing huge.BIN");
        assert_eq!(tree.path_of(vis_top.0), tmp.join("a/medium.bin"));

        // Remove `.hidden_dir` -> overall largest file must fall back to `.dot_giant.log`!
        let hidden_dir_id = tree
            .find_node_by_path(&tmp.join(".hidden_dir"))
            .expect(".hidden_dir node");
        assert!(tree.remove_node(hidden_dir_id));
        verify_all_hints(&tree);
        let all_top = tree
            .largest_file_in_subtree(tree.root(), true, SizeMetric::Apparent)
            .expect("all top after removing .hidden_dir");
        assert_eq!(tree.path_of(all_top.0), tmp.join("a/.dot_giant.log"));

        // Mutate `a/sub` on disk, scan subtree, replace_subtree -> hints must stay exact!
        std::fs::remove_file(tmp.join("a/sub/huge.BIN")).unwrap();
        std::fs::write(tmp.join("a/sub/replaced.iso"), vec![b'N'; 40_960]).unwrap();
        let sub_tree = scan_directory_sync(&tmp.join("a/sub"), true);
        let sub_id = tree.find_node_by_path(&tmp.join("a/sub")).unwrap();
        assert!(tree.replace_subtree(sub_id, &sub_tree));
        verify_all_hints(&tree);
        let vis_top2 = tree
            .largest_file_in_subtree(tree.root(), false, SizeMetric::Apparent)
            .expect("visible top after replace_subtree");
        assert_eq!(tree.path_of(vis_top2.0), tmp.join("a/sub/replaced.iso"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn disk_usage_view_safe_permanent_delete_handles_streaming_snapshots_and_zombies() {
        use glyphst_sdk::action::universal;
        use glyphst_sdk::{TaskRequest, ViewCommand};

        let tmp = std::env::temp_dir().join(format!("glyphst_du_del_safe_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir_a = tmp.join("dir_alpha");
        let dir_b = tmp.join("dir_beta");
        std::fs::create_dir_all(dir_a.join("child")).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join("child/heavy.bin"), vec![b'A'; 16_384]).unwrap();
        std::fs::write(dir_b.join("small.txt"), vec![b'B'; 2048]).unwrap();

        let tree1 = scan_directory_sync(&tmp, true);
        let cache = DiskUsageCache::default();
        let cfg = Arc::new(DiskUsageConfig::default());
        let mut init_ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        let mut view = DiskUsageView::new(
            tmp.clone(),
            FocusId(1),
            cfg,
            cache.clone(),
            "modern",
            &mut init_ctx,
        );

        // Deliver a streaming (still-scanning) snapshot
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_message(
            ViewMessage::Custom(Box::new(ScanSnapshotMsg {
                generation: 1,
                target_node: None,
                tree: Arc::new(tree1.clone()),
                scanned_items: 4,
                scanning: true,
                cancelled: false,
                elapsed_ms: 10,
            })),
            &mut ctx,
        );

        // Largest entry at index 0 is `dir_alpha`. Trigger permanent delete (`ITEM_DELETE`).
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        assert_eq!(
            view.handle_action(&ActionInvocation::new(universal::ITEM_DELETE), &mut ctx),
            ActionResult::Handled
        );
        assert!(view.active_editor().is_some(), "DeleteConfirm prompt must open");

        // While DeleteConfirm is open, simulate a new streaming snapshot arriving with different NodeIds!
        let mut shifted_tree = DiskTree::new(tmp.clone());
        let b_id = shifted_tree.add_child(NodeId(0), "dir_beta".into(), true, 0, 0, None);
        shifted_tree.add_child(b_id, "small.txt".into(), false, 2048, 2048, None);
        let a_id = shifted_tree.add_child(NodeId(0), "dir_alpha".into(), true, 0, 0, None);
        let c_id = shifted_tree.add_child(a_id, "child".into(), true, 0, 0, None);
        shifted_tree.add_child(c_id, "heavy.bin".into(), false, 16_384, 16_384, None);
        shifted_tree.roll_up_totals();

        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_message(
            ViewMessage::Custom(Box::new(ScanSnapshotMsg {
                generation: 1,
                target_node: None,
                tree: Arc::new(shifted_tree.clone()),
                scanned_items: 5,
                scanning: true,
                cancelled: false,
                elapsed_ms: 20,
            })),
            &mut ctx,
        );

        // Confirm permanent delete with "y" -> must queue Remove for `dir_alpha` (by PathBuf, NOT stale NodeId)!
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_editor_submitted("y".into(), &mut ctx);
        let cmds = ctx.into_commands();
        let remove_tags: Vec<(String, Uri)> = cmds
            .iter()
            .filter_map(|c| match c {
                ViewCommand::Task(TaskRequest::Remove { tag, uri, .. }) => {
                    Some((tag.clone(), uri.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(remove_tags.len(), 1);
        assert_eq!(remove_tags[0].1, Uri::file(&dir_a));
        assert!(cmds.iter().any(|c| matches!(
            c,
            ViewCommand::SetStatus(s) if s.contains("Deleting 1 item(s)")
        )));

        // Pressing ITEM_DELETE again on `dir_alpha` while delete is in flight must NOT queue duplicate Remove!
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.handle_action(&ActionInvocation::new(universal::ITEM_DELETE), &mut ctx);
        assert!(view.active_editor().is_none(), "in-flight target must not reopen DeleteConfirm");

        // User navigates INTO `dir_alpha` while background delete is finishing...
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.handle_action(&ActionInvocation::new(universal::NAV_RIGHT), &mut ctx);

        // Now VfsOpResult Ok arrives for `dir_alpha`!
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_message(
            ViewMessage::VfsOpResult {
                tag: remove_tags[0].0.clone(),
                result: Ok("removed".into()),
            },
            &mut ctx,
        );
        // Must recover `current_node` to root cleanly without panic and reflect only `dir_beta`!
        assert!(view
            .pane_status_right()
            .as_deref()
            .unwrap_or("")
            .ends_with("1/1"));

        // Even if the in-flight scanner later emits a snapshot that still contains `dir_alpha` (zombie),
        // it must be pruned automatically!
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        view.on_message(
            ViewMessage::Custom(Box::new(ScanSnapshotMsg {
                generation: 1,
                target_node: None,
                tree: Arc::new(shifted_tree),
                scanned_items: 5,
                scanning: false,
                cancelled: false,
                elapsed_ms: 30,
            })),
            &mut ctx,
        );
        assert!(
            view.pane_status_right().as_deref().unwrap_or("").ends_with("1/1"),
            "zombie deleted dir must be pruned from later snapshots, got {:?}",
            view.pane_status_right()
        );

        // Renders cleanly without panics
        let rctx = glyphst_sdk::RenderCtx {
            window_id: glyphst_sdk::WindowId(1),
            buffer_id: BufferId(1),
            focused: true,
            viewport_width: 100,
            viewport_height: 24,
            terminal_caps: TerminalCaps::default(),
            chrome: glyphst_sdk::ShellChromeConfig::default(),
            clipboard: glyphst_sdk::FileClipboardState::default(),
        };
        assert!(matches!(view.render(&rctx), UiNode::Container { .. }));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn disk_usage_view_scrolls_and_renders_bounded_viewport() {
        use glyphst_sdk::action::universal;

        let tmp = std::env::temp_dir().join(format!("glyphst_du_scroll_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let mut tree = DiskTree::new(tmp.clone());
        for i in 0..80u64 {
            let sz = (100 - i) * 1024;
            tree.add_child(NodeId(0), format!("file_{i:03}.dat"), false, sz, sz, None);
        }
        tree.roll_up_totals();

        let cache = DiskUsageCache::default();
        let cfg = Arc::new(DiskUsageConfig::default());
        let mut ctx = ViewCtx::new(BufferId(1), "modern".into(), TerminalCaps::default());
        let mut view = DiskUsageView::new(tmp.clone(), FocusId(1), cfg, cache, "modern", &mut ctx);
        view.on_message(
            ViewMessage::Custom(Box::new(ScanSnapshotMsg {
                generation: 1,
                target_node: None,
                tree: Arc::new(tree),
                scanned_items: 80,
                scanning: false,
                cancelled: false,
                elapsed_ms: 2,
            })),
            &mut ctx,
        );

        let rctx = glyphst_sdk::RenderCtx {
            window_id: glyphst_sdk::WindowId(1),
            buffer_id: BufferId(1),
            focused: true,
            viewport_width: 100,
            viewport_height: 13, // 3 header rows + 10 list rows
            terminal_caps: TerminalCaps::default(),
            chrome: glyphst_sdk::ShellChromeConfig::default(),
            clipboard: glyphst_sdk::FileClipboardState::default(),
        };

        let extract_list = |ui: UiNode| -> Vec<glyphst_sdk::ListRow> {
            match ui {
                UiNode::Container { children, .. } => match &children[1].node {
                    UiNode::Split { children, .. } => match children[0].unwrap_scroll_region() {
                        UiNode::VirtualList { items, .. } => items.clone(),
                        other => panic!("expected VirtualList, got {other:?}"),
                    },
                    other => panic!("expected Split, got {other:?}"),
                },
                other => panic!("expected Container, got {other:?}"),
            }
        };

        // Initial render only builds 10 visible rows (not 80!)
        let rows0 = extract_list(view.render(&rctx));
        assert_eq!(rows0.len(), 10);
        assert!(rows0[0].selected);

        // Move down 25 items -> selected row stays visible inside the 10-row viewport!
        for _ in 0..25 {
            view.handle_action(&ActionInvocation::new(universal::NAV_DOWN), &mut ctx);
        }
        let rows25 = extract_list(view.render(&rctx));
        assert_eq!(rows25.len(), 10);
        assert!(
            rows25.iter().any(|r| r.selected),
            "selected row at index 25 must remain visible after scrolling down"
        );
        assert!(
            rows25.last().unwrap().selected,
            "moving past viewport bottom should align selected item at the bottom of the window"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
