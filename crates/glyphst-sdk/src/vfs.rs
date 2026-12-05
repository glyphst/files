use crate::theme::TokenRef;
use crate::ui::GutterMarkKind;
use crate::uri::Uri;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EntryKind {
    Dir,
    File,
    Symlink,
    Virtual,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub text: String,
    pub token: TokenRef,
}

impl Badge {
    pub fn new(text: impl Into<String>, token: impl Into<TokenRef>) -> Self {
        Self {
            text: text.into(),
            token: token.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ClipboardOp {
    #[default]
    Copy,
    Cut,
}

/// Kernel-shared file clipboard enabling cross-pane and cross-tab copy/cut/paste (Yazi-style!).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FileClipboardState {
    pub op: ClipboardOp,
    pub uris: Vec<Uri>,
}

impl FileClipboardState {
    pub fn is_empty(&self) -> bool {
        self.uris.is_empty()
    }

    pub fn len(&self) -> usize {
        self.uris.len()
    }

    pub fn contains(&self, uri: &Uri) -> bool {
        self.uris.iter().any(|u| u == uri)
    }
}

/// Uniform node returned by any Semantic VFS provider.
#[derive(Debug, Clone)]
pub struct VfsEntry {
    pub uri: Uri,
    pub name: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
    pub modified_secs: Option<i64>,
    pub badges: Vec<Badge>,
    pub columns: Vec<(String, String)>,
    pub is_hidden: bool,
    pub readonly: bool,
}

impl VfsEntry {
    pub fn is_dir(&self) -> bool {
        matches!(self.kind, EntryKind::Dir | EntryKind::Virtual)
    }
}

#[derive(Debug, Error)]
pub enum VfsError {
    #[error("unsupported URI scheme: {0}")]
    UnsupportedScheme(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("not supported: {0}")]
    Unsupported(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

/// Semantic Virtual Filesystem provider (`file://`, `state://`, future `git://`, `mail://`, `ai://`).
#[async_trait]
pub trait VfsProvider: Send + Sync {
    fn scheme(&self) -> &'static str;

    async fn list(&self, uri: &Uri) -> Result<Vec<VfsEntry>, VfsError>;
    async fn read(&self, uri: &Uri) -> Result<Vec<u8>, VfsError>;

    /// Read at most `max_bytes` from the start of a file (bounded read for previews).
    async fn read_head(&self, uri: &Uri, max_bytes: usize) -> Result<Vec<u8>, VfsError> {
        let mut bytes = self.read(uri).await?;
        bytes.truncate(max_bytes);
        Ok(bytes)
    }

    async fn stat(&self, uri: &Uri) -> Result<VfsEntry, VfsError>;

    async fn write(&self, uri: &Uri, _data: &[u8]) -> Result<(), VfsError> {
        Err(VfsError::Unsupported(format!("write not supported for {uri}")))
    }

    async fn create_file(&self, uri: &Uri) -> Result<(), VfsError> {
        self.write(uri, &[]).await
    }

    async fn create_dir(&self, uri: &Uri) -> Result<(), VfsError> {
        Err(VfsError::Unsupported(format!("create_dir not supported for {uri}")))
    }

    async fn remove(&self, uri: &Uri) -> Result<(), VfsError> {
        Err(VfsError::Unsupported(format!("remove not supported for {uri}")))
    }

    /// Move item to the OS trash / recycle bin where supported.
    async fn trash(&self, uri: &Uri) -> Result<(), VfsError> {
        Err(VfsError::Unsupported(format!("trash not supported for {uri}")))
    }

    async fn rename(&self, from: &Uri, _to: &Uri) -> Result<(), VfsError> {
        Err(VfsError::Unsupported(format!("rename not supported for {from}")))
    }

    async fn copy(&self, from: &Uri, _to: &Uri) -> Result<(), VfsError> {
        Err(VfsError::Unsupported(format!("copy not supported for {from}")))
    }
}

/// Async multi-scheme VFS facade exposed to plugin previewers & virtual-buffer commit hooks
/// so plugins can perform non-blocking VFS operations without depending on `glyphst-core`.
#[async_trait]
pub trait VfsClient: Send + Sync {
    async fn list(&self, uri: &Uri) -> Result<Vec<VfsEntry>, VfsError>;
    async fn read(&self, uri: &Uri) -> Result<Vec<u8>, VfsError>;
    async fn read_head(&self, uri: &Uri, max_bytes: usize) -> Result<Vec<u8>, VfsError>;
    async fn stat(&self, uri: &Uri) -> Result<VfsEntry, VfsError>;
    async fn write(&self, uri: &Uri, data: &[u8]) -> Result<(), VfsError>;
    async fn create_file(&self, uri: &Uri) -> Result<(), VfsError>;
    async fn create_dir(&self, uri: &Uri) -> Result<(), VfsError>;
    async fn remove(&self, uri: &Uri) -> Result<(), VfsError>;
    async fn trash(&self, uri: &Uri) -> Result<(), VfsError>;
    async fn rename(&self, from: &Uri, to: &Uri) -> Result<(), VfsError>;
    async fn copy(&self, from: &Uri, to: &Uri) -> Result<(), VfsError>;
}

/// Yazi-style async background decorator: plugins subscribe to target URI schemes
/// and attach semantic badges (e.g., Git status `M`/`?`) without touching core.
#[async_trait]
pub trait MetadataFetcher: Send + Sync {
    fn id(&self) -> &'static str;
    fn target_schemes(&self) -> &[&'static str];
    async fn fetch_batch(&self, uris: &[Uri]) -> Vec<(Uri, Vec<Badge>)>;
}

/// Async per-line gutter decorator: plugins subscribe to target URI schemes and provide
/// 0-based line gutter markers (e.g., Git diff added/modified/deleted bars, future LSP diagnostics).
#[async_trait]
pub trait LineDecorationFetcher: Send + Sync {
    fn id(&self) -> &'static str;
    fn target_schemes(&self) -> &[&'static str];
    async fn fetch_lines(&self, uri: &Uri) -> Vec<(usize, GutterMarkKind)>;
}
