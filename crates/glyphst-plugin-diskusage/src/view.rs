use crate::scanner::{scan_directory_streaming_arc, ScanOptions, ScanSnapshotMsg};
use crate::tree::{
    format_bytes, format_count, DiskNode, DiskSortBy, DiskTree, DiskUsageCache, ExtensionBucket,
    NodeId, SizeMetric,
};
use crate::{actions, DiskUsageConfig};
use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, ActionInvocation, ActionResult, AppEvent, Axis, Badge, EditTarget, EditorRenderData,
    FocusId, KeyContext, LayoutSize, ListRow, OpenTarget, PluginView, RenderCtx, RowElement,
    RowMarkStyle, StyledSpan, TerminalCaps, ThemeToken, UiChild, UiNode, Uri, ViewCtx, ViewMessage,
};
use std::cell::{Cell, RefCell};
use std::cmp::{Ordering as CmpOrdering, Reverse};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskLens {
    Tree,
    LargestFiles,
    ByType,
}

impl DiskLens {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tree => "TREE",
            Self::LargestFiles => "LARGEST",
            Self::ByType => "TYPES",
        }
    }
}

#[derive(Debug, Clone)]
enum InlinePromptKind {
    Search,
    Filter,
    TrashConfirm { targets: Vec<(PathBuf, Uri, u64)> },
    DeleteConfirm { targets: Vec<(PathBuf, Uri, u64)> },
}

struct InlinePrompt {
    kind: InlinePromptKind,
    editor: TextEditorState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VisualMode {
    Select { anchor: usize },
}

struct FilePreviewMsg {
    generation: u64,
    uri: Uri,
    lines: Vec<String>,
}

#[derive(Debug, Clone)]
enum ExplorerRow {
    Node(NodeId),
    Extension(ExtensionBucket),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RowsCacheKey {
    tree_version: u64,
    current_node: NodeId,
    lens: DiskLens,
    drilled_ext: Option<String>,
    metric: SizeMetric,
    sort_by: DiskSortBy,
    show_hidden: bool,
    filter: String,
}

#[derive(Default)]
struct RowsCache {
    key: Option<RowsCacheKey>,
    rows: Vec<ExplorerRow>,
    max_row_bytes: u64,
}

fn cmp_name_ignore_case(a: &str, b: &str) -> CmpOrdering {
    if a.is_ascii() && b.is_ascii() {
        for (ba, bb) in a.bytes().zip(b.bytes()) {
            let ord = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
            if ord != CmpOrdering::Equal {
                return ord;
            }
        }
        a.len().cmp(&b.len())
    } else {
        a.to_lowercase().cmp(&b.to_lowercase())
    }
}

/// Remove paths that are nested inside another path in `paths` so batch deletes never fire
/// redundant/racy deletes for descendants of an already-targeted directory.
fn deduplicate_nested_paths(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths.sort_by(|a, b| {
        a.components()
            .count()
            .cmp(&b.components().count())
            .then_with(|| a.cmp(b))
    });
    paths.dedup();
    let mut kept: Vec<PathBuf> = Vec::with_capacity(paths.len());
    for p in paths {
        if !kept.iter().any(|anc| p.starts_with(anc)) {
            kept.push(p);
        }
    }
    kept
}

/// Reimagined 2-Pane Spatial Disk Usage Workbench (`du:///path`).
pub struct DiskUsageView {
    root_path: PathBuf,
    focus_id: FocusId,
    config: Arc<DiskUsageConfig>,
    cache: DiskUsageCache,
    edit_scheme: String,
    terminal_caps: TerminalCaps,

    tree: Arc<DiskTree>,
    tree_version: u64,
    current_node: NodeId,
    lens: DiskLens,
    drilled_ext: Option<String>,
    metric: SizeMetric,
    sort_by: DiskSortBy,
    same_filesystem: bool,
    show_hidden: bool,

    scanning: bool,
    cancelled: bool,
    scanned_items: u64,
    elapsed_ms: u64,
    scan_gen: u64,
    active_cancel: Option<glyphst_sdk::CancelFlag>,
    active_scan_target_path: Option<PathBuf>,
    snapshot_in_flight: Arc<AtomicBool>,
    deleted_paths_in_scan: HashSet<PathBuf>,

    selected_idx: usize,
    scroll_offset: Cell<usize>,
    last_list_height: Cell<usize>,
    inspector_scroll: usize,
    inspector_line_count: AtomicUsize,
    marked: HashSet<PathBuf>,
    visual_mode: Option<VisualMode>,
    filter_query: String,
    search_query: String,
    prompt: Option<InlinePrompt>,

    /// Cached computed rows & max row bytes for O(1) navigation/renders.
    rows_cache: RefCell<RowsCache>,

    /// Pending trash/delete ops keyed by VfsOpResult tag -> target path.
    pending_deletes: HashMap<String, PathBuf>,
    pending_delete_paths: HashSet<PathBuf>,
    delete_seq: u64,

    /// Async text snippet preview for hovered regular files in right-hand inspector.
    preview_gen: u64,
    preview_uri: Option<Uri>,
    preview_lines: Vec<String>,
}

impl DiskUsageView {
    pub fn new(
        root_path: PathBuf,
        focus_id: FocusId,
        config: Arc<DiskUsageConfig>,
        cache: DiskUsageCache,
        edit_scheme: &str,
        ctx: &mut ViewCtx,
    ) -> Self {
        let mut view = Self {
            root_path: root_path.clone(),
            focus_id,
            same_filesystem: config.same_filesystem,
            show_hidden: config.show_hidden,
            metric: config.default_metric,
            config,
            cache,
            edit_scheme: edit_scheme.to_string(),
            terminal_caps: ctx.terminal_caps.clone(),
            tree: Arc::new(DiskTree::new(root_path)),
            tree_version: 1,
            current_node: NodeId(0),
            lens: DiskLens::Tree,
            drilled_ext: None,
            sort_by: DiskSortBy::SizeDesc,
            scanning: false,
            cancelled: false,
            scanned_items: 0,
            elapsed_ms: 0,
            scan_gen: 0,
            active_cancel: None,
            active_scan_target_path: None,
            snapshot_in_flight: Arc::new(AtomicBool::new(false)),
            deleted_paths_in_scan: HashSet::new(),
            selected_idx: 0,
            scroll_offset: Cell::new(0),
            last_list_height: Cell::new(20),
            inspector_scroll: 0,
            inspector_line_count: AtomicUsize::new(0),
            marked: HashSet::new(),
            visual_mode: None,
            filter_query: String::new(),
            search_query: String::new(),
            prompt: None,
            rows_cache: RefCell::new(RowsCache::default()),
            pending_deletes: HashMap::new(),
            pending_delete_paths: HashSet::new(),
            delete_seq: 0,
            preview_gen: 0,
            preview_uri: None,
            preview_lines: Vec::new(),
        };
        view.start_scan(None, ctx);
        view
    }

    fn start_scan(&mut self, target_node: Option<NodeId>, ctx: &mut ViewCtx) {
        if let Some(prev) = self.active_cancel.take() {
            prev.cancel();
        }
        self.scan_gen = self.scan_gen.wrapping_add(1);
        let generation = self.scan_gen;
        let scan_root = target_node
            .map(|nid| self.tree.path_of(nid))
            .unwrap_or_else(|| self.root_path.clone());
        self.active_scan_target_path = target_node.map(|_| scan_root.clone());
        if target_node.is_none() {
            self.deleted_paths_in_scan.clear();
        }

        let in_flight = Arc::new(AtomicBool::new(false));
        self.snapshot_in_flight = Arc::clone(&in_flight);

        let opts = ScanOptions {
            same_filesystem: self.same_filesystem,
            publish_interval: Duration::from_millis(120),
        };
        let title = format!(
            "Disk usage: {}",
            scan_root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| scan_root.display().to_string())
        );

        let cache = self.cache.clone();
        self.scanning = true;
        self.cancelled = false;
        self.scanned_items = 0;
        cache.set_scanning_delta(1);

        let local_cancel = glyphst_sdk::CancelFlag::new();
        self.active_cancel = Some(local_cancel.clone());

