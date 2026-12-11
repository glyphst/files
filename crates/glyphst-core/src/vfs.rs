use async_trait::async_trait;
use glyphst_sdk::{
    Badge, EntryKind, LineDecorationFetcher, MetadataFetcher, ThemeToken, Uri, VfsClient,
    VfsEntry, VfsError, VfsProvider, VirtualSaveHandler, VirtualSaveOutcome,
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::UNIX_EPOCH;
use tokio::io::AsyncReadExt;

/// Routes `Uri` calls by scheme to registered `VfsProvider`s and runs async `MetadataFetcher`s.
#[derive(Default)]
pub struct VfsRouter {
    providers: HashMap<String, Arc<dyn VfsProvider>>,
    fetchers: Vec<Arc<dyn MetadataFetcher>>,
    line_fetchers: Vec<Arc<dyn LineDecorationFetcher>>,
}

impl VfsRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_provider(&mut self, provider: Arc<dyn VfsProvider>) {
        self.providers
            .insert(provider.scheme().to_string(), provider);
    }

    pub fn register_fetcher(&mut self, fetcher: Arc<dyn MetadataFetcher>) {
        self.fetchers.push(fetcher);
    }

    pub fn register_line_fetcher(&mut self, fetcher: Arc<dyn LineDecorationFetcher>) {
        self.line_fetchers.push(fetcher);
    }

    pub fn provider_for(&self, uri: &Uri) -> Result<Arc<dyn VfsProvider>, VfsError> {
        self.providers
            .get(uri.scheme())
            .cloned()
            .ok_or_else(|| VfsError::UnsupportedScheme(uri.scheme().to_string()))
    }

    pub fn fetchers_for(&self, scheme: &str) -> Vec<Arc<dyn MetadataFetcher>> {
        self.fetchers
            .iter()
            .filter(|f| f.target_schemes().contains(&scheme))
            .cloned()
            .collect()
    }

    pub fn line_fetchers_for(&self, scheme: &str) -> Vec<Arc<dyn LineDecorationFetcher>> {
        self.line_fetchers
            .iter()
            .filter(|f| f.target_schemes().contains(&scheme))
            .cloned()
            .collect()
    }
}

#[async_trait]
impl VfsClient for VfsRouter {
    async fn list(&self, uri: &Uri) -> Result<Vec<VfsEntry>, VfsError> {
        self.provider_for(uri)?.list(uri).await
    }

    async fn read(&self, uri: &Uri) -> Result<Vec<u8>, VfsError> {
        self.provider_for(uri)?.read(uri).await
    }

    async fn read_head(&self, uri: &Uri, max_bytes: usize) -> Result<Vec<u8>, VfsError> {
        self.provider_for(uri)?.read_head(uri, max_bytes).await
    }

    async fn stat(&self, uri: &Uri) -> Result<VfsEntry, VfsError> {
        self.provider_for(uri)?.stat(uri).await
    }

    async fn write(&self, uri: &Uri, data: &[u8]) -> Result<(), VfsError> {
        self.provider_for(uri)?.write(uri, data).await
    }

    async fn create_file(&self, uri: &Uri) -> Result<(), VfsError> {
        self.provider_for(uri)?.create_file(uri).await
    }

    async fn create_dir(&self, uri: &Uri) -> Result<(), VfsError> {
        self.provider_for(uri)?.create_dir(uri).await
    }

    async fn remove(&self, uri: &Uri) -> Result<(), VfsError> {
        self.provider_for(uri)?.remove(uri).await
    }

    async fn trash(&self, uri: &Uri) -> Result<(), VfsError> {
        self.provider_for(uri)?.trash(uri).await
    }

    async fn rename(&self, from: &Uri, to: &Uri) -> Result<(), VfsError> {
        self.provider_for(from)?.rename(from, to).await
    }

    async fn copy(&self, from: &Uri, to: &Uri) -> Result<(), VfsError> {
        self.provider_for(from)?.copy(from, to).await
    }
}

/// Async local filesystem provider (`file://`).
pub struct LocalFsProvider;

