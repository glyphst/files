use crate::vt_actor::{
    extract_plain_text, sanitize_cwd, spawn_vt_session, SpawnTermOpts, TermActorMsg, VtCommand,
    VtHandle,
};
use crate::{actions, TerminalClosePolicy, TerminalConfig, TerminalExitPolicy, TerminalRegistry};
use ghostty_vt::terminal::ScrollViewport;
use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    ActionInvocation, ActionResult, AppEvent, BufferId, CursorShape, EditTarget, EditorRenderData,
    FocusId, KeyContext, KeyStroke, OpenTarget, PluginView, RawKeyOutcome, RenderCtx, ScrollEvent,
    TerminalRenderData, ThemeToken, UiNode, Uri, ViewCtx, ViewMessage,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalMode {
    /// Passthrough typing straight into `libghostty-vt` / PTY.
    Input,
    /// Scrollback, search, copy, and window navigation mode.
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlinePromptKind {
    Search,
    CloseChoice,
}

struct InlinePrompt {
    kind: InlinePromptKind,
    editor: TextEditorState,
}

/// Embedded interactive PTY terminal view (`term:///path`) powered by `libghostty-vt 1.0.1`.
pub struct TerminalView {
    buffer_id: BufferId,
    focus_id: FocusId,
    config: Arc<TerminalConfig>,
    registry: TerminalRegistry,
    edit_scheme: String,

    cwd: PathBuf,
    title: String,
    mode: TerminalMode,
    running: bool,
    exit_code: Option<i32>,
    bell_active: bool,
    generation: u64,

    handle: Option<VtHandle>,
    last_render: Arc<TerminalRenderData>,
    last_size_cols: AtomicU16,
    last_size_rows: AtomicU16,

    escape_key: KeyStroke,
    toggle_key: Option<KeyStroke>,
    pending_escape_double: bool,

    search_query: String,
    prompt: Option<InlinePrompt>,
}

impl TerminalView {
    pub fn new(
        cwd: PathBuf,
        focus_id: FocusId,
        config: Arc<TerminalConfig>,
        registry: TerminalRegistry,
        edit_scheme: &str,
        ctx: &mut ViewCtx,
    ) -> Self {
        let cwd = sanitize_cwd(&cwd);
        let escape_key = KeyStroke::parse(&config.escape_key)
            .unwrap_or_else(|_| KeyStroke::ctrl('\\'));
        let toggle_key = config
            .toggle_key
            .as_deref()
            .and_then(|s| KeyStroke::parse(s).ok());
        let initial_title = cwd
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cwd.to_string_lossy().to_string());

        let (init_cols, init_rows) = ctx
            .viewport_hint
            .map(|(w, h)| (w.max(8), h.max(3)))
            .unwrap_or((80, 24));

        let blank = Arc::new(TerminalRenderData {
            cols: init_cols,
            rows: init_rows,
            lines: Vec::new(),
            cursor: Some((0, 0)),
            cursor_shape: CursorShape::Block,
            scrollback_offset: 0,
            is_alt_screen: false,
            focused: true,
            default_fg: None,
            default_bg: None,
            bg: Some(ThemeToken::BgCanvas.into()),
            border: None,
            title: None,
        });

        let mut view = Self {
            buffer_id: ctx.buffer_id,
            focus_id,
            config,
            registry,
            edit_scheme: edit_scheme.to_string(),
            cwd,
            title: initial_title,
            mode: TerminalMode::Input,
            running: false,
            exit_code: None,
            bell_active: false,
            generation: 0,
            handle: None,
            last_render: blank,
            last_size_cols: AtomicU16::new(init_cols),
            last_size_rows: AtomicU16::new(init_rows),
            escape_key,
            toggle_key,
            pending_escape_double: false,
            search_query: String::new(),
            prompt: None,
        };
        view.spawn_shell_streaming(ctx);
        view
    }

    /// Test-only constructor without spawning an OS shell immediately.
    #[cfg(test)]
    pub(crate) fn new_headless_for_test(
        buffer_id: BufferId,
        cwd: PathBuf,
        config: Arc<TerminalConfig>,
        registry: TerminalRegistry,
    ) -> Self {
        let escape_key = KeyStroke::parse(&config.escape_key)
            .unwrap_or_else(|_| KeyStroke::ctrl('\\'));
        let toggle_key = config
            .toggle_key
            .as_deref()
            .and_then(|s| KeyStroke::parse(s).ok());
        let blank = Arc::new(TerminalRenderData {
            cols: 80,
            rows: 24,
            lines: Vec::new(),
            cursor: Some((0, 0)),
            cursor_shape: CursorShape::Block,
            scrollback_offset: 0,
            is_alt_screen: false,
            focused: true,
            default_fg: None,
            default_bg: None,
            bg: Some(ThemeToken::BgCanvas.into()),
            border: None,
            title: None,
        });
        registry.upsert(buffer_id, cwd.clone(), "shell".into(), true, None);
        Self {
            buffer_id,
            focus_id: FocusId(99),
            config,
            registry,
            edit_scheme: "modern".into(),
            cwd,
            title: "shell".into(),
            mode: TerminalMode::Input,
            running: true,
            exit_code: None,
            bell_active: false,
            generation: 1,
            handle: None,
            last_render: blank,
            last_size_cols: AtomicU16::new(80),
            last_size_rows: AtomicU16::new(24),
            escape_key,
            toggle_key,
            pending_escape_double: false,
            search_query: String::new(),
            prompt: None,
        }
    }

    fn ensure_handle_ready(&mut self, handle: VtHandle) {
        let cols = self.last_size_cols.load(Ordering::Relaxed).max(8);
        let rows = self.last_size_rows.load(Ordering::Relaxed).max(3);
        handle.send(VtCommand::Resize { cols, rows });
        self.handle = Some(handle);
    }

    fn send_vt(&self, cmd: VtCommand) {
        if let Some(ref h) = self.handle {
            h.send(cmd);
        }
    }

    fn close_according_to_policy(&mut self, ctx: &mut ViewCtx) {
        if !self.running {
            // Exited terminal can always be killed cleanly on `q`
            self.kill_and_dismiss(ctx);
            return;
        }
        match self.config.close_policy {
            TerminalClosePolicy::Background => {
                ctx.set_status(format!(
                    "Terminal '{}' running in background (Space ' or Alt-` to re-attach, Space o k to kill)",
                    self.title
                ));
                ctx.dismiss_view(false);
            }
            TerminalClosePolicy::Kill => {
                self.kill_and_dismiss(ctx);
            }
            TerminalClosePolicy::Prompt => {
                let editor = TextEditorState::single_line("", &self.edit_scheme)
                    .with_prompt("Close terminal — [b]ackground / [k]ill / [c]ancel: ");
                self.prompt = Some(InlinePrompt {
                    kind: InlinePromptKind::CloseChoice,
                    editor,
                });
            }
        }
    }

    fn kill_and_dismiss(&mut self, ctx: &mut ViewCtx) {
        self.terminate_now();
        ctx.set_status(format!("Killed terminal '{}'", self.title));
        ctx.dismiss_view(true);
    }

    fn terminate_now(&mut self) {
        if let Some(h) = self.handle.take() {
            h.kill();
        }
        self.running = false;
        self.registry.remove(self.buffer_id);
    }

    fn open_search_prompt(&mut self) {
        let editor = TextEditorState::single_line(&self.search_query, &self.edit_scheme)
            .with_prompt("Term Search: ");
        self.prompt = Some(InlinePrompt {
            kind: InlinePromptKind::Search,
            editor,
        });
    }

    fn search_visible_text(&self, query: &str, ctx: &mut ViewCtx) {
        if query.is_empty() {
            return;
        }
        let q = query.to_ascii_lowercase();
        let text = extract_plain_text(&self.last_render);
        let hits: usize = text
            .lines()
            .filter(|l| l.to_ascii_lowercase().contains(&q))
            .count();
        if hits > 0 {
            ctx.set_status(format!("Found '{query}' on {hits} visible row(s)"));
        } else {
            ctx.set_status(format!("'{query}' not in current viewport (scroll with k / Ctrl-u)"));
        }
    }
}

