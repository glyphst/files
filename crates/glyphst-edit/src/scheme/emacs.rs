use crate::document::{EditConstraint, PasteMode, Selection, TextDocument};
use crate::scheme::{EditKeyOutcome, EditScheme};
use glyphst_sdk::{CursorShape, KeyCode, KeyStroke, ThemeToken};

/// Vanilla Emacs chorded editing scheme with mark/region (`C-SPC`) and Kill-Ring (`C-y` / `M-y`).
#[derive(Debug, Default)]
pub struct EmacsScheme {
    mark_active: bool,
}

impl EditScheme for EmacsScheme {
    fn id(&self) -> &'static str {
        "emacs"
    }

    fn mode_name(&self) -> &str {
        if self.mark_active {
            "EMACS:MARK"
        } else {
            "EMACS"
        }
    }

    fn mode_token(&self) -> ThemeToken {
        ThemeToken::ModeEmacs
    }

    fn cursor_shape(&self) -> CursorShape {
        CursorShape::Bar
    }

    fn is_insert_like(&self) -> bool {
        true
    }

    fn reset(&mut self) {
        self.mark_active = false;
    }

    fn handle_key(&mut self, key: KeyStroke, doc: &mut TextDocument) -> EditKeyOutcome {
        let single = doc.constraint() == EditConstraint::SingleLine;
        let ctrl = key.mods.ctrl;
        let alt = key.mods.alt;
        let shift = key.mods.shift;
        let extend = self.mark_active || shift;

        if ctrl && !alt {
            return match key.code {
                KeyCode::Char(' ') | KeyCode::Char('@') => {
                    self.mark_active = !self.mark_active;
                    let head = doc.selections().primary().head;
                    doc.selections_mut().set_single(Selection::point(head));
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('g') => {
                    if self.mark_active || !doc.selections().primary().is_empty() {
                        self.mark_active = false;
                        doc.collapse_selections();
                        EditKeyOutcome::Consumed
                    } else if single {
                        EditKeyOutcome::Cancelled
                    } else {
                        EditKeyOutcome::Consumed
                    }
                }
                KeyCode::Char('f') => {
                    doc.move_right(extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('b') => {
                    doc.move_left(extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('n') if !single => {
                    doc.move_down(1, extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('p') if !single => {
                    doc.move_up(1, extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('a') => {
                    doc.move_line_start(extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('e') => {
                    doc.move_line_end(extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('v') if !single => {
                    doc.move_down(15, extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('d') => {
                    self.mark_active = false;
                    doc.delete_forward();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('k') => {
                    self.mark_active = false;
                    doc.kill_to_line_end();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('w') => {
                    self.mark_active = false;
                    doc.delete_selections_to_kill_ring(false);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('y') => {
                    self.mark_active = false;
                    doc.paste(PasteMode::Replace);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('j') if single => EditKeyOutcome::Submitted,
                KeyCode::Char('/') | KeyCode::Char('_') => {
                    self.mark_active = false;
                    doc.undo();
                    EditKeyOutcome::Consumed
                }
                _ => EditKeyOutcome::Unhandled,
            };
        }

        if ctrl && alt {
            return EditKeyOutcome::Unhandled;
        }

        if alt && !ctrl {
            return match key.code {
                KeyCode::Char('f') => {
                    doc.move_word_forward(extend, false);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('b') => {
                    doc.move_word_backward(extend, false);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('<') => {
                    doc.move_doc_start(extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('>') => {
                    doc.move_doc_end(extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('v') if !single => {
                    doc.move_up(15, extend);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('w') => {
                    doc.yank_selections();
                    self.mark_active = false;
                    doc.collapse_selections();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('d') => {
                    self.mark_active = false;
                    doc.delete_word_forward();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Backspace => {
                    self.mark_active = false;
                    doc.delete_word_backward();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('y') => {
                    self.mark_active = false;
                    doc.yank_pop();
                    EditKeyOutcome::Consumed
                }
                // Let Alt+h/j/k/l (Shell pane navigation) & Alt-x (Command Palette) bubble!
                _ => EditKeyOutcome::Unhandled,
            };
        }

        match key.code {
            KeyCode::Char(c) => {
                self.mark_active = false;
                doc.insert_char(c);
                EditKeyOutcome::Consumed
            }
            KeyCode::Enter => {
                self.mark_active = false;
                if single {
                    EditKeyOutcome::Submitted
                } else {
                    doc.insert_newline();
                    EditKeyOutcome::Consumed
                }
            }
            KeyCode::Esc => {
                if self.mark_active {
                    self.mark_active = false;
                    doc.collapse_selections();
                    EditKeyOutcome::Consumed
                } else if single {
                    EditKeyOutcome::Cancelled
                } else {
                    EditKeyOutcome::Unhandled
                }
            }
            KeyCode::Backspace => {
                self.mark_active = false;
                doc.backspace();
                EditKeyOutcome::Consumed
            }
            KeyCode::Delete => {
                self.mark_active = false;
                doc.delete_forward();
                EditKeyOutcome::Consumed
            }
            KeyCode::Left => {
                doc.move_left(extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Right => {
                doc.move_right(extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Up if !single => {
                doc.move_up(1, extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Down if !single => {
                doc.move_down(1, extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::Home => {
                doc.move_line_start(extend);
                EditKeyOutcome::Consumed
            }
            KeyCode::End => {
                doc.move_line_end(extend);
                EditKeyOutcome::Consumed
            }
            _ => EditKeyOutcome::Unhandled,
        }
    }
}
