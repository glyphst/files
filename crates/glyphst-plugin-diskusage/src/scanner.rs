use crate::tree::{DiskTree, NodeId};
use glyphst_sdk::{CancelFlag, StreamSender, ViewMessage};
use std::collections::{HashSet, VecDeque};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

#[derive(Debug, Clone, Copy)]
pub struct ScanOptions {
    pub same_filesystem: bool,
    pub publish_interval: Duration,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            same_filesystem: true,
            publish_interval: Duration::from_millis(100),
        }
    }
}

/// Streaming snapshot message delivered from the parallel disk scanner to `DiskUsageView`.
pub struct ScanSnapshotMsg {
    pub generation: u64,
    /// When `Some(id)`, merge this scanned subtree into `id` instead of replacing the whole tree.
    pub target_node: Option<NodeId>,
    pub tree: Arc<DiskTree>,
    pub scanned_items: u64,
    pub scanning: bool,
    pub cancelled: bool,
    pub elapsed_ms: u64,
}

#[cfg(unix)]
fn file_sizes_and_inode(meta: &Metadata) -> (u64, u64, Option<(u64, u64)>, u64) {
    use std::os::unix::fs::MetadataExt;
    let apparent = meta.len();
    let disk = meta.blocks().saturating_mul(512);
    let inode_key = (meta.nlink() > 1).then(|| (meta.dev(), meta.ino()));
    (disk, apparent, inode_key, meta.dev())
}

#[cfg(not(unix))]
fn file_sizes_and_inode(meta: &Metadata) -> (u64, u64, Option<(u64, u64)>, u64) {
    let apparent = meta.len();
    (apparent, apparent, None, 0)
}

fn modified_epoch(meta: &Metadata) -> Option<i64> {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

struct ScannedEntry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    disk_bytes: u64,
    apparent_bytes: u64,
    inode_key: Option<(u64, u64)>,
    modified_secs: Option<i64>,
    enter_subdir: bool,
}

struct WorkQueue {
    queue: Mutex<VecDeque<(NodeId, PathBuf)>>,
    cv: Condvar,
    active_dirs: AtomicUsize,
}