/// Internal delivery message handing the spawned `VtHandle` back to `TerminalView`.
struct VtHandleReadyMsg {
    generation: u64,
    handle: VtHandle,
}

impl TerminalView {
    /// Start PTY + `libghostty-vt` actor and deliver the handle asynchronously via `StreamSender`.
    fn spawn_shell_streaming(&mut self, ctx: &mut ViewCtx) {
        if let Some(old) = self.handle.take() {
            old.kill();
        }
        self.generation = self.generation.wrapping_add(1);
        let gen_id = self.generation;
        let cols = self.last_size_cols.load(Ordering::Relaxed).max(8);
        let rows = self.last_size_rows.load(Ordering::Relaxed).max(3);
        let opts = SpawnTermOpts {
            generation: gen_id,
            cwd: self.cwd.clone(),
            shell: self.config.shell.clone(),
            args: self.config.shell_args.clone(),
            cols,
            rows,
            scrollback_bytes: self.config.scrollback_bytes,
            allow_clipboard_write: self.config.allow_osc52_clipboard,
        };

        self.running = true;
        self.exit_code = None;
        self.mode = TerminalMode::Input;
        self.registry.upsert(
            self.buffer_id,
            self.cwd.clone(),
            self.title.clone(),
            true,
            None,
        );

        ctx.run_stream(
            "terminal",
            Box::new(move |_jid, _cancel, sender| {
                Box::pin(async move {
                    let handle = spawn_vt_session(opts, sender.clone())?;
                    let _ = sender.send(ViewMessage::Custom(Box::new(VtHandleReadyMsg {
                        generation: gen_id,
                        handle,
                    })));
                    Ok(None)
                })
            }),
        );
    }
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        self.terminate_now();
    }
}

