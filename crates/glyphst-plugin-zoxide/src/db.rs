use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Zoxide binary database format version (bincode 1.x fixint LE).
pub const DB_VERSION: u32 = 3;
/// Safety upper bound on directory entries decoded from a single `db.zo`.
const MAX_ENTRIES: usize = 1_000_000;
/// Safety upper bound on a single path length in bytes.
const MAX_PATH_BYTES: usize = 32_768;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Which `db.zo` file `ZoxidePlugin` reads and writes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ZoxideDatabase {
    /// Default priority:
    /// 1. If our managed `db.zo` already exists on disk -> prioritize our managed DB
    ///    (so installing system-wide `zoxide` later never hijacks your existing history).
    /// 2. Else if the system zoxide `db.zo` exists on disk -> reuse the system zoxide DB.
    /// 3. Else -> create & use our managed `db.zo`.
    #[default]
    Auto,
    /// Always use `glyphst-files`' own managed database path.
    Managed,
    /// Always use the system zoxide database path (`$_ZO_DATA_DIR/db.zo` or `$XDG_DATA_HOME/zoxide/db.zo`).
    System,
    /// Always use an explicit custom path (users can point anywhere, including system zoxide's path).
    Custom(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedDbOrigin {
    Managed,
    SystemExisting,
    SystemExplicit,
    Custom,
}

impl ResolvedDbOrigin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::SystemExisting => "system (auto-detected)",
            Self::SystemExplicit => "system (explicit)",
            Self::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDb {
    pub path: PathBuf,
    pub origin: ResolvedDbOrigin,
    pub read_only: bool,
}

/// Environment snapshot used for deterministic, testable DB path resolution.
#[derive(Debug, Clone, Default)]
pub struct DbEnv {
    pub zo_data_dir: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
}

impl DbEnv {
    pub fn from_system() -> Self {
        Self {
            zo_data_dir: std::env::var_os("_ZO_DATA_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            home: std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        }
    }
}

/// Default path for `glyphst-files`' managed zoxide database:
/// `$XDG_DATA_HOME/glyphst-files/zoxide/db.zo` -> `$HOME/.local/share/glyphst-files/zoxide/db.zo`.
pub fn default_managed_db_path(env: &DbEnv) -> PathBuf {
    let base = env
        .xdg_data_home
        .clone()
        .or_else(|| env.home.as_ref().map(|h| h.join(".local").join("share")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("glyphst-files").join("zoxide").join("db.zo")
}

/// Default path for system-wide `zoxide` database:
/// `$_ZO_DATA_DIR/db.zo` -> `$XDG_DATA_HOME/zoxide/db.zo` -> platform default (`~/.local/share/zoxide/db.zo` on Linux).
pub fn default_system_db_path(env: &DbEnv) -> PathBuf {
    if let Some(ref zo) = env.zo_data_dir {
        return zo.join("db.zo");
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(ref home) = env.home {
            return home
                .join("Library")
                .join("Application Support")
                .join("zoxide")
                .join("db.zo");
        }
    }
    let base = env
        .xdg_data_home
        .clone()
        .or_else(|| env.home.as_ref().map(|h| h.join(".local").join("share")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("zoxide").join("db.zo")
}

/// Resolve the active `db.zo` file according to `database` mode, optional path overrides, and on-disk state.
pub fn resolve_database(
    database: &ZoxideDatabase,
    managed_override: Option<&Path>,
    system_override: Option<&Path>,
    read_only_system_db: bool,
    env: &DbEnv,
) -> ResolvedDb {
    let managed = managed_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_managed_db_path(env));
    let system = system_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_system_db_path(env));

    match database {
        ZoxideDatabase::Auto => {
            if managed.is_file() {
                ResolvedDb {
                    path: managed,
                    origin: ResolvedDbOrigin::Managed,
                    read_only: false,
                }
            } else if system.is_file() {
                ResolvedDb {
                    path: system,
                    origin: ResolvedDbOrigin::SystemExisting,
                    read_only: read_only_system_db,
                }
            } else {
                ResolvedDb {
                    path: managed,
                    origin: ResolvedDbOrigin::Managed,
                    read_only: false,
                }
            }
        }
        ZoxideDatabase::Managed => ResolvedDb {
            path: managed,
            origin: ResolvedDbOrigin::Managed,
            read_only: false,
        },
        ZoxideDatabase::System => ResolvedDb {
            path: system,
            origin: ResolvedDbOrigin::SystemExplicit,
            read_only: read_only_system_db,
        },
        ZoxideDatabase::Custom(p) => ResolvedDb {
            path: p.clone(),
            origin: ResolvedDbOrigin::Custom,
            read_only: false,
        },
    }
}

/// Single tracked directory entry matching upstream `zoxide`'s `Dir` struct field-for-field.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoxideDir {
    pub path: String,
    pub rank: f64,
    pub last_accessed: u64,
}

impl ZoxideDir {
    /// Upstream `zoxide` frecency score calculation relative to `now` (Unix epoch seconds).
    pub fn frecency_score(&self, now: u64) -> f64 {
        let elapsed = now.saturating_sub(self.last_accessed);
        if elapsed < 3_600 {
            self.rank * 4.0
        } else if elapsed < 86_400 {
            self.rank * 2.0
        } else if elapsed < 604_800 {
            self.rank / 2.0
        } else {
            self.rank / 4.0
        }
    }
}

/// In-memory zoxide directory database (`db.zo` v3 compatible).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ZoxideDb {
    pub dirs: Vec<ZoxideDir>,
}

impl ZoxideDb {
    /// Serialize to zoxide v3 binary wire format (`bincode` 1.x little-endian fixed-int).
    pub fn encode_v3(&self) -> Vec<u8> {
        let estimated = 12 + self.dirs.iter().map(|d| 24 + d.path.len()).sum::<usize>();
        let mut out = Vec::with_capacity(estimated);
        out.extend_from_slice(&DB_VERSION.to_le_bytes());
        out.extend_from_slice(&(self.dirs.len() as u64).to_le_bytes());
        for d in &self.dirs {
            let bytes = d.path.as_bytes();
            out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            out.extend_from_slice(bytes);
            out.extend_from_slice(&d.rank.to_le_bytes());
            out.extend_from_slice(&d.last_accessed.to_le_bytes());
        }
        out
    }

    /// Deserialize from zoxide v3 binary wire format with strict bounds validation.
    pub fn decode_v3(bytes: &[u8]) -> Result<Self, String> {
        if bytes.is_empty() {
            return Ok(Self::default());
        }
        if bytes.len() < 12 {
            return Err(format!(
                "corrupt zoxide db: expected at least 12 header bytes, got {}",
                bytes.len()
            ));
        }
        let version = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
        if version != DB_VERSION {
            return Err(format!(
                "unsupported zoxide db version {version} (expected {DB_VERSION})"
            ));
        }
        let count_u64 = u64::from_le_bytes(bytes[4..12].try_into().unwrap());
        let count = usize::try_from(count_u64)
            .map_err(|_| "corrupt zoxide db: entry count overflow".to_string())?;
        if count > MAX_ENTRIES {
            return Err(format!(
                "corrupt zoxide db: entry count {count} exceeds safety limit {MAX_ENTRIES}"
            ));
        }

        let mut offset = 12usize;
        let mut dirs = Vec::with_capacity(count.min(4096));
        for idx in 0..count {
            if offset + 8 > bytes.len() {
                return Err(format!(
                    "corrupt zoxide db: truncated path length at entry {idx}"
                ));
            }
            let str_len_u64 = u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            offset += 8;
            let str_len = usize::try_from(str_len_u64)
                .map_err(|_| format!("corrupt zoxide db: path len overflow at entry {idx}"))?;
            if str_len > MAX_PATH_BYTES || offset.saturating_add(str_len) + 16 > bytes.len() {
                return Err(format!(
                    "corrupt zoxide db: invalid/truncated entry {idx} (path len {str_len})"
                ));
            }
            let path = std::str::from_utf8(&bytes[offset..offset + str_len])
                .map_err(|e| format!("corrupt zoxide db: invalid UTF-8 at entry {idx}: {e}"))?
                .to_string();
            offset += str_len;

            let rank = f64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            offset += 8;
            let last_accessed = u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
            offset += 8;

            if rank.is_finite() && rank >= 0.0 {
                dirs.push(ZoxideDir {
                    path,
                    rank,
                    last_accessed,
                });
            }
        }
        Ok(Self { dirs })
    }

    /// Load a `db.zo` file from disk. Missing files return an empty database cleanly.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(bytes) => Self::decode_v3(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("failed to read {}: {e}", path.display())),
        }
    }

    /// Atomically write this database to `path` via sibling temp-file + rename.
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let nonce = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!("tmp_glyphst_{}_{}", std::process::id(), nonce);
        let tmp_path = parent.join(tmp_name);
        let encoded = self.encode_v3();

        let write_res = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp_path)?;
            file.write_all(&encoded)?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("failed to write temp zoxide db: {e}"));
        }

        if let Err(e) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!(
                "failed to atomically replace {}: {e}",
                path.display()
            ));
        }
        Ok(())
    }

    /// Record a visit to `path` at Unix epoch `now`, applying zoxide's `max_age` aging algorithm.
    pub fn add(&mut self, path: &str, now: u64, max_age: f64) {
        let normalized = normalize_dir_path(path);
        if normalized.is_empty() {
            return;
        }
        if let Some(existing) = self.dirs.iter_mut().find(|d| d.path == normalized) {
            existing.rank = (existing.rank + 1.0).max(1.0);
            existing.last_accessed = existing.last_accessed.max(now);
        } else {
            self.dirs.push(ZoxideDir {
                path: normalized,
                rank: 1.0,
                last_accessed: now,
            });
        }
        self.age(max_age);
    }

    /// Upstream zoxide aging: when total rank exceeds `max_age`, scale all ranks by `0.9 * max_age / sum`
    /// and prune entries whose rank falls below `1.0`.
    pub fn age(&mut self, max_age: f64) {
        let limit = max_age.max(10.0);
        let sum: f64 = self.dirs.iter().map(|d| d.rank).sum();
        if sum > limit {
            let factor = 0.9 * limit / sum;
            for d in &mut self.dirs {
                d.rank *= factor;
            }
            self.dirs.retain(|d| d.rank >= 1.0);
        }
    }

    /// Remove `path` from the database. Returns `true` if an entry was removed.
    pub fn remove(&mut self, path: &str) -> bool {
        let normalized = normalize_dir_path(path);
        let before = self.dirs.len();
        self.dirs.retain(|d| d.path != normalized);
        self.dirs.len() < before
    }

    /// Remove all entries whose directory no longer exists on disk. Returns count removed.
    pub fn prune_missing(&mut self) -> usize {
        let before = self.dirs.len();
        self.dirs.retain(|d| Path::new(&d.path).is_dir());
        before - self.dirs.len()
    }

    /// Return entries sorted by frecency score descending (ties broken by `last_accessed` desc).
    pub fn sorted_by_frecency(&self, now: u64) -> Vec<ZoxideDir> {
        let mut out = self.dirs.clone();
        out.sort_by(|a, b| {
            b.frecency_score(now)
                .total_cmp(&a.frecency_score(now))
                .then_with(|| b.last_accessed.cmp(&a.last_accessed))
                .then_with(|| a.path.cmp(&b.path))
        });
        out
    }

    /// Atomic read-merge-write: reads latest on-disk `db.zo`, applies `mutate`, and saves atomically.
    /// Guarantees concurrent external shell `zoxide` updates are preserved!
    pub fn update_on_disk<R>(
        path: &Path,
        mutate: impl FnOnce(&mut Self) -> R,
    ) -> Result<(R, usize), String> {
        let mut db = Self::load(path)?;
        let res = mutate(&mut db);
        let len = db.dirs.len();
        db.save_atomic(path)?;
        Ok((res, len))
    }
}

pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Normalize trailing slashes (except root `"/"`) to match zoxide's canonical path storage.
pub fn normalize_dir_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed == "/" {
        return "/".to_string();
    }
    trimmed.trim_end_matches('/').to_string()
}

/// Shorten `$HOME` prefix to `~` for crisp Vertico picker display.
pub fn abbreviate_home(path: &str, home: Option<&str>) -> String {
    if let Some(h) = home
        && !h.is_empty()
        && h != "/"
    {
        let h_norm = h.trim_end_matches('/');
        if path == h_norm {
            return "~".to_string();
        }
        if let Some(rest) = path.strip_prefix(h_norm)
            && rest.starts_with('/')
        {
            return format!("~{rest}");
        }
    }
    path.to_string()
}

/// Human-friendly relative time label for picker detail column.
pub fn format_relative_age(last_accessed: u64, now: u64) -> String {
    let secs = now.saturating_sub(last_accessed);
    if secs < 60 {
        "just now".to_string()
    } else if secs < 3_600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3_600)
    } else if secs < 604_800 {
        format!("{}d ago", secs / 86_400)
    } else if secs < 2_592_000 {
        format!("{}w ago", secs / 604_800)
    } else {
        format!("{}mo ago", secs / 2_592_000)
    }
}
