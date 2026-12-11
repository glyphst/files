pub mod external;
pub mod view;
pub mod vt_actor;

pub use external::{
    resolve_external_terminal, spawn_external_terminal, ExternalQuitPolicy, ExternalTerminalSpec,
    ResolvedExternalCmd,
};
pub use view::{TerminalMode, TerminalView};
pub use vt_actor::{encode_keystroke, parse_osc7_pwd, SpawnTermOpts, TermActorMsg, VtCommand};

use external::{kill_external_child, normalize_dir_or_cwd};
use glyphst_sdk::{
    glyphs, ActionId, ActionInvocation, ActionMeta, ActionResult, AppEntry, AppPlugin, Badge,
    BufferId, ContextMenuItem, FocusId, GlobalActionCtx, GlobalPluginHook, OpenTarget, PickerItem,
    PickerSpec, PluginRegistrar, PluginView, StyledSpan, ThemeToken, UiNode, Uri, ViewCtx,
    ViewFactory,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Arc, Mutex, RwLock};

pub mod actions {
    pub const TOGGLE: &str = "terminal.toggle";
    pub const OPEN_HERE: &str = "terminal.open_here";
    pub const OPEN_HERE_FULL: &str = "terminal.open_here_full";
    pub const OPEN_EXTERNAL: &str = "terminal.open_external";
    pub const LIST: &str = "terminal.list";
    pub const FOCUS_BUFFER: &str = "terminal.focus_buffer";
    pub const KILL_ALL: &str = "terminal.kill_all";

    // In-view TerminalView actions
    pub const ENTER_INPUT: &str = "terminal.enter_input";
    pub const ENTER_NORMAL: &str = "terminal.enter_normal";
    pub const KILL: &str = "terminal.kill";
    pub const RESTART: &str = "terminal.restart";
    pub const COPY_VIEWPORT: &str = "terminal.copy_viewport";
    pub const OPEN_CWD_IN_FILES: &str = "terminal.open_cwd_in_files";
}

/// Controls what happens when closing/dismissing an embedded `TerminalView` (`q` / `Alt-\``).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalClosePolicy {
    /// Default: Hide the pane while keeping the shell PTY alive in `BufferStore` in the background.
    #[default]
    Background,
    /// Terminate the shell PTY process group and permanently remove the terminal buffer.
    Kill,
    /// Open an inline minibuffer prompt asking `[b]ackground / [k]ill / [c]ancel`.
    Prompt,
}

/// Controls what happens when the shell/process inside an embedded `TerminalView` exits (dies).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalExitPolicy {
    /// Default: Automatically close/quit the dead terminal pane and remove its buffer.
    #[default]
    Close,
    /// Automatically close on clean exit (`Some(0)`), but keep the pane open on non-zero error exit.
    CloseOnSuccess,
    /// Keep the dead terminal pane open in Normal/Scrollback mode (`r` to restart, `q` to close).
    KeepOpen,
}

/// Pure XMonad-Rust configuration for `TerminalPlugin` (backed by `libghostty-vt 1.0.1`).
#[derive(Debug, Clone)]
pub struct TerminalConfig {
    /// Shell executable override (`None` -> `$SHELL`, fallback `/bin/sh`).
    pub shell: Option<String>,
    /// Extra arguments passed to the spawned shell.
    pub shell_args: Vec<String>,
    /// Ghostty scrollback limit in bytes (default: 10 MiB).
    pub scrollback_bytes: usize,
    /// Behavior when closing/dismissing a running embedded terminal pane (`Background`, `Kill`, or `Prompt`).
    pub close_policy: TerminalClosePolicy,
    /// Behavior when the embedded shell process exits (`Close`, `CloseOnSuccess`, or `KeepOpen`).
    pub exit_policy: TerminalExitPolicy,
    /// Default split orientation when opening a terminal via `terminal.toggle` / `terminal.open_here`.
    pub default_open_target: OpenTarget,
    /// Guard against accidentally quitting `glyphst-files` while embedded PTY terminals are still running.
    pub guard_app_quit: bool,
    /// Keystroke that leaves Terminal passthrough mode into Normal/Scrollback mode (default `"ctrl-\\"`).
    pub escape_key: String,
    /// Optional keystroke that hides/toggles the terminal directly from Input mode (default `Some("alt-`")`).
    pub toggle_key: Option<String>,
    /// Allow terminal applications to write to the system clipboard via OSC 52.
    pub allow_osc52_clipboard: bool,
    /// Emit `AppEvent::DirectoryChanged` when the shell reports OSC 7 `PwdChanged` (syncs with Zoxide!).
    pub sync_cwd_events: bool,
    /// External OS terminal emulator selector (`Auto` or explicit command).
    pub external_terminal: ExternalTerminalSpec,
    /// What happens to externally spawned OS terminal windows when `glyphst-files` quits.
    pub external_quit_policy: ExternalQuitPolicy,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            shell: None,
            shell_args: Vec::new(),
            scrollback_bytes: 10 * 1024 * 1024,
            close_policy: TerminalClosePolicy::Background,
            exit_policy: TerminalExitPolicy::Close,
            default_open_target: OpenTarget::SplitVertical,
            guard_app_quit: true,
            escape_key: "ctrl-\\".to_string(),
            toggle_key: Some("alt-`".to_string()),
            allow_osc52_clipboard: true,
            sync_cwd_events: true,
            external_terminal: ExternalTerminalSpec::Auto,
            external_quit_policy: ExternalQuitPolicy::Detach,
        }
    }
}

/// Embedded `libghostty-vt 1.0.1` PTY terminal & external OS terminal launcher plugin.
#[derive(Debug, Clone, Default)]
pub struct TerminalPlugin {
    pub config: TerminalConfig,
}

impl TerminalPlugin {
    pub fn new(config: TerminalConfig) -> Self {
        Self { config }
    }

    pub fn shell(mut self, shell: impl Into<String>) -> Self {
        self.config.shell = Some(shell.into());
        self
    }

    pub fn shell_args(mut self, args: Vec<String>) -> Self {
        self.config.shell_args = args;
        self
    }

    pub fn scrollback_bytes(mut self, bytes: usize) -> Self {
        self.config.scrollback_bytes = bytes;
        self
    }

    pub fn on_close(mut self, policy: TerminalClosePolicy) -> Self {
        self.config.close_policy = policy;
        self
    }

    pub fn on_exit(mut self, policy: TerminalExitPolicy) -> Self {
        self.config.exit_policy = policy;
        self
    }