        ctx.run_tracked_stream(
            title,
            "diskusage",
            true,
            Box::new(move |_jid, job_cancel, sender| {
                Box::pin(async move {
                    let combined = local_cancel;
                    let bridge_cancel = combined.clone();
                    let jcancel_poll = job_cancel.clone();
                    let watcher = tokio::spawn(async move {
                        while !bridge_cancel.is_cancelled() {
                            if jcancel_poll.is_cancelled() {
                                bridge_cancel.cancel();
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    });
                    let root_for_task = scan_root.clone();
                    let scan_cancel = combined.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        scan_directory_streaming_arc(
                            root_for_task,
                            generation,
                            target_node,
                            opts,
                            &scan_cancel,
                            Some(&sender),
                            Some(&in_flight),
                        )
                    })
                    .await;
                    combined.cancel();
                    watcher.abort();
                    cache.set_scanning_delta(-1);
                    match res {
                        Ok(tree) => {
                            if target_node.is_none() {
                                cache.record_tree(&tree);
                            }
                            let bytes = tree
                                .node(tree.root())
                                .map(|n| n.disk_bytes)
                                .unwrap_or(0);
                            Ok(Some(format!("Scanned {}", format_bytes(bytes))))
                        }
                        Err(e) => Err(format!("disk scan failed: {e}")),
                    }
                })
            }),
        );
    }

    fn effective_filter(&self) -> String {
        if let Some(ref p) = self.prompt
            && matches!(p.kind, InlinePromptKind::Filter)
        {
            return p.editor.doc.text().trim().to_ascii_lowercase();
        }
        self.filter_query.to_ascii_lowercase()
    }

    fn current_cache_key(&self) -> RowsCacheKey {
        RowsCacheKey {
            tree_version: self.tree_version,
            current_node: self.current_node,
            lens: self.lens,
            drilled_ext: self.drilled_ext.clone(),
            metric: self.metric,
            sort_by: self.sort_by,
            show_hidden: self.show_hidden,
            filter: self.effective_filter(),
        }
    }

    fn ensure_rows_cache(&self) {
        let key = self.current_cache_key();
        if self.rows_cache.borrow().key.as_ref() == Some(&key) {
            return;
        }
        let rows = self.compute_visible_rows(&key.filter);
        let max_row_bytes = rows
            .iter()
            .map(|r| match r {
                ExplorerRow::Node(nid) => self
                    .tree
                    .node(*nid)
                    .map(|n| n.bytes(self.metric))
                    .unwrap_or(0),
                ExplorerRow::Extension(b) => b.bytes,
            })
            .max()
            .unwrap_or(1)
            .max(1);
        let mut cache = self.rows_cache.borrow_mut();
        cache.key = Some(key);
        cache.rows = rows;
        cache.max_row_bytes = max_row_bytes;
    }

    fn compute_visible_rows(&self, filter: &str) -> Vec<ExplorerRow> {
        match self.lens {
            DiskLens::Tree => {
                let Some(cur) = self.tree.node(self.current_node) else {
                    return Vec::new();
                };
                let mut ids: Vec<NodeId> = cur
                    .children
                    .iter()
                    .copied()
                    .filter(|&cid| {
                        let Some(n) = self.tree.node(cid) else {
                            return false;
                        };
                        if !self.show_hidden && n.is_hidden {
                            return false;
                        }
                        if !filter.is_empty() && !n.name.to_ascii_lowercase().contains(filter) {
                            return false;
                        }
                        true
                    })
                    .collect();
                let metric = self.metric;
                let sort_by = self.sort_by;
                ids.sort_by(|&a, &b| {
                    let Some(na) = self.tree.node(a) else {
                        return CmpOrdering::Equal;
                    };
                    let Some(nb) = self.tree.node(b) else {
                        return CmpOrdering::Equal;
                    };
                    match sort_by {
                        DiskSortBy::SizeDesc => nb
                            .bytes(metric)
                            .cmp(&na.bytes(metric))
                            .then_with(|| cmp_name_ignore_case(&na.name, &nb.name)),
                        DiskSortBy::SizeAsc => na
                            .bytes(metric)
                            .cmp(&nb.bytes(metric))
                            .then_with(|| cmp_name_ignore_case(&na.name, &nb.name)),
                        DiskSortBy::ItemsDesc => nb
                            .total_items()
                            .cmp(&na.total_items())
                            .then_with(|| nb.bytes(metric).cmp(&na.bytes(metric))),
                        DiskSortBy::NameAsc => cmp_name_ignore_case(&na.name, &nb.name),
                        DiskSortBy::ModifiedDesc => nb
                            .modified_secs
                            .cmp(&na.modified_secs)
                            .then_with(|| nb.bytes(metric).cmp(&na.bytes(metric))),
                    }
                });
                ids.into_iter().map(ExplorerRow::Node).collect()
            }
            DiskLens::LargestFiles => {
                let files = self.tree.largest_files(
                    self.current_node,
                    self.show_hidden,
                    self.metric,
                    self.config.largest_files_limit,
                );
                files
                    .into_iter()
                    .filter(|(nid, _)| {
                        if filter.is_empty() {
                            return true;
                        }
                        self.tree
                            .relative_path_from(self.current_node, *nid)
                            .to_ascii_lowercase()
                            .contains(filter)
                    })
                    .map(|(nid, _)| ExplorerRow::Node(nid))
                    .collect()
            }
            DiskLens::ByType => {
                let buckets = self.tree.breakdown_by_extension(
                    self.current_node,
                    self.show_hidden,
                    self.metric,
                );
                if let Some(ref ext_key) = self.drilled_ext {
                    if let Some(bucket) = buckets.into_iter().find(|b| &b.key == ext_key) {
                        bucket
                            .node_ids
                            .into_iter()
                            .filter(|nid| {
                                if filter.is_empty() {
                                    return true;
                                }
                                self.tree
                                    .relative_path_from(self.current_node, *nid)
                                    .to_ascii_lowercase()
                                    .contains(filter)
                            })
                            .map(ExplorerRow::Node)
                            .collect()
                    } else {
                        Vec::new()
                    }
                } else {
                    buckets
                        .into_iter()
                        .filter(|b| {
                            filter.is_empty() || b.label.to_ascii_lowercase().contains(filter)
                        })
                        .map(ExplorerRow::Extension)
                        .collect()
                }
            }
        }
    }

    fn visible_row_count(&self) -> usize {
        self.ensure_rows_cache();
        self.rows_cache.borrow().rows.len()
    }

    fn hovered_row(&self) -> Option<ExplorerRow> {
        self.ensure_rows_cache();
        let cache = self.rows_cache.borrow();
        cache
            .rows
            .get(self.selected_idx.min(cache.rows.len().saturating_sub(1)))
            .cloned()
    }

    fn hovered_node_id(&self) -> Option<NodeId> {
        match self.hovered_row()? {
            ExplorerRow::Node(nid) => Some(nid),
            ExplorerRow::Extension(_) => None,
        }
    }

    fn sync_scroll_for_height(&self, total_rows: usize, list_height: usize) -> usize {
        let h = list_height.max(1);
        if total_rows == 0 {
            self.scroll_offset.set(0);
            return 0;
        }
        let sel = self.selected_idx.min(total_rows - 1);
        let mut off = self.scroll_offset.get().min(total_rows.saturating_sub(1));
        if sel < off {
            off = sel;
        } else if sel >= off + h {
            off = sel + 1 - h;
        }
        let max_off = total_rows.saturating_sub(h);
        off = off.min(max_off);
        self.scroll_offset.set(off);
        off
    }

    fn clamp_selection(&mut self) {
        let len = self.visible_row_count();
        if len == 0 {
            self.selected_idx = 0;
            self.scroll_offset.set(0);
            self.visual_mode = None;
        } else {
            self.selected_idx = self.selected_idx.min(len - 1);
            let h = self.last_list_height.get();
            self.sync_scroll_for_height(len, h);
        }
    }

    fn effective_marked_paths(&self) -> HashSet<PathBuf> {
        let mut set = self.marked.clone();
        if let Some(VisualMode::Select { anchor }) = self.visual_mode {
            self.ensure_rows_cache();
            let cache = self.rows_cache.borrow();
            let rows = &cache.rows;
            if !rows.is_empty() {
                let lo = anchor.min(self.selected_idx).min(rows.len() - 1);
                let hi = anchor.max(self.selected_idx).min(rows.len() - 1);
                for r in &rows[lo..=hi] {
                    if let ExplorerRow::Node(nid) = r {
                        set.insert(self.tree.path_of(*nid));
                    }
                }
            }
        }
        set
    }

    fn commit_visual_mode(&mut self) {
        if self.visual_mode.is_some() {
            self.marked = self.effective_marked_paths();
            self.visual_mode = None;
        }
    }