#[async_trait]
impl VfsProvider for LocalFsProvider {
    fn scheme(&self) -> &'static str {
        "file"
    }

    async fn list(&self, uri: &Uri) -> Result<Vec<VfsEntry>, VfsError> {
        let path = uri
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(uri.scheme().to_string()))?;
        let mut rd = tokio::fs::read_dir(&path).await?;
        let mut entries = Vec::new();
        while let Some(item) = rd.next_entry().await? {
            let file_name = item.file_name().to_string_lossy().to_string();
            let item_path = item.path();
            let meta = tokio::fs::symlink_metadata(&item_path).await.ok();
            let ft = meta.as_ref().map(|m| m.file_type());
            let (kind, size, modified_secs, readonly) = if let Some(ref m) = meta {
                let kind = if m.file_type().is_symlink() {
                    if tokio::fs::metadata(&item_path)
                        .await
                        .map(|t| t.is_dir())
                        .unwrap_or(false)
                    {
                        EntryKind::Dir
                    } else {
                        EntryKind::Symlink
                    }
                } else if m.is_dir() {
                    EntryKind::Dir
                } else {
                    EntryKind::File
                };
                let modified = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64);
                (kind, Some(m.len()), modified, m.permissions().readonly())
            } else {
                (EntryKind::File, None, None, false)
            };

            let mut badges = Vec::new();
            if ft.map(|f| f.is_symlink()).unwrap_or(false) {
                badges.push(Badge::new("@", ThemeToken::StatusInfo));
            }

            entries.push(VfsEntry {
                uri: Uri::file(&item_path),
                is_hidden: file_name.starts_with('.'),
                name: file_name,
                kind,
                size,
                modified_secs,
                badges,
                columns: Vec::new(),
                readonly,
            });
        }

        entries.sort_by(|a, b| {
            b.is_dir()
                .cmp(&a.is_dir())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(entries)
    }

    async fn read(&self, uri: &Uri) -> Result<Vec<u8>, VfsError> {
        let path = uri
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(uri.scheme().to_string()))?;
        Ok(tokio::fs::read(&path).await?)
    }

    async fn read_head(&self, uri: &Uri, max_bytes: usize) -> Result<Vec<u8>, VfsError> {
        let path = uri
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(uri.scheme().to_string()))?;
        let meta = tokio::fs::metadata(&path).await?;
        if !meta.is_file() {
            return Err(VfsError::Other("not a regular file".into()));
        }
        let file = tokio::fs::File::open(&path).await?;
        let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
        file.take(max_bytes as u64).read_to_end(&mut buf).await?;
        Ok(buf)
    }

    async fn stat(&self, uri: &Uri) -> Result<VfsEntry, VfsError> {
        let path = uri
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(uri.scheme().to_string()))?;
        let m = tokio::fs::metadata(&path).await?;
        let name = uri.file_name().unwrap_or("/").to_string();
        let modified = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        Ok(VfsEntry {
            uri: uri.clone(),
            is_hidden: name.starts_with('.'),
            name,
            kind: if m.is_dir() {
                EntryKind::Dir
            } else {
                EntryKind::File
            },
            size: Some(m.len()),
            modified_secs: modified,
            badges: Vec::new(),
            columns: Vec::new(),
            readonly: m.permissions().readonly(),
        })
    }

    async fn write(&self, uri: &Uri, data: &[u8]) -> Result<(), VfsError> {
        let path = uri
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(uri.scheme().to_string()))?;
        tokio::fs::write(&path, data).await?;
        Ok(())
    }

    async fn create_dir(&self, uri: &Uri) -> Result<(), VfsError> {
        let path = uri
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(uri.scheme().to_string()))?;
        tokio::fs::create_dir_all(&path).await?;
        Ok(())
    }

    async fn remove(&self, uri: &Uri) -> Result<(), VfsError> {
        let path = uri
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(uri.scheme().to_string()))?;
        let meta = tokio::fs::symlink_metadata(&path).await?;
        if meta.is_dir() {
            tokio::fs::remove_dir_all(&path).await?;
        } else {
            tokio::fs::remove_file(&path).await?;
        }
        Ok(())
    }

    async fn trash(&self, uri: &Uri) -> Result<(), VfsError> {
        let path = uri
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(uri.scheme().to_string()))?;
        tokio::task::spawn_blocking(move || trash::delete(&path))
            .await
            .map_err(|e| VfsError::Other(format!("trash task failed: {e}")))?
            .map_err(|e| VfsError::Other(format!("trash failed: {e}")))?;
        Ok(())
    }

    async fn rename(&self, from: &Uri, to: &Uri) -> Result<(), VfsError> {
        let src = from
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(from.scheme().to_string()))?;
        let dst = to
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(to.scheme().to_string()))?;
        tokio::fs::rename(&src, &dst).await?;
        Ok(())
    }

    async fn copy(&self, from: &Uri, to: &Uri) -> Result<(), VfsError> {
        let src = from
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(from.scheme().to_string()))?;
        let dst = to
            .as_file_path()
            .ok_or_else(|| VfsError::UnsupportedScheme(to.scheme().to_string()))?;
        copy_recursive(&src, &dst).await
    }
}