impl PluginView for TerminalView {
    fn view_type(&self) -> &'static str {
        "terminal"
    }

    fn title(&self) -> String {
        if self.running {
            format!("term:{}", self.title)
        } else {
            let code = self
                .exit_code
                .map(|c| format!(" exit {c}"))
                .unwrap_or_default();
            format!("term:{} [{code}]", self.title)
        }
    }

    fn uri(&self) -> Uri {
        Uri::new("term", "", self.cwd.to_string_lossy().to_string())
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn key_context(&self) -> KeyContext {
        let mut ctx = KeyContext::new()
            .with("view", "terminal")
            .with("uri.scheme", "term")
            .with("terminal.running", if self.running { "true" } else { "false" });
        if let Some(ref p) = self.prompt {
            ctx.set(
                "mode",
                if p.editor.is_insert_like() {
                    "insert"
                } else {
                    "prompt"
                },
            );
        } else {
            ctx.set(
                "mode",
                match self.mode {
                    TerminalMode::Input => "terminal",
                    TerminalMode::Normal => "normal",
                },
            );
        }
        ctx
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if !self.running {
            let label = match self.exit_code {
                Some(c) => format!("TERM EXITED({c})"),
                None => "TERM EXITED".to_string(),
            };
            return (label, ThemeToken::StatusError);
        }
        match self.mode {
            TerminalMode::Input => ("TERMINAL".into(), ThemeToken::ModeInsert),
            TerminalMode::Normal => ("TERM-NORM".into(), ThemeToken::ModeNormal),
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let sb = self.last_render.scrollback_offset;
        let bell = if self.bell_active { " 🔔" } else { "" };
        if sb > 0 {
            Some(format!(
                "SCROLL -{sb} · {} (i: type, q: close){bell}",
                self.cwd.display()
            ))
        } else if self.mode == TerminalMode::Input {
            Some(format!(
                "{} (C-\\: normal, M-`: hide){bell}",
                self.cwd.display()
            ))
        } else {
            Some(format!(
                "{} (i: type, q: close, Q: kill, f: Files){bell}",
                self.cwd.display()
            ))
        }
    }

    fn quit_guard_reason(&self) -> Option<String> {
        (self.running && self.config.guard_app_quit).then(|| "running terminal".to_string())
    }

    fn on_kill(&mut self) {
        self.terminate_now();
    }

    fn inline_minibuffer_render(&self, focused: bool) -> Option<EditorRenderData> {
        self.prompt
            .as_ref()
            .map(|p| p.editor.to_render_data(focused, Vec::new()))
    }

    fn active_editor(&self) -> Option<&dyn EditTarget> {
        self.prompt.as_ref().map(|p| &p.editor as &dyn EditTarget)
    }

    fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
        self.prompt
            .as_mut()
            .map(|p| &mut p.editor as &mut dyn EditTarget)
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        let cols = ctx.viewport_width.max(8);
        let rows = ctx.viewport_height.max(3);
        let prev_cols = self.last_size_cols.swap(cols, Ordering::Relaxed);
        let prev_rows = self.last_size_rows.swap(rows, Ordering::Relaxed);
        if prev_cols != cols || prev_rows != rows {
            self.send_vt(VtCommand::Resize { cols, rows });
        }

        let mut render_data = (*self.last_render).clone();
        render_data.focused = ctx.focused && self.mode == TerminalMode::Input && self.prompt.is_none();
        UiNode::Terminal(Arc::new(render_data))
    }

    fn handle_raw_key(&mut self, key: KeyStroke, ctx: &mut ViewCtx) -> RawKeyOutcome {
        if self.mode != TerminalMode::Input || self.prompt.is_some() {
            return RawKeyOutcome::Unhandled;
        }
        self.bell_active = false;

        // If child shell already exited, allow `q`/`Q`/`r` directly without trapping the user!
        if !self.running {
            return RawKeyOutcome::Unhandled;
        }

        // Quick toggle / hide to background directly from Terminal Input mode (`Alt-``)
        if self.toggle_key == Some(key) {
            self.pending_escape_double = false;
            self.close_according_to_policy(ctx);
            return RawKeyOutcome::Consumed;
        }

        // Configurable escape key (`Ctrl-\`): switches to Normal/Scrollback mode (or double-tap sends literal)
        if key == self.escape_key {
            if self.pending_escape_double {
                self.pending_escape_double = false;
                self.send_vt(VtCommand::RawBytes(vec![0x1c]));
            } else {
                self.mode = TerminalMode::Normal;
                self.pending_escape_double = true;
                ctx.set_status(
                    "Terminal Normal mode (j/k: scroll · /: search · y: copy · i: input · q: close · Q: kill)",
                );
            }
            return RawKeyOutcome::Consumed;
        }

        self.pending_escape_double = false;
        self.send_vt(VtCommand::KeyInput(key));
        RawKeyOutcome::Consumed
    }

    fn handle_scroll(&mut self, event: &ScrollEvent, _ctx: &mut ViewCtx) -> ActionResult {
        let cols = self.last_size_cols.load(Ordering::Relaxed).max(8);
        let rows = self.last_size_rows.load(Ordering::Relaxed).max(3);
        let (col, row) = event.local_pos.unwrap_or((0, 0));
        let allow_pty_forward =
            self.running && self.mode == TerminalMode::Input && self.prompt.is_none();
        self.send_vt(VtCommand::MouseScroll {
            direction: event.direction,
            ticks: event.ticks.max(1),
            mods: event.mods,
            col: col.min(cols.saturating_sub(1)),
            row: row.min(rows.saturating_sub(1)),
            allow_pty_forward,
        });
        ActionResult::Handled
    }

    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
        self.pending_escape_double = false;
        match action.id.as_str() {
            actions::ENTER_INPUT => {
                if !self.running {
                    self.spawn_shell_streaming(ctx);
                } else {
                    self.mode = TerminalMode::Input;
                    self.send_vt(VtCommand::Scroll(ScrollViewport::Bottom));
                }
                ActionResult::Handled
            }
            actions::ENTER_NORMAL => {
                self.mode = TerminalMode::Normal;
                ActionResult::Handled
            }
            actions::KILL => {
                self.kill_and_dismiss(ctx);
                ActionResult::Handled
            }
            actions::RESTART => {
                self.spawn_shell_streaming(ctx);
                ctx.set_status(format!("Restarted terminal in {}", self.cwd.display()));
                ActionResult::Handled
            }
            actions::COPY_VIEWPORT => {
                self.send_vt(VtCommand::CopyViewport);
                ctx.set_status("Copied terminal viewport to clipboard");
                ActionResult::Handled
            }
            actions::OPEN_CWD_IN_FILES => {
                ctx.open_uri(
                    Uri::file(&self.cwd),
                    Some("files".into()),
                    OpenTarget::SameWindow,
                );
                ActionResult::Handled
            }
            universal::VIEW_QUIT => {
                self.close_according_to_policy(ctx);
                ActionResult::Handled
            }
            universal::VIEW_FORCE_QUIT => {
                self.kill_and_dismiss(ctx);
                ActionResult::Handled
            }
            universal::NAV_UP => {
                self.send_vt(VtCommand::Scroll(ScrollViewport::Delta(-1)));
                ActionResult::Handled
            }
            universal::NAV_DOWN => {
                self.send_vt(VtCommand::Scroll(ScrollViewport::Delta(1)));
                ActionResult::Handled
            }
            universal::NAV_PAGE_UP => {
                let half = (self.last_size_rows.load(Ordering::Relaxed) / 2).max(5) as isize;
                self.send_vt(VtCommand::Scroll(ScrollViewport::Delta(-half)));
                ActionResult::Handled
            }
            universal::NAV_PAGE_DOWN => {
                let half = (self.last_size_rows.load(Ordering::Relaxed) / 2).max(5) as isize;
                self.send_vt(VtCommand::Scroll(ScrollViewport::Delta(half)));
                ActionResult::Handled
            }
            universal::NAV_TOP => {
                self.send_vt(VtCommand::Scroll(ScrollViewport::Top));
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                self.send_vt(VtCommand::Scroll(ScrollViewport::Bottom));
                ActionResult::Handled
            }
            universal::SEARCH_START => {
                self.open_search_prompt();
                ActionResult::Handled
            }
            universal::SEARCH_NEXT | universal::SEARCH_PREV => {
                let q = self.search_query.clone();
                self.search_visible_text(&q, ctx);
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn on_editor_submitted(&mut self, text: String, ctx: &mut ViewCtx) {
        let Some(p) = self.prompt.take() else {
            return;
        };
        let trimmed = text.trim();
        match p.kind {
            InlinePromptKind::Search => {
                self.search_query = trimmed.to_string();
                self.search_visible_text(&self.search_query, ctx);
            }
            InlinePromptKind::CloseChoice => match trimmed.to_ascii_lowercase().as_str() {
                "k" | "kill" => self.kill_and_dismiss(ctx),
                "b" | "bg" | "background" | "" => {
                    ctx.set_status(format!(
                        "Terminal '{}' kept running in background",
                        self.title
                    ));
                    ctx.dismiss_view(false);
                }
                _ => {
                    ctx.set_status("Close cancelled");
                }
            },
        }
    }

    fn on_editor_cancelled(&mut self, _ctx: &mut ViewCtx) {
        self.prompt = None;
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        let ViewMessage::Custom(payload) = msg else {
            return;
        };
        if let Some(ready) = payload.downcast_ref::<VtHandleReadyMsg>() {
            if ready.generation == self.generation {
                self.ensure_handle_ready(ready.handle.clone());
            }
            return;
        }
        if let Some(actor_msg) = payload.downcast_ref::<TermActorMsg>() {
            match actor_msg {
                TermActorMsg::Frame { generation, render } if *generation == self.generation => {
                    self.last_render = render.clone();
                }
                TermActorMsg::TitleChanged { generation, title }
                    if *generation == self.generation =>
                {
                    if !title.is_empty() {
                        self.title = title.clone();
                        self.registry.upsert(
                            self.buffer_id,
                            self.cwd.clone(),
                            self.title.clone(),
                            self.running,
                            self.exit_code,
                        );
                    }
                }
                TermActorMsg::PwdChanged { generation, cwd }
                    if *generation == self.generation =>
                {
                    if cwd.is_dir() && *cwd != self.cwd {
                        self.cwd = cwd.clone();
                        self.registry.upsert(
                            self.buffer_id,
                            self.cwd.clone(),
                            self.title.clone(),
                            self.running,
                            self.exit_code,
                        );
                        if self.config.sync_cwd_events {
                            ctx.emit_event(AppEvent::DirectoryChanged {
                                buffer_id: self.buffer_id,
                                uri: Uri::file(cwd),
                            });
                        }
                    }
                }
                TermActorMsg::ClipboardWrite { generation, text }
                    if *generation == self.generation =>
                {
                    ctx.copy_system_clipboard(text.clone());
                }
                TermActorMsg::Bell { generation } if *generation == self.generation => {
                    self.bell_active = true;
                }
                TermActorMsg::Exited { generation, code } if *generation == self.generation => {
                    self.running = false;
                    self.exit_code = *code;
                    self.mode = TerminalMode::Normal;
                    let should_auto_close = match self.config.exit_policy {
                        TerminalExitPolicy::Close => true,
                        TerminalExitPolicy::CloseOnSuccess => *code == Some(0),
                        TerminalExitPolicy::KeepOpen => false,
                    };
                    if should_auto_close {
                        self.terminate_now();
                        let status = match code {
                            Some(0) | None => format!("Terminal '{}' exited", self.title),
                            Some(c) => format!("Terminal '{}' exited (code {c})", self.title),
                        };
                        ctx.set_status(status);
                        ctx.kill_buffer(self.buffer_id);
                    } else {
                        self.registry.upsert(
                            self.buffer_id,
                            self.cwd.clone(),
                            self.title.clone(),
                            false,
                            *code,
                        );
                        ctx.set_status(format!(
                            "Terminal '{}' exited ({:?}) — press r to restart or q to close",
                            self.title, code
                        ));
                    }
                }
                TermActorMsg::Error { generation, message }
                    if *generation == self.generation =>
                {
                    self.running = false;
                    self.mode = TerminalMode::Normal;
                    ctx.set_error(message.clone());
                }
                _ => {}
            }
        }
    }

    fn on_event(&mut self, event: &AppEvent, _ctx: &mut ViewCtx) {
        if let AppEvent::EditSchemeChanged { scheme_id } = event {
            self.edit_scheme = scheme_id.clone();
            if let Some(ref mut p) = self.prompt {
                p.editor.switch_scheme_by_id(scheme_id);
            }
        }
    }
}
