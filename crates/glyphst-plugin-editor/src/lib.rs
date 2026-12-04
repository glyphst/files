pub mod highlight;
pub mod markdown;

use crate::highlight::TreeSitterHighlighter;
use crate::markdown::render_markdown_reader;
use glyphst_edit::TextEditorState;
use glyphst_sdk::action::universal;
use glyphst_sdk::{
    ActionId, ActionInvocation, ActionMeta, ActionResult, AppEvent, AppPlugin, EditTarget, FocusId,
    KeyContext, PluginRegistrar, PluginView, RenderCtx, ThemeToken, UiNode, Uri, ViewCommand,
    ViewCtx, ViewFactory, ViewMessage,
};
use std::sync::Arc;

pub const ACTION_SAVE: &str = "editor.save";
pub const ACTION_TOGGLE_MD_READER: &str = "editor.toggle_markdown_reader";

/// Code & Markdown editor/viewer plugin powered by shared `glyphst-edit` + `tree-sitter`.
#[derive(Debug, Clone, Default)]
pub struct EditorPlugin;

impl AppPlugin for EditorPlugin {
    fn id(&self) -> &'static str {
        "editor"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        let highlighter = Arc::new(TreeSitterHighlighter::new());
        reg.register_view_factory(Arc::new(EditorViewFactory { highlighter }));
        reg.register_action(ActionMeta {
            id: ActionId::new(ACTION_SAVE),
            description: "Save active editor buffer to its VFS URI".into(),
            category: "editor".into(),
        });
        reg.register_action(ActionMeta {
            id: ActionId::new(ACTION_TOGGLE_MD_READER),
            description: "Toggle formatted Markdown Reader mode".into(),
            category: "editor".into(),
        });
        reg.register_keybindings(
            "editor",
            Box::new(|km| {
                km.bind("view == 'editor'", "ctrl-s", ACTION_SAVE)
                    .bind("view == 'editor'", "alt-p", ACTION_TOGGLE_MD_READER)
                    .bind("view == 'editor' && mode == 'normal'", "space m p", ACTION_TOGGLE_MD_READER);
            }),
        );
    }
}

struct EditorViewFactory {
    highlighter: Arc<TreeSitterHighlighter>,
}

impl ViewFactory for EditorViewFactory {
    fn view_type(&self) -> &'static str {
        "editor"
    }

    fn supports_uri(&self, uri: &Uri, is_dir_hint: Option<bool>) -> Option<u32> {
        if is_dir_hint == Some(false) || (uri.scheme() == "state" && uri.path() != "/") {
            Some(100)
        } else {
            None
        }
    }

    fn create(
        &self,
        uri: Uri,
        focus_id: FocusId,
        edit_scheme: &str,
        ctx: &mut ViewCtx,
    ) -> Box<dyn PluginView> {
        let view = EditorView::new(uri.clone(), focus_id, edit_scheme, self.highlighter.clone());
        ctx.read_file("load", uri);
        Box::new(view)
    }
}

pub struct EditorView {
    uri: Uri,
    focus_id: FocusId,
    editor: TextEditorState,
    highlighter: Arc<TreeSitterHighlighter>,
    language: Option<&'static str>,
    cached_text_snapshot: String,
    cached_highlights: Vec<Vec<(usize, usize, ThemeToken)>>,
    markdown_reader_mode: bool,
    reader_scroll: usize,
    loading: bool,
}

impl EditorView {
    pub fn new(
        uri: Uri,
        focus_id: FocusId,
        edit_scheme: &str,
        highlighter: Arc<TreeSitterHighlighter>,
    ) -> Self {
        let language = TreeSitterHighlighter::language_for_ext(uri.extension());
        Self {
            uri,
            focus_id,
            editor: TextEditorState::multi_line("", edit_scheme),
            highlighter,
            language,
            cached_text_snapshot: String::new(),
            cached_highlights: Vec::new(),
            markdown_reader_mode: false,
            reader_scroll: 0,
            loading: true,
        }
    }

    fn refresh_highlights_if_needed(&mut self) {
        let current = self.editor.doc.text();
        if current == self.cached_text_snapshot {
            return;
        }
        self.cached_highlights = if let Some(lang) = self.language {
            self.highlighter.highlight_lines(lang, &current)
        } else {
            Vec::new()
        };
        self.cached_text_snapshot = current;
    }

    fn is_markdown(&self) -> bool {
        self.language == Some("markdown")
    }
}

