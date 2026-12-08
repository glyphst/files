use crate::document::{EditConstraint, TextDocument};
use crate::scheme::{create_scheme, EditKeyOutcome, EditScheme, ModernScheme};
use glyphst_sdk::{EditRouteOutcome, EditTarget, EditorRenderData, KeyStroke, ThemeToken};

/// Shared text input & code editor controller embedded by ANY plugin
/// (Files inline rename/filter, Command Palette, Code/Markdown Editor, future Git/Email composers).
pub struct TextEditorState {
    pub doc: TextDocument,
    scheme: Box<dyn EditScheme>,
    pub scroll_row: usize,
    pub scroll_col: usize,
    pub show_line_numbers: bool,
    pub soft_wrap: bool,
    pub prompt: Option<String>,
    pub placeholder: Option<String>,
}

impl TextEditorState {
    pub fn single_line(initial: &str, scheme_id: &str) -> Self {
        let scheme = create_scheme(scheme_id, true).unwrap_or_else(|| Box::new(ModernScheme));
        Self {
            doc: TextDocument::single_line(initial),
            scheme,
            scroll_row: 0,
            scroll_col: 0,
            show_line_numbers: false,
            soft_wrap: false,
            prompt: None,
            placeholder: None,
        }
    }

    pub fn multi_line(initial: &str, scheme_id: &str) -> Self {
        let scheme = create_scheme(scheme_id, false).unwrap_or_else(|| Box::new(ModernScheme));
        Self {
            doc: TextDocument::multi_line(initial),
            scheme,
            scroll_row: 0,
            scroll_col: 0,
            show_line_numbers: true,
            soft_wrap: true,
            prompt: None,
            placeholder: None,
        }
    }

    pub fn with_scheme(doc: TextDocument, scheme: Box<dyn EditScheme>) -> Self {
        let single = doc.constraint() == EditConstraint::SingleLine;
        Self {
            doc,
            scheme,
            scroll_row: 0,
            scroll_col: 0,
            show_line_numbers: !single,
            soft_wrap: !single,
            prompt: None,
            placeholder: None,
        }
    }

    pub fn with_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.prompt = Some(prompt.into());
        self
    }

    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    pub fn set_scheme(&mut self, scheme: Box<dyn EditScheme>) {
        self.scheme = scheme;
    }

    pub fn ensure_cursor_visible(&mut self, viewport_rows: usize, viewport_cols: usize) {
        let (line, col) = self.doc.char_to_line_col(self.doc.selections().primary().head);
        let rows = viewport_rows.max(1);
        let cols = viewport_cols.max(1);
        if line < self.scroll_row {
            self.scroll_row = line;
        } else if line >= self.scroll_row + rows {
            self.scroll_row = line + 1 - rows;
        }
        if col < self.scroll_col {
            self.scroll_col = col;
        } else if col >= self.scroll_col + cols {
            self.scroll_col = col + 1 - cols;
        }
    }

    pub fn to_render_data(
        &self,
        focused: bool,
        highlights: Vec<Vec<(usize, usize, ThemeToken)>>,
    ) -> EditorRenderData {
        let total = self.doc.len_lines();
        let mut lines = Vec::with_capacity(total);
        for i in 0..total {
            lines.push(self.doc.line_text_no_newline(i));
        }

        let primary = self.doc.char_to_line_col(self.doc.selections().primary().head);
        let extra_cursors: Vec<(usize, usize)> = self
            .doc
            .selections()
            .ranges()
            .iter()
            .filter(|s| s.head != self.doc.selections().primary().head)
            .map(|s| self.doc.char_to_line_col(s.head))
            .collect();

        EditorRenderData {
            lines,
            scroll_row: self.scroll_row,
            scroll_col: self.scroll_col,
            cursor: primary,
            extra_cursors,
            cursor_shape: self.scheme.cursor_shape(),
            selections: self.doc.selection_ranges_for_render(),
            secondary_selection: self.doc.secondary_selection_for_render(),
            highlights,
            gutter_marks: Vec::new(),
            hints: self.scheme.active_hints(&self.doc),
            mode_label: self.scheme.mode_name().to_string(),
            mode_token: self.scheme.mode_token(),
            single_line: self.doc.constraint() == EditConstraint::SingleLine,
            show_line_numbers: self.show_line_numbers,
            soft_wrap: self.soft_wrap && self.doc.constraint() != EditConstraint::SingleLine,
            prompt: self.prompt.clone(),
            placeholder: self.placeholder.clone(),
            focused,
        }
    }
}

impl EditTarget for TextEditorState {
    fn handle_key(&mut self, key: KeyStroke) -> EditRouteOutcome {
        match self.scheme.handle_key(key, &mut self.doc) {
            EditKeyOutcome::Consumed => EditRouteOutcome::Consumed,
            EditKeyOutcome::Submitted => EditRouteOutcome::Submitted(self.doc.text()),
            EditKeyOutcome::Cancelled => EditRouteOutcome::Cancelled,
            EditKeyOutcome::Unhandled => EditRouteOutcome::Unhandled,
        }
    }

    fn mode_name(&self) -> &str {
        self.scheme.mode_name()
    }

    fn mode_token(&self) -> ThemeToken {
        self.scheme.mode_token()
    }

    fn scheme_id(&self) -> &str {
        self.scheme.id()
    }

    fn pending_hud(&self) -> Option<String> {
        self.scheme.pending_hud()
    }

    fn is_single_line(&self) -> bool {
        self.doc.constraint() == EditConstraint::SingleLine
    }

    fn is_insert_like(&self) -> bool {
        self.scheme.is_insert_like()
    }

    fn switch_scheme_by_id(&mut self, scheme_id: &str) -> bool {
        let single = self.is_single_line();
        if let Some(next) = create_scheme(scheme_id, single) {
            self.scheme = next;
            true
        } else {
            false
        }
    }
}
