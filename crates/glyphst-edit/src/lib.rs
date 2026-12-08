pub mod controller;
pub mod document;
pub mod scheme;

pub use controller::TextEditorState;
pub use document::{EditConstraint, KillRing, PasteMode, Selection, SelectionSet, TextDocument, TextObject};
pub use scheme::{
    create_scheme, is_valid_scheme, register_meow_scheme, register_scheme, EditKeyOutcome,
    EditScheme, EmacsScheme, HelixScheme, MeowCommand, MeowConfig, MeowScheme, ModernScheme,
    SchemeFactory, ThingSpec,
};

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
        for scheme in ["modern", "helix", "emacs", "meow"] {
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
        assert!(ed.switch_scheme_by_id("meow"));
        assert_eq!(ed.scheme_id(), "meow");
        assert_eq!(ed.doc.text(), "hello");
    }

    #[test]
    fn multi_line_editor_bubbles_ctrl_enter_and_alt_shift_s() {
        for scheme in ["modern", "helix", "emacs", "meow"] {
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

    #[test]
    fn meow_word_vs_symbol_expand_hints_and_reverse() {
        let mut ed = TextEditorState::multi_line("foo_bar baz_qux end", "meow");
        assert_eq!(ed.mode_name(), "MEOW:NOR");
        assert!(!ed.is_insert_like());

        // `w` marks Word (stops at `_`, authentic Emacs word syntax)
        send(&mut ed, "w");
        assert_eq!(ed.doc.primary_selected_text(), "foo");
        let hints_fwd = ed.to_render_data(true, vec![]).hints;
        assert!(hints_fwd.len() >= 4, "expected numbered word expand hints: {hints_fwd:?}");
        assert_eq!(hints_fwd[0].label, '1');
        assert_eq!(hints_fwd[1].label, '2');

        // Press `2` to expand forward by 2 words ("foo_bar baz")
        send(&mut ed, "2");
        assert_eq!(ed.doc.primary_selected_text(), "foo_bar baz");

        // `g` cancels selection & clears hints; `W` marks Symbol ("foo_bar")
        send(&mut ed, "g");
        assert!(ed.to_render_data(true, vec![]).hints.is_empty());
        send(&mut ed, "h"); // back into "foo_bar"
        send(&mut ed, "h");
        send(&mut ed, "h");
        send(&mut ed, "h");
        send(&mut ed, "h");
        send(&mut ed, "W");
        assert_eq!(ed.doc.primary_selected_text(), "foo_bar");

        // Expand by 1 symbol ("foo_bar baz_qux")
        send(&mut ed, "1");
        assert_eq!(ed.doc.primary_selected_text(), "foo_bar baz_qux");

        // `;` flips anchor/head -> now moving backward from `baz_qux`, expand hints flip backward!
        send(&mut ed, "g");
        // Move to `end`
        send(&mut ed, "E");
        assert_eq!(ed.doc.primary_selected_text(), " end");
        send(&mut ed, ";");
        let hints_bwd = ed.to_render_data(true, vec![]).hints;
        assert!(!hints_bwd.is_empty());
        // Hint '1' should sit at start of `baz_qux` (col 8)
        assert_eq!(hints_bwd[0].col, 8);
        send(&mut ed, "1");
        assert_eq!(ed.doc.primary_selected_text(), "baz_qux end");
    }

    #[test]
    fn meow_line_expand_negative_arg_and_append_before_newline() {
        let mut ed = TextEditorState::multi_line("    alpha\n    beta\n    gamma\n    delta", "meow");
        // `x` selects line 0 including '\n' and shows line expand hints at line beginning (col 0) on lines 1..3
        send(&mut ed, "x");
        assert_eq!(ed.doc.primary_selected_text(), "    alpha\n");
        let hints = ed.to_render_data(true, vec![]).hints;
        assert_eq!(hints.len(), 3);
        assert_eq!((hints[0].line, hints[0].col, hints[0].label), (1, 0, '1'));
        assert_eq!((hints[1].line, hints[1].col, hints[1].label), (2, 0, '2'));
        assert_eq!((hints[2].line, hints[2].col, hints[2].label), (3, 0, '3'));

        // `a` after line selection appends at EOL BEFORE '\n' (not on next line!)
        send(&mut ed, "a");
        assert_eq!(ed.mode_name(), "MEOW:INS");
        send(&mut ed, "!");
        send(&mut ed, "esc");
        assert_eq!(ed.doc.line_text_no_newline(0), "    alpha!");

        // `x` then `1` expands to cover line 0 + line 1, then `d` deletes both cleanly
        send(&mut ed, "x");
        send(&mut ed, "1");
        send(&mut ed, "d");
        assert_eq!(ed.doc.text(), "    gamma\n    delta");

        // Move to line 1 ("    delta") and use `- x` to select backward, then `1` to expand upward!
        send(&mut ed, "j");
        send(&mut ed, "-");
        assert!(ed.pending_hud().unwrap().contains("negative"));
        send(&mut ed, "x");
        assert_eq!(ed.doc.primary_selected_text(), "    delta");
        let bwd_hints = ed.to_render_data(true, vec![]).hints;
        assert_eq!(bwd_hints.len(), 1);
        assert_eq!((bwd_hints[0].line, bwd_hints[0].col, bwd_hints[0].label), (0, 0, '1'));
        send(&mut ed, "1");
        assert_eq!(ed.doc.primary_selected_text(), "    gamma\n    delta");

        // `A` opens indented line below; `I` opens indented line above
        send(&mut ed, "g");
        send(&mut ed, "A");
        send(&mut ed, "z");
        send(&mut ed, "esc");
        assert_eq!(ed.doc.line_text_no_newline(1), "    z");
    }

    #[test]
    fn meow_find_till_and_numbered_expand_both_directions() {
        let mut ed = TextEditorState::multi_line("a_b_c_d_e", "meow");
        // Forward find `f _` -> "a_", hints on remaining '_'
        send(&mut ed, "f");
        assert!(ed.pending_hud().unwrap().contains("find"));
        send(&mut ed, "_");
        assert_eq!(ed.doc.primary_selected_text(), "a_");
        let hints = ed.to_render_data(true, vec![]).hints;
        assert_eq!(hints.len(), 3);
        assert_eq!((hints[0].col, hints[0].label), (3, '1'));
        assert_eq!((hints[1].col, hints[1].label), (5, '2'));
        // Expand to 2nd subsequent '_' ("a_b_c_")
        send(&mut ed, "2");
        assert_eq!(ed.doc.primary_selected_text(), "a_b_c_");

        // Forward till `t _` from start -> "a", then `2` expands till 3rd '_' ("a_b_c")
        send(&mut ed, "g");
        send(&mut ed, "[");
        send(&mut ed, "l");
        send(&mut ed, "g");
        send(&mut ed, "t");
        send(&mut ed, "_");
        assert_eq!(ed.doc.primary_selected_text(), "a");
        send(&mut ed, "2");
        assert_eq!(ed.doc.primary_selected_text(), "a_b_c");

        // Backward find `- f _` from end
        send(&mut ed, "]");
        send(&mut ed, "l");
        send(&mut ed, "g");
        send(&mut ed, "-");
        send(&mut ed, "f");
        send(&mut ed, "_");
        assert_eq!(ed.doc.primary_selected_text(), "_e");
        send(&mut ed, "1");
        assert_eq!(ed.doc.primary_selected_text(), "_d_e");

        // `f <Space>` works literally in FindChar pending state without bubbling Space!
        let mut ed2 = TextEditorState::multi_line("hello world", "meow");
        send(&mut ed2, "f");
        assert_eq!(send(&mut ed2, "space"), EditRouteOutcome::Consumed);
        assert_eq!(ed2.doc.primary_selected_text(), "hello ");
    }

    #[test]
    fn meow_thing_bounds_inner_around_beg_end() {
        let mut ed =
            TextEditorState::multi_line("fn demo(x: Vec<i32>) {\n    let s = \"hi \\\"ok\\\"\";\n}\n\nnext para", "meow");

        // Jump inside `<i32>` via `f i`
        send(&mut ed, "f");
        send(&mut ed, "i");
        send(&mut ed, "g");
        // `, a` = inner angle
        send(&mut ed, ",");
        send(&mut ed, "a");
        assert_eq!(ed.doc.primary_selected_text(), "i32");
        // `. a` = bounds angle
        send(&mut ed, ".");
        send(&mut ed, "a");
        assert_eq!(ed.doc.primary_selected_text(), "<i32>");
        // `, r` = inner round parens
        send(&mut ed, ",");
        send(&mut ed, "r");
        assert_eq!(ed.doc.primary_selected_text(), "x: Vec<i32>");

        // Jump onto line 1 inside quoted string (escaped quote respected!)
        send(&mut ed, "j");
        send(&mut ed, "f");
        send(&mut ed, "h");
        send(&mut ed, "g");
        send(&mut ed, ",");
        send(&mut ed, "g");
        assert_eq!(ed.doc.primary_selected_text(), "hi \\\"ok\\\"");
        send(&mut ed, ".");
        send(&mut ed, "g");
        assert_eq!(ed.doc.primary_selected_text(), "\"hi \\\"ok\\\"\"");

        // `, c` = inner curly braces, `, d` = defun
        send(&mut ed, ",");
        send(&mut ed, "c");
        assert!(ed.doc.primary_selected_text().contains("let s"));

        // `[ b` and `] b` reach buffer start and end; `, b` selects whole buffer
        send(&mut ed, "[");
        send(&mut ed, "b");
        assert_eq!(ed.doc.selections().primary().head, 0);
        send(&mut ed, "]");
        send(&mut ed, "b");
        assert_eq!(ed.doc.selections().primary().head, ed.doc.len_chars());
        send(&mut ed, ",");
        send(&mut ed, "b");
        assert_eq!(ed.doc.primary_selected_text(), ed.doc.text());
    }

    #[test]
    fn meow_block_outward_expand_join_and_goto_line() {
        let mut ed = TextEditorState::multi_line("fn f() {\n    let x = (a + [1, 2]);\n}\nlast", "meow");
        // Move to line 1 and find '1'
        send(&mut ed, "j");
        send(&mut ed, "f");
        send(&mut ed, "1");
        send(&mut ed, "g");

        // `o` selects innermost `[1, 2]`, and emits hints for outer `(...)` and `{...}`
        send(&mut ed, "o");
        assert_eq!(ed.doc.primary_selected_text(), "[1, 2]");
        let hints = ed.to_render_data(true, vec![]).hints;
        assert_eq!(hints.len(), 2);
        // `1` expands outward to `(a + [1, 2])`
        send(&mut ed, "1");
        assert_eq!(ed.doc.primary_selected_text(), "(a + [1, 2])");

        // `4 X` jumps straight to line 4 ("last")
        send(&mut ed, "g");
        send(&mut ed, "4");
        send(&mut ed, "X");
        assert_eq!(ed.doc.char_to_line_col(ed.doc.selections().primary().head).0, 3);

        // `Q` interactive goto-line prompt (`Q` `2` `Enter` -> line 2)
        send(&mut ed, "Q");
        assert_eq!(ed.mode_name(), "MEOW:GOTO");
        send(&mut ed, "2");
        send(&mut ed, "enter");
        assert_eq!(ed.doc.char_to_line_col(ed.doc.selections().primary().head).0, 1);

        // `m` (`meow-join`) selects `\n    ` between line 0 and line 1; `d` joins them!
        send(&mut ed, "m");
        assert_eq!(ed.doc.primary_selected_text(), "\n    ");
        send(&mut ed, "d");
        assert_eq!(ed.doc.line_text_no_newline(0), "fn f() {let x = (a + [1, 2]);");
    }

    #[test]
    fn meow_non_killing_delete_kill_save_yank_pop_and_replace() {
        let mut ed = TextEditorState::multi_line("alpha beta gamma alpha", "meow");
        // `w` + `y` saves "alpha" to KillRing
        send(&mut ed, "w");
        send(&mut ed, "y");
        // Move to "beta", mark it, `d` deletes WITHOUT overwriting KillRing
        send(&mut ed, "e");
        send(&mut ed, "w");
        assert_eq!(ed.doc.primary_selected_text(), "beta");
        send(&mut ed, "d");
        // `p` still yanks "alpha"!
        send(&mut ed, "p");
        assert_eq!(ed.doc.text(), "alpha alpha gamma alpha");

        // `s` kills "gamma" into KillRing, pushing on top of "alpha"
        send(&mut ed, "e");
        send(&mut ed, "w");
        assert_eq!(ed.doc.primary_selected_text(), "gamma");
        send(&mut ed, "s");
        assert_eq!(ed.doc.text(), "alpha alpha  alpha");
        // `p` yanks "gamma", `P` (yank-pop) cycles back to "alpha"!
        send(&mut ed, "p");
        assert_eq!(ed.doc.text(), "alpha alpha gamma alpha");
        send(&mut ed, "P");
        assert_eq!(ed.doc.text(), "alpha alpha alpha alpha");

        // Save "NEW" via kill and replace multiple words with `r` without losing "NEW"
        let mut ed2 = TextEditorState::multi_line("NEW one two", "meow");
        send(&mut ed2, "w");
        send(&mut ed2, "y");
        send(&mut ed2, "e");
        send(&mut ed2, "w");
        assert_eq!(ed2.doc.primary_selected_text(), "one");
        send(&mut ed2, "r");
        send(&mut ed2, "e");
        send(&mut ed2, "w");
        assert_eq!(ed2.doc.primary_selected_text(), "two");
        send(&mut ed2, "r");
        assert_eq!(ed2.doc.text(), "NEW NEW NEW");
    }

    #[test]
    fn meow_grab_secondary_selection_sync_swap_and_edit_tracking() {
        let mut ed = TextEditorState::multi_line("first middle second", "meow");
        // Grab "first"
        send(&mut ed, "w");
        send(&mut ed, "G");
        assert_eq!(ed.mode_name(), "MEOW:NOR[G]");
        assert!(ed.to_render_data(true, vec![]).secondary_selection.is_some());

        // Jump to col 0 (`[ l g`) and insert ">> " BEFORE grab -> grab shifts right and still points at "first"!
        send(&mut ed, "[");
        send(&mut ed, "l");
        send(&mut ed, "g");
        send(&mut ed, "i");
        send(&mut ed, ">");
        send(&mut ed, ">");
        send(&mut ed, "space");
        send(&mut ed, "esc");
        let grab = ed.doc.secondary_selection().unwrap();
        assert_eq!(grab, Selection::new(3, 8));
        assert_eq!(ed.doc.rope().slice(grab.start()..grab.end()).to_string(), "first");

        // Move to "second" and swap with Grab (`R`)!
        send(&mut ed, "]");
        send(&mut ed, "l");
        send(&mut ed, "g");
        send(&mut ed, "w");
        assert_eq!(ed.doc.primary_selected_text(), "second");
        send(&mut ed, "R");
        assert_eq!(ed.doc.text(), ">> second middle first");

        // Undo restores both text AND Grab atomically
        send(&mut ed, "u");
        assert_eq!(ed.doc.text(), ">> first middle second");

        // Sync Grab (`Y`) copies current selection ("second") into grabbed region ("first")
        send(&mut ed, "Y");
        assert_eq!(ed.doc.text(), ">> second middle second");

        // `g` then `G` clears Grab
        send(&mut ed, "g");
        send(&mut ed, "G");
        assert!(ed.doc.secondary_selection().is_none());
        assert_eq!(ed.mode_name(), "MEOW:NOR");
    }

    #[test]
    fn meow_history_visit_search_repeat_quit_and_bubbling() {
        let mut ed = TextEditorState::multi_line("foo bar foo baz foo", "meow");
        // `w` marks "foo" AND primes `n` search!
        send(&mut ed, "w");
        assert_eq!(ed.doc.primary_selected_text(), "foo");
        send(&mut ed, "n");
        assert_eq!(ed.doc.selections().primary(), Selection::new(8, 11));
        // `z` pops back to previous selection (0..3)
        send(&mut ed, "z");
        assert_eq!(ed.doc.selections().primary(), Selection::new(0, 3));

        // Change "foo" -> "qux", then `n` and `'` repeats the entire change session!
        send(&mut ed, "c");
        send(&mut ed, "q");
        send(&mut ed, "u");
        send(&mut ed, "x");
        send(&mut ed, "esc");
        assert_eq!(ed.doc.text(), "qux bar foo baz foo");
        send(&mut ed, "n");
        assert_eq!(ed.doc.primary_selected_text(), "foo");
        send(&mut ed, "'");
        assert_eq!(ed.doc.text(), "qux bar qux baz foo");

        // `v` inline visit prompt finds "baz"
        send(&mut ed, "g");
        send(&mut ed, "v");
        assert_eq!(ed.mode_name(), "MEOW:VISIT");
        send(&mut ed, "b");
        send(&mut ed, "a");
        send(&mut ed, "z");
        send(&mut ed, "enter");
        assert_eq!(ed.doc.primary_selected_text(), "baz");

        // `q` cancels selection first, then bubbles `Unhandled` when collapsed!
        assert_eq!(send(&mut ed, "q"), EditRouteOutcome::Consumed);
        assert!(ed.doc.selections().primary().is_empty());
        assert_eq!(send(&mut ed, "q"), EditRouteOutcome::Unhandled);

        // `Space` (Shell Leader), `:`, `?` bubble cleanly in Normal mode
        assert_eq!(send(&mut ed, "space"), EditRouteOutcome::Unhandled);
        assert_eq!(send(&mut ed, ":"), EditRouteOutcome::Unhandled);
        assert_eq!(send(&mut ed, "?"), EditRouteOutcome::Unhandled);

        // Insert-mode Emacs chords (`C-a`, `C-e`, `C-k`, `C-w`)
        send(&mut ed, "i");
        send(&mut ed, "ctrl-a");
        send(&mut ed, "ctrl-k");
        assert_eq!(ed.doc.text(), "");
        send(&mut ed, "esc");
    }

    #[test]
    fn meow_custom_config_and_scheme_registry() {
        use std::sync::Arc;

        let cfg = MeowConfig::qwerty()
            .bind_normal('k', MeowCommand::Undo)
            .bind_thing('t', ThingSpec::Pair('<', '>'));
        let mut ed = TextEditorState::with_scheme(
            TextDocument::multi_line("Vec<String>"),
            Box::new(MeowScheme::with_config(Arc::new(cfg.clone()), false)),
        );
        send(&mut ed, "f");
        send(&mut ed, "S");
        send(&mut ed, "g");
        send(&mut ed, ",");
        send(&mut ed, "t");
        assert_eq!(ed.doc.primary_selected_text(), "String");
        send(&mut ed, "d");
        assert_eq!(ed.doc.text(), "Vec<>");
        // Custom remapped `k` performs Undo!
        send(&mut ed, "k");
        assert_eq!(ed.doc.text(), "Vec<String>");

        // Registry lookup with unique scheme ID (safe under parallel tests)
        register_meow_scheme("meow-test-custom", cfg);
        assert!(is_valid_scheme("meow-test-custom"));
        let mut ed2 = TextEditorState::multi_line("Vec<usize>", "meow-test-custom");
        send(&mut ed2, "f");
        send(&mut ed2, "u");
        send(&mut ed2, "g");
        send(&mut ed2, ",");
        send(&mut ed2, "t");
        assert_eq!(ed2.doc.primary_selected_text(), "usize");
    }
}
