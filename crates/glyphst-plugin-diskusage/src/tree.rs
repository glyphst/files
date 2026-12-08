use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(pub usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SizeMetric {
    /// Allocated disk blocks (`st_blocks * 512` on Unix; matches `du` / `ncdu` default).
    #[default]
    DiskUsage,
    /// Logical file byte length (`st_size`).
    Apparent,
}

impl SizeMetric {
    pub fn toggle(self) -> Self {
        match self {
            Self::DiskUsage => Self::Apparent,
            Self::Apparent => Self::DiskUsage,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DiskUsage => "Disk",
            Self::Apparent => "Apparent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiskSortBy {
    #[default]
    SizeDesc,
    SizeAsc,
    ItemsDesc,
    NameAsc,
    ModifiedDesc,
}

impl DiskSortBy {
    pub fn next(self) -> Self {
        match self {
            Self::SizeDesc => Self::SizeAsc,
            Self::SizeAsc => Self::ItemsDesc,
            Self::ItemsDesc => Self::NameAsc,
            Self::NameAsc => Self::ModifiedDesc,
            Self::ModifiedDesc => Self::SizeDesc,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SizeDesc => "size↓",
            Self::SizeAsc => "size↑",
            Self::ItemsDesc => "items↓",
            Self::NameAsc => "name↑",
            Self::ModifiedDesc => "mtime↓",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DiskNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub name: String,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub disk_bytes: u64,
    pub apparent_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub error_count: u32,
    pub modified_secs: Option<i64>,
    pub children: Vec<NodeId>,
}

impl DiskNode {
    pub fn bytes(&self, metric: SizeMetric) -> u64 {
        match metric {
            SizeMetric::DiskUsage => self.disk_bytes,
            SizeMetric::Apparent => self.apparent_bytes,
        }
    }

    pub fn total_items(&self) -> u64 {
        self.file_count + self.dir_count
    }
}

#[derive(Debug, Clone)]
pub struct ExtensionBucket {
    pub key: String,
    pub label: String,
    pub bytes: u64,
    pub count: u64,
    pub node_ids: Vec<NodeId>,
}

/// Arena-indexed directory size tree supporting O(depth) deletion reclamation and subtree replacement.
#[derive(Debug, Clone)]
pub struct DiskTree {
    pub root_path: PathBuf,
    pub nodes: Vec<DiskNode>,
    pub sample_errors: Vec<String>,
}

impl DiskTree {
    pub fn new(root_path: PathBuf) -> Self {
        let name = root_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| root_path.to_string_lossy().to_string());
        let root = DiskNode {
            id: NodeId(0),
            parent: None,
            name,
            is_dir: true,
            is_hidden: false,
            disk_bytes: 0,
            apparent_bytes: 0,
            file_count: 0,
            dir_count: 0,
            error_count: 0,
            modified_secs: None,
            children: Vec::new(),
        };
        Self {
            root_path,
            nodes: vec![root],
            sample_errors: Vec::new(),
        }
    }

    pub fn root(&self) -> NodeId {
        NodeId(0)
    }

    pub fn node(&self, id: NodeId) -> Option<&DiskNode> {
        self.nodes.get(id.0)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut DiskNode> {
        self.nodes.get_mut(id.0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_child(
        &mut self,
        parent: NodeId,
        name: String,
        is_dir: bool,
        disk_bytes: u64,
        apparent_bytes: u64,
        modified_secs: Option<i64>,
    ) -> NodeId {
        let id = NodeId(self.nodes.len());
        let is_hidden = name.starts_with('.');
        self.nodes.push(DiskNode {
            id,
            parent: Some(parent),
            name,
            is_dir,
            is_hidden,
            disk_bytes,
            apparent_bytes,
            file_count: 0,
            dir_count: 0,
            error_count: 0,
            modified_secs,
            children: Vec::new(),
        });
        if let Some(p) = self.nodes.get_mut(parent.0) {
            p.children.push(id);
        }
        id
    }

    /// Recompute bottom-up aggregate totals (`disk_bytes`, `apparent_bytes`, `file_count`, `dir_count`, `error_count`)
    /// from leaf entries up to root. Assumes parents always precede children in `self.nodes` (true for BFS/DFS insertion).
    pub fn roll_up_totals(&mut self) {
        for idx in (1..self.nodes.len()).rev() {
            let (parent, is_dir, db, ab, fc, dc, ec) = {
                let n = &self.nodes[idx];
                (
                    n.parent,
                    n.is_dir,
                    n.disk_bytes,
                    n.apparent_bytes,
                    n.file_count,
                    n.dir_count,
                    n.error_count,
                )
            };
            if let Some(pid) = parent
                && let Some(p) = self.nodes.get_mut(pid.0)
            {
                p.disk_bytes = p.disk_bytes.saturating_add(db);
                p.apparent_bytes = p.apparent_bytes.saturating_add(ab);
                p.file_count = p.file_count.saturating_add(fc + u64::from(!is_dir));
                p.dir_count = p.dir_count.saturating_add(dc + u64::from(is_dir));
                p.error_count = p.error_count.saturating_add(ec);
            }
        }
    }

    /// Reconstruct full filesystem path for `id`.
    pub fn path_of(&self, id: NodeId) -> PathBuf {
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = Some(id);
        while let Some(cid) = cur {
            let Some(n) = self.nodes.get(cid.0) else {
                break;
            };
            if n.parent.is_some() {
                parts.push(&n.name);
            }
            cur = n.parent;
        }
        let mut path = self.root_path.clone();
        for seg in parts.into_iter().rev() {
            path.push(seg);
        }
        path
    }

    /// Path of `id` relative to `base` (falling back to filename).
    pub fn relative_path_from(&self, base: NodeId, id: NodeId) -> String {
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = Some(id);
        while let Some(cid) = cur {
            if cid == base {
                break;
            }
            let Some(n) = self.nodes.get(cid.0) else {
                break;
            };
            if n.parent.is_some() {
                parts.push(&n.name);
            }
            cur = n.parent;
        }
        parts.reverse();
        if parts.is_empty() {
            self.node(id).map(|n| n.name.clone()).unwrap_or_default()
        } else {
            parts.join("/")
        }
    }

    /// Remove `id` from its parent's children and reclaim its bytes/counts up all ancestors in O(depth).
    pub fn remove_node(&mut self, id: NodeId) -> bool {
        let Some(node) = self.nodes.get(id.0) else {
            return false;
        };
        let Some(parent_id) = node.parent else {
            return false;
        };
        let db = node.disk_bytes;
        let ab = node.apparent_bytes;
        let fc = node.file_count + u64::from(!node.is_dir);
        let dc = node.dir_count + u64::from(node.is_dir);
        let ec = node.error_count;

        if let Some(parent) = self.nodes.get_mut(parent_id.0) {
            let before = parent.children.len();
            parent.children.retain(|c| *c != id);
            if parent.children.len() == before {
                return false;
            }
        }
        if let Some(n) = self.nodes.get_mut(id.0) {
            n.parent = None;
        }

        let mut anc = Some(parent_id);
        while let Some(aid) = anc {
            if let Some(a) = self.nodes.get_mut(aid.0) {
                a.disk_bytes = a.disk_bytes.saturating_sub(db);
                a.apparent_bytes = a.apparent_bytes.saturating_sub(ab);
                a.file_count = a.file_count.saturating_sub(fc);
                a.dir_count = a.dir_count.saturating_sub(dc);
                a.error_count = a.error_count.saturating_sub(ec);
                anc = a.parent;
            } else {
                break;
            }
        }
        true
    }

    /// Replace `target` subtree with a freshly scanned `sub` tree, bubbling exact byte/count deltas up to root.
    pub fn replace_subtree(&mut self, target: NodeId, sub: &DiskTree) -> bool {
        let Some(sub_root) = sub.nodes.first() else {
            return false;
        };
        let Some(old) = self.nodes.get(target.0).cloned() else {
            return false;
        };

        let new_db = sub_root.disk_bytes;
        let new_ab = sub_root.apparent_bytes;
        let new_fc = sub_root.file_count;
        let new_dc = sub_root.dir_count;
        let new_ec = sub_root.error_count;

        // Remap `sub` nodes (skipping sub's root 0, which maps onto `target`)
        let base_offset = self.nodes.len();
        let mut new_root_children = Vec::with_capacity(sub_root.children.len());
        for &cid in &sub_root.children {
            new_root_children.push(NodeId(base_offset + cid.0 - 1));
        }

        for n in sub.nodes.iter().skip(1) {
            let new_id = NodeId(base_offset + n.id.0 - 1);
            let new_parent = match n.parent {
                Some(NodeId(0)) => Some(target),
                Some(pid) => Some(NodeId(base_offset + pid.0 - 1)),
                None => None,
            };
            let remapped_children = n
                .children
                .iter()
                .map(|c| NodeId(base_offset + c.0 - 1))
                .collect();
            self.nodes.push(DiskNode {
                id: new_id,
                parent: new_parent,
                name: n.name.clone(),
                is_dir: n.is_dir,
                is_hidden: n.is_hidden,
                disk_bytes: n.disk_bytes,
                apparent_bytes: n.apparent_bytes,
                file_count: n.file_count,
                dir_count: n.dir_count,
                error_count: n.error_count,
                modified_secs: n.modified_secs,
                children: remapped_children,
            });
        }

        if let Some(t) = self.nodes.get_mut(target.0) {
            t.disk_bytes = new_db;
            t.apparent_bytes = new_ab;
            t.file_count = new_fc;
            t.dir_count = new_dc;
            t.error_count = new_ec;
            t.children = new_root_children;
        }

        let delta_db = new_db as i128 - old.disk_bytes as i128;
        let delta_ab = new_ab as i128 - old.apparent_bytes as i128;
        let delta_fc = new_fc as i128 - old.file_count as i128;
        let delta_dc = new_dc as i128 - old.dir_count as i128;
        let delta_ec = new_ec as i64 - old.error_count as i64;

        let mut anc = old.parent;
        while let Some(aid) = anc {
            if let Some(a) = self.nodes.get_mut(aid.0) {
                a.disk_bytes = (a.disk_bytes as i128 + delta_db).max(0) as u64;
                a.apparent_bytes = (a.apparent_bytes as i128 + delta_ab).max(0) as u64;
                a.file_count = (a.file_count as i128 + delta_fc).max(0) as u64;
                a.dir_count = (a.dir_count as i128 + delta_dc).max(0) as u64;
                a.error_count = (a.error_count as i64 + delta_ec).max(0) as u32;
                anc = a.parent;
            } else {
                break;
            }
        }
        true
    }

    /// Return up to `limit` heaviest individual files anywhere under `subtree_root`.
    pub fn largest_files(
        &self,
        subtree_root: NodeId,
        show_hidden: bool,
        metric: SizeMetric,
        limit: usize,
    ) -> Vec<(NodeId, u64)> {
        let mut files = Vec::new();
        let mut stack = vec![subtree_root];
        while let Some(cid) = stack.pop() {
            let Some(n) = self.nodes.get(cid.0) else {
                continue;
            };
            if cid != subtree_root && !show_hidden && n.is_hidden {
                continue;
            }
            if n.is_dir {
                for &ch in &n.children {
                    stack.push(ch);
                }
            } else {
                files.push((cid, n.bytes(metric)));
            }
        }
        files.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.0.cmp(&b.0.0))
        });
        files.truncate(limit);
        files
    }

    /// Aggregate files under `subtree_root` by normalized file extension.
    pub fn breakdown_by_extension(
        &self,
        subtree_root: NodeId,
        show_hidden: bool,
        metric: SizeMetric,
    ) -> Vec<ExtensionBucket> {
        let mut map: HashMap<String, ExtensionBucket> = HashMap::new();
        let mut stack = vec![subtree_root];
        while let Some(cid) = stack.pop() {
            let Some(n) = self.nodes.get(cid.0) else {
                continue;
            };
            if cid != subtree_root && !show_hidden && n.is_hidden {
                continue;
            }
            if n.is_dir {
                for &ch in &n.children {
                    stack.push(ch);
                }
            } else {
                let ext = Path::new(&n.name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .filter(|e| !e.is_empty());
                let (key, label) = match ext {
                    Some(e) => (e.clone(), format!(".{e}")),
                    None => ("__none__".to_string(), "(no ext)".to_string()),
                };
                let sz = n.bytes(metric);
                let bucket = map.entry(key.clone()).or_insert_with(|| ExtensionBucket {
                    key,
                    label,
                    bytes: 0,
                    count: 0,
                    node_ids: Vec::new(),
                });
                bucket.bytes = bucket.bytes.saturating_add(sz);
                bucket.count += 1;
                bucket.node_ids.push(cid);
            }
        }

        let mut out: Vec<ExtensionBucket> = map.into_values().collect();
        for b in &mut out {
            b.node_ids.sort_by(|a, b_id| {
                let sa = self.node(*a).map(|n| n.bytes(metric)).unwrap_or(0);
                let sb = self.node(*b_id).map(|n| n.bytes(metric)).unwrap_or(0);
                sb.cmp(&sa)
            });
        }
        out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.key.cmp(&b.key)));
        out
    }

    /// Collect cached directory `(path, disk_bytes, apparent_bytes)` pairs (bounded to keep cache compact).
    pub fn collect_dir_sizes(&self, max_entries: usize) -> Vec<(PathBuf, u64, u64)> {
        let mut out = Vec::new();
        for n in &self.nodes {
            if n.is_dir {
                out.push((self.path_of(n.id), n.disk_bytes, n.apparent_bytes));
                if out.len() >= max_entries {
                    break;
                }
            }
        }
        out
    }
}

/// Thread-safe cache of recently analyzed directory sizes powering zero-I/O `FilesView` badges
/// and `home:///` Bento Grid live previews.
#[derive(Debug, Clone, Default)]
pub struct DiskUsageCache {
    inner: Arc<RwLock<DiskCacheStore>>,
}

#[derive(Debug, Default)]
struct DiskCacheStore {
    dir_sizes: HashMap<PathBuf, (u64, u64)>,
    last_summary: Option<LastScanSummary>,
    active_scans: usize,
}

#[derive(Debug, Clone)]
pub struct LastScanSummary {
    pub root: PathBuf,
    pub disk_bytes: u64,
    pub apparent_bytes: u64,
    pub total_items: u64,
    pub top_children: Vec<(String, u64, bool)>,
}

impl DiskUsageCache {
    pub fn record_tree(&self, tree: &DiskTree) {
        let Some(root) = tree.node(tree.root()) else {
            return;
        };
        let mut top: Vec<(String, u64, bool)> = root
            .children
            .iter()
            .filter_map(|&cid| tree.node(cid))
            .map(|n| (n.name.clone(), n.disk_bytes, n.is_dir))
            .collect();
        top.sort_by_key(|a| std::cmp::Reverse(a.1));
        top.truncate(6);

        let summary = LastScanSummary {
            root: tree.root_path.clone(),
            disk_bytes: root.disk_bytes,
            apparent_bytes: root.apparent_bytes,
            total_items: root.total_items(),
            top_children: top,
        };
        let entries = tree.collect_dir_sizes(25_000);
        if let Ok(mut guard) = self.inner.write() {
            if guard.dir_sizes.len() > 50_000 {
                guard.dir_sizes.clear();
            }
            for (p, db, ab) in entries {
                guard.dir_sizes.insert(p, (db, ab));
            }
            guard.last_summary = Some(summary);
        }
    }

    pub fn lookup_dir_disk_bytes(&self, path: &Path) -> Option<u64> {
        self.inner
            .read()
            .ok()
            .and_then(|g| g.dir_sizes.get(path).map(|(db, _)| *db))
    }

    pub fn last_summary(&self) -> Option<LastScanSummary> {
        self.inner.read().ok().and_then(|g| g.last_summary.clone())
    }

    pub fn set_scanning_delta(&self, delta: isize) {
        if let Ok(mut g) = self.inner.write() {
            if delta >= 0 {
                g.active_scans = g.active_scans.saturating_add(delta as usize);
            } else {
                g.active_scans = g.active_scans.saturating_sub(delta.unsigned_abs());
            }
        }
    }

    pub fn active_scans(&self) -> usize {
        self.inner.read().map(|g| g.active_scans).unwrap_or(0)
    }
}

/// Format byte sizes in crisp IEC binary units (`B`, `KiB`, `MiB`, `GiB`, `TiB`).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TIB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.1} TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format compact counts (`1.2k`, `45.3k`, `1.4M`).
pub fn format_count(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}
