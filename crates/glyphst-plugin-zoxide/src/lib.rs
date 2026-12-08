pub mod db;
pub mod picker;

pub use db::{
    abbreviate_home, default_managed_db_path, default_system_db_path, format_relative_age,
    normalize_dir_path, now_epoch_secs, resolve_database, DbEnv, ResolvedDb, ResolvedDbOrigin,
    ZoxideDatabase, ZoxideDb, ZoxideDir, DB_VERSION,
};
pub use picker::ZoxideJumpSession;

use glyphst_sdk::{
    glyphs, ActionId, ActionInvocation, ActionMeta, ActionResult, AppEvent, AppPlugin,
    ContextMenuItem, GlobalActionCtx, GlobalPluginHook, OpenTarget, PluginRegistrar, PreviewMode,
    TaskOutcome, TaskRequest, Uri, ViewCtx, ViewMessage,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub mod actions {
    pub const JUMP: &str = "zoxide.jump";
    pub const JUMP_SPLIT: &str = "zoxide.jump_split";
    pub const ADD_CURRENT: &str = "zoxide.add_current";
    pub const REMOVE_CURRENT: &str = "zoxide.remove_current";
    pub const PRUNE_MISSING: &str = "zoxide.prune_missing";
    pub const INFO: &str = "zoxide.info";
}

/// Pure XMonad-Rust configuration for `ZoxidePlugin`.
#[derive(Debug, Clone)]
pub struct ZoxideConfig {
    /// Database selection strategy (default: `ZoxideDatabase::Auto`).
    pub database: ZoxideDatabase,
    /// Optional custom location for `glyphst-files`' managed `db.zo` (used in `Auto` and `Managed` modes).
    pub managed_path: Option<PathBuf>,
    /// Optional override for the system zoxide `db.zo` path (used in `Auto` and `System` modes).
    pub system_path: Option<PathBuf>,
    /// When `true`, reusing an external system `db.zo` will never write back to it (default `false`: read+write).
    pub read_only_system_db: bool,
    /// Automatically record directory visits as you browse `FilesView` (default `true`).
    pub track_visits: bool,
    /// Upstream zoxide aging ceiling (default `10_000.0`).
    pub max_age: f64,
    /// Path prefixes excluded from automatic visit recording (e.g., `/tmp`).
    pub exclude_dirs: Vec<PathBuf>,
    /// Live active-window preview mode inside `zoxide.jump`.
    pub preview_mode: PreviewMode,
    /// Debounce before previewing highlighted directories in the active window.
    pub preview_debounce: Duration,
    /// Include entries whose directory no longer exists on disk (tagged `[missing]`).
    pub show_missing: bool,
}

impl Default for ZoxideConfig {
    fn default() -> Self {
        Self {
            database: ZoxideDatabase::Auto,
            managed_path: None,
            system_path: None,
            read_only_system_db: false,
            track_visits: true,
            max_age: 10_000.0,
            exclude_dirs: vec![std::env::temp_dir()],
            preview_mode: PreviewMode::Auto,
            preview_debounce: Duration::from_millis(80),
            show_missing: false,
        }
    }
}

impl ZoxideConfig {
    pub fn resolve_db(&self) -> ResolvedDb {
        resolve_database(
            &self.database,
            self.managed_path.as_deref(),
            self.system_path.as_deref(),
            self.read_only_system_db,
            &DbEnv::from_system(),
        )
    }

    fn is_excluded(&self, path: &Path) -> bool {
        self.exclude_dirs.iter().any(|ex| path.starts_with(ex))
    }
}

/// Pure-Rust Zoxide plugin providing `db.zo` v3 compatibility, automatic visit tracking,
/// Managed-first Auto DB priority, atomic read-merge-write sharing, and live-preview Orderless jump.
#[derive(Debug, Clone, Default)]
pub struct ZoxidePlugin {
    pub config: ZoxideConfig,
}

impl ZoxidePlugin {
    pub fn new(config: ZoxideConfig) -> Self {
        Self { config }
    }

    pub fn database(mut self, db: ZoxideDatabase) -> Self {
        self.config.database = db;
        self
    }

    pub fn managed_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.managed_path = Some(path.into());
        self
    }

    pub fn system_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.system_path = Some(path.into());
        self
    }

    pub fn read_only_system_db(mut self, read_only: bool) -> Self {
        self.config.read_only_system_db = read_only;
        self
    }

    pub fn track_visits(mut self, enabled: bool) -> Self {
        self.config.track_visits = enabled;
        self
    }

    pub fn max_age(mut self, max_age: f64) -> Self {
        self.config.max_age = max_age.max(10.0);
        self
    }

    pub fn exclude_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.config.exclude_dirs = dirs;
        self
    }

    pub fn preview_mode(mut self, mode: PreviewMode) -> Self {
        self.config.preview_mode = mode;
        self
    }

    pub fn preview_debounce(mut self, delay: Duration) -> Self {
        self.config.preview_debounce = delay;
        self
    }

    pub fn show_missing(mut self, show: bool) -> Self {
        self.config.show_missing = show;
        self
    }
}

