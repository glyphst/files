use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(pub usize);

const NONE_NODE_IDX: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LargestFileHints {
    disk_all: u32,
    disk_vis: u32,
    apparent_all: u32,
    apparent_vis: u32,
}

impl LargestFileHints {
    const NONE: Self = Self {
        disk_all: NONE_NODE_IDX,
        disk_vis: NONE_NODE_IDX,
        apparent_all: NONE_NODE_IDX,
        apparent_vis: NONE_NODE_IDX,
    };

    fn for_file(id: NodeId, is_hidden: bool) -> Self {
        let raw = u32::try_from(id.0)
            .ok()
            .filter(|&v| v != NONE_NODE_IDX)
            .unwrap_or(NONE_NODE_IDX);
        let vis = if is_hidden { NONE_NODE_IDX } else { raw };
        Self {
            disk_all: raw,
            disk_vis: vis,
            apparent_all: raw,
            apparent_vis: vis,
        }
    }

    fn get(self, show_hidden: bool, metric: SizeMetric) -> Option<NodeId> {
        let raw = match (metric, show_hidden) {
            (SizeMetric::DiskUsage, true) => self.disk_all,
            (SizeMetric::DiskUsage, false) => self.disk_vis,
            (SizeMetric::Apparent, true) => self.apparent_all,
            (SizeMetric::Apparent, false) => self.apparent_vis,
        };
        (raw != NONE_NODE_IDX).then_some(NodeId(raw as usize))
    }
}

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
    largest_hints: LargestFileHints,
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