    fn target_nodes_for_delete(&mut self) -> Vec<(PathBuf, Uri, u64)> {
        self.commit_visual_mode();
        let raw_paths: Vec<PathBuf> = if !self.marked.is_empty() {
            self.marked.iter().cloned().collect()
        } else if let Some(nid) = self.hovered_node_id() {
            vec![self.tree.path_of(nid)]
        } else {
            Vec::new()
        };

        let filtered: Vec<PathBuf> = raw_paths
            .into_iter()
            .filter(|p| p != &self.tree.root_path && !self.pending_delete_paths.contains(p))
            .collect();

        deduplicate_nested_paths(filtered)
            .into_iter()
            .map(|path| {
                let bytes = self
                    .tree
                    .find_node_by_path(&path)
                    .and_then(|nid| self.tree.node(nid))
                    .map(|n| n.bytes(self.metric))
                    .unwrap_or(0);
                let uri = Uri::file(&path);
                (path, uri, bytes)
            })
            .collect()
    }

    fn trigger_file_preview(&mut self, ctx: &mut ViewCtx) {
        let Some(nid) = self.hovered_node_id() else {
            self.preview_uri = None;
            self.preview_lines.clear();
            return;
        };
        let Some(node) = self.tree.node(nid) else {
            self.preview_uri = None;
            self.preview_lines.clear();
            return;
        };
        if node.is_dir {
            self.preview_uri = None;
            self.preview_lines.clear();
            return;
        }
        let path = self.tree.path_of(nid);
        if self.pending_delete_paths.contains(&path) {
            self.preview_uri = None;
            self.preview_lines.clear();
            return;
        }
        let uri = Uri::file(path);
        if self.preview_uri.as_ref() == Some(&uri) {
            return;
        }
        self.preview_gen = self.preview_gen.wrapping_add(1);
        let generation = self.preview_gen;
        self.preview_uri = Some(uri.clone());
        self.preview_lines.clear();
        ctx.run_vfs_task(Box::new(move |vfs| {
            Box::pin(async move {
                let lines = match vfs.read_head(&uri, 4096).await {
                    Ok(bytes) => {
                        if bytes.iter().take(512).any(|&b| b == 0) {
                            vec!["<binary file>".to_string()]
                        } else {
                            String::from_utf8_lossy(&bytes)
                                .lines()
                                .take(24)
                                .map(str::to_string)
                                .collect()
                        }
                    }
                    Err(e) => vec![format!("<unreadable: {e}>")],
                };
                ViewMessage::Custom(Box::new(FilePreviewMsg {
                    generation,
                    uri,
                    lines,
                }))
            })
        }));
    }

    fn move_cursor(&mut self, delta: isize, ctx: &mut ViewCtx) {
        let len = self.visible_row_count();
        if len == 0 {
            return;
        }
        let next = (self.selected_idx as isize + delta).clamp(0, (len - 1) as isize) as usize;
        if next != self.selected_idx {
            self.selected_idx = next;
            self.sync_scroll_for_height(len, self.last_list_height.get());
            self.inspector_scroll = 0;
            self.trigger_file_preview(ctx);
        }
    }

    fn open_prompt(&mut self, kind: InlinePromptKind, label: &str, initial: &str) {
        let editor = TextEditorState::single_line(initial, &self.edit_scheme).with_prompt(label);
        self.prompt = Some(InlinePrompt { kind, editor });
    }

    fn jump_search(&mut self, forward: bool, ctx: &mut ViewCtx) {
        if self.search_query.is_empty() {
            ctx.set_status("No active search (press / to search)");
            return;
        }
        let q = self.search_query.to_ascii_lowercase();
        self.ensure_rows_cache();
        let matches: Vec<usize> = {
            let cache = self.rows_cache.borrow();
            cache
                .rows
                .iter()
                .enumerate()
                .filter_map(|(idx, r)| {
                    let text = match r {
                        ExplorerRow::Node(nid) => {
                            self.tree.relative_path_from(self.current_node, *nid)
                        }
                        ExplorerRow::Extension(b) => b.label.clone(),
                    };
                    text.to_ascii_lowercase().contains(&q).then_some(idx)
                })
                .collect()
        };
        if matches.is_empty() {
            ctx.set_status(format!("Pattern not found: {}", self.search_query));
            return;
        }
        let next = if forward {
            matches
                .iter()
                .copied()
                .find(|&i| i > self.selected_idx)
                .unwrap_or(matches[0])
        } else {
            matches
                .iter()
                .copied()
                .rev()
                .find(|&i| i < self.selected_idx)
                .unwrap_or(matches[matches.len() - 1])
        };
        self.selected_idx = next;
        let len = self.visible_row_count();
        self.sync_scroll_for_height(len, self.last_list_height.get());
        self.trigger_file_preview(ctx);
    }

    fn thermal_token(ratio: f32) -> ThemeToken {
        if ratio >= 0.40 {
            ThemeToken::StatusError
        } else if ratio >= 0.15 {
            ThemeToken::StatusWarning
        } else if ratio >= 0.05 {
            ThemeToken::AccentPrimary
        } else {
            ThemeToken::FgMuted
        }
    }

    fn render_summary_header(&self, width: u16, rows: &[ExplorerRow]) -> UiNode {
        let cur_node = self.tree.node(self.current_node);
        let cur_path = self.tree.path_of(self.current_node);
        let cur_bytes = cur_node.map(|n| n.bytes(self.metric)).unwrap_or(0);
        let cur_items = cur_node.map(DiskNode::total_items).unwrap_or(0);
        let cur_errs = cur_node.map(|n| n.error_count).unwrap_or(0);

        // Row 1: Path + Scan Status + Metric + Lens Pills
        let mut row1 = vec![
            StyledSpan::plain(format!(
                " {} {} ",
                glyphs::DISK.resolve(self.terminal_caps.nerd_icons),
                cur_path.display()
            ))
            .fg(ThemeToken::AccentPrimary)
            .bold(),
            StyledSpan::plain(format!(" {} ", format_bytes(cur_bytes)))
                .fg(ThemeToken::FgOnAccent)
                .bg(ThemeToken::StatusWarning)
                .bold(),
            StyledSpan::plain(" "),
            StyledSpan::plain(format!("[{}]", self.metric.label())).fg(ThemeToken::StatusInfo),
        ];
        if self.same_filesystem {
            row1.push(StyledSpan::plain(" [Same-FS]").fg(ThemeToken::FgMuted));
        }
        if self.scanning {
            row1.push(
                StyledSpan::plain(format!(
                    "  {} SCANNING {} items…",
                    glyphs::JOB_RUNNING.resolve(self.terminal_caps.nerd_icons),
                    format_count(self.scanned_items)
                ))
                .fg(ThemeToken::StatusWarning)
                .bold(),
            );
        } else if self.cancelled {
            row1.push(
                StyledSpan::plain("  [PARTIAL · CANCELLED]")
                    .fg(ThemeToken::StatusError)
                    .bold(),
            );
        } else {
            row1.push(
                StyledSpan::plain(format!(
                    "  {} items · {:.1}s",
                    format_count(cur_items),
                    self.elapsed_ms as f64 / 1000.0
                ))
                .fg(ThemeToken::FgMuted),
            );
        }
        if cur_errs > 0 {
            row1.push(
                StyledSpan::plain(format!(" · {cur_errs} err"))
                    .fg(ThemeToken::StatusError),
            );
        }
        if !self.pending_delete_paths.is_empty() {
            row1.push(
                StyledSpan::plain(format!(
                    " · deleting {}",
                    self.pending_delete_paths.len()
                ))
                .fg(ThemeToken::StatusWarning)
                .bold(),
            );
        }

        // Row 2: Color-segmented stacked composition bar of top 5 consumers (zero-allocation top-5!)
        let palette = [
            ThemeToken::StatusError,
            ThemeToken::StatusWarning,
            ThemeToken::AccentPrimary,
            ThemeToken::AccentSecondary,
            ThemeToken::StatusInfo,
        ];
        let bar_w = (width.saturating_sub(4) as usize).clamp(16, 120);
        let mut row2 = vec![StyledSpan::plain(" ")];
        if cur_bytes > 0 {
            let mut top5 = [0u64; 5];
            if let Some(n) = cur_node {
                for &cid in &n.children {
                    if let Some(c) = self.tree.node(cid)
                        && (self.show_hidden || !c.is_hidden)
                    {
                        let sz = c.bytes(self.metric);
                        if sz > top5[4] {
                            top5[4] = sz;
                            let mut j = 4;
                            while j > 0 && top5[j] > top5[j - 1] {
                                top5.swap(j, j - 1);
                                j -= 1;
                            }
                        }
                    }
                }
            }
            let mut used_cells = 0usize;
            for (idx, sz) in top5.into_iter().enumerate() {
                if sz == 0 {
                    continue;
                }
                let share = (sz as f64 / cur_bytes as f64).clamp(0.0, 1.0);
                let cells = ((share * bar_w as f64).round() as usize)
                    .max(usize::from(share >= 0.015))
                    .min(bar_w.saturating_sub(used_cells));
                if cells > 0 {
                    row2.push(StyledSpan::plain("█".repeat(cells)).fg(palette[idx]));
                    used_cells += cells;
                }
            }
            let rem = bar_w.saturating_sub(used_cells);
            if rem > 0 {
                row2.push(StyledSpan::plain("░".repeat(rem)).fg(ThemeToken::BorderSubtle));
            }
        } else {
            row2.push(StyledSpan::plain("░".repeat(bar_w)).fg(ThemeToken::BorderSubtle));
        }

        // Row 3: Lens switcher + sort/selection/filter bar
        let mut row3 = vec![StyledSpan::plain(" ")];
        for (idx, (lens, label)) in [
            (DiskLens::Tree, "1:Tree"),
            (DiskLens::LargestFiles, "2:Largest"),
            (DiskLens::ByType, "3:Types"),
        ]
        .into_iter()
        .enumerate()
        {
            if idx > 0 {
                row3.push(StyledSpan::plain("  "));
            }
            let active = self.lens == lens;
            let sp = StyledSpan::plain(format!(" {label} "));
            row3.push(if active {
                sp.fg(ThemeToken::FgOnAccent)
                    .bg(ThemeToken::AccentPrimary)
                    .bold()
            } else {
                sp.fg(ThemeToken::FgSecondary)
            });
        }
        if let Some(ref ext) = self.drilled_ext {
            row3.push(
                StyledSpan::plain(format!("  ▸ .{ext} (h: back)"))
                    .fg(ThemeToken::AccentSecondary)
                    .bold(),
            );
        }
        row3.push(
            StyledSpan::plain(format!("   Sort: {}", self.sort_by.label()))
                .fg(ThemeToken::FgMuted),
        );
        if !self.marked.is_empty() || self.visual_mode.is_some() {
            let (marked_count, marked_bytes) = self.marked_summary(rows);
            if marked_count > 0 {
                row3.push(
                    StyledSpan::plain(format!(
                        "   Marked: {} ({})",
                        marked_count,
                        format_bytes(marked_bytes)
                    ))
                    .fg(ThemeToken::ModeVisual)
                    .bold(),
                );
            }
        }
        if !self.filter_query.is_empty() {
            row3.push(
                StyledSpan::plain(format!("   Filter: '{}'", self.filter_query))
                    .fg(ThemeToken::StatusInfo),
            );
        }

        UiNode::RichText {
            lines: vec![row1, row2, row3],
            scroll_offset: 0,
            wrap: false,
            bg: Some(ThemeToken::BgHeader.into()),
            border: None,
            title: None,
        }
    }