impl AppPlugin for ZoxidePlugin {
    fn id(&self) -> &'static str {
        "zoxide"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        let cfg = self.config.clone();
        reg.register_hook(Box::new(ZoxideHook::new(cfg)));

        let meta = [
            (
                actions::JUMP,
                "Zoxide Jump: fuzzy jump to frecent directory with live preview",
                "zoxide",
            ),
            (
                actions::JUMP_SPLIT,
                "Zoxide Jump (Split): fuzzy jump to frecent directory in side-by-side split",
                "zoxide",
            ),
            (
                actions::ADD_CURRENT,
                "Zoxide Add: record/boost current directory in active zoxide database",
                "zoxide",
            ),
            (
                actions::REMOVE_CURRENT,
                "Zoxide Remove: forget current directory from active zoxide database",
                "zoxide",
            ),
            (
                actions::PRUNE_MISSING,
                "Zoxide Prune: remove nonexistent directories from active zoxide database",
                "zoxide",
            ),
            (
                actions::INFO,
                "Zoxide Info: show active database path, origin, and entry count",
                "zoxide",
            ),
        ];
        for (id, desc, cat) in meta {
            reg.register_action(ActionMeta {
                id: ActionId::new(id),
                description: desc.into(),
                category: cat.into(),
            });
        }