impl PluginView for EditorView {
    fn view_type(&self) -> &'static str {
        "editor"
    }

    fn title(&self) -> String {
        let name = self.uri.file_name().unwrap_or_else(|| self.uri.path());
        let dirty = if self.editor.doc.is_dirty() { "*" } else { "" };
        if self.markdown_reader_mode {
            format!("MD Reader: {name}{dirty}")
        } else if let Some(lang) = self.language {
            format!("Edit [{lang}]: {name}{dirty}")
        } else {
            format!("Edit: {name}{dirty}")
        }
    }

    fn uri(&self) -> Uri {
        self.uri.clone()
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn key_context(&self) -> KeyContext {
        let mode = if self.markdown_reader_mode {
            "normal"
        } else if self.editor.is_insert_like() {
            "insert"
        } else {
            "normal"
        };
        KeyContext::new()
            .with("view", "editor")
            .with("uri.scheme", self.uri.scheme())
            .with("mode", mode)
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        if self.markdown_reader_mode {
            ("MD:READ".into(), ThemeToken::AccentSecondary)
        } else {
            (self.editor.mode_name().to_string(), self.editor.mode_token())
        }
    }

    fn pane_status_right(&self) -> Option<String> {
        let (line, col) = self
            .editor
            .doc
            .char_to_line_col(self.editor.doc.selections().primary().head);
        let lang = self.language.unwrap_or("text");
        Some(format!("Ln {}, Col {}  [{lang}]", line + 1, col + 1))
    }

    fn is_dirty(&self) -> bool {
        self.editor.doc.is_dirty()
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        if self.loading {
            return UiNode::RichText {
                lines: vec![vec![glyphst_sdk::StyledSpan::plain("Loading buffer...").dim()]],
                scroll_offset: 0,
                wrap: false,
                bg: Some(ThemeToken::BgPanel.into()),
                border: None,
                title: None,
            };
        }

        if self.markdown_reader_mode {
            let text = self.editor.doc.text();
            let lines = render_markdown_reader(&text, &self.highlighter);
            return UiNode::RichText {
                lines,
                scroll_offset: self.reader_scroll,
                wrap: true,
                bg: Some(ThemeToken::BgPanel.into()),
                border: None,
                title: None,
            };
        }

        let current_text = self.editor.doc.text();
        let highlights = if current_text == self.cached_text_snapshot {
            self.cached_highlights.clone()
        } else if let Some(lang) = self.language {
            self.highlighter.highlight_lines(lang, &current_text)
        } else {
            Vec::new()
        };

        let mut render_data = self.editor.to_render_data(ctx.focused, highlights);
        // Keep viewport scrolled around cursor cleanly
        let v_rows = ctx.viewport_height.saturating_sub(3).max(1) as usize;
        if render_data.cursor.0 >= render_data.scroll_row + v_rows {
            render_data.scroll_row = render_data.cursor.0 + 1 - v_rows;
        } else if render_data.cursor.0 < render_data.scroll_row {
            render_data.scroll_row = render_data.cursor.0;
        }
        UiNode::TextEditor(render_data)
    }

    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
        match action.id.as_str() {
            ACTION_SAVE => {
                let bytes = self.editor.doc.text().into_bytes();
                ctx.write_file("save", self.uri.clone(), bytes);
                ActionResult::Handled
            }
            ACTION_TOGGLE_MD_READER => {
                if self.is_markdown() {
                    self.markdown_reader_mode = !self.markdown_reader_mode;
                    self.reader_scroll = 0;
                    ctx.set_status(if self.markdown_reader_mode {
                        "Markdown Reader mode (Alt-p to edit)"
                    } else {
                        "Editor mode (Alt-p for Markdown Reader)"
                    });
                } else {
                    ctx.set_status("Markdown Reader is available on .md files");
                }
                ActionResult::Handled
            }
            universal::NAV_DOWN if self.markdown_reader_mode => {
                self.reader_scroll = self.reader_scroll.saturating_add(1);
                ActionResult::Handled
            }
            universal::NAV_UP if self.markdown_reader_mode => {
                self.reader_scroll = self.reader_scroll.saturating_sub(1);
                ActionResult::Handled
            }
            universal::NAV_PAGE_DOWN if self.markdown_reader_mode => {
                self.reader_scroll = self.reader_scroll.saturating_add(15);
                ActionResult::Handled
            }
            universal::NAV_PAGE_UP if self.markdown_reader_mode => {
                self.reader_scroll = self.reader_scroll.saturating_sub(15);
                ActionResult::Handled
            }
            universal::NAV_TOP if self.markdown_reader_mode => {
                self.reader_scroll = 0;
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn on_message(&mut self, msg: ViewMessage, ctx: &mut ViewCtx) {
        match msg {
            ViewMessage::VfsReadResult { tag, result, .. } if tag == "load" => {
                self.loading = false;
                match result {
                    Ok(bytes) => {
                        let text = String::from_utf8_lossy(&bytes).to_string();
                        let scheme = self.editor.scheme_id().to_string();
                        self.editor = TextEditorState::multi_line(&text, &scheme);
                        self.cached_text_snapshot.clear();
                        self.refresh_highlights_if_needed();
                    }
                    Err(e) => ctx.set_error(format!("Failed to load {}: {e}", self.uri)),
                }
            }
            ViewMessage::VfsWriteResult { tag, uri, result } if tag == "save" => match result {
                Ok(()) => {
                    self.editor.doc.mark_clean();
                    ctx.set_status(format!("Saved {}", uri.file_name().unwrap_or(uri.path())));
                    ctx.push(ViewCommand::EmitEvent(AppEvent::BufferSaved { uri }));
                }
                Err(e) => ctx.set_error(format!("Save failed: {e}")),
            },
            _ => {}
        }
    }

    fn on_event(&mut self, event: &AppEvent, _ctx: &mut ViewCtx) {
        if let AppEvent::EditSchemeChanged { scheme_id } = event {
            self.editor.switch_scheme_by_id(scheme_id);
        }
    }

    fn active_editor_mut(&mut self) -> Option<&mut dyn EditTarget> {
        if self.markdown_reader_mode {
            None
        } else {
            Some(&mut self.editor)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_sitter_highlights_rust_and_markdown() {
        let hl = TreeSitterHighlighter::new();
        let rust_spans = hl.highlight_lines("rust", "pub fn main() {\n    let x = \"hi\";\n}");
        assert_eq!(rust_spans.len(), 3);
        assert!(rust_spans[0].iter().any(|(_, _, t)| *t == ThemeToken::SyntaxKeyword));
        assert!(rust_spans[1].iter().any(|(_, _, t)| *t == ThemeToken::SyntaxString));

        let md = "# Title\n\n- **Bold** item with `code`\n\n```rust\nfn hi() {}\n```\n";
        let rendered = render_markdown_reader(md, &hl);
        assert!(rendered.len() >= 6);
        assert_eq!(rendered[0][0].text, "Title");
    }
}