    pub fn default_open_target(mut self, target: OpenTarget) -> Self {
        self.config.default_open_target = target;
        self
    }

    pub fn guard_app_quit(mut self, guard: bool) -> Self {
        self.config.guard_app_quit = guard;
        self
    }

    pub fn escape_key(mut self, spec: impl Into<String>) -> Self {
        self.config.escape_key = spec.into();
        self
    }

    pub fn toggle_key(mut self, spec: Option<String>) -> Self {
        self.config.toggle_key = spec;
        self
    }

    pub fn sync_cwd_events(mut self, enabled: bool) -> Self {
        self.config.sync_cwd_events = enabled;
        self
    }

    pub fn external_terminal(mut self, spec: ExternalTerminalSpec) -> Self {
        self.config.external_terminal = spec;
        self
    }

    pub fn external_quit_policy(mut self, policy: ExternalQuitPolicy) -> Self {
        self.config.external_quit_policy = policy;
        self
    }
}

#[derive(Debug, Clone)]
pub struct TerminalSessionInfo {
    pub buffer_id: BufferId,
    pub cwd: PathBuf,
    pub title: String,
    pub running: bool,
    pub exit_code: Option<i32>,
}

/// Thread-safe registry tracking active embedded terminal buffers and tracked external OS terminal children.
#[derive(Clone, Default)]
pub struct TerminalRegistry {
    sessions: Arc<RwLock<HashMap<BufferId, TerminalSessionInfo>>>,
    external_children: Arc<Mutex<Vec<(String, Child)>>>,
}

impl TerminalRegistry {
    pub fn upsert(
        &self,
        buffer_id: BufferId,
        cwd: PathBuf,
        title: String,
        running: bool,
        exit_code: Option<i32>,
    ) {
        if let Ok(mut map) = self.sessions.write() {
            map.insert(
                buffer_id,
                TerminalSessionInfo {
                    buffer_id,
                    cwd,
                    title,
                    running,
                    exit_code,
                },
            );
        }
    }

    pub fn remove(&self, buffer_id: BufferId) {
        if let Ok(mut map) = self.sessions.write() {
            map.remove(&buffer_id);
        }
    }

    pub fn list(&self) -> Vec<TerminalSessionInfo> {
        let mut out: Vec<TerminalSessionInfo> = self
            .sessions
            .read()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        out.sort_by_key(|s| s.buffer_id.0);
        out
    }

    pub fn running_count(&self) -> usize {
        self.sessions
            .read()
            .map(|m| m.values().filter(|s| s.running).count())
            .unwrap_or(0)
    }

    pub fn track_external(&self, program: String, child: Child) {
        if let Ok(mut list) = self.external_children.lock() {
            list.push((program, child));
        }
    }

    pub fn kill_tracked_external(&self) -> usize {
        let Ok(mut list) = self.external_children.lock() else {
            return 0;
        };
        let count = list.len();
        for (_, mut child) in list.drain(..) {
            kill_external_child(&mut child);
        }
        count
    }
}

impl AppPlugin for TerminalPlugin {
    fn id(&self) -> &'static str {
        "terminal"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        let config = Arc::new(self.config.clone());
        let registry = TerminalRegistry::default();

        reg.register_view_factory(Arc::new(TerminalViewFactory {
            config: config.clone(),
            registry: registry.clone(),
        }));

        reg.register_hook(Box::new(TerminalHook {
            config: config.clone(),
            registry,
        }));

        let meta = [
            (
                actions::TOGGLE,
                "Terminal Toggle: show/hide embedded libghostty-vt terminal (keeps running in background)",
                "terminal",
            ),
            (
                actions::OPEN_HERE,
                "Open Terminal Here: spawn embedded libghostty-vt terminal at current directory (split)",
                "terminal",
            ),
            (
                actions::OPEN_HERE_FULL,
                "Open Terminal Here (Full): spawn embedded libghostty-vt terminal in current window",
                "terminal",
            ),
            (
                actions::OPEN_EXTERNAL,
                "Open External OS Terminal Here (ghostty / $TERMINAL)",
                "terminal",
            ),
            (
                actions::LIST,
                "Terminal List: switch between running & background terminal sessions",
                "terminal",
            ),
            (
                actions::KILL_ALL,
                "Terminal Kill All: terminate all running embedded & tracked external terminals",
                "terminal",
            ),
            (
                actions::ENTER_INPUT,
                "Terminal: enter live typing (passthrough) mode",
                "terminal",
            ),
            (
                actions::ENTER_NORMAL,
                "Terminal: enter Normal / scrollback mode",
                "terminal",
            ),
            (
                actions::KILL,
                "Terminal: kill active PTY shell and close buffer",
                "terminal",
            ),
            (
                actions::RESTART,
                "Terminal: restart shell in current directory",
                "terminal",
            ),
            (
                actions::COPY_VIEWPORT,
                "Terminal: copy visible terminal viewport to clipboard",
                "terminal",
            ),
            (
                actions::OPEN_CWD_IN_FILES,
                "Terminal: open live shell working directory in FilesView",
                "terminal",
            ),
        ];
        for (id, desc, cat) in meta {
            reg.register_action(ActionMeta {
                id: ActionId::new(id),
                description: desc.into(),
                category: cat.into(),
            });
        }