        reg.register_keybindings(
            "zoxide",
            Box::new(|km| {
                km.bind_labeled(
                    "mode == 'normal'",
                    "space z z",
                    actions::JUMP,
                    Value::Null,
                    Some("Zoxide jump".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space z v",
                    actions::JUMP_SPLIT,
                    Value::Null,
                    Some("Zoxide jump (split)".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space z a",
                    actions::ADD_CURRENT,
                    Value::Null,
                    Some("Zoxide add current dir".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space z x",
                    actions::REMOVE_CURRENT,
                    Value::Null,
                    Some("Zoxide remove current dir".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space z p",
                    actions::PRUNE_MISSING,
                    Value::Null,
                    Some("Zoxide prune missing".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space z i",
                    actions::INFO,
                    Value::Null,
                    Some("Zoxide DB info".into()),
                )
                .bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "z z",
                    actions::JUMP,
                    Value::Null,
                    Some("Zoxide jump".into()),
                )
                .bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "z v",
                    actions::JUMP_SPLIT,
                    Value::Null,
                    Some("Zoxide jump (split)".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g z",
                    actions::JUMP,
                    Value::Null,
                    Some("Zoxide jump".into()),
                );
            }),
        );

        reg.register_context_menu_contributor(Box::new(|mctx| {
            if mctx.view_type != "files" {
                return Vec::new();
            }
            vec![
                ContextMenuItem::new("zoxide_jump", "Zoxide Jump...", actions::JUMP)
                    .key('z')
                    .icon(glyphs::ZOXIDE),
            ]
        }));
    }
}

struct ZoxideHook {
    config: ZoxideConfig,
    last_recorded: Option<String>,
    pending_visits: Arc<Mutex<Vec<String>>>,
    next_flush: Option<Instant>,
}

impl ZoxideHook {
    fn new(config: ZoxideConfig) -> Self {
        Self {
            config,
            last_recorded: None,
            pending_visits: Arc::new(Mutex::new(Vec::new())),
            next_flush: None,
        }
    }

    fn queue_visit_uri(&mut self, uri: &Uri, now: Instant) {
        if !self.config.track_visits {
            return;
        }
        let Some(path) = uri_to_local_dir(uri) else {
            return;
        };
        if self.config.is_excluded(&path) {
            return;
        }
        let norm = normalize_dir_path(&path.to_string_lossy());
        if norm.is_empty() || self.last_recorded.as_deref() == Some(norm.as_str()) {
            return;
        }
        self.last_recorded = Some(norm.clone());
        if let Ok(mut q) = self.pending_visits.lock() {
            q.push(norm);
        }
        if self.next_flush.is_none() {
            self.next_flush = Some(now);
        }
    }

    fn drain_pending(&mut self) -> Vec<String> {
        self.next_flush = None;
        self.pending_visits
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }
}

impl GlobalPluginHook for ZoxideHook {
    fn id(&self) -> &'static str {
        "zoxide"
    }

    fn on_event(&mut self, event: &AppEvent, now: Instant) {
        match event {
            AppEvent::DirectoryChanged { uri, .. } | AppEvent::WindowFocused { uri, .. } => {
                self.queue_visit_uri(uri, now);
            }
            _ => {}
        }
    }

    fn next_wakeup(&self) -> Option<Instant> {
        self.next_flush
    }

    fn on_tick_ctx(&mut self, _now: Instant, ctx: &mut ViewCtx) -> bool {
        let visits = self.drain_pending();
        if visits.is_empty() {
            return false;
        }
        let resolved = self.config.resolve_db();
        if resolved.read_only {
            return false;
        }
        let db_path = resolved.path;
        let max_age = self.config.max_age;
        ctx.run_vfs_task(Box::new(move |_vfs| {
            Box::pin(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    let ts = now_epoch_secs();
                    let _ = ZoxideDb::update_on_disk(&db_path, |db| {
                        for p in visits {
                            db.add(&p, ts, max_age);
                        }
                    });
                })
                .await;
                ViewMessage::TaskOutcome(TaskOutcome::default())
            })
        }));
        false
    }

    fn on_shutdown(&mut self) {
        let visits = self.drain_pending();
        if visits.is_empty() {
            return;
        }
        let resolved = self.config.resolve_db();
        if resolved.read_only {
            return;
        }
        let ts = now_epoch_secs();
        let _ = ZoxideDb::update_on_disk(&resolved.path, |db| {
            for p in visits {
                db.add(&p, ts, self.config.max_age);
            }
        });
    }

    fn handle_action(
        &mut self,
        action: &ActionInvocation,
        gctx: &mut GlobalActionCtx<'_>,
    ) -> ActionResult {
        match action.id.as_str() {
            actions::JUMP | actions::JUMP_SPLIT => {
                let target = if action.id.as_str() == actions::JUMP_SPLIT {
                    OpenTarget::SplitHorizontal
                } else {
                    OpenTarget::SameWindow
                };
                // Flush any queued visits before opening picker so freshly visited dirs show up right away!
                let visits = self.drain_pending();
                let resolved = self.config.resolve_db();
                if !visits.is_empty() && !resolved.read_only {
                    let ts = now_epoch_secs();
                    let _ = ZoxideDb::update_on_disk(&resolved.path, |db| {
                        for p in visits {
                            db.add(&p, ts, self.config.max_age);
                        }
                    });
                }
                let session = ZoxideJumpSession::new(
                    resolved,
                    target,
                    self.config.preview_mode,
                    self.config.preview_debounce,
                    self.config.max_age,
                    self.config.show_missing,
                );
                gctx.ctx.open_live_picker(Box::new(session));
                ActionResult::Handled
            }
            actions::ADD_CURRENT => {
                let Some(dir) = gctx.active_uri.and_then(uri_to_local_dir) else {
                    gctx.ctx
                        .set_error("No local directory active to record in zoxide");
                    return ActionResult::Handled;
                };
                let resolved = self.config.resolve_db();
                if resolved.read_only {
                    gctx.ctx.set_error(format!(
                        "Zoxide DB is read-only ({})",
                        resolved.path.display()
                    ));
                    return ActionResult::Handled;
                }
                let path_str = normalize_dir_path(&dir.to_string_lossy());
                let db_path = resolved.path;
                let max_age = self.config.max_age;
                let display = path_str.clone();
                gctx.ctx.push(glyphst_sdk::ViewCommand::Task(
                    TaskRequest::RunVfsTask {
                        buffer_id: gctx.ctx.buffer_id,
                        task: Box::new(move |_vfs| {
                            Box::pin(async move {
                                let res = tokio::task::spawn_blocking(move || {
                                    let ts = now_epoch_secs();
                                    ZoxideDb::update_on_disk(&db_path, |db| {
                                        db.add(&path_str, ts, max_age);
                                    })
                                })
                                .await;
                                match res {
                                    Ok(Ok(((), count))) => ViewMessage::TaskOutcome(TaskOutcome {
                                        status: Some(format!(
                                            "Zoxide recorded {display} ({count} dirs)"
                                        )),
                                        ..Default::default()
                                    }),
                                    Ok(Err(e)) => ViewMessage::TaskOutcome(TaskOutcome {
                                        error: Some(e),
                                        ..Default::default()
                                    }),
                                    Err(e) => ViewMessage::TaskOutcome(TaskOutcome {
                                        error: Some(format!("zoxide task failed: {e}")),
                                        ..Default::default()
                                    }),
                                }
                            })
                        }),
                    },
                ));
                ActionResult::Handled
            }
            actions::REMOVE_CURRENT => {
                let Some(dir) = gctx.active_uri.and_then(uri_to_local_dir) else {
                    gctx.ctx
                        .set_error("No local directory active to remove from zoxide");
                    return ActionResult::Handled;
                };
                let resolved = self.config.resolve_db();
                if resolved.read_only {
                    gctx.ctx.set_error(format!(
                        "Zoxide DB is read-only ({})",
                        resolved.path.display()
                    ));
                    return ActionResult::Handled;
                }
                let path_str = normalize_dir_path(&dir.to_string_lossy());
                let db_path = resolved.path;
                let display = path_str.clone();
                gctx.ctx.run_vfs_task(Box::new(move |_vfs| {
                    Box::pin(async move {
                        let res = tokio::task::spawn_blocking(move || {
                            ZoxideDb::update_on_disk(&db_path, |db| db.remove(&path_str))
                        })
                        .await;
                        match res {
                            Ok(Ok((true, count))) => ViewMessage::TaskOutcome(TaskOutcome {
                                status: Some(format!(
                                    "Zoxide forgot {display} ({count} dirs remaining)"
                                )),
                                ..Default::default()
                            }),
                            Ok(Ok((false, _))) => ViewMessage::TaskOutcome(TaskOutcome {
                                status: Some(format!("{display} was not in zoxide DB")),
                                ..Default::default()
                            }),
                            Ok(Err(e)) => ViewMessage::TaskOutcome(TaskOutcome {
                                error: Some(e),
                                ..Default::default()
                            }),
                            Err(e) => ViewMessage::TaskOutcome(TaskOutcome {
                                error: Some(format!("zoxide task failed: {e}")),
                                ..Default::default()
                            }),
                        }
                    })
                }));
                ActionResult::Handled
            }
            actions::PRUNE_MISSING => {
                let resolved = self.config.resolve_db();
                if resolved.read_only {
                    gctx.ctx.set_error(format!(
                        "Zoxide DB is read-only ({})",
                        resolved.path.display()
                    ));
                    return ActionResult::Handled;
                }
                let db_path = resolved.path;
                gctx.ctx.run_vfs_task(Box::new(move |_vfs| {
                    Box::pin(async move {
                        let res = tokio::task::spawn_blocking(move || {
                            ZoxideDb::update_on_disk(&db_path, |db| db.prune_missing())
                        })
                        .await;
                        match res {
                            Ok(Ok((removed, remaining))) => ViewMessage::TaskOutcome(TaskOutcome {
                                status: Some(format!(
                                    "Zoxide pruned {removed} missing dir(s) ({remaining} remaining)"
                                )),
                                ..Default::default()
                            }),
                            Ok(Err(e)) => ViewMessage::TaskOutcome(TaskOutcome {
                                error: Some(e),
                                ..Default::default()
                            }),
                            Err(e) => ViewMessage::TaskOutcome(TaskOutcome {
                                error: Some(format!("zoxide prune failed: {e}")),
                                ..Default::default()
                            }),
                        }
                    })
                }));
                ActionResult::Handled
            }
            actions::INFO => {
                let resolved = self.config.resolve_db();
                let db_path = resolved.path.clone();
                let origin = resolved.origin.label();
                let ro = if resolved.read_only {
                    " [read-only]"
                } else {
                    ""
                };
                gctx.ctx.run_vfs_task(Box::new(move |_vfs| {
                    Box::pin(async move {
                        let path_disp = db_path.display().to_string();
                        let res = tokio::task::spawn_blocking(move || ZoxideDb::load(&db_path)).await;
                        match res {
                            Ok(Ok(db)) => ViewMessage::TaskOutcome(TaskOutcome {
                                status: Some(format!(
                                    "Zoxide [{origin}{ro}]: {path_disp} ({} dirs)",
                                    db.dirs.len()
                                )),
                                ..Default::default()
                            }),
                            Ok(Err(e)) => ViewMessage::TaskOutcome(TaskOutcome {
                                error: Some(format!("Zoxide [{origin}]: {path_disp} — {e}")),
                                ..Default::default()
                            }),
                            Err(e) => ViewMessage::TaskOutcome(TaskOutcome {
                                error: Some(format!("zoxide info failed: {e}")),
                                ..Default::default()
                            }),
                        }
                    })
                }));
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }
}

fn uri_to_local_dir(uri: &Uri) -> Option<PathBuf> {
    if let Some(p) = uri.as_file_path() {
        if p.is_dir() {
            return Some(p);
        }
        return p.parent().map(Path::to_path_buf).filter(|pp| pp.is_dir());
    }
    if matches!(uri.scheme(), "du" | "term") {
        let p = PathBuf::from(uri.path());
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{KeyStroke, PickerDecision, PickerKeyCtx, PickerSession, SubstringMatcher};

    #[test]
    fn db_v3_codec_roundtrip_and_wire_layout_match_zoxide() {
        let mut db = ZoxideDb::default();
        db.dirs.push(ZoxideDir {
            path: "/home/user/proj".into(),
            rank: 4.5,
            last_accessed: 1_791_703_747,
        });
        db.dirs.push(ZoxideDir {
            path: "/var/log".into(),
            rank: 1.0,
            last_accessed: 1_791_700_000,
        });

        let bytes = db.encode_v3();
        // Verify exact zoxide v3 header bytes: u32 LE = 3, u64 LE = 2, u64 LE = 15 ("/home/user/proj")
        assert_eq!(&bytes[0..4], &3u32.to_le_bytes());
        assert_eq!(&bytes[4..12], &2u64.to_le_bytes());
        assert_eq!(&bytes[12..20], &15u64.to_le_bytes());
        assert_eq!(&bytes[20..35], b"/home/user/proj");

        let decoded = ZoxideDb::decode_v3(&bytes).unwrap();
        assert_eq!(decoded, db);

        // Reject corrupt / truncated / wrong version cleanly without panicking
        assert!(ZoxideDb::decode_v3(&[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
        assert!(ZoxideDb::decode_v3(&bytes[..25]).is_err());
        assert!(ZoxideDb::decode_v3(&[]).unwrap().dirs.is_empty());
    }

    #[test]
    fn frecency_buckets_and_aging_follow_zoxide_algorithm() {
        let now = 10_000_000u64;
        let recent_10m = ZoxideDir {
            path: "/a".into(),
            rank: 2.0,
            last_accessed: now - 600,
        };
        let recent_5h = ZoxideDir {
            path: "/b".into(),
            rank: 2.0,
            last_accessed: now - 5 * 3600,
        };
        let recent_3d = ZoxideDir {
            path: "/c".into(),
            rank: 2.0,
            last_accessed: now - 3 * 86_400,
        };
        let old_30d = ZoxideDir {
            path: "/d".into(),
            rank: 2.0,
            last_accessed: now - 30 * 86_400,
        };
        assert_eq!(recent_10m.frecency_score(now), 8.0);
        assert_eq!(recent_5h.frecency_score(now), 4.0);
        assert_eq!(recent_3d.frecency_score(now), 1.0);
        assert_eq!(old_30d.frecency_score(now), 0.5);

        let mut db = ZoxideDb {
            dirs: vec![
                ZoxideDir {
                    path: "/heavy".into(),
                    rank: 90.0,
                    last_accessed: now,
                },
                ZoxideDir {
                    path: "/tiny".into(),
                    rank: 1.0,
                    last_accessed: now,
                },
            ],
        };
        // Exceeding max_age=50 scales ranks by 0.9 * 50 / 92 = 0.489 -> /tiny drops below 1.0 and is pruned!
        db.add("/heavy", now + 10, 50.0);
        assert_eq!(db.dirs.len(), 1);
        assert_eq!(db.dirs[0].path, "/heavy");
        assert!((db.dirs[0].rank - 44.51).abs() < 0.1);
    }

    #[test]
    fn auto_database_priority_prefers_managed_over_later_installed_system_db() {
        let tmp = std::env::temp_dir().join(format!("glyphst_zoxide_prio_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let xdg = tmp.join("xdg");
        std::fs::create_dir_all(&xdg).unwrap();
        let env = DbEnv {
            zo_data_dir: None,
            xdg_data_home: Some(xdg.clone()),
            home: Some(tmp.clone()),
        };

        let managed = default_managed_db_path(&env);
        let system = default_system_db_path(&env);

        // 1. Neither exists -> creates/targets managed DB
        let r1 = resolve_database(&ZoxideDatabase::Auto, None, None, false, &env);
        assert_eq!(r1.path, managed);
        assert_eq!(r1.origin, ResolvedDbOrigin::Managed);

        // 2. Only system zoxide DB exists -> reuses system DB
        ZoxideDb::default().save_atomic(&system).unwrap();
        let r2 = resolve_database(&ZoxideDatabase::Auto, None, None, false, &env);
        assert_eq!(r2.path, system);
        assert_eq!(r2.origin, ResolvedDbOrigin::SystemExisting);
        assert!(!r2.read_only);

        // 2b. System DB with read_only_system_db = true
        let r2_ro = resolve_database(&ZoxideDatabase::Auto, None, None, true, &env);
        assert!(r2_ro.read_only);

        // 3. Managed DB also exists (user created managed first, then installed system zoxide later) -> prioritizes managed DB!
        ZoxideDb::default().save_atomic(&managed).unwrap();
        let r3 = resolve_database(&ZoxideDatabase::Auto, None, None, false, &env);
        assert_eq!(r3.path, managed);
        assert_eq!(r3.origin, ResolvedDbOrigin::Managed);

        // 4. Explicit overrides (System, Managed, Custom pointing at system path!)
        let r_sys = resolve_database(&ZoxideDatabase::System, None, None, false, &env);
        assert_eq!(r_sys.path, system);
        assert_eq!(r_sys.origin, ResolvedDbOrigin::SystemExplicit);

        let r_custom = resolve_database(
            &ZoxideDatabase::Custom(system.clone()),
            None,
            None,
            true,
            &env,
        );
        assert_eq!(r_custom.path, system);
        assert_eq!(r_custom.origin, ResolvedDbOrigin::Custom);
        assert!(!r_custom.read_only);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn atomic_read_merge_write_preserves_external_updates_and_picker_filters() {
        let tmp = std::env::temp_dir().join(format!("glyphst_zoxide_rw_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let db_path = tmp.join("db.zo");

        // External zoxide writes /alpha
        ZoxideDb::update_on_disk(&db_path, |db| db.add("/alpha", 1000, 10_000.0)).unwrap();
        // glyphst-files records /beta via read-merge-write -> both /alpha and /beta preserved!
        ZoxideDb::update_on_disk(&db_path, |db| db.add("/beta", 1010, 10_000.0)).unwrap();
        let loaded = ZoxideDb::load(&db_path).unwrap();
        assert_eq!(loaded.dirs.len(), 2);

        // Test live picker filtering, frecency ordering, and C-d forget
        let resolved = ResolvedDb {
            path: db_path.clone(),
            origin: ResolvedDbOrigin::Managed,
            read_only: false,
        };
        let mut session = ZoxideJumpSession::with_preloaded(
            resolved,
            OpenTarget::SameWindow,
            loaded.sorted_by_frecency(1020),
            1020,
        );
        let matcher = SubstringMatcher;
        let view_all = session.view("", &matcher);
        assert_eq!(view_all.items.len(), 2);
        let view_beta = session.view("beta", &matcher);
        assert_eq!(view_beta.items.len(), 1);
        assert!(view_beta.items[0].primary.contains("beta"));

        // Press C-d to forget highlighted entry
        let kctx = PickerKeyCtx {
            query: "beta",
            cursor_at_end: true,
            selected: view_beta.items.first(),
            items: &view_beta.items,
        };
        let dec = session.on_key(KeyStroke::ctrl('d'), &kctx);
        assert!(matches!(dec, Some(PickerDecision::Continue { .. })));
        assert_eq!(session.view("", &matcher).items.len(), 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