async fn copy_recursive(src: &Path, dst: &Path) -> Result<(), VfsError> {
    let meta = tokio::fs::metadata(src).await?;
    if meta.is_dir() {
        tokio::fs::create_dir_all(dst).await?;
        let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
        while let Some((cur_src, cur_dst)) = stack.pop() {
            let mut rd = tokio::fs::read_dir(&cur_src).await?;
            while let Some(entry) = rd.next_entry().await? {
                let s = entry.path();
                let d = cur_dst.join(entry.file_name());
                if entry.file_type().await?.is_dir() {
                    tokio::fs::create_dir_all(&d).await?;
                    stack.push((s, d));
                } else {
                    tokio::fs::copy(&s, &d).await?;
                }
            }
        }
    } else {
        tokio::fs::copy(src, dst).await?;
    }
    Ok(())
}

/// Live snapshot exposed as virtual files under `state:///` (Plan 9 / Acme introspection).
#[derive(Debug, Default, Clone)]
pub struct AppIntrospection {
    pub buffers: String,
    pub windows: String,
    pub jobs: String,
    pub keybindings: String,
    pub commands: String,
    pub plugins: String,
    pub theme: String,
    pub conflicts: String,
}

struct ScratchEntry {
    bytes: Vec<u8>,
    writable: bool,
    on_save: Option<VirtualSaveHandler>,
}

/// In-memory scratch VFS (`scratch:///...`) for compiler errors, logs, and editable virtual buffers
/// (e.g., batch rename, git commit/rebase, custom plugin workflows).
#[derive(Clone, Default)]
pub struct ScratchFsProvider {
    files: Arc<RwLock<HashMap<String, ScratchEntry>>>,
}

impl ScratchFsProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(&self, name: &str, content: impl Into<Vec<u8>>) -> Uri {
        self.put_virtual(name, content, false, None)
    }

    pub fn put_virtual(
        &self,
        name: &str,
        content: impl Into<Vec<u8>>,
        writable: bool,
        on_save: Option<VirtualSaveHandler>,
    ) -> Uri {
        let key = name.trim_start_matches('/').to_string();
        self.files.write().unwrap().insert(
            key.clone(),
            ScratchEntry {
                bytes: content.into(),
                writable,
                on_save,
            },
        );
        Uri::new("scratch", "", format!("/{key}"))
    }

    pub fn remove_entry(&self, uri: &Uri) {
        if uri.scheme() != "scratch" {
            return;
        }
        let key = uri.path().trim_start_matches('/');
        self.files.write().unwrap().remove(key);
    }

    /// Write to a `scratch:///` entry, executing its registered `on_save` commit handler (if any)
    /// BEFORE updating the stored snapshot so validation failures keep the buffer dirty & open.
    pub async fn write_with_handler(
        &self,
        uri: &Uri,
        data: &[u8],
        vfs: Arc<dyn VfsClient>,
    ) -> Result<Option<VirtualSaveOutcome>, VfsError> {
        let key = uri.path().trim_start_matches('/').to_string();
        let (writable, handler) = {
            let guard = self.files.read().unwrap();
            let entry = guard
                .get(&key)
                .ok_or_else(|| VfsError::NotFound(uri.to_string()))?;
            (entry.writable, entry.on_save.clone())
        };
        if !writable {
            return Err(VfsError::PermissionDenied(format!(
                "scratch buffer is read-only: {uri}"
            )));
        }

        let outcome = if let Some(cb) = handler {
            let text = String::from_utf8_lossy(data).to_string();
            let res = cb(text, vfs).await.map_err(VfsError::Other)?;
            Some(res)
        } else {
            None
        };

        if let Some(entry) = self.files.write().unwrap().get_mut(&key) {
            entry.bytes = data.to_vec();
        }
        Ok(outcome)
    }
}