    fn marked_summary(&self, rows: &[ExplorerRow]) -> (usize, u64) {
        let mut counted: HashSet<PathBuf> = HashSet::new();
        let mut total_bytes = 0u64;

        // First count any visual-selection range directly via `rows` (O(range)).
        if let Some(VisualMode::Select { anchor }) = self.visual_mode
            && !rows.is_empty()
        {
            let lo = anchor.min(self.selected_idx).min(rows.len() - 1);
            let hi = anchor.max(self.selected_idx).min(rows.len() - 1);
            for r in &rows[lo..=hi] {
                if let ExplorerRow::Node(nid) = r
                    && let Some(n) = self.tree.node(*nid)
                {
                    let p = self.tree.path_of(*nid);
                    if counted.insert(p) {
                        total_bytes = total_bytes.saturating_add(n.bytes(self.metric));
                    }
                }
            }
        }

        for p in &self.marked {
            if counted.insert(p.clone())
                && let Some(nid) = self.tree.find_node_by_path(p)
                && let Some(n) = self.tree.node(nid)
            {
                total_bytes = total_bytes.saturating_add(n.bytes(self.metric));
            }
        }
        (counted.len(), total_bytes)
    }

    fn render_explorer(
        &self,
        rows: &[ExplorerRow],
        max_row_bytes: u64,
        scroll: usize,
        list_height: usize,
        focused: bool,
    ) -> UiNode {
        let cur_bytes = self
            .tree
            .node(self.current_node)
            .map(|n| n.bytes(self.metric))
            .unwrap_or(0)
            .max(1);

        let visual_range = match self.visual_mode {
            Some(VisualMode::Select { anchor }) if !rows.is_empty() => Some((
                anchor.min(self.selected_idx).min(rows.len() - 1),
                anchor.max(self.selected_idx).min(rows.len() - 1),
            )),
            _ => None,
        };

        let end = (scroll + list_height.max(1)).min(rows.len());
        let visible_slice = if scroll < end {
            &rows[scroll..end]
        } else {
            &[]
        };

        let list_rows: Vec<ListRow> = visible_slice
            .iter()
            .enumerate()
            .filter_map(|(rel_idx, r)| {
                let idx = scroll + rel_idx;
                let selected = idx == self.selected_idx;
                match r {
                    ExplorerRow::Node(nid) => {
                        let node = self.tree.node(*nid)?;
                        let sz = node.bytes(self.metric);
                        let denom = if self.lens == DiskLens::Tree {
                            cur_bytes
                        } else {
                            max_row_bytes
                        };
                        let ratio = (sz as f64 / denom as f64).clamp(0.0, 1.0) as f32;
                        let pct = (sz as f64 / cur_bytes as f64 * 100.0).clamp(0.0, 100.0);
                        let icon = if node.is_dir {
                            glyphs::FOLDER
                        } else {
                            glyphs::FILE
                        };
                        let label = match self.lens {
                            DiskLens::Tree => {
                                if node.is_dir {
                                    format!("{}/", node.name)
                                } else {
                                    node.name.clone()
                                }
                            }
                            DiskLens::LargestFiles | DiskLens::ByType => {
                                self.tree.relative_path_from(self.current_node, *nid)
                            }
                        };
                        let need_path =
                            !self.marked.is_empty() || !self.pending_delete_paths.is_empty();
                        let node_path = need_path.then(|| self.tree.path_of(*nid));
                        let is_deleting = node_path
                            .as_ref()
                            .is_some_and(|p| self.pending_delete_paths.contains(p));

                        let mut elems = vec![
                            RowElement::Icon {
                                glyph: icon,
                                fg: Some(
                                    if is_deleting {
                                        ThemeToken::FgMuted
                                    } else if node.is_dir {
                                        ThemeToken::AccentPrimary
                                    } else {
                                        ThemeToken::FgSecondary
                                    }
                                    .into(),
                                ),
                            },
                            RowElement::Text(StyledSpan::plain(label).fg(if is_deleting {
                                ThemeToken::FgMuted
                            } else if node.is_dir {
                                ThemeToken::AccentPrimary
                            } else {
                                ThemeToken::FgPrimary
                            })),
                            RowElement::Spacer,
                        ];
                        if is_deleting {
                            elems.push(RowElement::Badge(Badge::new(
                                "deleting…",
                                ThemeToken::StatusWarning,
                            )));
                        } else if node.is_dir && node.total_items() > 0 {
                            elems.push(RowElement::Badge(Badge::new(
                                format!("{}i", format_count(node.total_items())),
                                ThemeToken::FgMuted,
                            )));
                        }
                        elems.push(RowElement::ProgressBar {
                            ratio,
                            width: 10,
                            fg: Self::thermal_token(ratio),
                        });
                        elems.push(RowElement::Text(
                            StyledSpan::plain(format!("{pct:5.1}% ")).fg(ThemeToken::FgMuted),
                        ));
                        elems.push(RowElement::Text(
                            StyledSpan::plain(format!("{:>9} ", format_bytes(sz)))
                                .fg(ThemeToken::FgPrimary)
                                .bold(),
                        ));

                        let mark_style = if let Some((lo, hi)) = visual_range
                            && idx >= lo
                            && idx <= hi
                        {
                            RowMarkStyle::VisualSelect
                        } else if node_path
                            .as_ref()
                            .is_some_and(|p| self.marked.contains(p))
                        {
                            RowMarkStyle::Marked
                        } else {
                            RowMarkStyle::None
                        };
                        Some(
                            ListRow::from_elements(
                                format!("du-node-{}", nid.0),
                                elems,
                                selected,
                                mark_style != RowMarkStyle::None,
                            )
                            .with_mark_style(mark_style),
                        )
                    }
                    ExplorerRow::Extension(bucket) => {
                        let ratio = (bucket.bytes as f64 / cur_bytes as f64).clamp(0.0, 1.0) as f32;
                        let pct = ratio * 100.0;
                        let elems = vec![
                            RowElement::Icon {
                                glyph: glyphs::PIE_CHART,
                                fg: Some(ThemeToken::AccentSecondary.into()),
                            },
                            RowElement::Text(
                                StyledSpan::plain(bucket.label.clone())
                                    .fg(ThemeToken::FgPrimary)
                                    .bold(),
                            ),
                            RowElement::Spacer,
                            RowElement::Badge(Badge::new(
                                format!("{} files", format_count(bucket.count)),
                                ThemeToken::FgMuted,
                            )),
                            RowElement::ProgressBar {
                                ratio,
                                width: 10,
                                fg: Self::thermal_token(ratio),
                            },
                            RowElement::Text(
                                StyledSpan::plain(format!("{pct:5.1}% ")).fg(ThemeToken::FgMuted),
                            ),
                            RowElement::Text(
                                StyledSpan::plain(format!("{:>9} ", format_bytes(bucket.bytes)))
                                    .fg(ThemeToken::FgPrimary)
                                    .bold(),
                            ),
                        ];
                        Some(ListRow::from_elements(
                            format!("du-ext-{}", bucket.key),
                            elems,
                            selected,
                            false,
                        ))
                    }
                }
            })
            .collect();

        let empty_text = if self.scanning {
            "Scanning directory tree…".to_string()
        } else {
            "Empty directory (no matching entries)".to_string()
        };

        // Pre-sliced to the exact visible window so rendering stays O(viewport_height).
        UiNode::VirtualList {
            items: list_rows,
            scroll_offset: 0,
            active: focused,
            empty_text,
            bg: Some(ThemeToken::BgCanvas.into()),
            border: None,
            title: None,
        }
    }

