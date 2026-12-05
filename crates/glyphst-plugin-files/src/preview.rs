use crate::format_size;
use async_trait::async_trait;
use glyphst_sdk::{StyledSpan, TerminalCaps, ThemeToken, TokenRef, UiNode, Uri, VfsClient, VfsEntry};
use std::sync::Arc;

/// Read-only context handed to async `FilePreviewer::preview` implementations.
pub struct PreviewRequestCtx {
    pub vfs: Arc<dyn VfsClient>,
    pub terminal_caps: TerminalCaps,
    pub show_hidden: bool,
}

/// Pluggable async file previewer (Yazi previewer style, pure Rust).
/// Users can register custom previewers via `FilesPlugin::default().add_previewer(...)`.
#[async_trait]
pub trait FilePreviewer: Send + Sync {
    fn id(&self) -> &'static str;

    /// Priority score if this previewer handles `entry` (higher score wins).
    /// Built-ins: `ImagePreviewer` = 100, `TextPreviewer` = 50.
    /// Directories use native `FilesView` directory previews unless a custom previewer returns > 100.
    fn supports(&self, entry: &VfsEntry) -> Option<u32>;

    /// Optional non-blocking synchronous fast-path for metadata-only previewers (e.g., `ImagePreviewer`).
    /// Returning `Some(node)` avoids spawning an async task and eliminates intermediate `Loading` frames.
    fn preview_sync(&self, _entry: &VfsEntry) -> Option<UiNode> {
        None
    }

    /// Generate a frontend-agnostic `UiNode` asynchronously off the UI thread.
    async fn preview(&self, entry: &VfsEntry, ctx: &PreviewRequestCtx) -> Result<UiNode, String>;
}

/// Internal message delivered back to `FilesView::on_message` when an async preview finishes.
pub(crate) struct PreviewReadyMsg {
    pub generation: u64,
    pub uri: Uri,
    pub result: Result<UiNode, String>,
}

/// Returns `true` for all raster & vector image formats supported by `glyphst-ui-tui`
/// (`image` v0.25 default pure-Rust formats + `resvg` SVG/SVGZ).
pub fn is_supported_image_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "ico"
            | "tif"
            | "tiff"
            | "pnm"
            | "pbm"
            | "pgm"
            | "ppm"
            | "pam"
            | "tga"
            | "dds"
            | "qoi"
            | "hdr"
            | "exr"
            | "ff"
            | "svg"
            | "svgz"
    )
}

/// Built-in image previewer emitting frontend-agnostic `UiNode::Image`.
/// Avoids reading image bytes into `FilesView`; the frontend decodes & caches asynchronously.
pub struct ImagePreviewer;

impl ImagePreviewer {
    fn build_image_node(entry: &VfsEntry) -> UiNode {
        let ext = entry
            .uri
            .extension()
            .map(|e| e.to_ascii_uppercase())
            .unwrap_or_else(|| "IMG".into());
        let size_str = entry
            .size
            .map(format_size)
            .unwrap_or_else(|| "?".to_string());
        let caption = format!("{} · {} · {}", entry.name, ext, size_str);
        let fallback = vec![
            vec![StyledSpan::plain(entry.name.clone()).bold()],
            vec![StyledSpan::plain(format!("Image ({ext}, {size_str})")).dim()],
        ];
        UiNode::Image {
            uri: entry.uri.clone(),
            caption: Some(caption),
            fallback,
            preload: Vec::new(),
            bg: Some(ThemeToken::BgPanel.into()),
            border: None,
            title: None,
        }
    }
}

#[async_trait]
impl FilePreviewer for ImagePreviewer {
    fn id(&self) -> &'static str {
        "builtin.image"
    }

    fn supports(&self, entry: &VfsEntry) -> Option<u32> {
        if entry.is_dir() {
            return None;
        }
        entry
            .uri
            .extension()
            .filter(|ext| is_supported_image_ext(ext))
            .map(|_| 100)
    }

    fn preview_sync(&self, entry: &VfsEntry) -> Option<UiNode> {
        Some(Self::build_image_node(entry))
    }

    async fn preview(&self, entry: &VfsEntry, _ctx: &PreviewRequestCtx) -> Result<UiNode, String> {
        Ok(Self::build_image_node(entry))
    }
}