#[async_trait]
impl VfsProvider for ScratchFsProvider {
    fn scheme(&self) -> &'static str {
        "scratch"
    }

    async fn list(&self, uri: &Uri) -> Result<Vec<VfsEntry>, VfsError> {
        if uri.path() != "/" {
            return Err(VfsError::NotFound(uri.to_string()));
        }
        let guard = self.files.read().unwrap();
        let mut entries: Vec<VfsEntry> = guard
            .iter()
            .map(|(name, entry)| VfsEntry {
                uri: Uri::new("scratch", "", format!("/{name}")),
                name: name.clone(),
                kind: EntryKind::File,
                size: Some(entry.bytes.len() as u64),
                modified_secs: None,
                badges: vec![Badge::new("scratch", ThemeToken::StatusWarning)],
                columns: Vec::new(),
                is_hidden: false,
                readonly: !entry.writable,
            })
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn read(&self, uri: &Uri) -> Result<Vec<u8>, VfsError> {
        let key = uri.path().trim_start_matches('/');
        self.files
            .read()
            .unwrap()
            .get(key)
            .map(|e| e.bytes.clone())
            .ok_or_else(|| VfsError::NotFound(uri.to_string()))
    }

    async fn write(&self, uri: &Uri, data: &[u8]) -> Result<(), VfsError> {
        let key = uri.path().trim_start_matches('/');
        let mut guard = self.files.write().unwrap();
        let entry = guard
            .get_mut(key)
            .ok_or_else(|| VfsError::NotFound(uri.to_string()))?;
        if !entry.writable {
            return Err(VfsError::PermissionDenied(format!(
                "scratch buffer is read-only: {uri}"
            )));
        }
        entry.bytes = data.to_vec();
        Ok(())
    }

    async fn stat(&self, uri: &Uri) -> Result<VfsEntry, VfsError> {
        let key = uri.path().trim_start_matches('/');
        let (len, readonly) = {
            let guard = self.files.read().unwrap();
            let entry = guard
                .get(key)
                .ok_or_else(|| VfsError::NotFound(uri.to_string()))?;
            (entry.bytes.len() as u64, !entry.writable)
        };
        Ok(VfsEntry {
            uri: uri.clone(),
            name: uri.file_name().unwrap_or("scratch").to_string(),
            kind: EntryKind::File,
            size: Some(len),
            modified_secs: None,
            badges: vec![Badge::new("scratch", ThemeToken::StatusWarning)],
            columns: Vec::new(),
            is_hidden: false,
            readonly,
        })
    }
}

/// Built-in Plan 9 / Acme introspection VFS (`state:///`).
pub struct AppStateProvider {
    state: Arc<RwLock<AppIntrospection>>,
}

impl AppStateProvider {
    pub fn new(state: Arc<RwLock<AppIntrospection>>) -> Self {
        Self { state }
    }

    fn virtual_files() -> &'static [&'static str] {
        &[
            "buffers",
            "windows",
            "jobs",
            "keybindings",
            "commands",
            "plugins",
            "theme",
            "conflicts",
        ]
    }
}

#[async_trait]
impl VfsProvider for AppStateProvider {
    fn scheme(&self) -> &'static str {
        "state"
    }

    async fn list(&self, uri: &Uri) -> Result<Vec<VfsEntry>, VfsError> {
        if uri.path() != "/" {
            return Err(VfsError::NotFound(uri.to_string()));
        }
        let guard = self.state.read().unwrap();
        let entries = Self::virtual_files()
            .iter()
            .map(|name| {
                let content = match *name {
                    "buffers" => &guard.buffers,
                    "windows" => &guard.windows,
                    "jobs" => &guard.jobs,
                    "keybindings" => &guard.keybindings,
                    "commands" => &guard.commands,
                    "plugins" => &guard.plugins,
                    "theme" => &guard.theme,
                    "conflicts" => &guard.conflicts,
                    _ => "",
                };
                VfsEntry {
                    uri: Uri::state(*name),
                    name: (*name).to_string(),
                    kind: EntryKind::File,
                    size: Some(content.len() as u64),
                    modified_secs: None,
                    badges: vec![Badge::new("virt", ThemeToken::AccentSecondary)],
                    columns: Vec::new(),
                    is_hidden: false,
                    readonly: true,
                }
            })
            .collect();
        Ok(entries)
    }

    async fn read(&self, uri: &Uri) -> Result<Vec<u8>, VfsError> {
        let name = uri.path().trim_start_matches('/');
        let guard = self.state.read().unwrap();
        let body = match name {
            "buffers" => &guard.buffers,
            "windows" => &guard.windows,
            "jobs" => &guard.jobs,
            "keybindings" => &guard.keybindings,
            "commands" => &guard.commands,
            "plugins" => &guard.plugins,
            "theme" => &guard.theme,
            "conflicts" => &guard.conflicts,
            _ => return Err(VfsError::NotFound(uri.to_string())),
        };
        Ok(body.as_bytes().to_vec())
    }

    async fn stat(&self, uri: &Uri) -> Result<VfsEntry, VfsError> {
        if uri.path() == "/" {
            return Ok(VfsEntry {
                uri: uri.clone(),
                name: "state".to_string(),
                kind: EntryKind::Virtual,
                size: None,
                modified_secs: None,
                badges: Vec::new(),
                columns: Vec::new(),
                is_hidden: false,
                readonly: true,
            });
        }
        let bytes = self.read(uri).await?;
        Ok(VfsEntry {
            uri: uri.clone(),
            name: uri.file_name().unwrap_or("state").to_string(),
            kind: EntryKind::File,
            size: Some(bytes.len() as u64),
            modified_secs: None,
            badges: vec![Badge::new("virt", ThemeToken::AccentSecondary)],
            columns: Vec::new(),
            is_hidden: false,
            readonly: true,
        })
    }
}
