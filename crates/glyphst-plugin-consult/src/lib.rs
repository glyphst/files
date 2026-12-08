pub mod async_query;
pub mod backend;
pub mod buffer;
pub mod fd;
pub mod line;
pub mod outline;
pub mod ripgrep;

pub use async_query::{find_detail_highlights, parse_async_query, ParsedAsyncQuery};
pub use backend::{find_project_root, FdEntry, RipgrepHit};
pub use buffer::{BufferSource, ConsultBufferSession, ConsultRecentSession};
pub use fd::ConsultFdSession;
pub use line::{
    ConsultDirLineSession, ConsultGotoLineSession, ConsultLineMultiSession, ConsultLineSession,
};
pub use outline::{extract_outline, ConsultOutlineSession, OutlineSymbol};
pub use ripgrep::ConsultRipgrepSession;

use glyphst_sdk::action::universal;
use glyphst_sdk::{
    ActionId, ActionInvocation, ActionMeta, ActionResult, AppEvent, AppPlugin, GlobalActionCtx,
    GlobalPluginHook, PluginRegistrar, PreviewMode, Uri,
};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub mod actions {
    pub const RIPGREP: &str = "consult.ripgrep";
    pub const RIPGREP_DIR: &str = "consult.ripgrep_dir";
    pub const FD: &str = "consult.fd";
    pub const FD_DIR: &str = "consult.fd_dir";
    pub const LINE: &str = "consult.line";
    pub const LINE_MULTI: &str = "consult.line_multi";
    pub const BUFFER: &str = "consult.buffer";
    pub const OUTLINE: &str = "consult.outline";
    pub const RECENT: &str = "consult.recent";
    pub const GOTO_LINE: &str = "consult.goto_line";
}

/// Pure XMonad-Rust configuration for `ConsultPlugin` (inspired by Emacs `consult`).
#[derive(Debug, Clone)]
pub struct ConsultConfig {
    /// Live active-window preview mode (`Auto`, `Manual` via `M-.`, or `Disabled`).
    pub preview_mode: PreviewMode,
    /// Debounce before previewing unopened files/dirs on disk (`0ms` for in-buffer jumps always).
    pub preview_debounce: Duration,
    /// Debounce before spawning async `rg`/`fd` processes while typing.
    pub async_debounce: Duration,
    /// Minimum characters after the async split delimiter (`#`) before launching `consult-ripgrep`.
    pub async_min_input: usize,
    /// Emacs Consult Perl-style async/local delimiter (default `'#'`, e.g. `#rg_pattern#orderless`).
    pub async_split_char: char,
    /// Maximum number of async matches collected per search.
    pub max_results: usize,
    /// Maximum recent URIs retained for `consult-recent-file` and `consult-buffer`.
    pub max_recent: usize,
    /// Upgrade `Alt-b` / `Space b b` (`buffer.switch`) to multi-source `consult-buffer`.
    pub override_buffer_switch: bool,
    /// Bind `/` in `PagerView` and `EditorView` (normal mode) to `consult-line`, keeping `FilesView`'s `/` untouched.
    pub override_in_buffer_search: bool,
    /// Executable name or path for ripgrep (automatically falls back to pure-Rust async search if unavailable).
    pub ripgrep_bin: String,
    /// Executable name or path for fd (automatically falls back to pure-Rust async walk if unavailable).
    pub fd_bin: String,
    /// Whether `consult-ripgrep` and `consult-fd` search hidden dotfiles by default.
    pub include_hidden: bool,
}

impl Default for ConsultConfig {
    fn default() -> Self {
        Self {
            preview_mode: PreviewMode::Auto,
            preview_debounce: Duration::from_millis(80),
            async_debounce: Duration::from_millis(80),
            async_min_input: 2,
            async_split_char: '#',
            max_results: 1500,
            max_recent: 100,
            override_buffer_switch: true,
            override_in_buffer_search: true,
            ripgrep_bin: "rg".into(),
            fd_bin: "fd".into(),
            include_hidden: false,
        }
    }
}

/// Decoupled Emacs Consult-inspired search & navigation plugin depending exclusively on `glyphst-sdk`.
///
/// Provides live-previewing `consult-ripgrep`, `consult-fd`, `consult-line`, `consult-line-multi`,
/// multi-source `consult-buffer` with narrowing (`b `/`f `/`p `/`v `), `consult-outline`,
/// `consult-recent-file`, `consult-goto-line`, and Embark-style `M-E` export to scratch buffers.
#[derive(Debug, Clone, Default)]
pub struct ConsultPlugin {
    pub config: ConsultConfig,
}

impl ConsultPlugin {
    pub fn new(config: ConsultConfig) -> Self {
        Self { config }
    }

