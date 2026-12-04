use crate::document::{EditConstraint, PasteMode, TextDocument};
use crate::scheme::{EditKeyOutcome, EditScheme};
use glyphst_sdk::{CursorShape, KeyCode, KeyStroke, ThemeToken};

/// Modern CUA editing scheme (modeled after `micro` & VS Code).
/// Default editing experience across all inputs and code buffers; works cleanly in terminals
/// via Crossterm's Kitty Keyboard Enhancement Protocol with legacy fallbacks.
#[derive(Debug, Default)]
pub struct ModernScheme;

impl EditScheme for ModernScheme {
    fn id(&self) -> &'static str {
        "modern"
    }

    fn mode_name(&self) -> &str {
        "MODERN"
    }

    fn mode_token(&self) -> ThemeToken {
        ThemeToken::ModeModern
    }

    fn cursor_shape(&self) -> CursorShape {
        CursorShape::Bar
    }

    fn is_insert_like(&self) -> bool {
        true
    }

    fn handle_key(&mut self, key: KeyStroke, doc: &mut TextDocument) -> EditKeyOutcome {
        let single = doc.constraint() == EditConstraint::SingleLine;
        let ctrl = key.mods.ctrl;
        let alt = key.mods.alt;
        let shift = key.mods.shift;

        // Alt-modified keys bubble up (e.g., protected Shell pane focus Alt+h/j/k/l)
        if alt && !ctrl {
            return EditKeyOutcome::Unhandled;
        }

        if ctrl {
            return match key.code {
                KeyCode::Char('a') => {
                    doc.select_all();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('c') => {
                    doc.yank_selections();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('x') => {
                    if doc.selections().primary().is_empty() && !single {
                        doc.select_line_extend();
                    }
                    doc.delete_selections_to_kill_ring(false);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('v') => {
                    doc.paste(PasteMode::Replace);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('z') if shift => {
                    doc.redo();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('z') => {
                    doc.undo();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('y') => {
                    doc.redo();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Left => {
                    doc.move_word_backward(shift, false);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Right => {
                    doc.move_word_forward(shift, false);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Home => {
                    doc.move_doc_start(shift);
                    EditKeyOutcome::Consumed
                }
                KeyCode::End => {
                    doc.move_doc_end(shift);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Backspace | KeyCode::Char('w') => {
                    doc.delete_word_backward();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Delete => {
                    doc.delete_word_forward();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('j') if single => EditKeyOutcome::Submitted,
                KeyCode::Char('g') if single => EditKeyOutcome::Cancelled,
                // Let Ctrl-N/P (minibuffer completion), Ctrl-S (save), Ctrl-Q (quit) bubble cleanly!
                _ => EditKeyOutcome::Unhandled,
            };
        }

        match key.code {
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
            KeyCode::Esc => {
                if !doc.selections().primary().is_empty() {
                    doc.collapse_selections();
                    EditKeyOutcome::Consumed
                } else if single {
                    EditKeyOutcome::Cancelled
                } else {
                    EditKeyOutcome::Unhandled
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
                doc.move_left(shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Right => {
                doc.move_right(shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Up => {
                if single {
                    EditKeyOutcome::Unhandled
                } else {
                    doc.move_up(1, shift);
                    EditKeyOutcome::Consumed
                }
            }
            KeyCode::Down => {
                if single {
                    EditKeyOutcome::Unhandled
                } else {
                    doc.move_down(1, shift);
                    EditKeyOutcome::Consumed
                }
            }
            KeyCode::Home => {
                doc.move_line_start(shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::End => {
                doc.move_line_end(shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::PageUp => {
                if single {
                    EditKeyOutcome::Unhandled
                } else {
                    doc.move_up(15, shift);
                    EditKeyOutcome::Consumed
                }
            }
            KeyCode::PageDown => {
                if single {
                    EditKeyOutcome::Unhandled
                } else {
                    doc.move_down(15, shift);
                    EditKeyOutcome::Consumed
                }
            }
            _ => EditKeyOutcome::Unhandled,
        }
    }
}