/// Built-in bounded text & binary-metadata previewer (reads at most 64 KiB).
pub struct TextPreviewer;

#[async_trait]
impl FilePreviewer for TextPreviewer {
    fn id(&self) -> &'static str {
        "builtin.text"
    }

    fn supports(&self, entry: &VfsEntry) -> Option<u32> {
        if entry.is_dir() { None } else { Some(50) }
    }

    async fn preview(&self, entry: &VfsEntry, ctx: &PreviewRequestCtx) -> Result<UiNode, String> {
        const MAX_PREVIEW_BYTES: usize = 64 * 1024;
        const MAX_PREVIEW_LINES: usize = 500;

        let bytes = ctx
            .vfs
            .read_head(&entry.uri, MAX_PREVIEW_BYTES)
            .await
            .map_err(|e| e.to_string())?;

        let sample = &bytes[..bytes.len().min(8 * 1024)];
        if sample.contains(&0) {
            let size = entry.size.unwrap_or(bytes.len() as u64);
            return Ok(UiNode::RichText {
                lines: vec![
                    vec![StyledSpan::plain(entry.name.clone()).bold()],
                    vec![StyledSpan::plain(format!("Binary file ({})", format_size(size))).dim()],
                ],
                scroll_offset: 0,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: None,
                title: None,
            });
        }

        let text = String::from_utf8_lossy(&bytes);
        let ext = entry.uri.extension();
        let lines: Vec<Vec<StyledSpan>> = text
            .lines()
            .take(MAX_PREVIEW_LINES)
            .map(|line| style_preview_line(ext, line))
            .collect();

        Ok(UiNode::RichText {
            lines,
            scroll_offset: 0,
            wrap: false,
            bg: Some(ThemeToken::BgPanel.into()),
            border: None,
            title: None,
        })
    }
}

pub(crate) fn builtin_previewers() -> Vec<Arc<dyn FilePreviewer>> {
    vec![Arc::new(ImagePreviewer), Arc::new(TextPreviewer)]
}

pub(crate) fn apply_preview_scroll_and_border(
    node: &UiNode,
    scroll: usize,
    col_border: Option<TokenRef>,
    preload: Vec<Uri>,
) -> UiNode {
    match node {
        UiNode::RichText {
            lines,
            wrap,
            bg,
            title,
            ..
        } => {
            let max_off = lines.len().saturating_sub(1);
            UiNode::RichText {
                lines: lines.clone(),
                scroll_offset: scroll.min(max_off),
                wrap: *wrap,
                bg: bg.clone().or_else(|| Some(ThemeToken::BgPanel.into())),
                border: col_border,
                title: title.clone(),
            }
        }
        UiNode::VirtualList {
            items,
            active,
            empty_text,
            bg,
            title,
            ..
        } => {
            let max_off = items.len().saturating_sub(1);
            UiNode::VirtualList {
                items: items.clone(),
                scroll_offset: scroll.min(max_off),
                active: *active,
                empty_text: empty_text.clone(),
                bg: bg.clone().or_else(|| Some(ThemeToken::BgPanel.into())),
                border: col_border,
                title: title.clone(),
            }
        }
        UiNode::Image {
            uri,
            caption,
            fallback,
            preload: existing_preload,
            bg,
            title,
            ..
        } => UiNode::Image {
            uri: uri.clone(),
            caption: caption.clone(),
            fallback: fallback.clone(),
            preload: if existing_preload.is_empty() {
                preload
            } else {
                existing_preload.clone()
            },
            bg: bg.clone().or_else(|| Some(ThemeToken::BgPanel.into())),
            border: col_border,
            title: title.clone(),
        },
        other => other.clone(),
    }
}

pub(crate) fn style_preview_line(ext: Option<&str>, line: &str) -> Vec<StyledSpan> {
    if matches!(ext, Some("md" | "markdown")) {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            return vec![StyledSpan::plain(line).fg(ThemeToken::SyntaxHeading).bold()];
        }
        if trimmed.starts_with("```") {
            return vec![StyledSpan::plain(line).fg(ThemeToken::SyntaxComment)];
        }
        if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            return vec![StyledSpan::plain(line).fg(ThemeToken::AccentSecondary)];
        }
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('#') {
        return vec![StyledSpan::plain(line).fg(ThemeToken::SyntaxComment)];
    }
    vec![StyledSpan::plain(line)]
}