    pub fn preview_mode(mut self, mode: PreviewMode) -> Self {
        self.config.preview_mode = mode;
        self
    }

    pub fn preview_debounce(mut self, delay: Duration) -> Self {
        self.config.preview_debounce = delay;
        self
    }

    pub fn async_debounce(mut self, delay: Duration) -> Self {
        self.config.async_debounce = delay;
        self
    }

    pub fn async_min_input(mut self, min_chars: usize) -> Self {
        self.config.async_min_input = min_chars.max(1);
        self
    }

    pub fn async_split_char(mut self, ch: char) -> Self {
        self.config.async_split_char = ch;
        self
    }

    pub fn max_results(mut self, max: usize) -> Self {
        self.config.max_results = max.max(10);
        self
    }

    pub fn max_recent(mut self, max: usize) -> Self {
        self.config.max_recent = max.max(5);
        self
    }

    pub fn override_buffer_switch(mut self, enabled: bool) -> Self {
        self.config.override_buffer_switch = enabled;
        self
    }

    pub fn override_in_buffer_search(mut self, enabled: bool) -> Self {
        self.config.override_in_buffer_search = enabled;
        self
    }

    pub fn ripgrep_bin(mut self, bin: impl Into<String>) -> Self {
        self.config.ripgrep_bin = bin.into();
        self
    }

    pub fn fd_bin(mut self, bin: impl Into<String>) -> Self {
        self.config.fd_bin = bin.into();
        self
    }

    pub fn include_hidden(mut self, enabled: bool) -> Self {
        self.config.include_hidden = enabled;
        self
    }
}

impl AppPlugin for ConsultPlugin {
    fn id(&self) -> &'static str {
        "consult"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        let cfg = self.config.clone();

        reg.register_hook(Box::new(ConsultHook {
            config: cfg.clone(),
            recent_uris: VecDeque::new(),
        }));

        let meta = [
            (
                actions::RIPGREP,
                "Consult Ripgrep: live async content search in project (#query#orderless)",
                "consult",
            ),
            (
                actions::RIPGREP_DIR,
                "Consult Ripgrep: live async content search in current directory",
                "consult",
            ),
            (
                actions::FD,
                "Consult Fd: live async file & directory finder in project",
                "consult",
            ),
            (
                actions::FD_DIR,
                "Consult Fd: live async file & directory finder in current directory",
                "consult",
            ),
            (
                actions::LINE,
                "Consult Line: live-preview line search in active buffer",
                "consult",
            ),
            (
                actions::LINE_MULTI,
                "Consult Line Multi: live-preview line search across all open buffers",
                "consult",
            ),
            (
                actions::BUFFER,
                "Consult Buffer: multi-source switcher (Buffers/Recent/Project/Virtual + narrowing)",
                "consult",
            ),
            (
                actions::OUTLINE,
                "Consult Outline / Imenu: jump to headings & code symbols with live preview",
                "consult",
            ),
            (
                actions::RECENT,
                "Consult Recent: jump to recently visited files & directories with live preview",
                "consult",
            ),
            (
                actions::GOTO_LINE,
                "Consult Goto Line: jump to line number or +/-offset with live preview",
                "consult",
            ),
        ];
        for (id, desc, cat) in meta {
            reg.register_action(ActionMeta {
                id: ActionId::new(id),
                description: desc.into(),
                category: cat.into(),
            });
        }