/// Run a non-blocking multi-threaded directory scan, emitting throttled live `ScanSnapshotMsg` snapshots
/// via `sender` and respecting cooperative `cancel`.
pub fn scan_directory_streaming(
    root: PathBuf,
    generation: u64,
    target_node: Option<NodeId>,
    opts: ScanOptions,
    cancel: &CancelFlag,
    sender: Option<&StreamSender>,
) -> DiskTree {
    let started = Instant::now();
    let root_meta = std::fs::symlink_metadata(&root).ok();
    let root_dev = root_meta
        .as_ref()
        .map(|m| file_sizes_and_inode(m).3)
        .unwrap_or(0);

    let tree_shared = Mutex::new(DiskTree::new(root.clone()));
    if let Some(ref m) = root_meta
        && let Ok(mut t) = tree_shared.lock()
    {
        let (db, ab, _, _) = file_sizes_and_inode(m);
        if let Some(rn) = t.node_mut(NodeId(0)) {
            rn.disk_bytes = db;
            rn.apparent_bytes = ab;
            rn.modified_secs = modified_epoch(m);
        }
    }

    let seen_inodes: Mutex<HashSet<(u64, u64)>> = Mutex::new(HashSet::new());
    let scanned_items = AtomicU64::new(0);
    let last_publish = Mutex::new(Instant::now());

    let wq = WorkQueue {
        queue: Mutex::new(VecDeque::from([(NodeId(0), root)])),
        cv: Condvar::new(),
        active_dirs: AtomicUsize::new(1),
    };

    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4);

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    if cancel.is_cancelled() {
                        wq.cv.notify_all();
                        break;
                    }

                    let next_item = {
                        let mut q = wq.queue.lock().unwrap();
                        loop {
                            if cancel.is_cancelled() {
                                break None;
                            }
                            if let Some(item) = q.pop_front() {
                                break Some(item);
                            }
                            if wq.active_dirs.load(Ordering::Acquire) == 0 {
                                break None;
                            }
                            let (guard, _) =
                                wq.cv.wait_timeout(q, Duration::from_millis(25)).unwrap();
                            q = guard;
                        }
                    };

                    let Some((parent_id, dir_path)) = next_item else {
                        break;
                    };

                    let read_res = std::fs::read_dir(&dir_path);
                    let mut batch: Vec<ScannedEntry> = Vec::new();
                    let mut dir_err: Option<String> = None;

                    match read_res {
                        Ok(rd) => {
                            for entry_res in rd {
                                if cancel.is_cancelled() {
                                    break;
                                }
                                let Ok(entry) = entry_res else {
                                    dir_err = Some(format!(
                                        "{}: entry read error",
                                        dir_path.display()
                                    ));
                                    continue;
                                };
                                let path = entry.path();
                                let name = entry.file_name().to_string_lossy().to_string();
                                let meta = match entry.metadata() {
                                    Ok(m) => m,
                                    Err(e) => {
                                        dir_err = Some(format!("{}: {e}", path.display()));
                                        continue;
                                    }
                                };
                                let ft = meta.file_type();
                                let is_symlink = ft.is_symlink();
                                let is_dir = ft.is_dir() && !is_symlink;
                                let (disk_bytes, apparent_bytes, inode_key, dev) =
                                    file_sizes_and_inode(&meta);
                                let same_fs_ok = !opts.same_filesystem || dev == root_dev;
                                let enter_subdir = is_dir && same_fs_ok;
                                let (eff_disk, eff_app) = if same_fs_ok {
                                    (disk_bytes, apparent_bytes)
                                } else {
                                    (0, 0)
                                };
                                batch.push(ScannedEntry {
                                    name,
                                    path,
                                    is_dir,
                                    disk_bytes: eff_disk,
                                    apparent_bytes: eff_app,
                                    inode_key: (!is_dir).then_some(inode_key).flatten(),
                                    modified_secs: modified_epoch(&meta),
                                    enter_subdir,
                                });
                            }
                        }
                        Err(e) => {
                            dir_err = Some(format!("{}: {e}", dir_path.display()));
                        }
                    }

                    // Merge directory batch into shared tree with a single brief lock per directory
                    let mut subdirs_to_push: Vec<(NodeId, PathBuf)> = Vec::new();
                    let mut count_added = 0u64;
                    {
                        let mut inodes = seen_inodes.lock().unwrap();
                        let mut tree = tree_shared.lock().unwrap();
                        if let Some(err_str) = dir_err {
                            if let Some(pn) = tree.node_mut(parent_id) {
                                pn.error_count = pn.error_count.saturating_add(1);
                            }
                            if tree.sample_errors.len() < 32 {
                                tree.sample_errors.push(err_str);
                            }
                        }
                        for item in batch {
                            let (db, ab) = if let Some(key) = item.inode_key {
                                if inodes.insert(key) {
                                    (item.disk_bytes, item.apparent_bytes)
                                } else {
                                    // Hardlink already counted elsewhere -> keep entry visible with 0 incremental bytes
                                    (0, 0)
                                }
                            } else {
                                (item.disk_bytes, item.apparent_bytes)
                            };
                            let cid = tree.add_child(
                                parent_id,
                                item.name,
                                item.is_dir,
                                db,
                                ab,
                                item.modified_secs,
                            );
                            count_added += 1;
                            if item.enter_subdir {
                                subdirs_to_push.push((cid, item.path));
                            }
                        }
                    }

                    let total_scanned =
                        scanned_items.fetch_add(count_added, Ordering::Relaxed) + count_added;

                    if !subdirs_to_push.is_empty() && !cancel.is_cancelled() {
                        let added_dirs = subdirs_to_push.len();
                        wq.active_dirs.fetch_add(added_dirs, Ordering::AcqRel);
                        let mut q = wq.queue.lock().unwrap();
                        for sub in subdirs_to_push {
                            q.push_back(sub);
                        }
                        wq.cv.notify_all();
                    }

                    let remaining = wq.active_dirs.fetch_sub(1, Ordering::AcqRel) - 1;
                    if remaining == 0 {
                        wq.cv.notify_all();
                    }

                    // Throttled live progressive UI update!
                    if let Some(tx) = sender
                        && !cancel.is_cancelled()
                        && let Ok(mut lp) = last_publish.try_lock()
                        && lp.elapsed() >= opts.publish_interval
                    {
                        *lp = Instant::now();
                        drop(lp);
                        let mut snap_tree = tree_shared.lock().unwrap().clone();
                        snap_tree.roll_up_totals();
                        let _ = tx.send(ViewMessage::Custom(Box::new(ScanSnapshotMsg {
                            generation,
                            target_node,
                            tree: Arc::new(snap_tree),
                            scanned_items: total_scanned,
                            scanning: true,
                            cancelled: false,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                        })));
                    }
                }
            });
        }
    });

    let mut final_tree = tree_shared.into_inner().unwrap();
    final_tree.roll_up_totals();
    let total_scanned = scanned_items.load(Ordering::Relaxed);
    let was_cancelled = cancel.is_cancelled();

    if let Some(tx) = sender {
        let _ = tx.send(ViewMessage::Custom(Box::new(ScanSnapshotMsg {
            generation,
            target_node,
            tree: Arc::new(final_tree.clone()),
            scanned_items: total_scanned,
            scanning: false,
            cancelled: was_cancelled,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })));
    }
    final_tree
}

/// Synchronously scan a directory tree without streaming (convenience for tests).
pub fn scan_directory_sync(root: &Path, same_filesystem: bool) -> DiskTree {
    let cancel = CancelFlag::new();
    scan_directory_streaming(
        root.to_path_buf(),
        1,
        None,
        ScanOptions {
            same_filesystem,
            publish_interval: Duration::from_secs(60),
        },
        &cancel,
        None,
    )
}