    fn render_inspector(&self, hovered: Option<&ExplorerRow>) -> UiNode {
        let mut lines: Vec<Vec<StyledSpan>> = Vec::new();
        let root_bytes = self
            .tree
            .node(self.tree.root())
            .map(|n| n.bytes(self.metric))
            .unwrap_or(1)
            .max(1);
        let cur_bytes = self
            .tree
            .node(self.current_node)
            .map(|n| n.bytes(self.metric))
            .unwrap_or(1)
            .max(1);

        match hovered {
            None => {
                lines.push(vec![
                    StyledSpan::plain(" Inspector")
                        .fg(ThemeToken::AccentSecondary)
                        .bold(),
                ]);
                lines.push(vec![
                    StyledSpan::plain(" Select an entry to inspect children or file details.")
                        .fg(ThemeToken::FgMuted),
                ]);
            }
            Some(ExplorerRow::Node(nid)) => {
                let Some(node) = self.tree.node(*nid) else {
                    return UiNode::RichText {
                        lines,
                        scroll_offset: 0,
                        wrap: false,
                        bg: Some(ThemeToken::BgPanel.into()),
                        border: None,
                        title: None,
                    };
                };
                let full_path = self.tree.path_of(*nid);
                let sz = node.bytes(self.metric);
                let pct_cur = sz as f64 / cur_bytes as f64 * 100.0;
                let pct_root = sz as f64 / root_bytes as f64 * 100.0;

                let icon = if node.is_dir {
                    glyphs::FOLDER_OPEN.resolve(self.terminal_caps.nerd_icons)
                } else {
                    glyphs::FILE.resolve(self.terminal_caps.nerd_icons)
                };
                lines.push(vec![
                    StyledSpan::plain(format!(" {icon} {}", node.name))
                        .fg(ThemeToken::AccentPrimary)
                        .bold(),
                ]);
                lines.push(vec![
                    StyledSpan::plain(format!(" {}", full_path.display()))
                        .fg(ThemeToken::FgMuted),
                ]);
                if self.pending_delete_paths.contains(&full_path) {
                    lines.push(vec![
                        StyledSpan::plain(" Status     : Deleting in background…")
                            .fg(ThemeToken::StatusWarning)
                            .bold(),
                    ]);
                }
                lines.push(vec![
                    StyledSpan::plain(" ────────────────────────────────────────")
                        .fg(ThemeToken::BorderSubtle),
                ]);
                lines.push(vec![
                    StyledSpan::plain(" Disk usage : ").fg(ThemeToken::FgMuted),
                    StyledSpan::plain(format_bytes(node.disk_bytes))
                        .fg(ThemeToken::FgPrimary)
                        .bold(),
                    StyledSpan::plain("   Apparent : ").fg(ThemeToken::FgMuted),
                    StyledSpan::plain(format_bytes(node.apparent_bytes))
                        .fg(ThemeToken::FgSecondary),
                ]);
                lines.push(vec![
                    StyledSpan::plain(" Share      : ").fg(ThemeToken::FgMuted),
                    StyledSpan::plain(format!("{pct_cur:.1}% of view"))
                        .fg(ThemeToken::StatusInfo),
                    StyledSpan::plain(format!(" · {pct_root:.1}% of scan root"))
                        .fg(ThemeToken::FgMuted),
                ]);

                if node.is_dir {
                    lines.push(vec![
                        StyledSpan::plain(" Contents   : ").fg(ThemeToken::FgMuted),
                        StyledSpan::plain(format!(
                            "{} files · {} dirs",
                            format_count(node.file_count),
                            format_count(node.dir_count)
                        ))
                        .fg(ThemeToken::FgSecondary),
                    ]);
                    if node.error_count > 0 {
                        lines.push(vec![
                            StyledSpan::plain(format!(
                                " Warnings   : {} unreadable path(s)",
                                node.error_count
                            ))
                            .fg(ThemeToken::StatusError),
                        ]);
                    }
                    lines.push(Vec::new());
                    lines.push(vec![
                        StyledSpan::plain(" Top Children")
                            .fg(ThemeToken::AccentSecondary)
                            .bold(),
                    ]);
                    let mut kids: Vec<&DiskNode> = node
                        .children
                        .iter()
                        .filter_map(|&c| self.tree.node(c))
                        .filter(|c| self.show_hidden || !c.is_hidden)
                        .collect();
                    let top_n = 12usize;
                    if kids.len() > top_n {
                        let metric = self.metric;
                        kids.select_nth_unstable_by(top_n, |a, b| {
                            b.bytes(metric).cmp(&a.bytes(metric))
                        });
                        kids.truncate(top_n);
                    }
                    kids.sort_by_key(|a| Reverse(a.bytes(self.metric)));
                    let denom = sz.max(1);
                    for child in kids {
                        let csz = child.bytes(self.metric);
                        let ratio = (csz as f64 / denom as f64).clamp(0.0, 1.0) as f32;
                        let filled = (ratio * 8.0).round() as usize;
                        let bar = format!(
                            "{}{}",
                            "▓".repeat(filled.min(8)),
                            "░".repeat(8usize.saturating_sub(filled))
                        );
                        let cname = if child.is_dir {
                            format!("{}/", child.name)
                        } else {
                            child.name.clone()
                        };
                        lines.push(vec![
                            StyledSpan::plain(format!(" {bar} "))
                                .fg(Self::thermal_token(ratio)),
                            StyledSpan::plain(format!("{:>9}  ", format_bytes(csz)))
                                .fg(ThemeToken::FgPrimary),
                            StyledSpan::plain(cname).fg(if child.is_dir {
                                ThemeToken::AccentPrimary
                            } else {
                                ThemeToken::FgSecondary
                            }),
                        ]);
                    }

                    // O(1) pre-rolled largest file in subtree (zero traversal!)
                    if let Some((big_id, big_sz)) =
                        self.tree
                            .largest_file_in_subtree(*nid, self.show_hidden, self.metric)
                    {
                        lines.push(Vec::new());
                        lines.push(vec![
                            StyledSpan::plain(" Largest File in Subtree")
                                .fg(ThemeToken::StatusWarning)
                                .bold(),
                        ]);
                        lines.push(vec![
                            StyledSpan::plain(format!(
                                " {}  {}",
                                format_bytes(big_sz),
                                self.tree.relative_path_from(*nid, big_id)
                            ))
                            .fg(ThemeToken::FgPrimary),
                        ]);
                    }
                } else {
                    lines.push(vec![
                        StyledSpan::plain(" Exact bytes: ").fg(ThemeToken::FgMuted),
                        StyledSpan::plain(format!(
                            "{} B disk / {} B apparent",
                            node.disk_bytes, node.apparent_bytes
                        ))
                        .fg(ThemeToken::FgSecondary),
                    ]);
                    lines.push(Vec::new());
                    lines.push(vec![
                        StyledSpan::plain(" Preview")
                            .fg(ThemeToken::AccentSecondary)
                            .bold(),
                    ]);
                    if self.preview_lines.is_empty() {
                        lines.push(vec![
                            StyledSpan::plain(" Loading preview…").fg(ThemeToken::FgMuted),
                        ]);
                    } else {
                        for pl in self.preview_lines.iter().take(18) {
                            lines.push(vec![
                                StyledSpan::plain(format!(" {pl}")).fg(ThemeToken::FgSecondary),
                            ]);
                        }
                    }
                }

                lines.push(Vec::new());
                lines.push(vec![
                    StyledSpan::plain(
                        " Enter/l: drill · h: up · o: split Files · d: trash · D: delete · R: rescan",
                    )
                    .fg(ThemeToken::FgMuted),
                ]);
            }
            Some(ExplorerRow::Extension(bucket)) => {
                lines.push(vec![
                    StyledSpan::plain(format!(
                        " {} {}",
                        glyphs::PIE_CHART.resolve(self.terminal_caps.nerd_icons),
                        bucket.label
                    ))
                    .fg(ThemeToken::AccentSecondary)
                    .bold(),
                ]);
                lines.push(vec![
                    StyledSpan::plain(format!(
                        " {} across {} file(s)",
                        format_bytes(bucket.bytes),
                        format_count(bucket.count)
                    ))
                    .fg(ThemeToken::FgPrimary),
                ]);
                lines.push(vec![
                    StyledSpan::plain(" ────────────────────────────────────────")
                        .fg(ThemeToken::BorderSubtle),
                ]);
                lines.push(vec![
                    StyledSpan::plain(" Largest Files of This Type")
                        .fg(ThemeToken::StatusWarning)
                        .bold(),
                ]);
                for &nid in bucket.node_ids.iter().take(14) {
                    if let Some(n) = self.tree.node(nid) {
                        lines.push(vec![
                            StyledSpan::plain(format!(
                                " {:>9}  ",
                                format_bytes(n.bytes(self.metric))
                            ))
                            .fg(ThemeToken::FgPrimary),
                            StyledSpan::plain(self.tree.relative_path_from(self.current_node, nid))
                                .fg(ThemeToken::FgSecondary),
                        ]);
                    }
                }
                lines.push(Vec::new());
                lines.push(vec![
                    StyledSpan::plain(" Enter / l: inspect all matching files")
                        .fg(ThemeToken::FgMuted),
                ]);
            }
        }

        let total = lines.len();
        self.inspector_line_count.store(total, Ordering::Relaxed);
        let scroll = self.inspector_scroll.min(total.saturating_sub(1));
        UiNode::RichText {
            lines,
            scroll_offset: scroll,
            wrap: false,
            bg: Some(ThemeToken::BgPanel.into()),
            border: None,
            title: None,
        }
    }

