use crate::document::{EditConstraint, PasteMode, Selection, TextDocument, TextObject};
use crate::scheme::{EditKeyOutcome, EditScheme};
use glyphst_sdk::{CursorShape, KeyCode, KeyStroke, ThemeToken};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelixMode {
    Normal,
    Insert,
    Select,
    Goto,
    Match,
    MatchObj { inner: bool },
    FindChar { inclusive: bool, backward: bool },
}

/// Selection-first Helix modal editing scheme with multi-cursor (`C`) and text objects (`m i/a`).
#[derive(Debug)]
pub struct HelixScheme {
    mode: HelixMode,
    extend_pending: bool,
    single_line: bool,
}

impl HelixScheme {
    pub fn new(single_line: bool) -> Self {
        Self {
            // Single-line prompts start in Insert so typing works immediately; Esc drops to Normal.
            mode: if single_line {
                HelixMode::Insert
            } else {
                HelixMode::Normal
            },
            extend_pending: false,
            single_line,
        }
    }
}

impl Default for HelixScheme {
    fn default() -> Self {
        Self::new(false)
    }
}

impl EditScheme for HelixScheme {
    fn id(&self) -> &'static str {
        "helix"
    }

    fn mode_name(&self) -> &str {
        match self.mode {
            HelixMode::Normal => "HX:NOR",
            HelixMode::Insert => "HX:INS",
            HelixMode::Select => "HX:SEL",
            HelixMode::Goto => "HX:GOTO",
            HelixMode::Match | HelixMode::MatchObj { .. } => "HX:MATCH",
            HelixMode::FindChar { .. } => "HX:FIND",
        }
    }

    fn mode_token(&self) -> ThemeToken {
        match self.mode {
            HelixMode::Insert => ThemeToken::ModeInsert,
            HelixMode::Select => ThemeToken::ModeSelect,
            _ => ThemeToken::ModeNormal,
        }
    }

    fn cursor_shape(&self) -> CursorShape {
        match self.mode {
            HelixMode::Insert => CursorShape::Bar,
            HelixMode::Goto | HelixMode::Match | HelixMode::MatchObj { .. } | HelixMode::FindChar { .. } => {
                CursorShape::Underline
            }
            _ => CursorShape::Block,
        }
    }

    fn is_insert_like(&self) -> bool {
        self.mode == HelixMode::Insert
    }

    fn pending_hud(&self) -> Option<String> {
        match self.mode {
            HelixMode::Goto => Some("goto: g=top e=end h=line-start l=line-end".to_string()),
            HelixMode::Match => Some("match: i=inside a=around".to_string()),
            HelixMode::MatchObj { inner } => Some(format!(
                "match {}: w=word () [] {{}} \" ' `",
                if inner { "inside" } else { "around" }
            )),
            HelixMode::FindChar { inclusive, backward } => Some(format!(
                "{} char {}...",
                if inclusive { "find" } else { "till" },
                if backward { "backward" } else { "forward" }
            )),
            _ => None,
        }
    }

    fn reset(&mut self) {
        self.mode = if self.single_line {
            HelixMode::Insert
        } else {
            HelixMode::Normal
        };
    }

    fn handle_key(&mut self, key: KeyStroke, doc: &mut TextDocument) -> EditKeyOutcome {
        let single = doc.constraint() == EditConstraint::SingleLine;

        match self.mode {
            HelixMode::Insert => self.handle_insert(key, doc, single),
            HelixMode::Goto => self.handle_goto(key, doc),
            HelixMode::Match => self.handle_match(key),
            HelixMode::MatchObj { inner } => self.handle_match_obj(key, doc, inner),
            HelixMode::FindChar { inclusive, backward } => {
                self.handle_find_char(key, doc, inclusive, backward)
            }
            HelixMode::Normal | HelixMode::Select => self.handle_normal_or_select(key, doc, single),
        }
    }
}

