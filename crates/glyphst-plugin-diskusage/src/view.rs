use crate::scanner::{scan_directory_streaming, ScanOptions, ScanSnapshotMsg};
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
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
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
    TrashConfirm { targets: Vec<(NodeId, Uri, u64)> },
    DeleteConfirm { targets: Vec<(NodeId, Uri, u64)> },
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

/// Reimagined 2-Pane Spatial Disk Usage Workbench (`du:///path`).
pub struct DiskUsageView {
    root_path: PathBuf,
    focus_id: FocusId,
    config: Arc<DiskUsageConfig>,
    cache: DiskUsageCache,
    edit_scheme: String,
    terminal_caps: TerminalCaps,

    tree: DiskTree,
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

    selected_idx: usize,
    scroll_offset: usize,
    inspector_scroll: usize,
    inspector_line_count: std::sync::atomic::AtomicUsize,
    marked: HashSet<NodeId>,
    visual_mode: Option<VisualMode>,
    filter_query: String,
    search_query: String,
    prompt: Option<InlinePrompt>,

    /// Pending trash/delete ops keyed by VfsOpResult tag -> `(NodeId, PathBuf)`.
    pending_deletes: HashMap<String, (NodeId, PathBuf)>,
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
            tree: DiskTree::new(root_path),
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
            selected_idx: 0,
            scroll_offset: 0,
            inspector_scroll: 0,
            inspector_line_count: std::sync::atomic::AtomicUsize::new(0),
            marked: HashSet::new(),
            visual_mode: None,
            filter_query: String::new(),
            search_query: String::new(),
            prompt: None,
            pending_deletes: HashMap::new(),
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
        let opts = ScanOptions {
            same_filesystem: self.same_filesystem,
            publish_interval: Duration::from_millis(90),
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
                        scan_directory_streaming(
                            root_for_task,
                            generation,
                            target_node,
                            opts,
                            &scan_cancel,
                            Some(&sender),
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

    fn visible_rows(&self) -> Vec<ExplorerRow> {
        let filter = self.effective_filter();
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
                        if !filter.is_empty() && !n.name.to_ascii_lowercase().contains(&filter) {
                            return false;
                        }
                        true
                    })
                    .collect();
                let metric = self.metric;
                let sort_by = self.sort_by;
                ids.sort_by(|&a, &b| {
                    let na = &self.tree.nodes[a.0];
                    let nb = &self.tree.nodes[b.0];
                    match sort_by {
                        DiskSortBy::SizeDesc => nb
                            .bytes(metric)
                            .cmp(&na.bytes(metric))
                            .then_with(|| na.name.to_lowercase().cmp(&nb.name.to_lowercase())),
                        DiskSortBy::SizeAsc => na
                            .bytes(metric)
                            .cmp(&nb.bytes(metric))
                            .then_with(|| na.name.to_lowercase().cmp(&nb.name.to_lowercase())),
                        DiskSortBy::ItemsDesc => nb
                            .total_items()
                            .cmp(&na.total_items())
                            .then_with(|| nb.bytes(metric).cmp(&na.bytes(metric))),
                        DiskSortBy::NameAsc => na
                            .name
                            .to_lowercase()
                            .cmp(&nb.name.to_lowercase()),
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
                            .contains(&filter)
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
                                    .contains(&filter)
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
                            filter.is_empty() || b.label.to_ascii_lowercase().contains(&filter)
                        })
                        .map(ExplorerRow::Extension)
                        .collect()
                }
            }
        }
    }

    fn hovered_row(&self) -> Option<ExplorerRow> {
        let rows = self.visible_rows();
        rows.get(self.selected_idx.min(rows.len().saturating_sub(1)))
            .cloned()
    }

    fn hovered_node_id(&self) -> Option<NodeId> {
        match self.hovered_row()? {
            ExplorerRow::Node(nid) => Some(nid),
            ExplorerRow::Extension(_) => None,
        }
    }

    fn clamp_selection(&mut self) {
        let len = self.visible_rows().len();
        if len == 0 {
            self.selected_idx = 0;
            self.scroll_offset = 0;
            self.visual_mode = None;
        } else {
            self.selected_idx = self.selected_idx.min(len - 1);
            if self.selected_idx < self.scroll_offset {
                self.scroll_offset = self.selected_idx;
            }
        }
    }

    fn effective_marked_nodes(&self) -> HashSet<NodeId> {
        let mut set = self.marked.clone();
        if let Some(VisualMode::Select { anchor }) = self.visual_mode {
            let rows = self.visible_rows();
            if !rows.is_empty() {
                let lo = anchor.min(self.selected_idx).min(rows.len() - 1);
                let hi = anchor.max(self.selected_idx).min(rows.len() - 1);
                for r in &rows[lo..=hi] {
                    if let ExplorerRow::Node(nid) = r {
                        set.insert(*nid);
                    }
                }
            }
        }
        set
    }

    fn commit_visual_mode(&mut self) {
        if self.visual_mode.is_some() {
            self.marked = self.effective_marked_nodes();
            self.visual_mode = None;
        }
    }

    fn target_nodes_for_delete(&mut self) -> Vec<(NodeId, Uri, u64)> {
        self.commit_visual_mode();
        let ids: Vec<NodeId> = if !self.marked.is_empty() {
            let mut v: Vec<NodeId> = self.marked.iter().copied().collect();
            v.sort_by_key(|n| n.0);
            v
        } else if let Some(nid) = self.hovered_node_id() {
            vec![nid]
        } else {
            Vec::new()
        };
        ids.into_iter()
            .filter_map(|nid| {
                let n = self.tree.node(nid)?;
                let uri = Uri::file(self.tree.path_of(nid));
                Some((nid, uri, n.bytes(self.metric)))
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
            return;
        };
        if node.is_dir {
            self.preview_uri = None;
            self.preview_lines.clear();
            return;
        }
        let uri = Uri::file(self.tree.path_of(nid));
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
        let len = self.visible_rows().len();
        if len == 0 {
            return;
        }
        let next = (self.selected_idx as isize + delta).clamp(0, (len - 1) as isize) as usize;
        if next != self.selected_idx {
            self.selected_idx = next;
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
        let rows = self.visible_rows();
        let matches: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(idx, r)| {
                let text = match r {
                    ExplorerRow::Node(nid) => self.tree.relative_path_from(self.current_node, *nid),
                    ExplorerRow::Extension(b) => b.label.clone(),
                };
                text.to_ascii_lowercase().contains(&q).then_some(idx)
            })
            .collect();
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
                .unwrap_or(*matches.last().unwrap())
        };
        self.selected_idx = next;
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

    fn render_summary_header(&self, width: u16) -> UiNode {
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

        // Row 2: Color-segmented stacked composition bar of top 5 consumers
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
            let mut top: Vec<(String, u64)> = cur_node
                .map(|n| {
                    n.children
                        .iter()
                        .filter_map(|&cid| self.tree.node(cid))
                        .filter(|c| self.show_hidden || !c.is_hidden)
                        .map(|c| (c.name.clone(), c.bytes(self.metric)))
                        .collect()
                })
                .unwrap_or_default();
            top.sort_by_key(|a| std::cmp::Reverse(a.1));
            let mut used_cells = 0usize;
            for (idx, (_, sz)) in top.iter().take(palette.len()).enumerate() {
                if *sz == 0 {
                    continue;
                }
                let share = (*sz as f64 / cur_bytes as f64).clamp(0.0, 1.0);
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
        let eff_marked = self.effective_marked_nodes();
        if !eff_marked.is_empty() {
            let marked_bytes: u64 = eff_marked
                .iter()
                .filter_map(|&nid| self.tree.node(nid))
                .map(|n| n.bytes(self.metric))
                .sum();
            row3.push(
                StyledSpan::plain(format!(
                    "   Marked: {} ({})",
                    eff_marked.len(),
                    format_bytes(marked_bytes)
                ))
                .fg(ThemeToken::ModeVisual)
                .bold(),
            );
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

    fn render_explorer(&self, rows: &[ExplorerRow], focused: bool) -> UiNode {
        let cur_bytes = self
            .tree
            .node(self.current_node)
            .map(|n| n.bytes(self.metric))
            .unwrap_or(0)
            .max(1);
        let max_row_bytes: u64 = rows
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

        let eff_marked = self.effective_marked_nodes();
        let visual_range = match self.visual_mode {
            Some(VisualMode::Select { anchor }) if !rows.is_empty() => Some((
                anchor.min(self.selected_idx).min(rows.len() - 1),
                anchor.max(self.selected_idx).min(rows.len() - 1),
            )),
            _ => None,
        };

        let list_rows: Vec<ListRow> = rows
            .iter()
            .enumerate()
            .map(|(idx, r)| {
                let selected = idx == self.selected_idx;
                match r {
                    ExplorerRow::Node(nid) => {
                        let node = &self.tree.nodes[nid.0];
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
                        let mut elems = vec![
                            RowElement::Icon {
                                glyph: icon,
                                fg: Some(
                                    if node.is_dir {
                                        ThemeToken::AccentPrimary
                                    } else {
                                        ThemeToken::FgSecondary
                                    }
                                    .into(),
                                ),
                            },
                            RowElement::Text(StyledSpan::plain(label).fg(if node.is_dir {
                                ThemeToken::AccentPrimary
                            } else {
                                ThemeToken::FgPrimary
                            })),
                            RowElement::Spacer,
                        ];
                        if node.is_dir && node.total_items() > 0 {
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
                        } else if eff_marked.contains(nid) {
                            RowMarkStyle::Marked
                        } else {
                            RowMarkStyle::None
                        };
                        ListRow::from_elements(
                            format!("du-node-{}", nid.0),
                            elems,
                            selected,
                            mark_style != RowMarkStyle::None,
                        )
                        .with_mark_style(mark_style)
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
                        ListRow::from_elements(
                            format!("du-ext-{}", bucket.key),
                            elems,
                            selected,
                            false,
                        )
                    }
                }
            })
            .collect();

        let empty_text = if self.scanning {
            "Scanning directory tree…".to_string()
        } else {
            "Empty directory (no matching entries)".to_string()
        };

        UiNode::VirtualList {
            items: list_rows,
            scroll_offset: self.scroll_offset,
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
                let node = &self.tree.nodes[nid.0];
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
                    kids.sort_by_key(|a| std::cmp::Reverse(a.bytes(self.metric)));
                    let denom = sz.max(1);
                    for child in kids.into_iter().take(12) {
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

                    if let Some((big_id, big_sz)) =
                        self.tree.largest_files(*nid, self.show_hidden, self.metric, 1).first()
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
                                format_bytes(*big_sz),
                                self.tree.relative_path_from(*nid, *big_id)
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
                    StyledSpan::plain(" Enter/l: drill · h: up · o: split Files · d: trash · D: delete · R: rescan")
                        .fg(ThemeToken::FgMuted),
                ]);
            }
            Some(ExplorerRow::Extension(bucket)) => {
                lines.push(vec![
                    StyledSpan::plain(format!(" {} {}", glyphs::PIE_CHART.resolve(self.terminal_caps.nerd_icons), bucket.label))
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
        self.inspector_line_count
            .store(total, std::sync::atomic::Ordering::Relaxed);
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
        self.effective_marked_nodes()
            .into_iter()
            .map(|nid| Uri::file(self.tree.path_of(nid)))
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
        let rows = self.visible_rows();
        let cur_sz = self
            .tree
            .node(self.current_node)
            .map(|n| format_bytes(n.bytes(self.metric)))
            .unwrap_or_else(|| "0 B".into());
        let pos = if rows.is_empty() {
            0
        } else {
            self.selected_idx.min(rows.len() - 1) + 1
        };
        Some(format!("{cur_sz} · {pos}/{}", rows.len()))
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
        let rows = self.visible_rows();
        let hovered = rows
            .get(self.selected_idx.min(rows.len().saturating_sub(1)))
            .cloned();
        let header = self.render_summary_header(ctx.viewport_width);
        let left = self.render_explorer(&rows, ctx.focused).with_scroll_id("explorer");
        let right = self.render_inspector(hovered.as_ref()).with_scroll_id("inspector");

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
                self.move_cursor(12, ctx);
                ActionResult::Handled
            }
            universal::NAV_PAGE_UP => {
                self.move_cursor(-12, ctx);
                ActionResult::Handled
            }
            universal::NAV_TOP => {
                self.selected_idx = 0;
                self.scroll_offset = 0;
                self.trigger_file_preview(ctx);
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                let len = self.visible_rows().len();
                if len > 0 {
                    self.selected_idx = len - 1;
                    self.trigger_file_preview(ctx);
                }
                ActionResult::Handled
            }
            universal::NAV_LEFT => {
                if self.lens == DiskLens::ByType && self.drilled_ext.is_some() {
                    self.drilled_ext = None;
                    self.selected_idx = 0;
                    self.scroll_offset = 0;
                    return ActionResult::Handled;
                }
                if let Some(parent) = self.tree.node(self.current_node).and_then(|n| n.parent) {
                    let prev = self.current_node;
                    self.current_node = parent;
                    self.filter_query.clear();
                    self.visual_mode = None;
                    let rows = self.visible_rows();
                    self.selected_idx = rows
                        .iter()
                        .position(|r| matches!(r, ExplorerRow::Node(id) if *id == prev))
                        .unwrap_or(0);
                    self.scroll_offset = self.selected_idx.saturating_sub(3);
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
                            self.scroll_offset = 0;
                            self.trigger_file_preview(ctx);
                        } else {
                            let uri = Uri::file(self.tree.path_of(nid));
                            ctx.open_uri(uri, Some("pager".into()), OpenTarget::SameWindow);
                        }
                    }
                    Some(ExplorerRow::Extension(bucket)) => {
                        self.drilled_ext = Some(bucket.key);
                        self.selected_idx = 0;
                        self.scroll_offset = 0;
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
                self.scroll_offset = 0;
                self.trigger_file_preview(ctx);
                ActionResult::Handled
            }
            actions::LENS_LARGEST => {
                self.lens = DiskLens::LargestFiles;
                self.drilled_ext = None;
                self.selected_idx = 0;
                self.scroll_offset = 0;
                self.trigger_file_preview(ctx);
                ActionResult::Handled
            }
            actions::LENS_TYPES => {
                self.lens = DiskLens::ByType;
                self.drilled_ext = None;
                self.selected_idx = 0;
                self.scroll_offset = 0;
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
                    self.scanning = false;
                    self.cancelled = true;
                    ctx.set_status("Disk usage scan cancelled");
                }
                ActionResult::Handled
            }
            universal::SELECT_TOGGLE => {
                if let Some(nid) = self.hovered_node_id() {
                    if !self.marked.remove(&nid) {
                        self.marked.insert(nid);
                    }
                    self.move_cursor(1, ctx);
                }
                ActionResult::Handled
            }
            universal::SELECT_ALL => {
                for r in self.visible_rows() {
                    if let ExplorerRow::Node(nid) = r {
                        self.marked.insert(nid);
                    }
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
                self.scroll_offset = 0;
                self.clamp_selection();
                self.trigger_file_preview(ctx);
            }
            InlinePromptKind::TrashConfirm { targets } => {
                if matches!(trimmed.to_ascii_lowercase().as_str(), "y" | "yes") {
                    for (nid, uri, _) in targets {
                        self.delete_seq += 1;
                        let tag = format!("du_del:{}", self.delete_seq);
                        let path = self.tree.path_of(nid);
                        self.pending_deletes.insert(tag.clone(), (nid, path));
                        ctx.trash_uri(tag, uri);
                    }
                    self.marked.clear();
                } else {
                    ctx.set_status("Trash cancelled");
                }
            }
            InlinePromptKind::DeleteConfirm { targets } => {
                if matches!(trimmed.to_ascii_lowercase().as_str(), "y" | "yes") {
                    for (nid, uri, _) in targets {
                        self.delete_seq += 1;
                        let tag = format!("du_del:{}", self.delete_seq);
                        let path = self.tree.path_of(nid);
                        self.pending_deletes.insert(tag.clone(), (nid, path));
                        ctx.remove_uri(tag, uri);
                    }
                    self.marked.clear();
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
                .load(std::sync::atomic::Ordering::Relaxed)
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
                    if let Some(target_id) = snap.target_node {
                        if !snap.scanning {
                            self.tree.replace_subtree(target_id, &snap.tree);
                            self.cache.record_tree(&self.tree);
                        }
                    } else {
                        // Preserve current navigation path across streaming snapshots if possible!
                        let prev_path = (self.current_node != self.tree.root())
                            .then(|| self.tree.path_of(self.current_node));
                        self.tree = (*snap.tree).clone();
                        self.current_node = prev_path
                            .and_then(|p| find_node_by_path(&self.tree, &p))
                            .unwrap_or(NodeId(0));
                    }
                    self.scanned_items = snap.scanned_items;
                    self.scanning = snap.scanning;
                    self.cancelled = snap.cancelled;
                    self.elapsed_ms = snap.elapsed_ms;
                    if !snap.scanning {
                        self.active_cancel = None;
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
                if let Some((nid, path)) = self.pending_deletes.remove(&tag) {
                    match result {
                        Ok(status) => {
                            self.tree.remove_node(nid);
                            self.marked.remove(&nid);
                            self.cache.record_tree(&self.tree);
                            self.clamp_selection();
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

fn find_node_by_path(tree: &DiskTree, target: &std::path::Path) -> Option<NodeId> {
    let rel = target.strip_prefix(&tree.root_path).ok()?;
    let mut cur = tree.root();
    for comp in rel.components() {
        let seg = comp.as_os_str().to_string_lossy();
        let next = tree
            .node(cur)?
            .children
            .iter()
            .copied()
            .find(|&cid| tree.node(cid).is_some_and(|n| n.name == seg))?;
        cur = next;
    }
    Some(cur)
}