    fn cancel_subtree_scan_if_affected(&mut self, deleted_path: &Path) {
        if let Some(ref target_path) = self.active_scan_target_path
            && (target_path.starts_with(deleted_path) || deleted_path.starts_with(target_path))
        {
            if let Some(cancel) = self.active_cancel.take() {
                cancel.cancel();
            }
            self.active_scan_target_path = None;
            self.scanning = false;
        }
    }
}

impl PluginView for DiskUsageView {
    fn view_type(&self) -> &'static str {
        "diskusage"
    }

    fn title(&self) -> String {
        let p = self.tree.path_of(self.current_node);
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| p.to_string_lossy().to_string());
        format!("du:{name}")
    }

    fn uri(&self) -> Uri {
        Uri::new(
            "du",
            "",
            self.tree
                .path_of(self.current_node)
                .to_string_lossy()
                .to_string(),
        )
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn focused_item_uri(&self) -> Option<Uri> {
        self.hovered_node_id()
            .map(|nid| Uri::file(self.tree.path_of(nid)))
    }

    fn selected_item_uris(&self) -> Vec<Uri> {
        self.effective_marked_paths()
            .into_iter()
            .map(Uri::file)
            .collect()
    }

    fn key_context(&self) -> KeyContext {
        let mut ctx = KeyContext::new()
            .with("view", "diskusage")
            .with("uri.scheme", "du")
            .with("diskusage.lens", self.lens.label().to_ascii_lowercase());
        if let Some(ref p) = self.prompt {
            ctx.set(
                "mode",
                if p.editor.is_insert_like() {
                    "insert"
                } else {
                    "prompt"
                },
            );
        } else {
            ctx.set("mode", "normal");
        }
        ctx
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if self.visual_mode.is_some() {
            ("DU-VISUAL".into(), ThemeToken::ModeVisual)
        } else if self.scanning {
            ("DISK-SCAN".into(), ThemeToken::StatusWarning)
        } else {
            (format!("DISK·{}", self.lens.label()), ThemeToken::AccentPrimary)
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let len = self.visible_row_count();
        let cur_sz = self
            .tree
            .node(self.current_node)
            .map(|n| format_bytes(n.bytes(self.metric)))
            .unwrap_or_else(|| "0 B".into());
        let pos = if len == 0 {
            0
        } else {
            self.selected_idx.min(len - 1) + 1
        };
        Some(format!("{cur_sz} · {pos}/{len}"))
    }

    fn inline_minibuffer_render(&self, focused: bool) -> Option<EditorRenderData> {
        self.prompt
            .as_ref()
            .map(|p| p.editor.to_render_data(focused, Vec::new()))
    }

    fn active_editor(&self) -> Option<&dyn EditTarget> {
        self.prompt.as_ref().map(|p| &p.editor as &dyn EditTarget)
    }

    fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
        self.prompt
            .as_mut()
            .map(|p| &mut p.editor as &mut dyn EditTarget)
    }

    fn on_kill(&mut self) {
        if let Some(cancel) = self.active_cancel.take() {
            cancel.cancel();
        }
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        let list_h = ctx.viewport_height.saturating_sub(3).max(1) as usize;
        self.last_list_height.set(list_h);

        self.ensure_rows_cache();
        let cache = self.rows_cache.borrow();
        let rows = &cache.rows;
        let max_row_bytes = cache.max_row_bytes;
        let scroll = self.sync_scroll_for_height(rows.len(), list_h);
        let hovered = rows.get(self.selected_idx.min(rows.len().saturating_sub(1)));

        let header = self.render_summary_header(ctx.viewport_width, rows);
        let left = self
            .render_explorer(rows, max_row_bytes, scroll, list_h, ctx.focused)
            .with_scroll_id("explorer");
        let right = self.render_inspector(hovered).with_scroll_id("inspector");

        let body = if ctx.viewport_width >= 70 {
            UiNode::Split {
                axis: Axis::Horizontal,
                ratios: vec![58, 42],
                children: vec![left, right],
            }
        } else {
            left
        };

        UiNode::Container {
            axis: Axis::Vertical,
            children: vec![
                UiChild {
                    constraint: LayoutSize::Fixed(3),
                    node: header,
                },
                UiChild {
                    constraint: LayoutSize::Fill(1),
                    node: body,
                },
            ],
            bg: Some(ThemeToken::BgCanvas.into()),
            border: None,
            title: None,
            border_bottom_left: None,
            border_bottom_right: None,
            key_context: Vec::new(),
            focus_id: Some(self.focus_id),
        }
    }

    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
        match action.id.as_str() {
            universal::NAV_DOWN => {
                self.move_cursor(1, ctx);
                ActionResult::Handled
            }
            universal::NAV_UP => {
                self.move_cursor(-1, ctx);
                ActionResult::Handled
            }
            universal::NAV_PAGE_DOWN => {
                let page = (self.last_list_height.get() / 2).max(6) as isize;
                self.move_cursor(page, ctx);
                ActionResult::Handled
            }
            universal::NAV_PAGE_UP => {
                let page = (self.last_list_height.get() / 2).max(6) as isize;
                self.move_cursor(-page, ctx);
                ActionResult::Handled
            }
            universal::NAV_TOP => {
                self.selected_idx = 0;
                self.scroll_offset.set(0);
                self.inspector_scroll = 0;
                self.trigger_file_preview(ctx);
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                let len = self.visible_row_count();
                if len > 0 {
                    self.selected_idx = len - 1;
                    self.sync_scroll_for_height(len, self.last_list_height.get());
                    self.inspector_scroll = 0;
                    self.trigger_file_preview(ctx);
                }
                ActionResult::Handled
            }
            universal::NAV_LEFT => {
                if self.lens == DiskLens::ByType && self.drilled_ext.is_some() {
                    self.drilled_ext = None;
                    self.selected_idx = 0;
                    self.scroll_offset.set(0);
                    return ActionResult::Handled;
                }
                if let Some(parent) = self.tree.node(self.current_node).and_then(|n| n.parent) {
                    let prev = self.current_node;
                    self.current_node = parent;
                    self.filter_query.clear();
                    self.visual_mode = None;
                    self.ensure_rows_cache();
                    let (pos, len) = {
                        let cache = self.rows_cache.borrow();
                        let pos = cache
                            .rows
                            .iter()
                            .position(|r| matches!(r, ExplorerRow::Node(id) if *id == prev))
                            .unwrap_or(0);
                        (pos, cache.rows.len())
                    };
                    self.selected_idx = pos;
                    self.scroll_offset.set(pos.saturating_sub(3));
                    self.sync_scroll_for_height(len, self.last_list_height.get());
                    self.inspector_scroll = 0;
                    self.trigger_file_preview(ctx);
                }
                ActionResult::Handled
            }
            universal::NAV_RIGHT | universal::ITEM_OPEN => {
                if action.id.as_str() == universal::ITEM_OPEN && self.visual_mode.is_some() {
                    self.commit_visual_mode();
                    ctx.set_status(format!("{} item(s) marked", self.marked.len()));
                    return ActionResult::Handled;
                }
                match self.hovered_row() {
                    Some(ExplorerRow::Node(nid)) => {
                        let is_dir = self.tree.node(nid).is_some_and(|n| n.is_dir);
                        if is_dir {
                            self.current_node = nid;
                            self.lens = DiskLens::Tree;
                            self.drilled_ext = None;
                            self.filter_query.clear();
                            self.visual_mode = None;
                            self.selected_idx = 0;
                            self.scroll_offset.set(0);
                            self.inspector_scroll = 0;
                            self.trigger_file_preview(ctx);
                        } else {
                            let uri = Uri::file(self.tree.path_of(nid));
                            ctx.open_uri(uri, Some("pager".into()), OpenTarget::SameWindow);
                        }
                    }
                    Some(ExplorerRow::Extension(bucket)) => {
                        self.drilled_ext = Some(bucket.key);
                        self.selected_idx = 0;
                        self.scroll_offset.set(0);
                        self.inspector_scroll = 0;
                        self.trigger_file_preview(ctx);
                    }
                    None => {}
                }
                ActionResult::Handled
            }
            universal::ITEM_OPEN_SPLIT => {
                if let Some(nid) = self.hovered_node_id() {
                    let is_dir = self.tree.node(nid).is_some_and(|n| n.is_dir);
                    let uri = Uri::file(self.tree.path_of(nid));
                    let pref = if is_dir { "files" } else { "pager" };
                    ctx.open_uri(uri, Some(pref.into()), OpenTarget::SplitHorizontal);
                }
                ActionResult::Handled
            }
            actions::OPEN_IN_FILES => {
                if let Some(nid) = self.hovered_node_id() {
                    let is_dir = self.tree.node(nid).is_some_and(|n| n.is_dir);
                    let uri = Uri::file(self.tree.path_of(nid));
                    let pref = if is_dir { "files" } else { "editor" };
                    ctx.open_uri(uri, Some(pref.into()), OpenTarget::SameWindow);
                } else {
                    let uri = Uri::file(self.tree.path_of(self.current_node));
                    ctx.open_uri(uri, Some("files".into()), OpenTarget::SameWindow);
                }
                ActionResult::Handled
            }
            actions::LENS_TREE => {
                self.lens = DiskLens::Tree;
                self.drilled_ext = None;
                self.selected_idx = 0;
                self.scroll_offset.set(0);
                self.inspector_scroll = 0;
                self.trigger_file_preview(ctx);
                ActionResult::Handled
            }
            actions::LENS_LARGEST => {
                self.lens = DiskLens::LargestFiles;
                self.drilled_ext = None;
                self.selected_idx = 0;
                self.scroll_offset.set(0);
                self.inspector_scroll = 0;
                self.trigger_file_preview(ctx);
                ActionResult::Handled
            }
            actions::LENS_TYPES => {
                self.lens = DiskLens::ByType;
                self.drilled_ext = None;
                self.selected_idx = 0;
                self.scroll_offset.set(0);
                self.inspector_scroll = 0;
                ActionResult::Handled
            }
            actions::CYCLE_SORT => {
                self.sort_by = self.sort_by.next();
                self.clamp_selection();
                ctx.set_status(format!("Sort: {}", self.sort_by.label()));
                ActionResult::Handled
            }
            actions::TOGGLE_METRIC => {
                self.metric = self.metric.toggle();
                self.clamp_selection();
                ctx.set_status(format!("Size metric: {}", self.metric.label()));
                ActionResult::Handled
            }
            actions::TOGGLE_SAME_FS => {
                self.same_filesystem = !self.same_filesystem;
                ctx.set_status(format!(
                    "Same-filesystem filter: {} (rescanning...)",
                    if self.same_filesystem { "ON" } else { "OFF" }
                ));
                self.start_scan(None, ctx);
                ActionResult::Handled
            }
            actions::TOGGLE_HIDDEN => {
                self.show_hidden = !self.show_hidden;
                self.clamp_selection();
                ctx.set_status(format!(
                    "Hidden files: {}",
                    if self.show_hidden { "shown" } else { "hidden" }
                ));
                ActionResult::Handled
            }
            actions::VISUAL_SELECT => {
                if self.visual_mode.is_some() {
                    self.commit_visual_mode();
                    ctx.set_status(format!("{} item(s) marked", self.marked.len()));
                } else {
                    self.visual_mode = Some(VisualMode::Select {
                        anchor: self.selected_idx,
                    });
                }
                ActionResult::Handled
            }
            actions::CANCEL_SCAN => {
                if let Some(cancel) = self.active_cancel.take() {
                    cancel.cancel();
                    self.active_scan_target_path = None;
                    self.scanning = false;
                    self.cancelled = true;
                    ctx.set_status("Disk usage scan cancelled");
                }
                ActionResult::Handled
            }
            universal::SELECT_TOGGLE => {
                if let Some(nid) = self.hovered_node_id() {
                    let path = self.tree.path_of(nid);
                    if !self.marked.remove(&path) {
                        self.marked.insert(path);
                    }
                    self.move_cursor(1, ctx);
                }
                ActionResult::Handled
            }
            universal::SELECT_ALL => {
                self.ensure_rows_cache();
                let paths: Vec<PathBuf> = {
                    let cache = self.rows_cache.borrow();
                    cache
                        .rows
                        .iter()
                        .filter_map(|r| match r {
                            ExplorerRow::Node(nid) => Some(self.tree.path_of(*nid)),
                            ExplorerRow::Extension(_) => None,
                        })
                        .collect()
                };
                for p in paths {
                    self.marked.insert(p);
                }
                ActionResult::Handled
            }
            universal::SELECT_CLEAR => {
                self.visual_mode = None;
                self.marked.clear();
                self.filter_query.clear();
                self.search_query.clear();
                ActionResult::Handled
            }
            universal::ITEM_REFRESH => {
                let target = (self.current_node != self.tree.root()).then_some(self.current_node);
                self.start_scan(target, ctx);
                ctx.set_status("Rescanning current directory...");
                ActionResult::Handled
            }
            universal::SEARCH_START => {
                self.open_prompt(InlinePromptKind::Search, "Search: ", &self.search_query.clone());
                ActionResult::Handled
            }
            universal::SEARCH_NEXT => {
                self.jump_search(true, ctx);
                ActionResult::Handled
            }
            universal::SEARCH_PREV => {
                self.jump_search(false, ctx);
                ActionResult::Handled
            }
            universal::FILTER_START => {
                self.open_prompt(InlinePromptKind::Filter, "Filter: ", &self.filter_query.clone());
                ActionResult::Handled
            }
            universal::ITEM_TRASH => {
                let targets = self.target_nodes_for_delete();
                if targets.is_empty() {
                    if !self.pending_delete_paths.is_empty() {
                        ctx.set_status("Selected item(s) are already being deleted…");
                    }
                    return ActionResult::Handled;
                }
                let total: u64 = targets.iter().map(|(_, _, b)| *b).sum();
                let label = format!(
                    "Move {} item(s) ({}) to Trash? (y/n): ",
                    targets.len(),
                    format_bytes(total)
                );
                self.open_prompt(InlinePromptKind::TrashConfirm { targets }, &label, "");
                ActionResult::Handled
            }
            universal::ITEM_DELETE => {
                let targets = self.target_nodes_for_delete();
                if targets.is_empty() {
                    if !self.pending_delete_paths.is_empty() {
                        ctx.set_status("Selected item(s) are already being deleted…");
                    }
                    return ActionResult::Handled;
                }
                let total: u64 = targets.iter().map(|(_, _, b)| *b).sum();
                let label = format!(
                    "PERMANENTLY DELETE {} item(s) ({})? (y/n): ",
                    targets.len(),
                    format_bytes(total)
                );
                self.open_prompt(InlinePromptKind::DeleteConfirm { targets }, &label, "");
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn on_editor_submitted(&mut self, text: String, ctx: &mut ViewCtx) {
        let Some(p) = self.prompt.take() else {
            return;
        };
        let trimmed = text.trim();
        match p.kind {
            InlinePromptKind::Search => {
                self.search_query = trimmed.to_string();
                self.jump_search(true, ctx);
            }
            InlinePromptKind::Filter => {
                self.filter_query = trimmed.to_string();
                self.selected_idx = 0;
                self.scroll_offset.set(0);
                self.clamp_selection();
                self.trigger_file_preview(ctx);
            }
            InlinePromptKind::TrashConfirm { targets } => {
                if matches!(trimmed.to_ascii_lowercase().as_str(), "y" | "yes") {
                    let mut queued = 0usize;
                    for (path, uri, _) in targets {
                        if self.pending_delete_paths.contains(&path) {
                            continue;
                        }
                        self.cancel_subtree_scan_if_affected(&path);
                        self.delete_seq += 1;
                        let tag = format!("du_del:{}", self.delete_seq);
                        self.pending_delete_paths.insert(path.clone());
                        self.pending_deletes.insert(tag.clone(), path);
                        ctx.trash_uri(tag, uri);
                        queued += 1;
                    }
                    self.marked.clear();
                    if queued > 0 {
                        ctx.set_status(format!("Moving {queued} item(s) to Trash…"));
                    }
                } else {
                    ctx.set_status("Trash cancelled");
                }
            }
            InlinePromptKind::DeleteConfirm { targets } => {
                if matches!(trimmed.to_ascii_lowercase().as_str(), "y" | "yes") {
                    let mut queued = 0usize;
                    for (path, uri, _) in targets {
                        if self.pending_delete_paths.contains(&path) {
                            continue;
                        }
                        self.cancel_subtree_scan_if_affected(&path);
                        self.delete_seq += 1;
                        let tag = format!("du_del:{}", self.delete_seq);
                        self.pending_delete_paths.insert(path.clone());
                        self.pending_deletes.insert(tag.clone(), path);
                        ctx.remove_uri(tag, uri);
                        queued += 1;
                    }
                    self.marked.clear();
                    if queued > 0 {
                        ctx.set_status(format!("Deleting {queued} item(s) in background…"));
                    }
                } else {
                    ctx.set_status("Delete cancelled");
                }
            }
        }
    }

    fn on_editor_cancelled(&mut self, _ctx: &mut ViewCtx) {
        self.prompt = None;
    }

    fn handle_scroll(
        &mut self,
        event: &glyphst_sdk::ScrollEvent,
        ctx: &mut ViewCtx,
    ) -> ActionResult {
        use glyphst_sdk::ScrollDirection;
        let up = match event.direction {
            ScrollDirection::Up => true,
            ScrollDirection::Down => false,
            ScrollDirection::Left | ScrollDirection::Right => return ActionResult::Ignored,
        };
        let ticks = usize::from(event.ticks.max(1));

        if event.region() == Some("inspector") {
            let step = ticks.saturating_mul(3);
            let max_scroll = self
                .inspector_line_count
                .load(Ordering::Relaxed)
                .saturating_sub(1);
            if up {
                self.inspector_scroll = self.inspector_scroll.saturating_sub(step);
            } else {
                self.inspector_scroll = self.inspector_scroll.saturating_add(step).min(max_scroll);
            }
            return ActionResult::Handled;
        }

        let delta = if up {
            -(ticks as isize)
        } else {
            ticks as isize
        };
        self.move_cursor(delta, ctx);
        ActionResult::Handled
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        match msg {
            ViewMessage::Custom(payload) => {
                if let Some(snap) = payload.downcast_ref::<ScanSnapshotMsg>() {
                    if snap.generation != self.scan_gen {
                        return;
                    }
                    // Release backpressure gate so scanner may publish the next live snapshot.
                    self.snapshot_in_flight.store(false, Ordering::Release);

                    if snap.target_node.is_some() {
                        if !snap.scanning {
                            let resolved_target = match self.active_scan_target_path.as_deref() {
                                Some(p) => self.tree.find_node_by_path(p),
                                None => snap.target_node,
                            };
                            if let Some(target_id) = resolved_target
                                && self.tree.is_attached(target_id)
                            {
                                let tree_mut = Arc::make_mut(&mut self.tree);
                                if tree_mut.replace_subtree(target_id, &snap.tree) {
                                    for dp in &self.deleted_paths_in_scan {
                                        tree_mut.remove_node_by_path(dp);
                                    }
                                    self.tree_version = self.tree_version.wrapping_add(1);
                                    if !self.tree.is_attached(self.current_node) {
                                        self.current_node =
                                            self.tree.nearest_attached_ancestor(self.current_node);
                                    }
                                    self.cache.record_tree(&snap.tree);
                                    let parent_id =
                                        self.tree.node(target_id).and_then(|n| n.parent);
                                    self.cache.refresh_ancestors(&self.tree, parent_id);
                                }
                            }
                        }
                    } else {
                        // Preserve current navigation path across streaming snapshots with zero tree clone!
                        let prev_path = (self.current_node != self.tree.root())
                            .then(|| self.tree.path_of(self.current_node));
                        self.tree = Arc::clone(&snap.tree);
                        if !self.deleted_paths_in_scan.is_empty()
                            && self
                                .deleted_paths_in_scan
                                .iter()
                                .any(|dp| self.tree.find_node_by_path(dp).is_some())
                        {
                            let tm = Arc::make_mut(&mut self.tree);
                            for dp in &self.deleted_paths_in_scan {
                                tm.remove_node_by_path(dp);
                            }
                        }
                        self.tree_version = self.tree_version.wrapping_add(1);
                        self.current_node = prev_path
                            .and_then(|mut p| loop {
                                if !p.starts_with(&self.tree.root_path) {
                                    break None;
                                }
                                if let Some(id) = self.tree.find_node_by_path(&p) {
                                    break Some(id);
                                }
                                if !p.pop() {
                                    break None;
                                }
                            })
                            .unwrap_or(NodeId(0));
                    }
                    self.scanned_items = snap.scanned_items;
                    self.scanning = snap.scanning;
                    self.cancelled = snap.cancelled;
                    self.elapsed_ms = snap.elapsed_ms;
                    if !snap.scanning {
                        self.active_cancel = None;
                        self.active_scan_target_path = None;
                        self.deleted_paths_in_scan.clear();
                    }
                    self.clamp_selection();
                    self.trigger_file_preview(ctx);
                } else if let Some(prev) = payload.downcast_ref::<FilePreviewMsg>()
                    && prev.generation == self.preview_gen
                    && self.preview_uri.as_ref() == Some(&prev.uri)
                {
                    self.preview_lines = prev.lines.clone();
                }
            }
            ViewMessage::VfsOpResult { tag, result } => {
                if let Some(path) = self.pending_deletes.remove(&tag) {
                    self.pending_delete_paths.remove(&path);
                    match result {
                        Ok(status) => {
                            self.marked.remove(&path);
                            if self.scanning {
                                self.deleted_paths_in_scan.insert(path.clone());
                            }
                            let removed = Arc::make_mut(&mut self.tree).remove_node_by_path(&path);
                            self.tree_version = self.tree_version.wrapping_add(1);
                            if !self.tree.is_attached(self.current_node) {
                                self.current_node =
                                    self.tree.nearest_attached_ancestor(self.current_node);
                                self.selected_idx = 0;
                                self.scroll_offset.set(0);
                            }
                            self.cache.record_node_removed(
                                &self.tree,
                                &path,
                                removed.and_then(|(_, parent)| parent),
                            );
                            if self
                                .preview_uri
                                .as_ref()
                                .and_then(|u| u.as_file_path())
                                .is_some_and(|p| p.starts_with(&path))
                            {
                                self.preview_uri = None;
                                self.preview_lines.clear();
                            }
                            self.clamp_selection();
                            self.trigger_file_preview(ctx);
                            if let Some(parent) = path.parent() {
                                ctx.emit_event(AppEvent::VfsInvalidated {
                                    uri: Uri::file(parent),
                                });
                            }
                            ctx.set_status(status);
                        }
                        Err(e) => {
                            ctx.set_error(e);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn on_event(&mut self, event: &AppEvent, _ctx: &mut ViewCtx) {
        if let AppEvent::EditSchemeChanged { scheme_id } = event {
            self.edit_scheme = scheme_id.clone();
            if let Some(ref mut p) = self.prompt {
                p.editor.switch_scheme_by_id(scheme_id);
            }
        }
    }
}