impl HelixScheme {
    fn handle_insert(&mut self, key: KeyStroke, doc: &mut TextDocument, single: bool) -> EditKeyOutcome {
        if key.mods.alt && !key.mods.ctrl {
            return EditKeyOutcome::Unhandled;
        }
        if key.mods.ctrl {
            return match key.code {
                KeyCode::Char('w') => {
                    doc.delete_word_backward();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('j') if single => EditKeyOutcome::Submitted,
                KeyCode::Char('g') if single => EditKeyOutcome::Cancelled,
                _ => EditKeyOutcome::Unhandled,
            };
        }
        match key.code {
            KeyCode::Esc => {
                self.mode = HelixMode::Normal;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char(c) => {
                doc.insert_char(c);
                EditKeyOutcome::Consumed
            }
            KeyCode::Enter => {
                if single {
                    EditKeyOutcome::Submitted
                } else {
                    doc.insert_newline();
                    EditKeyOutcome::Consumed
                }
            }
            KeyCode::Backspace => {
                doc.backspace();
                EditKeyOutcome::Consumed
            }
            KeyCode::Delete => {
                doc.delete_forward();
                EditKeyOutcome::Consumed
            }
            KeyCode::Tab => {
                if single {
                    EditKeyOutcome::Unhandled
                } else {
                    doc.insert_str("    ");
                    EditKeyOutcome::Consumed
                }
            }
            KeyCode::Left => {
                doc.move_left(key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Right => {
                doc.move_right(key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Up if !single => {
                doc.move_up(1, key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Down if !single => {
                doc.move_down(1, key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Home => {
                doc.move_line_start(key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::End => {
                doc.move_line_end(key.mods.shift);
                EditKeyOutcome::Consumed
            }
            _ => EditKeyOutcome::Unhandled,
        }
    }

    fn handle_goto(&mut self, key: KeyStroke, doc: &mut TextDocument) -> EditKeyOutcome {
        let extend = self.extend_pending;
        self.mode = if extend { HelixMode::Select } else { HelixMode::Normal };
        match key.code {
            KeyCode::Char('g') => {
                doc.move_doc_start(extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('e') => {
                doc.move_doc_end(extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('h') => {
                doc.move_line_start(extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('l') => {
                doc.move_line_end(extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Esc => EditKeyOutcome::Consumed,
            _ => EditKeyOutcome::Consumed,
        }
    }

    fn handle_match(&mut self, key: KeyStroke) -> EditKeyOutcome {
        match key.code {
            KeyCode::Char('i') => {
                self.mode = HelixMode::MatchObj { inner: true };
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('a') => {
                self.mode = HelixMode::MatchObj { inner: false };
                EditKeyOutcome::Consumed
            }
            _ => {
                self.mode = HelixMode::Normal;
                EditKeyOutcome::Consumed
            }
        }
    }

    fn handle_match_obj(&mut self, key: KeyStroke, doc: &mut TextDocument, inner: bool) -> EditKeyOutcome {
        self.mode = HelixMode::Normal;
        let obj = match key.code {
            KeyCode::Char('w') => Some(TextObject::Word),
            KeyCode::Char('(') | KeyCode::Char(')') => Some(TextObject::Paren),
            KeyCode::Char('[') | KeyCode::Char(']') => Some(TextObject::Bracket),
            KeyCode::Char('{') | KeyCode::Char('}') => Some(TextObject::Brace),
            KeyCode::Char('"') => Some(TextObject::DoubleQuote),
            KeyCode::Char('\'') => Some(TextObject::SingleQuote),
            KeyCode::Char('`') => Some(TextObject::Backtick),
            _ => None,
        };
        if let Some(o) = obj {
            doc.select_text_object(inner, o);
        }
        EditKeyOutcome::Consumed
    }

    fn handle_find_char(
        &mut self,
        key: KeyStroke,
        doc: &mut TextDocument,
        inclusive: bool,
        backward: bool,
    ) -> EditKeyOutcome {
        let extend = self.extend_pending;
        self.mode = if extend { HelixMode::Select } else { HelixMode::Normal };
        if let KeyCode::Char(c) = key.code {
            doc.find_char(c, inclusive, backward, extend);
        }
        EditKeyOutcome::Consumed
    }

    fn handle_normal_or_select(
        &mut self,
        key: KeyStroke,
        doc: &mut TextDocument,
        single: bool,
    ) -> EditKeyOutcome {
        let extend = self.mode == HelixMode::Select;

        // Alt-; flips anchor and head in Helix
        if key.mods.alt && key.code == KeyCode::Char(';') {
            doc.flip_selections();
            return EditKeyOutcome::Consumed;
        }
        // Let other Alt/Ctrl combos (Alt+hjkl shell focus, Ctrl-s save, etc.) bubble
        if key.mods.alt || key.mods.ctrl {
            if key.mods.ctrl && key.code == KeyCode::Char('d') && !single {
                doc.move_down(15, extend);
                return EditKeyOutcome::Consumed;
            }
            if key.mods.ctrl && key.code == KeyCode::Char('u') && !single {
                doc.move_up(15, extend);
                return EditKeyOutcome::Consumed;
            }
            return EditKeyOutcome::Unhandled;
        }

        match key.code {
            KeyCode::Esc => {
                if self.mode == HelixMode::Select {
                    self.mode = HelixMode::Normal;
                    EditKeyOutcome::Consumed
                } else if single {
                    EditKeyOutcome::Cancelled
                } else {
                    doc.collapse_selections();
                    EditKeyOutcome::Unhandled
                }
            }
            KeyCode::Enter if single => EditKeyOutcome::Submitted,
            KeyCode::Char('h') | KeyCode::Left => {
                doc.move_left(extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('l') | KeyCode::Right => {
                doc.move_right(extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('j') | KeyCode::Down if !single => {
                doc.move_down(1, extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('k') | KeyCode::Up if !single => {
                doc.move_up(1, extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('w') => {
                doc.move_word_forward(extend, true);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('e') => {
                doc.move_word_end(extend, true);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('b') => {
                doc.move_word_backward(extend, true);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('x') => {
                doc.select_line_extend();
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('%') => {
                doc.select_all();
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('v') => {
                self.mode = if self.mode == HelixMode::Select {
                    HelixMode::Normal
                } else {
                    HelixMode::Select
                };
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('g') => {
                self.extend_pending = extend;
                self.mode = HelixMode::Goto;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('m') => {
                self.mode = HelixMode::Match;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('f') => {
                self.extend_pending = extend;
                self.mode = HelixMode::FindChar { inclusive: true, backward: false };
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('t') => {
                self.extend_pending = extend;
                self.mode = HelixMode::FindChar { inclusive: false, backward: false };
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('F') => {
                self.extend_pending = extend;
                self.mode = HelixMode::FindChar { inclusive: true, backward: true };
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('T') => {
                self.extend_pending = extend;
                self.mode = HelixMode::FindChar { inclusive: false, backward: true };
                EditKeyOutcome::Consumed
            }
            KeyCode::Char(';') => {
                doc.collapse_selections();
                self.mode = HelixMode::Normal;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char(',') => {
                doc.selections_mut().keep_primary();
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('C') if !single => {
                doc.add_cursor_below();
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('d') => {
                doc.delete_selections_to_kill_ring(true);
                self.mode = HelixMode::Normal;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('c') => {
                doc.delete_selections_to_kill_ring(true);
                self.mode = HelixMode::Insert;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('y') => {
                doc.yank_selections();
                self.mode = HelixMode::Normal;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('p') => {
                doc.paste(PasteMode::After);
                self.mode = HelixMode::Normal;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('P') => {
                doc.paste(PasteMode::Before);
                self.mode = HelixMode::Normal;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('R') => {
                doc.paste(PasteMode::Replace);
                self.mode = HelixMode::Normal;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('u') => {
                doc.undo();
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('U') => {
                doc.redo();
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('i') => {
                doc.selections_mut().transform(|s| Selection::point(s.start()));
                self.mode = HelixMode::Insert;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('a') => {
                let max = doc.len_chars();
                doc.selections_mut().transform(|s| {
                    let pos = if s.is_empty() { (s.head + 1).min(max) } else { s.end() };
                    Selection::point(pos)
                });
                self.mode = HelixMode::Insert;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('I') => {
                doc.move_line_start(false);
                self.mode = HelixMode::Insert;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('A') => {
                doc.move_line_end(false);
                self.mode = HelixMode::Insert;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('o') if !single => {
                doc.open_line(false);
                self.mode = HelixMode::Insert;
                EditKeyOutcome::Consumed
            }
            KeyCode::Char('O') if !single => {
                doc.open_line(true);
                self.mode = HelixMode::Insert;
                EditKeyOutcome::Consumed
            }
            // Space (leader), ':', '?' etc. bubble seamlessly up to the Shell!
            _ => EditKeyOutcome::Unhandled,
        }
    }
}
