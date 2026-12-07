pub mod controller;
pub mod document;
pub mod scheme;

pub use controller::TextEditorState;
pub use document::{EditConstraint, KillRing, PasteMode, Selection, SelectionSet, TextDocument, TextObject};
pub use scheme::{create_scheme, EditKeyOutcome, EditScheme, EmacsScheme, HelixScheme, ModernScheme};

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{EditRouteOutcome, EditTarget, KeyCode, KeyModifiers, KeyStroke};

    fn send(ed: &mut TextEditorState, spec: &str) -> EditRouteOutcome {
        ed.handle_key(KeyStroke::parse(spec).unwrap())
    }

    #[test]
    fn modern_cua_editing_select_copy_paste_undo_redo() {
        let mut ed = TextEditorState::multi_line("hello world", "modern");
        assert_eq!(ed.scheme_id(), "modern");

        // Ctrl+Shift+Right selects "hello "
        assert_eq!(
            ed.handle_key(KeyStroke::new(KeyCode::Right, KeyModifiers::CTRL_SHIFT)),
            EditRouteOutcome::Consumed
        );
        // Copy with Ctrl-C, jump to end, paste with Ctrl-V
        send(&mut ed, "ctrl-c");
        send(&mut ed, "end");
        send(&mut ed, "ctrl-v");
        assert_eq!(ed.doc.text(), "hello worldhello ");

        // Undo & Redo
        send(&mut ed, "ctrl-z");
        assert_eq!(ed.doc.text(), "hello world");
        send(&mut ed, "ctrl-y");
        assert_eq!(ed.doc.text(), "hello worldhello ");

        // Ctrl-S should bubble up as Unhandled so EditorPlugin saves
        assert_eq!(send(&mut ed, "ctrl-s"), EditRouteOutcome::Unhandled);
    }

    #[test]
    fn modern_single_line_submit_and_cancel() {
        let mut ed = TextEditorState::single_line("foo", "modern");
        send(&mut ed, "!");
        assert_eq!(send(&mut ed, "enter"), EditRouteOutcome::Submitted("foo!".into()));
        assert_eq!(send(&mut ed, "esc"), EditRouteOutcome::Cancelled);
    }

    #[test]
    fn helix_selection_first_text_object_and_multicursor() {
        let mut ed = TextEditorState::multi_line("let x = \"hello\";\nlet y = \"world\";", "helix");
        // Select word 'let ' then delete
        send(&mut ed, "w");
        send(&mut ed, "d");
        assert_eq!(ed.doc.text(), "x = \"hello\";\nlet y = \"world\";");
        send(&mut ed, "u");
        assert_eq!(ed.doc.text(), "let x = \"hello\";\nlet y = \"world\";");

        // Jump inside quotes and change inner quotes (`m i "`, `c`, type "hi", `esc`)
        send(&mut ed, "f");
        send(&mut ed, "\"");
        send(&mut ed, "m");
        send(&mut ed, "i");
        send(&mut ed, "\"");
        send(&mut ed, "c");
        send(&mut ed, "h");
        send(&mut ed, "i");
        send(&mut ed, "esc");
        assert_eq!(ed.doc.text(), "let x = \"hi\";\nlet y = \"world\";");

        // Multi-cursor with C at line start
        send(&mut ed, "g");
        send(&mut ed, "g");
        send(&mut ed, "C");
        assert_eq!(ed.doc.selections().ranges().len(), 2);
        send(&mut ed, "i");
        send(&mut ed, "/");
        send(&mut ed, "/");
        send(&mut ed, "esc");
        assert_eq!(ed.doc.text(), "//let x = \"hi\";\n//let y = \"world\";");
    }

    #[test]
    fn emacs_mark_kill_ring_and_yank_pop() {
        let mut ed = TextEditorState::multi_line("alpha beta\ngamma", "emacs");
        // Kill first line ("alpha beta")
        send(&mut ed, "ctrl-k");
        assert_eq!(ed.doc.text(), "\ngamma");
        // Move to second line and kill "gamma"
        send(&mut ed, "ctrl-n");
        send(&mut ed, "ctrl-a");
        send(&mut ed, "ctrl-k");
        assert_eq!(ed.doc.text(), "\n");

        // Yank latest ("gamma"), then M-y cycles to "alpha beta"
        send(&mut ed, "ctrl-y");
        assert_eq!(ed.doc.text(), "\ngamma");
        send(&mut ed, "alt-y");
        assert_eq!(ed.doc.text(), "\nalpha beta");

        // Alt-h bubbles cleanly to Shell pane navigation
        assert_eq!(send(&mut ed, "alt-h"), EditRouteOutcome::Unhandled);
    }

    #[test]
    fn single_line_minibuffer_bubbles_ctrl_n_p_across_all_schemes() {
        for scheme in ["modern", "helix", "emacs"] {
            let mut ed = TextEditorState::single_line("abc", scheme);
            assert_eq!(send(&mut ed, "ctrl-n"), EditRouteOutcome::Unhandled, "{scheme} C-n");
            assert_eq!(send(&mut ed, "ctrl-p"), EditRouteOutcome::Unhandled, "{scheme} C-p");
            assert_eq!(send(&mut ed, "tab"), EditRouteOutcome::Unhandled, "{scheme} Tab");
            assert_eq!(send(&mut ed, "backtab"), EditRouteOutcome::Unhandled, "{scheme} BackTab");
            assert_eq!(
                send(&mut ed, "ctrl-j"),
                EditRouteOutcome::Submitted("abc".into()),
                "{scheme} C-j"
            );
            assert_eq!(send(&mut ed, "ctrl-g"), EditRouteOutcome::Cancelled, "{scheme} C-g");
        }
    }

    #[test]
    fn live_scheme_switching_preserves_document() {
        let mut ed = TextEditorState::multi_line("hello", "modern");
        assert!(ed.switch_scheme_by_id("helix"));
        assert_eq!(ed.scheme_id(), "helix");
        assert!(ed.switch_scheme_by_id("emacs"));
        assert_eq!(ed.scheme_id(), "emacs");
        assert_eq!(ed.doc.text(), "hello");
    }

    #[test]
    fn multi_line_editor_bubbles_ctrl_enter_and_alt_shift_s() {
        for scheme in ["modern", "helix", "emacs"] {
            let mut ed = TextEditorState::multi_line("hello", scheme);
            assert_eq!(
                send(&mut ed, "ctrl-enter"),
                EditRouteOutcome::Unhandled,
                "{scheme} C-RET"
            );
            assert_eq!(
                send(&mut ed, "alt-S"),
                EditRouteOutcome::Unhandled,
                "{scheme} M-S-s"
            );
        }
    }
}