        let override_in_buffer_search = cfg.override_in_buffer_search;
        reg.register_keybindings(
            "consult",
            Box::new(move |km| {
                // Spacemacs / Doom Emacs `Space /` & `Space s ...` Consult search leader
                km.bind_labeled(
                    "mode == 'normal'",
                    "space /",
                    actions::RIPGREP,
                    Value::Null,
                    Some("Ripgrep project".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s g",
                    actions::RIPGREP,
                    Value::Null,
                    Some("Ripgrep project".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s G",
                    actions::RIPGREP_DIR,
                    Value::Null,
                    Some("Ripgrep current dir".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s f",
                    actions::FD,
                    Value::Null,
                    Some("Find files (fd)".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s F",
                    actions::FD_DIR,
                    Value::Null,
                    Some("Find files in dir".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s l",
                    actions::LINE,
                    Value::Null,
                    Some("Search lines".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s L",
                    actions::LINE_MULTI,
                    Value::Null,
                    Some("Search all buffers".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s o",
                    actions::OUTLINE,
                    Value::Null,
                    Some("Outline / symbols".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s r",
                    actions::RECENT,
                    Value::Null,
                    Some("Recent files".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s b",
                    actions::BUFFER,
                    Value::Null,
                    Some("Consult buffer".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space s :",
                    actions::GOTO_LINE,
                    Value::Null,
                    Some("Goto line".into()),
                )
                // Global Emacs chords (work everywhere, including inside Editor insert/modern/emacs mode!)
                .bind_labeled(
                    "global",
                    "alt-/",
                    actions::LINE,
                    Value::Null,
                    Some("Consult line".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g g",
                    actions::GOTO_LINE,
                    Value::Null,
                    Some("Goto line".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g o",
                    actions::OUTLINE,
                    Value::Null,
                    Some("Outline".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g i",
                    actions::OUTLINE,
                    Value::Null,
                    Some("Imenu / outline".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g l",
                    actions::LINE,
                    Value::Null,
                    Some("Consult line".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g L",
                    actions::LINE_MULTI,
                    Value::Null,
                    Some("Consult line multi".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g r",
                    actions::RIPGREP,
                    Value::Null,
                    Some("Consult ripgrep".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g R",
                    actions::RECENT,
                    Value::Null,
                    Some("Consult recent".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g f",
                    actions::FD,
                    Value::Null,
                    Some("Consult fd".into()),
                )
                .bind_labeled(
                    "global",
                    "alt-g b",
                    actions::BUFFER,
                    Value::Null,
                    Some("Consult buffer".into()),
                );

                // Upgrade `/` in Pager & Editor (normal mode) to live `consult-line`, keeping FilesView's `/` intact!
                if override_in_buffer_search {
                    km.bind("view == 'pager' && mode == 'normal'", "/", actions::LINE)
                        .bind("view == 'editor' && mode == 'normal'", "/", actions::LINE);
                }
            }),
        );
    }
}

struct ConsultHook {
    config: ConsultConfig,
    recent_uris: VecDeque<Uri>,
}

impl ConsultHook {
    fn record_recent(&mut self, uri: &Uri) {
        if matches!(uri.scheme(), "scratch" | "home") {
            return;
        }
        self.recent_uris.retain(|u| u != uri);
        self.recent_uris.push_front(uri.clone());
        while self.recent_uris.len() > self.config.max_recent {
            self.recent_uris.pop_back();
        }
    }

    fn resolve_dir(&self, gctx: &GlobalActionCtx<'_>, use_project_root: bool) -> PathBuf {
        let base = gctx
            .active_uri
            .and_then(|u| {
                if let Some(p) = u.as_file_path() {
                    Some(if p.is_file() {
                        p.parent().unwrap_or(&p).to_path_buf()
                    } else {
                        p
                    })
                } else if u.scheme() == "git" {
                    let p = PathBuf::from(u.path());
                    Some(if p.is_file() {
                        p.parent().unwrap_or(&p).to_path_buf()
                    } else {
                        p
                    })
                } else {
                    None
                }
            })
            .or_else(|| {
                gctx.open_buffers.iter().find_map(|b| {
                    b.uri.as_file_path().map(|p| {
                        if p.is_file() {
                            p.parent().unwrap_or(&p).to_path_buf()
                        } else {
                            p
                        }
                    })
                })
            })
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));

        if use_project_root {
            find_project_root(&base)
        } else {
            base
        }
    }
}

impl GlobalPluginHook for ConsultHook {
    fn id(&self) -> &'static str {
        "consult"
    }

    fn on_event(&mut self, event: &AppEvent, _now: Instant) {
        match event {
            AppEvent::WindowFocused { uri, .. } | AppEvent::BufferSaved { uri } => {
                self.record_recent(uri);
            }
            _ => {}
        }
    }

    fn handle_action(
        &mut self,
        action: &ActionInvocation,
        gctx: &mut GlobalActionCtx<'_>,
    ) -> ActionResult {
        let id = action.id.as_str();

        if id == universal::BUFFER_SWITCH && !self.config.override_buffer_switch {
            return ActionResult::Ignored;
        }

        match id {
            actions::RIPGREP => {
                let root = self.resolve_dir(gctx, true);
                let session = ConsultRipgrepSession::new(root, self.config.clone());
                gctx.ctx.open_live_picker(Box::new(session));
                ActionResult::Handled
            }
            actions::RIPGREP_DIR => {
                let root = self.resolve_dir(gctx, false);
                let session = ConsultRipgrepSession::new(root, self.config.clone());
                gctx.ctx.open_live_picker(Box::new(session));
                ActionResult::Handled
            }
            actions::FD => {
                let root = self.resolve_dir(gctx, true);
                let session = ConsultFdSession::new(root, self.config.clone());
                gctx.ctx.open_live_picker(Box::new(session));
                ActionResult::Handled
            }
            actions::FD_DIR => {
                let root = self.resolve_dir(gctx, false);
                let session = ConsultFdSession::new(root, self.config.clone());
                gctx.ctx.open_live_picker(Box::new(session));
                ActionResult::Handled
            }
            actions::LINE => {
                if let (Some(uri), Some(text)) = (gctx.active_uri, gctx.active_buffer_text) {
                    let session = ConsultLineSession::new(
                        uri.clone(),
                        text,
                        gctx.active_cursor_line.unwrap_or(0),
                        self.config.preview_mode,
                    );
                    gctx.ctx.open_live_picker(Box::new(session));
                } else if let Some(uri) = gctx.active_uri {
                    let session = ConsultDirLineSession::new(
                        uri.clone(),
                        self.config.preview_mode,
                        self.config.preview_debounce,
                    );
                    gctx.ctx.open_live_picker(Box::new(session));
                } else {
                    gctx.ctx
                        .set_status("Consult Line requires an active buffer or directory");
                }
                ActionResult::Handled
            }
            actions::LINE_MULTI => {
                let session = ConsultLineMultiSession::new(
                    gctx.open_buffers.to_vec(),
                    gctx.active_buffer_id,
                    gctx.active_buffer_text,
                    self.config.preview_mode,
                );
                gctx.ctx.open_live_picker(Box::new(session));
                ActionResult::Handled
            }
            actions::BUFFER | universal::BUFFER_SWITCH => {
                let root = Some(self.resolve_dir(gctx, true));
                let recent: Vec<Uri> = self.recent_uris.iter().cloned().collect();
                let session = ConsultBufferSession::new(
                    gctx.open_buffers.to_vec(),
                    recent,
                    root,
                    self.config.clone(),
                );
                gctx.ctx.open_live_picker(Box::new(session));
                ActionResult::Handled
            }
            actions::OUTLINE => {
                if let (Some(uri), Some(text)) = (gctx.active_uri, gctx.active_buffer_text) {
                    let session = ConsultOutlineSession::new(
                        uri.clone(),
                        text,
                        gctx.active_cursor_line.unwrap_or(0),
                        self.config.preview_mode,
                    );
                    gctx.ctx.open_live_picker(Box::new(session));
                } else {
                    gctx.ctx
                        .set_status("Consult Outline requires an active text buffer (Pager/Editor)");
                }
                ActionResult::Handled
            }
            actions::RECENT => {
                let recent: Vec<Uri> = self.recent_uris.iter().cloned().collect();
                let session = ConsultRecentSession::new(
                    recent,
                    self.config.preview_mode,
                    self.config.preview_debounce,
                );
                gctx.ctx.open_live_picker(Box::new(session));
                ActionResult::Handled
            }
            actions::GOTO_LINE => {
                if let (Some(uri), Some(text)) = (gctx.active_uri, gctx.active_buffer_text) {
                    let session = ConsultGotoLineSession::new(
                        uri,
                        text,
                        gctx.active_cursor_line.unwrap_or(0),
                        self.config.preview_mode,
                    );
                    gctx.ctx.open_live_picker(Box::new(session));
                } else {
                    gctx.ctx
                        .set_status("Consult Goto Line requires an active text buffer");
                }
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_plugin_orderless::OrderlessMatcher;
    use glyphst_sdk::PickerSession;

    #[test]
    fn consult_line_uses_orderless_and_starts_at_or_after_cursor() {
        let matcher = OrderlessMatcher::default();
        let text = "fn alpha() {}\nlet beta = 1;\nfn alpha_two() {}\nfn gamma() {}\n";
        let session = ConsultLineSession::new(
            Uri::file("/tmp/demo.rs"),
            text,
            1,
            PreviewMode::Auto,
        );
        let view = session.view("alpha !two", &matcher);
        assert_eq!(view.items.len(), 1);
        assert_eq!(view.items[0].id, 0);
        assert_eq!(view.items[0].tag, "L1");

        // Empty query selects cursor line (`orig_line == 1`)
        let all = session.view("", &matcher);
        assert_eq!(all.items.len(), 4);
        assert_eq!(all.initial_selected, Some(1));
    }

    #[test]
    fn consult_goto_line_supports_absolute_and_relative_offsets() {
        let text = "line1\nline2\nline3\nline4\nline5\nline6\nline7\n";
        let session = ConsultGotoLineSession::new(
            &Uri::file("/tmp/demo.txt"),
            text,
            2,
            PreviewMode::Auto,
        );
        assert_eq!(session.parse_target_line("5"), Some(4));
        assert_eq!(session.parse_target_line("5:12"), Some(4));
        assert_eq!(session.parse_target_line("+2"), Some(4));
        assert_eq!(session.parse_target_line("-2"), Some(0));
        assert_eq!(session.parse_target_line("invalid"), None);
    }
}