/// Arena-indexed directory size tree supporting O(depth) deletion reclamation,
/// O(1) largest-file-in-subtree lookups, and subtree replacement.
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
            largest_hints: LargestFileHints::NONE,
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
        let largest_hints = if is_dir {
            LargestFileHints::NONE
        } else {
            LargestFileHints::for_file(id, is_hidden)
        };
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
            largest_hints,
        });
        if let Some(p) = self.nodes.get_mut(parent.0) {
            p.children.push(id);
        }
        id
    }

    fn better_hint(&self, cur: u32, cand: u32, metric: SizeMetric) -> u32 {
        if cand == NONE_NODE_IDX {
            return cur;
        }
        if cur == NONE_NODE_IDX {
            return cand;
        }
        let cur_b = self
            .nodes
            .get(cur as usize)
            .map(|n| n.bytes(metric))
            .unwrap_or(0);
        let cand_b = self
            .nodes
            .get(cand as usize)
            .map(|n| n.bytes(metric))
            .unwrap_or(0);
        if cand_b > cur_b || (cand_b == cur_b && cand < cur) {
            cand
        } else {
            cur
        }
    }

    fn recompute_dir_hints(&mut self, dir_id: NodeId) -> bool {
        let Some(dir) = self.nodes.get(dir_id.0) else {
            return false;
        };
        if !dir.is_dir {
            return false;
        }
        let old = dir.largest_hints;
        let mut next = LargestFileHints::NONE;
        // Read children indices by copying/iterating via index so we can read `self.nodes` cleanly.
        let child_len = dir.children.len();
        for i in 0..child_len {
            let cid = self.nodes[dir_id.0].children[i];
            let Some(c) = self.nodes.get(cid.0) else {
                continue;
            };
            let ch = c.largest_hints;
            let c_hidden = c.is_hidden;
            next.disk_all = self.better_hint(next.disk_all, ch.disk_all, SizeMetric::DiskUsage);
            next.apparent_all =
                self.better_hint(next.apparent_all, ch.apparent_all, SizeMetric::Apparent);
            if !c_hidden {
                next.disk_vis =
                    self.better_hint(next.disk_vis, ch.disk_vis, SizeMetric::DiskUsage);
                next.apparent_vis =
                    self.better_hint(next.apparent_vis, ch.apparent_vis, SizeMetric::Apparent);
            }
        }
        if let Some(d) = self.nodes.get_mut(dir_id.0) {
            d.largest_hints = next;
        }
        old != next
    }

    /// Recompute bottom-up aggregate totals (`disk_bytes`, `apparent_bytes`, `file_count`,
    /// `dir_count`, `error_count`, and O(1) `largest_hints`) from leaf entries up to root.
    /// Assumes parents always precede children in `self.nodes` (true for BFS/DFS insertion).
    pub fn roll_up_totals(&mut self) {
        for idx in (1..self.nodes.len()).rev() {
            let (parent, is_dir, is_hidden, db, ab, fc, dc, ec, child_hints) = {
                let n = &self.nodes[idx];
                (
                    n.parent,
                    n.is_dir,
                    n.is_hidden,
                    n.disk_bytes,
                    n.apparent_bytes,
                    n.file_count,
                    n.dir_count,
                    n.error_count,
                    n.largest_hints,
                )
            };
            if let Some(pid) = parent
                && pid.0 < self.nodes.len()
            {
                let cur_hints = self.nodes[pid.0].largest_hints;
                let disk_all = self.better_hint(
                    cur_hints.disk_all,
                    child_hints.disk_all,
                    SizeMetric::DiskUsage,
                );
                let apparent_all = self.better_hint(
                    cur_hints.apparent_all,
                    child_hints.apparent_all,
                    SizeMetric::Apparent,
                );
                let (disk_vis, apparent_vis) = if !is_hidden {
                    (
                        self.better_hint(
                            cur_hints.disk_vis,
                            child_hints.disk_vis,
                            SizeMetric::DiskUsage,
                        ),
                        self.better_hint(
                            cur_hints.apparent_vis,
                            child_hints.apparent_vis,
                            SizeMetric::Apparent,
                        ),
                    )
                } else {
                    (cur_hints.disk_vis, cur_hints.apparent_vis)
                };

                let p = &mut self.nodes[pid.0];
                p.disk_bytes = p.disk_bytes.saturating_add(db);
                p.apparent_bytes = p.apparent_bytes.saturating_add(ab);
                p.file_count = p.file_count.saturating_add(fc + u64::from(!is_dir));
                p.dir_count = p.dir_count.saturating_add(dc + u64::from(is_dir));
                p.error_count = p.error_count.saturating_add(ec);
                p.largest_hints = LargestFileHints {
                    disk_all,
                    disk_vis,
                    apparent_all,
                    apparent_vis,
                };
            }
        }
    }

    /// O(1) lookup of the single largest regular file anywhere under `subtree_root`.
    pub fn largest_file_in_subtree(
        &self,
        subtree_root: NodeId,
        show_hidden: bool,
        metric: SizeMetric,
    ) -> Option<(NodeId, u64)> {
        let root = self.node(subtree_root)?;
        if !root.is_dir {
            return Some((subtree_root, root.bytes(metric)));
        }
        let fid = root.largest_hints.get(show_hidden, metric)?;
        let file = self.node(fid)?;
        Some((fid, file.bytes(metric)))
    }

    /// Return `true` if `id` is still connected to `root()` via valid `parent` pointers.
    pub fn is_attached(&self, id: NodeId) -> bool {
        if id == self.root() {
            return !self.nodes.is_empty();
        }
        let mut cur = id;
        let mut steps = 0usize;
        while cur != self.root() {
            let Some(n) = self.nodes.get(cur.0) else {
                return false;
            };
            let Some(pid) = n.parent else {
                return false;
            };
            cur = pid;
            steps += 1;
            if steps > self.nodes.len() {
                return false;
            }
        }
        true
    }

    /// Walk upward from `id` until reaching an attached node (falling back to `root()`).
    pub fn nearest_attached_ancestor(&self, id: NodeId) -> NodeId {
        let mut cur = Some(id);
        let mut steps = 0usize;
        while let Some(cid) = cur {
            if self.is_attached(cid) {
                return cid;
            }
            cur = self.nodes.get(cid.0).and_then(|n| n.parent);
            steps += 1;
            if steps > self.nodes.len() {
                break;
            }
        }
        self.root()
    }

    /// Locate a live (attached) node by its full filesystem path.
    pub fn find_node_by_path(&self, target: &Path) -> Option<NodeId> {
        let rel = target.strip_prefix(&self.root_path).ok()?;
        let mut cur = self.root();
        for comp in rel.components() {
            let seg = comp.as_os_str().to_string_lossy();
            let next = self
                .node(cur)?
                .children
                .iter()
                .copied()
                .find(|&cid| self.node(cid).is_some_and(|n| n.name == seg))?;
            cur = next;
        }
        Some(cur)
    }

    /// Reconstruct full filesystem path for `id`.
    pub fn path_of(&self, id: NodeId) -> PathBuf {
        let mut parts: Vec<&str> = Vec::new();
        let mut cur = Some(id);
        let mut steps = 0usize;
        while let Some(cid) = cur {
            let Some(n) = self.nodes.get(cid.0) else {
                break;
            };
            if n.parent.is_some() {
                parts.push(&n.name);
            }
            cur = n.parent;
            steps += 1;
            if steps > self.nodes.len() {
                break;
            }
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
        let mut steps = 0usize;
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
            steps += 1;
            if steps > self.nodes.len() {
                break;
            }
        }
        parts.reverse();
        if parts.is_empty() {
            self.node(id).map(|n| n.name.clone()).unwrap_or_default()
        } else {
            parts.join("/")
        }
    }

    /// Remove `id` from its parent's children and reclaim its bytes/counts/largest-file hints
    /// up all ancestors in O(depth).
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
        let mut hints_dirty = true;
        while let Some(aid) = anc {
            let next_anc = if let Some(a) = self.nodes.get_mut(aid.0) {
                a.disk_bytes = a.disk_bytes.saturating_sub(db);
                a.apparent_bytes = a.apparent_bytes.saturating_sub(ab);
                a.file_count = a.file_count.saturating_sub(fc);
                a.dir_count = a.dir_count.saturating_sub(dc);
                a.error_count = a.error_count.saturating_sub(ec);
                a.parent
            } else {
                break;
            };
            if hints_dirty {
                hints_dirty = self.recompute_dir_hints(aid);
            }
            anc = next_anc;
        }
        true
    }

    /// Locate `path` in the live tree and remove it, returning `(removed_id, old_parent_id)`.
    pub fn remove_node_by_path(&mut self, path: &Path) -> Option<(NodeId, Option<NodeId>)> {
        let nid = self.find_node_by_path(path)?;
        let parent_id = self.node(nid).and_then(|n| n.parent);
        if self.remove_node(nid) {
            Some((nid, parent_id))
        } else {
            None
        }
    }

    /// Replace `target` subtree with a freshly scanned `sub` tree, bubbling exact byte/count/hint
    /// deltas up to root. Refuses to mutate detached nodes.
    pub fn replace_subtree(&mut self, target: NodeId, sub: &DiskTree) -> bool {
        if !self.is_attached(target) {
            return false;
        }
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

        let base_offset = self.nodes.len();
        let remap_id = |orig: NodeId| -> NodeId {
            if orig.0 == 0 {
                target
            } else {
                NodeId(base_offset + orig.0 - 1)
            }
        };
        let remap_hint = |raw: u32| -> u32 {
            if raw == NONE_NODE_IDX || raw == 0 {
                NONE_NODE_IDX
            } else {
                u32::try_from(base_offset + (raw as usize) - 1)
                    .ok()
                    .filter(|&v| v != NONE_NODE_IDX)
                    .unwrap_or(NONE_NODE_IDX)
            }
        };

        let mut new_root_children = Vec::with_capacity(sub_root.children.len());
        for &cid in &sub_root.children {
            if cid.0 > 0 {
                new_root_children.push(remap_id(cid));
            }
        }

        for n in sub.nodes.iter().skip(1) {
            let new_id = remap_id(n.id);
            let new_parent = n.parent.map(remap_id);
            let remapped_children = n
                .children
                .iter()
                .filter(|c| c.0 > 0)
                .map(|&c| remap_id(c))
                .collect();
            let remapped_hints = LargestFileHints {
                disk_all: remap_hint(n.largest_hints.disk_all),
                disk_vis: remap_hint(n.largest_hints.disk_vis),
                apparent_all: remap_hint(n.largest_hints.apparent_all),
                apparent_vis: remap_hint(n.largest_hints.apparent_vis),
            };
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
                largest_hints: remapped_hints,
            });
        }

        let new_root_hints = LargestFileHints {
            disk_all: remap_hint(sub_root.largest_hints.disk_all),
            disk_vis: remap_hint(sub_root.largest_hints.disk_vis),
            apparent_all: remap_hint(sub_root.largest_hints.apparent_all),
            apparent_vis: remap_hint(sub_root.largest_hints.apparent_vis),
        };
        if let Some(t) = self.nodes.get_mut(target.0) {
            t.disk_bytes = new_db;
            t.apparent_bytes = new_ab;
            t.file_count = new_fc;
            t.dir_count = new_dc;
            t.error_count = new_ec;
            t.children = new_root_children;
            t.largest_hints = new_root_hints;
        }

        let delta_db = new_db as i128 - old.disk_bytes as i128;
        let delta_ab = new_ab as i128 - old.apparent_bytes as i128;
        let delta_fc = new_fc as i128 - old.file_count as i128;
        let delta_dc = new_dc as i128 - old.dir_count as i128;
        let delta_ec = new_ec as i64 - old.error_count as i64;

        let mut anc = old.parent;
        let mut hints_dirty = true;
        while let Some(aid) = anc {
            let next_anc = if let Some(a) = self.nodes.get_mut(aid.0) {
                a.disk_bytes = (a.disk_bytes as i128 + delta_db).max(0) as u64;
                a.apparent_bytes = (a.apparent_bytes as i128 + delta_ab).max(0) as u64;
                a.file_count = (a.file_count as i128 + delta_fc).max(0) as u64;
                a.dir_count = (a.dir_count as i128 + delta_dc).max(0) as u64;
                a.error_count = (a.error_count as i64 + delta_ec).max(0) as u32;
                a.parent
            } else {
                break;
            };
            if hints_dirty {
                hints_dirty = self.recompute_dir_hints(aid);
            }
            anc = next_anc;
        }
        true
    }

    /// Return up to `limit` heaviest individual files anywhere under `subtree_root` using a bounded
    /// min-heap (O(N + K log K) time, O(K) memory instead of collecting & sorting every file).
    pub fn largest_files(
        &self,
        subtree_root: NodeId,
        show_hidden: bool,
        metric: SizeMetric,
        limit: usize,
    ) -> Vec<(NodeId, u64)> {
        if limit == 0 {
            return Vec::new();
        }
        if limit == 1 {
            return self
                .largest_file_in_subtree(subtree_root, show_hidden, metric)
                .into_iter()
                .collect();
        }
        let mut heap: BinaryHeap<Reverse<(u64, Reverse<usize>)>> =
            BinaryHeap::with_capacity(limit.min(4096) + 1);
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
                let sz = n.bytes(metric);
                let cand = (sz, Reverse(cid.0));
                if heap.len() < limit {
                    heap.push(Reverse(cand));
                } else if let Some(&Reverse(worst)) = heap.peek()
                    && cand > worst
                {
                    heap.pop();
                    heap.push(Reverse(cand));
                }
            }
        }
        let mut files: Vec<(NodeId, u64)> = heap
            .into_iter()
            .map(|Reverse((sz, Reverse(id)))| (NodeId(id), sz))
            .collect();
        files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.0.cmp(&b.0.0)));
        files
    }

    /// Aggregate files under `subtree_root` by normalized file extension with zero per-file
    /// `String` heap allocations for ASCII extensions up to 32 bytes.
    pub fn breakdown_by_extension(
        &self,
        subtree_root: NodeId,
        show_hidden: bool,
        metric: SizeMetric,
    ) -> Vec<ExtensionBucket> {
        let mut map: HashMap<String, ExtensionBucket> = HashMap::new();
        let mut stack = vec![subtree_root];
        let mut ext_buf = [0u8; 32];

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
                let sz = n.bytes(metric);
                let raw_ext = Path::new(&n.name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .filter(|e| !e.is_empty());

                match raw_ext {
                    None => {
                        if let Some(bucket) = map.get_mut("__none__") {
                            bucket.bytes = bucket.bytes.saturating_add(sz);
                            bucket.count += 1;
                            bucket.node_ids.push(cid);
                        } else {
                            map.insert(
                                "__none__".to_string(),
                                ExtensionBucket {
                                    key: "__none__".to_string(),
                                    label: "(no ext)".to_string(),
                                    bytes: sz,
                                    count: 1,
                                    node_ids: vec![cid],
                                },
                            );
                        }
                    }
                    Some(e) if e.is_ascii() && e.len() <= ext_buf.len() => {
                        for (dst, &b) in ext_buf.iter_mut().zip(e.as_bytes()) {
                            *dst = b.to_ascii_lowercase();
                        }
                        let key_str =
                            std::str::from_utf8(&ext_buf[..e.len()]).unwrap_or("__none__");
                        if let Some(bucket) = map.get_mut(key_str) {
                            bucket.bytes = bucket.bytes.saturating_add(sz);
                            bucket.count += 1;
                            bucket.node_ids.push(cid);
                        } else {
                            let key = key_str.to_string();
                            let label = format!(".{key}");
                            map.insert(
                                key.clone(),
                                ExtensionBucket {
                                    key,
                                    label,
                                    bytes: sz,
                                    count: 1,
                                    node_ids: vec![cid],
                                },
                            );
                        }
                    }
                    Some(e) => {
                        let key = e.to_ascii_lowercase();
                        if let Some(bucket) = map.get_mut(&key) {
                            bucket.bytes = bucket.bytes.saturating_add(sz);
                            bucket.count += 1;
                            bucket.node_ids.push(cid);
                        } else {
                            let label = format!(".{key}");
                            map.insert(
                                key.clone(),
                                ExtensionBucket {
                                    key,
                                    label,
                                    bytes: sz,
                                    count: 1,
                                    node_ids: vec![cid],
                                },
                            );
                        }
                    }
                }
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

    /// Collect cached directory `(path, disk_bytes, apparent_bytes)` pairs top-down (bounded to keep
    /// cache compact, skipping detached/deleted nodes without repeated `path_of` walks).
    pub fn collect_dir_sizes(&self, max_entries: usize) -> Vec<(PathBuf, u64, u64)> {
        let mut out = Vec::with_capacity(max_entries.min(4096));
        if self.nodes.is_empty() || max_entries == 0 {
            return out;
        }
        let mut stack: Vec<(NodeId, PathBuf)> = vec![(self.root(), self.root_path.clone())];
        while let Some((nid, path)) = stack.pop() {
            let Some(n) = self.nodes.get(nid.0) else {
                continue;
            };
            if !n.is_dir {
                continue;
            }
            out.push((path.clone(), n.disk_bytes, n.apparent_bytes));
            if out.len() >= max_entries {
                break;
            }
            for &cid in &n.children {
                if let Some(child) = self.nodes.get(cid.0)
                    && child.is_dir
                {
                    stack.push((cid, path.join(&child.name)));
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

fn build_last_summary(tree: &DiskTree) -> Option<LastScanSummary> {
    let root = tree.node(tree.root())?;
    let mut top: Vec<(String, u64, bool)> = root
        .children
        .iter()
        .filter_map(|&cid| tree.node(cid))
        .map(|n| (n.name.clone(), n.disk_bytes, n.is_dir))
        .collect();
    top.sort_by_key(|a| Reverse(a.1));
    top.truncate(6);

    Some(LastScanSummary {
        root: tree.root_path.clone(),
        disk_bytes: root.disk_bytes,
        apparent_bytes: root.apparent_bytes,
        total_items: root.total_items(),
        top_children: top,
    })
}

impl DiskUsageCache {
    pub fn record_tree(&self, tree: &DiskTree) {
        let Some(summary) = build_last_summary(tree) else {
            return;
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

    /// O(depth) UI-thread cache update after deleting a file or directory from `tree`.
    pub fn record_node_removed(
        &self,
        tree: &DiskTree,
        removed_path: &Path,
        old_parent: Option<NodeId>,
    ) {
        self.refresh_ancestors_with_removal(tree, Some(removed_path), old_parent);
    }

    /// O(depth) UI-thread cache refresh for ancestor directories and `last_summary` after a
    /// subtree replacement.
    pub fn refresh_ancestors(&self, tree: &DiskTree, start: Option<NodeId>) {
        self.refresh_ancestors_with_removal(tree, None, start);
    }

    fn refresh_ancestors_with_removal(
        &self,
        tree: &DiskTree,
        removed_path: Option<&Path>,
        start: Option<NodeId>,
    ) {
        let summary = build_last_summary(tree);
        let mut updated_ancestors = Vec::new();
        let mut cur = start;
        let mut steps = 0usize;
        while let Some(aid) = cur {
            let Some(n) = tree.node(aid) else {
                break;
            };
            updated_ancestors.push((tree.path_of(aid), n.disk_bytes, n.apparent_bytes));
            cur = n.parent;
            steps += 1;
            if steps > tree.nodes.len() {
                break;
            }
        }
        if let Ok(mut guard) = self.inner.write() {
            if let Some(rp) = removed_path {
                guard.dir_sizes.remove(rp);
            }
            for (p, db, ab) in updated_ancestors {
                guard.dir_sizes.insert(p, (db, ab));
            }
            if let Some(s) = summary {
                guard.last_summary = Some(s);
            }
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