        let toggle_key_opt = config.toggle_key.clone();
        reg.register_keybindings(
            "terminal",
            Box::new(move |km| {
                km.bind_labeled(
                    "mode == 'normal'",
                    "space '",
                    actions::TOGGLE,
                    Value::Null,
                    Some("Toggle terminal here".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space o t",
                    actions::OPEN_HERE,
                    Value::Null,
                    Some("Open terminal here (split)".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space o T",
                    actions::OPEN_HERE_FULL,
                    Value::Null,
                    Some("Open terminal here (full)".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space o e",
                    actions::OPEN_EXTERNAL,
                    Value::Null,
                    Some("Open external OS terminal".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space o l",
                    actions::LIST,
                    Value::Null,
                    Some("List running terminals".into()),
                )
                .bind_labeled(
                    "mode == 'normal'",
                    "space o k",
                    actions::KILL_ALL,
                    Value::Null,
                    Some("Kill all terminals".into()),
                )
                .bind_labeled(
                    "view == 'files' && mode == 'normal'",
                    "T",
                    actions::OPEN_HERE,
                    Value::Null,
                    Some("Open terminal here".into()),
                )
                .bind("view == 'terminal' && mode == 'normal'", "i", actions::ENTER_INPUT)
                .bind("view == 'terminal' && mode == 'normal'", "a", actions::ENTER_INPUT)
                .bind("view == 'terminal' && mode == 'normal'", "enter", actions::ENTER_INPUT)
                .bind("view == 'terminal' && mode == 'normal'", "y", actions::COPY_VIEWPORT)
                .bind("view == 'terminal' && mode == 'normal'", "f", actions::OPEN_CWD_IN_FILES)
                .bind("view == 'terminal' && mode == 'normal'", "r", actions::RESTART)
                .bind("view == 'terminal' && mode == 'normal'", "K", actions::KILL);

                if let Some(ref tk) = toggle_key_opt {
                    km.bind_labeled(
                        "global",
                        tk,
                        actions::TOGGLE,
                        Value::Null,
                        Some("Toggle terminal".into()),
                    );
                }
            }),
        );

        reg.register_context_menu_contributor(Box::new(|mctx| {
            if mctx.view_type != "files" || mctx.current_uri.scheme() != "file" {
                return Vec::new();
            }
            vec![
                ContextMenuItem::new(
                    "terminal_here",
                    "Open Embedded Terminal Here",
                    actions::OPEN_HERE,
                )
                .key('t')
                .icon(glyphs::TERMINAL),
                ContextMenuItem::new(
                    "terminal_external",
                    "Open External OS Terminal Here",
                    actions::OPEN_EXTERNAL,
                )
                .key('T')
                .icon(glyphs::TERMINAL),
            ]
        }));
    }
}

struct TerminalViewFactory {
    config: Arc<TerminalConfig>,
    registry: TerminalRegistry,
}

impl ViewFactory for TerminalViewFactory {
    fn view_type(&self) -> &'static str {
        "terminal"
    }

    fn reusable(&self) -> bool {
        false
    }

    fn supports_uri(&self, uri: &Uri, _is_dir_hint: Option<bool>) -> Option<u32> {
        (uri.scheme() == "term").then_some(250)
    }

    fn create(
        &self,
        uri: Uri,
        focus_id: FocusId,
        edit_scheme: &str,
        ctx: &mut ViewCtx,
    ) -> Box<dyn PluginView> {
        let cwd = PathBuf::from(uri.path());
        Box::new(TerminalView::new(
            cwd,
            focus_id,
            self.config.clone(),
            self.registry.clone(),
            edit_scheme,
            ctx,
        ))
    }
}

struct TerminalHook {
    config: Arc<TerminalConfig>,
    registry: TerminalRegistry,
}

impl GlobalPluginHook for TerminalHook {
    fn id(&self) -> &'static str {
        "terminal"
    }

    fn on_shutdown(&mut self) {
        if self.config.external_quit_policy == ExternalQuitPolicy::KillOnQuit {
            let _ = self.registry.kill_tracked_external();
        }
    }

    fn handle_action(
        &mut self,
        action: &ActionInvocation,
        gctx: &mut GlobalActionCtx<'_>,
    ) -> ActionResult {
        match action.id.as_str() {
            actions::TOGGLE => {
                // If active view is already a terminal, dismiss according to close policy
                if gctx.active_view_type == Some("terminal") {
                    gctx.ctx.dispatch_action(ActionInvocation::new(
                        glyphst_sdk::action::universal::VIEW_QUIT,
                    ));
                    return ActionResult::Handled;
                }
                // Re-attach the most recent live background terminal buffer if one exists
                let sessions = self.registry.list();
                if let Some(bg) = sessions
                    .iter()
                    .rev()
                    .find(|s| s.running)
                    .or_else(|| sessions.last())
                    && gctx.open_buffers.iter().any(|b| b.id == bg.buffer_id)
                {
                    gctx.ctx
                        .show_buffer(bg.buffer_id, self.config.default_open_target);
                    return ActionResult::Handled;
                }
                // Otherwise open a fresh terminal at the current active directory!
                let cwd = resolve_terminal_cwd(gctx.active_uri, gctx.active_hovered_uri);
                let uri = Uri::new("term", "", cwd.to_string_lossy().to_string());
                gctx.ctx
                    .open_uri(uri, Some("terminal".into()), self.config.default_open_target);
                ActionResult::Handled
            }
            actions::OPEN_HERE => {
                let cwd = resolve_terminal_cwd(gctx.active_uri, gctx.active_hovered_uri);
                let uri = Uri::new("term", "", cwd.to_string_lossy().to_string());
                gctx.ctx
                    .open_uri(uri, Some("terminal".into()), self.config.default_open_target);
                ActionResult::Handled
            }
            actions::OPEN_HERE_FULL => {
                let cwd = resolve_terminal_cwd(gctx.active_uri, gctx.active_hovered_uri);
                let uri = Uri::new("term", "", cwd.to_string_lossy().to_string());
                gctx.ctx
                    .open_uri(uri, Some("terminal".into()), OpenTarget::SameWindow);
                ActionResult::Handled
            }
            actions::OPEN_EXTERNAL => {
                let cwd = resolve_terminal_cwd(gctx.active_uri, gctx.active_hovered_uri);
                let spec = self.config.external_terminal.clone();
                let policy = self.config.external_quit_policy;
                match spawn_external_terminal(&spec, &cwd, policy) {
                    Ok((prog, child)) => {
                        let note = match policy {
                            ExternalQuitPolicy::Detach => "detached",
                            ExternalQuitPolicy::KillOnQuit => {
                                self.registry.track_external(prog.clone(), child);
                                "tracked (will kill on app quit)"
                            }
                        };
                        gctx.ctx.set_status(format!(
                            "Opened external terminal `{prog}` in {} ({note})",
                            cwd.display()
                        ));
                    }
                    Err(e) => {
                        gctx.ctx.set_error(e);
                    }
                }
                ActionResult::Handled
            }
            actions::LIST => {
                let sessions = self.registry.list();
                if sessions.is_empty() {
                    gctx.ctx.set_status(
                        "No terminal sessions yet — press Space ' or T to open one here",
                    );
                    return ActionResult::Handled;
                }
                let items: Vec<PickerItem> = sessions
                    .into_iter()
                    .map(|s| {
                        let tag = if s.running {
                            "running".to_string()
                        } else {
                            format!("exit {}", s.exit_code.unwrap_or(0))
                        };
                        PickerItem::new(
                            format!("buf#{} {}", s.buffer_id.0, s.title),
                            tag,
                            s.cwd.display().to_string(),
                            ActionInvocation::with_args(
                                actions::FOCUS_BUFFER,
                                json!({ "buffer_id": s.buffer_id.0 }),
                            ),
                        )
                        .active(gctx.active_buffer_id == Some(s.buffer_id))
                    })
                    .collect();
                gctx.ctx.open_picker(PickerSpec {
                    title: "Terminals".into(),
                    prompt: "term> ".into(),
                    placeholder: "select terminal session...".into(),
                    items,
                    fallback_action: None,
                });
                ActionResult::Handled
            }
            actions::FOCUS_BUFFER => {
                if let Some(id_u64) = action.args.get("buffer_id").and_then(Value::as_u64) {
                    gctx.ctx
                        .show_buffer(BufferId(id_u64), OpenTarget::SameWindow);
                }
                ActionResult::Handled
            }
            actions::KILL_ALL => {
                let sessions = self.registry.list();
                let mut killed = 0usize;
                for s in sessions {
                    gctx.ctx.kill_buffer(s.buffer_id);
                    killed += 1;
                }
                let ext = self.registry.kill_tracked_external();
                gctx.ctx.set_status(format!(
                    "Killed {killed} embedded terminal(s) and {ext} tracked external terminal(s)"
                ));
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn app_entry(
        &self,
        _active_uri: Option<&Uri>,
        _active_view_type: Option<&str>,
    ) -> Option<AppEntry> {
        let running = self.registry.running_count();
        let badge = (running > 0)
            .then(|| Badge::new(format!("{running} live"), ThemeToken::StatusSuccess));
        Some(AppEntry {
            id: "terminal".into(),
            label: "Terminal".into(),
            icon: glyphs::TERMINAL,
            accent: ThemeToken::StatusSuccess,
            launch_action: ActionId::new(actions::TOGGLE),
            view_types: vec!["terminal".into()],
            badge,
            summary: "Embedded libghostty-vt 1.0.1 PTY terminal & shell sessions".into(),
            priority: 40,
        })
    }

    fn app_preview(&self, active_uri: Option<&Uri>, _width: u16, _height: u16) -> Option<UiNode> {
        let sessions = self.registry.list();
        let mut lines = Vec::new();
        lines.push(vec![
            StyledSpan::plain(" Embedded Terminal (libghostty-vt 1.0.1)")
                .fg(ThemeToken::StatusSuccess)
                .bold(),
        ]);
        if sessions.is_empty() {
            let cwd = resolve_terminal_cwd(active_uri, None);
            lines.push(vec![
                StyledSpan::plain(format!(" Launch cwd: {}", cwd.display()))
                    .fg(ThemeToken::FgSecondary),
            ]);
            lines.push(Vec::new());
            lines.push(vec![
                StyledSpan::plain(" • Full Ghostty VT100/Kitty/truecolor emulation")
                    .fg(ThemeToken::FgMuted),
            ]);
            lines.push(vec![
                StyledSpan::plain(" • Keeps running in background when hidden (Space ' / M-`)")
                    .fg(ThemeToken::FgMuted),
            ]);
            lines.push(vec![
                StyledSpan::plain(" • External OS terminal launcher (Space o e)")
                    .fg(ThemeToken::FgMuted),
            ]);
        } else {
            lines.push(vec![
                StyledSpan::plain(format!(" {} session(s):", sessions.len()))
                    .fg(ThemeToken::FgSecondary),
            ]);
            lines.push(Vec::new());
            for s in sessions.iter().take(6) {
                let (dot, tok) = if s.running {
                    ("●", ThemeToken::StatusSuccess)
                } else {
                    ("○", ThemeToken::FgMuted)
                };
                lines.push(vec![
                    StyledSpan::plain(format!(" {dot} ")).fg(tok).bold(),
                    StyledSpan::plain(format!("{} ", s.title))
                        .fg(ThemeToken::FgPrimary)
                        .bold(),
                    StyledSpan::plain(s.cwd.display().to_string()).fg(ThemeToken::FgMuted),
                ]);
            }
        }

        Some(UiNode::RichText {
            lines,
            scroll_offset: 0,
            wrap: true,
            bg: Some(ThemeToken::BgPanel.into()),
            border: None,
            title: None,
        })
    }
}

fn resolve_terminal_cwd(active_uri: Option<&Uri>, hovered_uri: Option<&Uri>) -> PathBuf {
    let from_hovered = hovered_uri
        .and_then(|u| u.as_file_path())
        .filter(|p| p.is_dir());
    if let Some(d) = from_hovered {
        return d;
    }
    let from_active = active_uri.and_then(|u| {
        if let Some(p) = u.as_file_path() {
            if p.is_dir() {
                Some(p)
            } else {
                p.parent().map(Path::to_path_buf).filter(|pp| pp.is_dir())
            }
        } else if matches!(u.scheme(), "du" | "term") {
            let p = PathBuf::from(u.path());
            p.is_dir().then_some(p)
        } else {
            None
        }
    });
    normalize_dir_or_cwd(from_active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::action::universal;
    use glyphst_sdk::{KeyStroke, RawKeyOutcome, StreamSender, TerminalCaps, ViewCommand, ViewMessage};
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn osc7_pwd_parsing_handles_file_uris_and_percent_encoding() {
        assert_eq!(
            parse_osc7_pwd("file://myhost/home/user/my%20dir"),
            Some(PathBuf::from("/home/user/my dir"))
        );
        assert_eq!(
            parse_osc7_pwd("/tmp/work"),
            Some(PathBuf::from("/tmp/work"))
        );
        assert_eq!(parse_osc7_pwd(""), None);
    }

    #[test]
    fn external_terminal_resolution_respects_env_and_explicit_override() {
        let cwd = Path::new("/tmp/project");
        let auto_ghostty = resolve_external_terminal(
            &ExternalTerminalSpec::Auto,
            cwd,
            None,
            |bin| bin == "ghostty",
        )
        .unwrap();
        assert_eq!(auto_ghostty.program, "ghostty");
        assert_eq!(auto_ghostty.args, vec!["--working-directory=/tmp/project"]);

        let env_kitty = resolve_external_terminal(
            &ExternalTerminalSpec::Auto,
            cwd,
            Some("kitty"),
            |bin| bin == "kitty" || bin == "ghostty",
        )
        .unwrap();
        assert_eq!(env_kitty.program, "kitty");
        assert_eq!(env_kitty.args, vec!["--directory", "/tmp/project"]);

        let custom = resolve_external_terminal(
            &ExternalTerminalSpec::Command {
                program: "myterm".into(),
                args: vec!["--dir".into(), "{cwd}".into()],
            },
            cwd,
            None,
            |_| false,
        )
        .unwrap();
        assert_eq!(custom.program, "myterm");
        assert_eq!(custom.args, vec!["--dir", "/tmp/project"]);
    }

    #[test]
    fn libghostty_vt_pty_session_renders_ansi_colors_title_and_exits_cleanly() {
        let (tx, rx) = mpsc::channel::<ViewMessage>();
        let sender = StreamSender::new(move |msg| tx.send(msg).is_ok());

        let opts = SpawnTermOpts {
            generation: 1,
            cwd: std::env::temp_dir(),
            shell: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                "printf '\\033]2;GhosttyTest\\007\\033[38;2;166;227;161mHELLO_GHOSTTY\\033[0m\\r\\n'".into(),
            ],
            cols: 80,
            rows: 10,
            scrollback_bytes: 1024 * 1024,
            allow_clipboard_write: true,
        };

        let handle = vt_actor::spawn_vt_session(opts, sender).expect("spawn PTY + libghostty-vt");

        let mut saw_text = false;
        let mut saw_rgb = false;
        let mut saw_title = false;
        let mut saw_exit = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && !(saw_text && saw_title && saw_exit) {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(ViewMessage::Custom(payload)) => {
                    if let Some(m) = payload.downcast_ref::<TermActorMsg>() {
                        match m {
                            TermActorMsg::Frame { render, .. } => {
                                let plain = vt_actor::extract_plain_text(render);
                                if plain.contains("HELLO_GHOSTTY") {
                                    saw_text = true;
                                }
                                for row in &render.lines {
                                    for sp in row {
                                        if sp.text.contains("HELLO_GHOSTTY")
                                            && sp.fg == Some(glyphst_sdk::ColorSpec::Rgb(166, 227, 161))
                                        {
                                            saw_rgb = true;
                                        }
                                    }
                                }
                            }
                            TermActorMsg::TitleChanged { title, .. } if title == "GhosttyTest" => {
                                saw_title = true;
                            }
                            TermActorMsg::Exited { code, .. } => {
                                assert_eq!(*code, Some(0));
                                saw_exit = true;
                            }
                            _ => {}
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }

        handle.kill();
        assert!(saw_text, "expected libghostty-vt to render HELLO_GHOSTTY");
        assert!(saw_rgb, "expected libghostty-vt to decode 24-bit truecolor RGB fg");
        assert!(saw_title, "expected libghostty-vt to emit OSC 2 TitleChanged");
        assert!(saw_exit, "expected shell to exit cleanly with code 0");
    }

    #[test]
    fn terminal_view_escape_toggle_and_close_policies_work() {
        let reg = TerminalRegistry::default();

        // 1. Background policy (default): `Ctrl-\` -> Normal, `q` dismisses WITHOUT killing buffer!
        let cfg_bg = Arc::new(TerminalConfig::default());
        let mut view = TerminalView::new_headless_for_test(
            BufferId(10),
            std::env::temp_dir(),
            cfg_bg,
            reg.clone(),
        );
        let mut ctx = ViewCtx::new(BufferId(10), "modern".into(), TerminalCaps::default());
        assert_eq!(view.mode_badge().0, "TERMINAL");
        assert_eq!(
            view.handle_raw_key(KeyStroke::ctrl('\\'), &mut ctx),
            RawKeyOutcome::Consumed
        );
        assert_eq!(view.mode_badge().0, "TERM-NORM");

        let mut qctx = ViewCtx::new(BufferId(10), "modern".into(), TerminalCaps::default());
        view.handle_action(&ActionInvocation::new(universal::VIEW_QUIT), &mut qctx);
        assert!(qctx
            .into_commands()
            .iter()
            .any(|c| matches!(c, ViewCommand::DismissView { kill_buffer: false })));
        assert_eq!(reg.running_count(), 1);

        // 2. Force-quit (`Q`) kills buffer and removes from registry!
        let mut fqctx = ViewCtx::new(BufferId(10), "modern".into(), TerminalCaps::default());
        view.handle_action(&ActionInvocation::new(universal::VIEW_FORCE_QUIT), &mut fqctx);
        assert!(fqctx
            .into_commands()
            .iter()
            .any(|c| matches!(c, ViewCommand::DismissView { kill_buffer: true })));
        assert_eq!(reg.running_count(), 0);

        // 3. Prompt policy: `q` opens inline choice prompt, submitting "k" kills, "b" backgrounds!
        let cfg_prompt = TerminalConfig {
            close_policy: TerminalClosePolicy::Prompt,
            ..Default::default()
        };
        let mut pview = TerminalView::new_headless_for_test(
            BufferId(11),
            std::env::temp_dir(),
            Arc::new(cfg_prompt),
            reg.clone(),
        );
        let mut pctx = ViewCtx::new(BufferId(11), "modern".into(), TerminalCaps::default());
        pview.handle_action(&ActionInvocation::new(universal::VIEW_QUIT), &mut pctx);
        assert!(pview.inline_minibuffer_render(true).is_some());
        pview.on_editor_submitted("b".into(), &mut pctx);
        assert!(pctx
            .into_commands()
            .iter()
            .any(|c| matches!(c, ViewCommand::DismissView { kill_buffer: false })));
    }

    #[test]
    fn terminal_exit_policy_auto_closes_by_default_and_supports_overrides() {
        let reg = TerminalRegistry::default();

        // 1. Default (`TerminalExitPolicy::Close`): auto-kills on both code 0 and non-zero exit
        let cfg_default = Arc::new(TerminalConfig::default());
        assert_eq!(cfg_default.exit_policy, TerminalExitPolicy::Close);
        let mut v_close = TerminalView::new_headless_for_test(
            BufferId(20),
            std::env::temp_dir(),
            cfg_default,
            reg.clone(),
        );
        let mut ctx = ViewCtx::new(BufferId(20), "modern".into(), TerminalCaps::default());
        v_close.on_message(
            ViewMessage::Custom(Box::new(TermActorMsg::Exited {
                generation: 1,
                code: Some(1),
            })),
            &mut ctx,
        );
        assert!(ctx
            .into_commands()
            .iter()
            .any(|c| matches!(c, ViewCommand::KillBuffer(BufferId(20)))));
        assert!(reg.list().iter().all(|s| s.buffer_id != BufferId(20)));

        // 2. `CloseOnSuccess`: stays open on code 1, auto-kills on code 0
        let cfg_ok = Arc::new(TerminalConfig {
            exit_policy: TerminalExitPolicy::CloseOnSuccess,
            ..Default::default()
        });
        let mut v_err = TerminalView::new_headless_for_test(
            BufferId(21),
            std::env::temp_dir(),
            cfg_ok.clone(),
            reg.clone(),
        );
        let mut err_ctx = ViewCtx::new(BufferId(21), "modern".into(), TerminalCaps::default());
        v_err.on_message(
            ViewMessage::Custom(Box::new(TermActorMsg::Exited {
                generation: 1,
                code: Some(2),
            })),
            &mut err_ctx,
        );
        assert!(err_ctx
            .into_commands()
            .iter()
            .all(|c| !matches!(c, ViewCommand::KillBuffer(_))));
        assert_eq!(v_err.mode_badge().0, "TERM EXITED(2)");

        let mut v_ok = TerminalView::new_headless_for_test(
            BufferId(22),
            std::env::temp_dir(),
            cfg_ok,
            reg.clone(),
        );
        let mut ok_ctx = ViewCtx::new(BufferId(22), "modern".into(), TerminalCaps::default());
        v_ok.on_message(
            ViewMessage::Custom(Box::new(TermActorMsg::Exited {
                generation: 1,
                code: Some(0),
            })),
            &mut ok_ctx,
        );
        assert!(ok_ctx
            .into_commands()
            .iter()
            .any(|c| matches!(c, ViewCommand::KillBuffer(BufferId(22)))));

        // 3. `KeepOpen`: stays open even on clean exit code 0
        let cfg_keep = Arc::new(TerminalConfig {
            exit_policy: TerminalExitPolicy::KeepOpen,
            ..Default::default()
        });
        let mut v_keep = TerminalView::new_headless_for_test(
            BufferId(23),
            std::env::temp_dir(),
            cfg_keep,
            reg.clone(),
        );
        let mut keep_ctx = ViewCtx::new(BufferId(23), "modern".into(), TerminalCaps::default());
        v_keep.on_message(
            ViewMessage::Custom(Box::new(TermActorMsg::Exited {
                generation: 1,
                code: Some(0),
            })),
            &mut keep_ctx,
        );
        assert!(keep_ctx
            .into_commands()
            .iter()
            .all(|c| !matches!(c, ViewCommand::KillBuffer(_))));
        assert_eq!(v_keep.mode_badge().0, "TERM EXITED(0)");
    }

    #[test]
    fn libghostty_vt_soft_wraps_long_input_and_reflows_on_resize() {
        let (tx, rx) = mpsc::channel::<ViewMessage>();
        let sender = StreamSender::new(move |msg| tx.send(msg).is_ok());

        // Start a PTY at 80x24, immediately resize it down to 28x10, then echo a 52-char line
        // and verify `libghostty-vt` soft-wraps it across multiple rows with cursor in-bounds!
        let opts = SpawnTermOpts {
            generation: 1,
            cwd: std::env::temp_dir(),
            shell: Some("/bin/sh".into()),
            args: vec!["-i".into()],
            cols: 80,
            rows: 24,
            scrollback_bytes: 1024 * 1024,
            allow_clipboard_write: false,
        };
        let handle = vt_actor::spawn_vt_session(opts, sender).expect("spawn sh PTY");
        handle.send(VtCommand::Resize { cols: 28, rows: 10 });

        // Wait for `sh` prompt to appear before typing so cooked-mode echo doesn't precede readline
        let prompt_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < prompt_deadline {
            if let Ok(ViewMessage::Custom(p)) = rx.recv_timeout(Duration::from_millis(80))
                && let Some(TermActorMsg::Frame { render, .. }) = p.downcast_ref::<TermActorMsg>()
                && vt_actor::extract_plain_text(render).contains('$')
            {
                break;
            }
        }

        // Type a 46-char line (> 28 cols) directly as keystrokes
        let payload = "echo AAAABBBBCCCCDDDDEEEEFFFFGGGG_TAIL_OK";
        for ch in payload.chars() {
            handle.send(VtCommand::KeyInput(KeyStroke::char(ch)));
        }

        let mut last_render: Option<Arc<glyphst_sdk::TerminalRenderData>> = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(80)) {
                Ok(ViewMessage::Custom(p)) => {
                    if let Some(TermActorMsg::Frame { render, .. }) =
                        p.downcast_ref::<TermActorMsg>()
                    {
                        last_render = Some(render.clone());
                        if render.cols == 28 && vt_actor::extract_plain_text(render).contains("TAIL_OK")
                        {
                            break;
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }

        let render = last_render.expect("expected rendered frame");
        let plain = vt_actor::extract_plain_text(&render);
        assert_eq!(render.cols, 28);
        assert_eq!(render.rows, 10);
        assert!(
            plain.contains("TAIL_OK"),
            "expected wrapped tail text to stay visible inside 28-col grid, got:\n{plain}"
        );
        assert!(
            plain.lines().count() >= 2,
            "expected long input to soft-wrap across >=2 rows at 28 cols, got:\n{plain}"
        );
        if let Some((cy, cx)) = render.cursor {
            assert!(cx < 28 && cy < 10, "cursor ({cy}, {cx}) must stay within 28x10 pane");
        }

        // Test Backspace crossing back from wrapped line 2 onto line 1 in `/bin/sh -i`!
        for _ in 0..30 {
            handle.send(VtCommand::KeyInput(KeyStroke::parse("backspace").unwrap()));
        }
        let mut sh_after_bs = render.clone();
        let sh_bs_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < sh_bs_deadline {
            match rx.recv_timeout(Duration::from_millis(80)) {
                Ok(ViewMessage::Custom(p)) => {
                    if let Some(TermActorMsg::Frame { render: r, .. }) =
                        p.downcast_ref::<TermActorMsg>()
                    {
                        sh_after_bs = r.clone();
                        if !vt_actor::extract_plain_text(r).contains("CCCC") {
                            break;
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        let sh_plain_bs = vt_actor::extract_plain_text(&sh_after_bs);
        assert!(
            !sh_plain_bs.contains("CCCC"),
            "sh backspace across soft-wrap must delete back onto line 1! got:\n{sh_plain_bs}"
        );
        handle.kill();

        // Test cooked-mode TTY (`cat` using kernel ECHOE `\x08 \x08`) reverse-wrap across line 2 -> line 1!
        {
            let (ctx_tx, ctx_rx) = mpsc::channel::<ViewMessage>();
            let csender = StreamSender::new(move |msg| ctx_tx.send(msg).is_ok());
            let copts = SpawnTermOpts {
                generation: 3,
                cwd: std::env::temp_dir(),
                shell: Some("/bin/sh".into()),
                args: vec!["-c".into(), "exec cat".into()],
                cols: 20,
                rows: 6,
                scrollback_bytes: 64 * 1024,
                allow_clipboard_write: false,
            };
            let chandle = vt_actor::spawn_vt_session(copts, csender).expect("spawn cooked-mode cat PTY");
            for ch in "11111111112222222222333333".chars() {
                chandle.send(VtCommand::KeyInput(KeyStroke::char(ch)));
            }
            let c_deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < c_deadline {
                if let Ok(ViewMessage::Custom(p)) = ctx_rx.recv_timeout(Duration::from_millis(60))
                    && let Some(TermActorMsg::Frame { render: r, .. }) = p.downcast_ref::<TermActorMsg>()
                    && vt_actor::extract_plain_text(r).contains("333333")
                {
                    break;
                }
            }
            // Send 14 Backspaces: 6 on line 2 + 8 back onto line 1 (requires DECSET 45 REVERSE_WRAP!)
            for _ in 0..14 {
                chandle.send(VtCommand::KeyInput(KeyStroke::parse("backspace").unwrap()));
            }
            let mut cat_plain = String::new();
            let c_bs_deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < c_bs_deadline {
                if let Ok(ViewMessage::Custom(p)) = ctx_rx.recv_timeout(Duration::from_millis(60))
                    && let Some(TermActorMsg::Frame { render: r, .. }) = p.downcast_ref::<TermActorMsg>()
                {
                    cat_plain = vt_actor::extract_plain_text(r);
                    if !cat_plain.contains("2222") {
                        break;
                    }
                }
            }
            chandle.kill();
            assert!(
                !cat_plain.contains("2222") && cat_plain.contains("1111111111"),
                "cooked-mode TTY Backspace across soft-wrap must reverse-wrap onto line 1! got:\n{cat_plain}"
            );
        }

        // Also test interactive `fish` when installed on the host (verifies real shell prompt + wrap!).
        if let Ok(fish_path) = std::process::Command::new("sh")
            .args(["-c", "command -v fish"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            && !fish_path.is_empty()
        {
            let (ftx, frx) = mpsc::channel::<ViewMessage>();
            let fsender = StreamSender::new(move |msg| ftx.send(msg).is_ok());
            let fopts = SpawnTermOpts {
                generation: 2,
                cwd: std::env::temp_dir(),
                shell: Some(fish_path),
                args: vec!["--no-config".into(), "-i".into()],
                cols: 80,
                rows: 24,
                scrollback_bytes: 1024 * 1024,
                allow_clipboard_write: false,
            };
            let fhandle = vt_actor::spawn_vt_session(fopts, fsender).expect("spawn fish PTY");
            fhandle.send(VtCommand::Resize { cols: 32, rows: 10 });
            std::thread::sleep(Duration::from_millis(120));
            for ch in "echo 111111111122222222223333333333_FISH_WRAP_OK".chars() {
                fhandle.send(VtCommand::KeyInput(KeyStroke::char(ch)));
            }

            let mut flast: Option<Arc<glyphst_sdk::TerminalRenderData>> = None;
            let fdeadline = std::time::Instant::now() + Duration::from_secs(3);
            while std::time::Instant::now() < fdeadline {
                match frx.recv_timeout(Duration::from_millis(80)) {
                    Ok(ViewMessage::Custom(p)) => {
                        if let Some(TermActorMsg::Frame { render, .. }) =
                            p.downcast_ref::<TermActorMsg>()
                        {
                            flast = Some(render.clone());
                            if render.cols == 32
                                && vt_actor::extract_plain_text(render).contains("FISH_WRAP_OK")
                            {
                                break;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {}
                }
            }
            let frender = flast.expect("expected fish frame");
            let fplain = vt_actor::extract_plain_text(&frender);
            assert_eq!(frender.cols, 32);
            assert!(
                fplain.contains("FISH_WRAP_OK"),
                "expected fish wrapped tail inside 32-col pane, got:\n{fplain}"
            );
            assert!(
                fplain.lines().count() >= 2,
                "expected fish input to wrap across >=2 rows at 32 cols, got:\n{fplain}"
            );

            // Press Backspace 35 times -> must cross back from row 2 onto row 1!
            for _ in 0..35 {
                fhandle.send(VtCommand::KeyInput(KeyStroke::parse("backspace").unwrap()));
            }
            let mut flast_bs: Option<Arc<glyphst_sdk::TerminalRenderData>> = None;
            let bs_deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < bs_deadline {
                match frx.recv_timeout(Duration::from_millis(80)) {
                    Ok(ViewMessage::Custom(p)) => {
                        if let Some(TermActorMsg::Frame { render, .. }) =
                            p.downcast_ref::<TermActorMsg>()
                        {
                            flast_bs = Some(render.clone());
                            let txt = vt_actor::extract_plain_text(render);
                            if !txt.contains("2222222222") {
                                break;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {}
                }
            }
            let frender_bs = flast_bs.unwrap_or(frender);
            let fplain_bs = vt_actor::extract_plain_text(&frender_bs);

            // Verify `echo COLS=$COLUMNS` matches the 32-col pane width
            fhandle.send(VtCommand::KeyInput(KeyStroke::ctrl('u')));
            for ch in "echo COLS=$COLUMNS".chars() {
                fhandle.send(VtCommand::KeyInput(KeyStroke::char(ch)));
            }
            fhandle.send(VtCommand::KeyInput(KeyStroke::parse("enter").unwrap()));
            let mut flast_cols: Option<Arc<glyphst_sdk::TerminalRenderData>> = None;
            let c_deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < c_deadline {
                match frx.recv_timeout(Duration::from_millis(80)) {
                    Ok(ViewMessage::Custom(p)) => {
                        if let Some(TermActorMsg::Frame { render, .. }) =
                            p.downcast_ref::<TermActorMsg>()
                        {
                            flast_cols = Some(render.clone());
                            if vt_actor::extract_plain_text(render).contains("COLS=32") {
                                break;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {}
                }
            }
            let fplain_cols = flast_cols
                .as_ref()
                .map(|r| vt_actor::extract_plain_text(r))
                .unwrap_or_default();

            fhandle.kill();
            assert!(
                !fplain_bs.contains("2222222222"),
                "backspace across soft-wrap must delete back onto line 1! got:\n{fplain_bs}"
            );
            assert!(
                fplain_cols.contains("COLS=32"),
                "fish $COLUMNS must match resized 32-col pane! got:\n{fplain_cols}"
            );
        }
    }

    #[test]
    fn ghostty_mouse_scroll_three_tiers_sgr_alt_screen_and_scrollback() {
        use ghostty_vt::key::Encoder as KeyEncoder;
        use ghostty_vt::mouse::Encoder as MouseEncoder;
        use ghostty_vt::terminal::{Mode as VtMode, ScrollViewport};
        use ghostty_vt::{Terminal, TerminalOptions};
        use glyphst_sdk::{KeyModifiers, ScrollDirection};
        use vt_actor::{resolve_terminal_mouse_scroll, TerminalScrollAction};

        let mut term = Terminal::new(TerminalOptions {
            cols: 40,
            rows: 10,
            max_scrollback: 1024 * 1024,
        })
        .unwrap();
        let _ = term.set_mode_default(VtMode::ALT_SCROLL, true);
        let _ = term.set_mode(VtMode::ALT_SCROLL, true);
        let _ = term.resize(40, 10, 8, 16);

        let mut key_enc = KeyEncoder::new().unwrap();
        let mut mouse_enc = MouseEncoder::new().unwrap();

        // Fill primary screen with 40 lines so scrollback history exists.
        for i in 0..40 {
            term.vt_write(format!("line-{i:02}\r\n").as_bytes());
        }
        assert!(term.scrollback_rows().unwrap() > 0);

        // Tier 3: Primary screen without mouse tracking scrolls viewport directly (-3 / +3 lines per tick).
        let up = resolve_terminal_mouse_scroll(
            &term,
            &mut key_enc,
            Some(&mut mouse_enc),
            ScrollDirection::Up,
            1,
            KeyModifiers::NONE,
            5,
            3,
            40,
            10,
            true,
        );
        assert_eq!(up, TerminalScrollAction::ScrollViewport(-3));
        term.scroll_viewport(ScrollViewport::Delta(-3));
        let sb_after_up = term.scrollbar().unwrap();
        let off_after_up = sb_after_up
            .total
            .saturating_sub(sb_after_up.offset + sb_after_up.len);
        assert_eq!(off_after_up, 3);

        let down = resolve_terminal_mouse_scroll(
            &term,
            &mut key_enc,
            Some(&mut mouse_enc),
            ScrollDirection::Down,
            1,
            KeyModifiers::NONE,
            5,
            3,
            40,
            10,
            true,
        );
        assert_eq!(down, TerminalScrollAction::ScrollViewport(3));
        term.scroll_viewport(ScrollViewport::Delta(3));
        let sb_after_down = term.scrollbar().unwrap();
        assert_eq!(
            sb_after_down
                .total
                .saturating_sub(sb_after_down.offset + sb_after_down.len),
            0
        );

        // Tier 1: Enable SGR mouse tracking (?1000h + ?1006h) -> forwards SGR wheel up/down (64/65).
        term.vt_write(b"\x1b[?1000h\x1b[?1006h");
        assert!(term.is_mouse_tracking().unwrap());
        let sgr_up = resolve_terminal_mouse_scroll(
            &term,
            &mut key_enc,
            Some(&mut mouse_enc),
            ScrollDirection::Up,
            1,
            KeyModifiers::NONE,
            4,
            2,
            40,
            10,
            true,
        );
        assert_eq!(
            sgr_up,
            TerminalScrollAction::WritePty(b"\x1b[<64;5;3M".to_vec())
        );

        let sgr_down = resolve_terminal_mouse_scroll(
            &term,
            &mut key_enc,
            Some(&mut mouse_enc),
            ScrollDirection::Down,
            1,
            KeyModifiers::NONE,
            4,
            2,
            40,
            10,
            true,
        );
        assert_eq!(
            sgr_down,
            TerminalScrollAction::WritePty(b"\x1b[<65;5;3M".to_vec())
        );

        // Shift+Scroll bypasses inner mouse tracking to scroll Ghostty scrollback!
        let shift_override = resolve_terminal_mouse_scroll(
            &term,
            &mut key_enc,
            Some(&mut mouse_enc),
            ScrollDirection::Up,
            1,
            KeyModifiers::SHIFT,
            4,
            2,
            40,
            10,
            true,
        );
        assert_eq!(shift_override, TerminalScrollAction::ScrollViewport(-3));

        // Normal mode (`allow_pty_forward == false`) always scrolls viewport directly.
        let normal_mode = resolve_terminal_mouse_scroll(
            &term,
            &mut key_enc,
            Some(&mut mouse_enc),
            ScrollDirection::Up,
            2,
            KeyModifiers::NONE,
            4,
            2,
            40,
            10,
            false,
        );
        assert_eq!(normal_mode, TerminalScrollAction::ScrollViewport(-6));

        // Tier 2: Disable mouse tracking, enter Alternate Screen (?1049h) with DECCKM (?1h) -> emits 3x `\x1bOA` / `\x1bOB`.
        term.vt_write(b"\x1b[?1006l\x1b[?1000l\x1b[?1049h\x1b[?1h");
        assert!(!term.is_mouse_tracking().unwrap());
        let alt_up = resolve_terminal_mouse_scroll(
            &term,
            &mut key_enc,
            Some(&mut mouse_enc),
            ScrollDirection::Up,
            1,
            KeyModifiers::NONE,
            0,
            0,
            40,
            10,
            true,
        );
        assert_eq!(
            alt_up,
            TerminalScrollAction::WritePty(b"\x1bOA\x1bOA\x1bOA".to_vec())
        );
        let alt_down = resolve_terminal_mouse_scroll(
            &term,
            &mut key_enc,
            Some(&mut mouse_enc),
            ScrollDirection::Down,
            1,
            KeyModifiers::NONE,
            0,
            0,
            40,
            10,
            true,
        );
        assert_eq!(
            alt_down,
            TerminalScrollAction::WritePty(b"\x1bOB\x1bOB\x1bOB".to_vec())
        );
    }
}
