use crate::document::{EditConstraint, PasteMode, Selection, TextDocument};
use crate::scheme::{EditKeyOutcome, EditScheme};
use glyphst_sdk::{CursorShape, ExpandHint, KeyCode, KeyStroke, ThemeToken};
use std::collections::HashMap;
use std::sync::Arc;

/// All bindable Emacs-Meow Normal-state commands (pure XMonad-Rust customization vocabulary).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MeowCommand {
    // Character & line motions
    Left,
    Right,
    Next,
    Prev,
    LeftExpand,
    RightExpand,
    NextExpand,
    PrevExpand,

    // Word & symbol selection
    MarkWord,
    MarkSymbol,
    NextWord,
    NextSymbol,
    BackWord,
    BackSymbol,

    // Line, block, join, goto
    Line,
    LineExpand,
    GotoLine,
    Join,
    Block,
    ToBlock,

    // Find, till, search, visit
    Find,
    Till,
    Search,
    Visit,

    // Thing bounds (, . [ ])
    InnerOfThing,
    BoundsOfThing,
    BeginningOfThing,
    EndOfThing,

    // Selection manipulation & arguments
    Reverse,
    CancelSelection,
    PopSelection,
    /// Numbered expand hint (`1..=9`, or `0` meaning 10), or prefix digit argument when no hints are active.
    Expand(u8),
    NegativeArgument,

    // Editing & Kill-Ring
    Insert,
    Append,
    OpenAbove,
    OpenBelow,
    Change,
    Delete,
    BackwardDelete,
    Kill,
    Save,
    Yank,
    YankPop,
    Replace,
    Undo,
    Redo,
    Repeat,

    // Secondary Selection (Grab)
    Grab,
    SyncGrab,
    SwapGrab,

    // Cancel active selection or bubble `view.quit` to shell
    Quit,
    // Explicitly consume key without action
    Ignore,
}

/// Text object ("thing") definition used by `,` (inner), `.` (bounds), `[` (beginning), and `]` (end).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThingSpec {
    Pair(char, char),
    Quote(char),
    AnyString,
    Word,
    Symbol,
    Line,
    Paragraph,
    Buffer,
    Defun,
}

/// Pure XMonad-Rust configuration for [`MeowScheme`].
/// Defaults to the canonical official Emacs-Meow QWERTY layout while allowing
/// arbitrary key remappings, custom thing registrations, and expand-hint tuning.
#[derive(Debug, Clone)]
pub struct MeowConfig {
    pub normal_keys: HashMap<char, MeowCommand>,
    pub things: HashMap<char, ThingSpec>,
    pub expand_hint_limit: usize,
    pub expand_hints_for_word: bool,
    pub expand_hints_for_symbol: bool,
    pub expand_hints_for_line: bool,
    pub expand_hints_for_find: bool,
    pub expand_hints_for_visit: bool,
    pub expand_hints_for_block: bool,
}

impl Default for MeowConfig {
    fn default() -> Self {
        Self::qwerty()
    }
}

impl MeowConfig {
    /// Canonical official Emacs-Meow QWERTY layout.
    /// `Space` is intentionally left unbound so it bubbles cleanly to the `glyphst-files` Shell Leader.
    pub fn qwerty() -> Self {
        use MeowCommand::*;
        let normal_keys = HashMap::from([
            ('0', Expand(0)),
            ('1', Expand(1)),
            ('2', Expand(2)),
            ('3', Expand(3)),
            ('4', Expand(4)),
            ('5', Expand(5)),
            ('6', Expand(6)),
            ('7', Expand(7)),
            ('8', Expand(8)),
            ('9', Expand(9)),
            ('-', NegativeArgument),
            (';', Reverse),
            (',', InnerOfThing),
            ('.', BoundsOfThing),
            ('[', BeginningOfThing),
            (']', EndOfThing),
            ('a', Append),
            ('A', OpenBelow),
            ('b', BackWord),
            ('B', BackSymbol),
            ('c', Change),
            ('d', Delete),
            ('D', BackwardDelete),
            ('e', NextWord),
            ('E', NextSymbol),
            ('f', Find),
            ('g', CancelSelection),
            ('G', Grab),
            ('h', Left),
            ('H', LeftExpand),
            ('i', Insert),
            ('I', OpenAbove),
            ('j', Next),
            ('J', NextExpand),
            ('k', Prev),
            ('K', PrevExpand),
            ('l', Right),
            ('L', RightExpand),
            ('m', Join),
            ('n', Search),
            ('o', Block),
            ('O', ToBlock),
            ('p', Yank),
            ('P', YankPop),
            ('q', Quit),
            ('Q', GotoLine),
            ('r', Replace),
            ('R', SwapGrab),
            ('s', Kill),
            ('t', Till),
            ('u', Undo),
            ('U', Redo),
            ('v', Visit),
            ('w', MarkWord),
            ('W', MarkSymbol),
            ('x', Line),
            ('X', GotoLine),
            ('y', Save),
            ('Y', SyncGrab),
            ('z', PopSelection),
            ('\'', Repeat),
        ]);

        let things = HashMap::from([
            ('r', ThingSpec::Pair('(', ')')),
            ('(', ThingSpec::Pair('(', ')')),
            (')', ThingSpec::Pair('(', ')')),
            ('s', ThingSpec::Pair('[', ']')),
            ('[', ThingSpec::Pair('[', ']')),
            (']', ThingSpec::Pair('[', ']')),
            ('c', ThingSpec::Pair('{', '}')),
            ('{', ThingSpec::Pair('{', '}')),
            ('}', ThingSpec::Pair('{', '}')),
            ('a', ThingSpec::Pair('<', '>')),
            ('<', ThingSpec::Pair('<', '>')),
            ('>', ThingSpec::Pair('<', '>')),
            ('g', ThingSpec::AnyString),
            ('"', ThingSpec::Quote('"')),
            ('\'', ThingSpec::Quote('\'')),
            ('`', ThingSpec::Quote('`')),
            ('w', ThingSpec::Word),
            ('e', ThingSpec::Symbol),
            ('l', ThingSpec::Line),
            ('p', ThingSpec::Paragraph),
            ('b', ThingSpec::Buffer),
            ('d', ThingSpec::Defun),
        ]);

        Self {
            normal_keys,
            things,
            expand_hint_limit: 10,
            expand_hints_for_word: true,
            expand_hints_for_symbol: true,
            expand_hints_for_line: true,
            expand_hints_for_find: true,
            expand_hints_for_visit: true,
            expand_hints_for_block: true,
        }
    }

    pub fn bind_normal(mut self, key: char, cmd: MeowCommand) -> Self {
        self.normal_keys.insert(key, cmd);
        self
    }

    pub fn unbind_normal(mut self, key: char) -> Self {
        self.normal_keys.remove(&key);
        self
    }

    pub fn bind_thing(mut self, key: char, spec: ThingSpec) -> Self {
        self.things.insert(key, spec);
        self
    }

    pub fn unbind_thing(mut self, key: char) -> Self {
        self.things.remove(&key);
        self
    }

    pub fn expand_hint_limit(mut self, limit: usize) -> Self {
        self.expand_hint_limit = limit.min(10);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Word,
    Symbol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThingMode {
    Inner,
    Bounds,
    Beginning,
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ExpandKind {
    Word,
    Symbol,
    Line,
    Find { ch: char, till: bool },
    Visit { query: String, exact: bool },
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExpandTarget {
    selection: Selection,
    hint_pos: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MeowMode {
    Normal,
    Insert,
    FindChar { till: bool, backward: bool },
    ThingSelect { mode: ThingMode },
    VisitPrompt { query: String },
    GotoLine { digits: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InsertEntry {
    Insert,
    Append,
    Change,
    OpenAbove,
    OpenBelow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InsertOp {
    Char(char),
    Newline,
    Backspace,
    DeleteForward,
    Tab,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InsertSession {
    entry: InsertEntry,
    ops: Vec<InsertOp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RepeatAction {
    Command {
        cmd: MeowCommand,
        negative: bool,
        count: usize,
    },
    InsertSession(InsertSession),
}

#[derive(Debug, Clone)]
struct SelectionHistoryEntry {
    selection: Selection,
    expand_kind: Option<ExpandKind>,
}

/// Authentic Emacs-Meow modal editing scheme for `glyphst-edit`.
///
/// Features reverse-order selection-first editing, numbered `1..9`/`0` inline Expand Hints,
/// thing bounds (`,` `.` `[` `]`), Secondary Selection (Grab `G`/`Y`/`R`), negative/digit
/// arguments (`-`, `0..9`), visit/search (`v`/`n`), selection history (`z`), repeat (`'`),
/// and Emacs-friendly Insert chords.
#[derive(Debug)]
pub struct MeowScheme {
    config: Arc<MeowConfig>,
    mode: MeowMode,
    single_line: bool,
    expand_kind: Option<ExpandKind>,
    negative_arg: bool,
    digit_arg: Option<usize>,
    selection_history: Vec<SelectionHistoryEntry>,
    search_query: Option<String>,
    search_exact: bool,
    grab_active: bool,
    recording_insert: Option<InsertSession>,
    last_repeat: Option<RepeatAction>,
}

impl MeowScheme {
    pub fn new(single_line: bool) -> Self {
        Self::with_config(Arc::new(MeowConfig::qwerty()), single_line)
    }

    pub fn with_config(config: Arc<MeowConfig>, single_line: bool) -> Self {
        Self {
            config,
            mode: if single_line {
                MeowMode::Insert
            } else {
                MeowMode::Normal
            },
            single_line,
            expand_kind: None,
            negative_arg: false,
            digit_arg: None,
            selection_history: Vec::new(),
            search_query: None,
            search_exact: false,
            grab_active: false,
            recording_insert: None,
            last_repeat: None,
        }
    }

    pub fn config(&self) -> &MeowConfig {
        &self.config
    }
}

impl Default for MeowScheme {
    fn default() -> Self {
        Self::new(false)
    }
}

impl EditScheme for MeowScheme {
    fn id(&self) -> &'static str {
        "meow"
    }

    fn mode_name(&self) -> &str {
        match self.mode {
            MeowMode::Normal => {
                if self.grab_active {
                    "MEOW:NOR[G]"
                } else {
                    "MEOW:NOR"
                }
            }
            MeowMode::Insert => "MEOW:INS",
            MeowMode::FindChar { till: false, .. } => "MEOW:FIND",
            MeowMode::FindChar { till: true, .. } => "MEOW:TILL",
            MeowMode::ThingSelect { .. } => "MEOW:THING",
            MeowMode::VisitPrompt { .. } => "MEOW:VISIT",
            MeowMode::GotoLine { .. } => "MEOW:GOTO",
        }
    }

    fn mode_token(&self) -> ThemeToken {
        match self.mode {
            MeowMode::Insert => ThemeToken::ModeInsert,
            MeowMode::Normal if self.expand_kind.is_some() => ThemeToken::ModeSelect,
            MeowMode::FindChar { .. }
            | MeowMode::ThingSelect { .. }
            | MeowMode::VisitPrompt { .. }
            | MeowMode::GotoLine { .. } => ThemeToken::ModeLeader,
            MeowMode::Normal => ThemeToken::ModeNormal,
        }
    }

    fn cursor_shape(&self) -> CursorShape {
        match self.mode {
            MeowMode::Insert => CursorShape::Bar,
            MeowMode::FindChar { .. }
            | MeowMode::ThingSelect { .. }
            | MeowMode::VisitPrompt { .. }
            | MeowMode::GotoLine { .. } => CursorShape::Underline,
            MeowMode::Normal => CursorShape::Block,
        }
    }

    fn is_insert_like(&self) -> bool {
        self.mode == MeowMode::Insert
    }

    fn pending_hud(&self) -> Option<String> {
        match &self.mode {
            MeowMode::FindChar { till, backward } => Some(format!(
                "meow: {} char ({})...",
                if *till { "till" } else { "find" },
                if *backward { "bwd" } else { "fwd" }
            )),
            MeowMode::ThingSelect { mode } => {
                let verb = match mode {
                    ThingMode::Inner => "inner of",
                    ThingMode::Bounds => "bounds of",
                    ThingMode::Beginning => "beginning of",
                    ThingMode::End => "end of",
                };
                Some(format!(
                    "meow: {verb} thing — r/() s/[] c/{{}} a/<> g/\"' w=word e=sym l=line p=para b=buf d=defun"
                ))
            }
            MeowMode::VisitPrompt { query } => {
                Some(format!("meow: visit /{query}_  (Ret confirm · Esc cancel)"))
            }
            MeowMode::GotoLine { digits } => {
                Some(format!("meow: goto line: {digits}_  (Ret jump · Esc cancel)"))
            }
            MeowMode::Normal => {
                if self.negative_arg {
                    if let Some(n) = self.digit_arg {
                        Some(format!("meow [-{n}]: negative count"))
                    } else {
                        Some("meow [-]: negative argument".to_string())
                    }
                } else if let Some(n) = self.digit_arg {
                    Some(format!("meow [{n}]: count"))
                } else if let Some(ref kind) = self.expand_kind {
                    let label = match kind {
                        ExpandKind::Word => "word",
                        ExpandKind::Symbol => "symbol",
                        ExpandKind::Line => "line",
                        ExpandKind::Find { till: false, .. } => "find",
                        ExpandKind::Find { till: true, .. } => "till",
                        ExpandKind::Visit { .. } => "search",
                        ExpandKind::Block => "block",
                    };
                    Some(format!("meow: expand {label} (1-9, 0=10 · ; flip · g cancel)"))
                } else {
                    None
                }
            }
            MeowMode::Insert => None,
        }
    }

    fn active_hints(&self, doc: &TextDocument) -> Vec<ExpandHint> {
        if self.mode != MeowMode::Normal {
            return Vec::new();
        }
        let targets = self.compute_expand_targets(doc);
        targets
            .into_iter()
            .enumerate()
            .map(|(idx, target)| {
                let (line, col) = doc.char_to_line_col(target.hint_pos);
                ExpandHint {
                    line,
                    col,
                    label: hint_label_for_index(idx),
                }
            })
            .collect()
    }

    fn reset(&mut self) {
        self.mode = if self.single_line {
            MeowMode::Insert
        } else {
            MeowMode::Normal
        };
        self.expand_kind = None;
        self.negative_arg = false;
        self.digit_arg = None;
        self.recording_insert = None;
    }

    fn handle_key(&mut self, key: KeyStroke, doc: &mut TextDocument) -> EditKeyOutcome {
        let single = doc.constraint() == EditConstraint::SingleLine;
        self.grab_active = doc.secondary_selection().is_some();

        let outcome = match self.mode.clone() {
            MeowMode::Insert => self.handle_insert(key, doc, single),
            MeowMode::FindChar { till, backward } => {
                self.handle_find_char_pending(key, doc, till, backward)
            }
            MeowMode::ThingSelect { mode } => self.handle_thing_pending(key, doc, mode),
            MeowMode::VisitPrompt { query } => self.handle_visit_prompt(key, doc, query),
            MeowMode::GotoLine { digits } => self.handle_goto_line(key, doc, digits),
            MeowMode::Normal => self.handle_normal(key, doc, single),
        };

        self.grab_active = doc.secondary_selection().is_some();
        outcome
    }
}

impl MeowScheme {
    fn handle_insert(&mut self, key: KeyStroke, doc: &mut TextDocument, single: bool) -> EditKeyOutcome {
        let ctrl = key.mods.ctrl;
        let alt = key.mods.alt;
        let shift = key.mods.shift;

        if ctrl && alt {
            return EditKeyOutcome::Unhandled;
        }

        // Emacs-friendly Insert chords (always bubbling ShellProtected, C-s, C-q, C-RET, M-S, and single-line C-n/C-p)
        if ctrl && !alt {
            return match key.code {
                KeyCode::Char('a') => {
                    doc.move_line_start(shift);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('e') => {
                    doc.move_line_end(shift);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('f') => {
                    doc.move_right(shift);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('b') => {
                    doc.move_left(shift);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('n') if !single => {
                    doc.move_down(1, shift);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('p') if !single => {
                    doc.move_up(1, shift);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('d') => {
                    doc.delete_forward();
                    if let Some(rec) = &mut self.recording_insert {
                        rec.ops.push(InsertOp::DeleteForward);
                    }
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('k') => {
                    doc.kill_to_line_end();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('w') => {
                    doc.delete_word_backward();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('y') => {
                    doc.paste(PasteMode::Replace);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('/') | KeyCode::Char('_') => {
                    doc.undo();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('j') if single => EditKeyOutcome::Submitted,
                KeyCode::Char('g') => {
                    if single {
                        EditKeyOutcome::Cancelled
                    } else {
                        self.exit_insert();
                        EditKeyOutcome::Consumed
                    }
                }
                _ => EditKeyOutcome::Unhandled,
            };
        }

        if alt && !ctrl {
            return match key.code {
                KeyCode::Char('f') => {
                    doc.move_word_forward(shift, false);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('b') => {
                    doc.move_word_backward(shift, false);
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('d') => {
                    doc.delete_word_forward();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Backspace => {
                    doc.delete_word_backward();
                    EditKeyOutcome::Consumed
                }
                KeyCode::Char('y') => {
                    doc.yank_pop();
                    EditKeyOutcome::Consumed
                }
                _ => EditKeyOutcome::Unhandled,
            };
        }

        match key.code {
            KeyCode::Esc => {
                self.exit_insert();
                EditKeyOutcome::Consumed
            }
            KeyCode::Char(c) => {
                doc.insert_char(c);
                if let Some(rec) = &mut self.recording_insert {
                    rec.ops.push(InsertOp::Char(c));
                }
                EditKeyOutcome::Consumed
            }
            KeyCode::Enter => {
                if single {
                    EditKeyOutcome::Submitted
                } else {
                    doc.insert_newline();
                    if let Some(rec) = &mut self.recording_insert {
                        rec.ops.push(InsertOp::Newline);
                    }
                    EditKeyOutcome::Consumed
                }
            }
            KeyCode::Backspace => {
                doc.backspace();
                if let Some(rec) = &mut self.recording_insert {
                    rec.ops.push(InsertOp::Backspace);
                }
                EditKeyOutcome::Consumed
            }
            KeyCode::Delete => {
                doc.delete_forward();
                if let Some(rec) = &mut self.recording_insert {
                    rec.ops.push(InsertOp::DeleteForward);
                }
                EditKeyOutcome::Consumed
            }
            KeyCode::Tab => {
                if single {
                    EditKeyOutcome::Unhandled
                } else {
                    doc.insert_str("    ");
                    if let Some(rec) = &mut self.recording_insert {
                        rec.ops.push(InsertOp::Tab);
                    }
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
            KeyCode::Up if !single => {
                doc.move_up(1, shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Down if !single => {
                doc.move_down(1, shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Home => {
                doc.move_line_start(shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::End => {
                doc.move_line_end(shift);
                EditKeyOutcome::Consumed
            }
            _ => EditKeyOutcome::Unhandled,
        }
    }

    fn exit_insert(&mut self) {
        self.mode = MeowMode::Normal;
        self.expand_kind = None;
        self.negative_arg = false;
        self.digit_arg = None;
        if let Some(session) = self.recording_insert.take() {
            self.last_repeat = Some(RepeatAction::InsertSession(session));
        }
    }

    fn enter_insert(&mut self, entry: InsertEntry) {
        self.mode = MeowMode::Insert;
        self.expand_kind = None;
        self.negative_arg = false;
        self.digit_arg = None;
        self.recording_insert = Some(InsertSession {
            entry,
            ops: Vec::new(),
        });
    }

    fn handle_find_char_pending(
        &mut self,
        key: KeyStroke,
        doc: &mut TextDocument,
        till: bool,
        backward: bool,
    ) -> EditKeyOutcome {
        self.mode = MeowMode::Normal;
        if key.code == KeyCode::Esc || (key.mods.ctrl && key.code == KeyCode::Char('g')) {
            return EditKeyOutcome::Consumed;
        }
        if !key.mods.ctrl && !key.mods.alt
            && let KeyCode::Char(c) = key.code
        {
            self.exec_find_char(doc, c, till, backward, true);
        }
        EditKeyOutcome::Consumed
    }

    fn handle_thing_pending(
        &mut self,
        key: KeyStroke,
        doc: &mut TextDocument,
        mode: ThingMode,
    ) -> EditKeyOutcome {
        self.mode = MeowMode::Normal;
        if key.code == KeyCode::Esc || (key.mods.ctrl && key.code == KeyCode::Char('g')) {
            return EditKeyOutcome::Consumed;
        }
        if !key.mods.ctrl && !key.mods.alt
            && let KeyCode::Char(c) = key.code
            && let Some(&spec) = self.config.things.get(&c)
        {
            self.exec_thing(doc, mode, spec);
        }
        EditKeyOutcome::Consumed
    }

    fn handle_visit_prompt(
        &mut self,
        key: KeyStroke,
        doc: &mut TextDocument,
        mut query: String,
    ) -> EditKeyOutcome {
        if key.code == KeyCode::Esc || (key.mods.ctrl && key.code == KeyCode::Char('g')) {
            self.mode = MeowMode::Normal;
            return EditKeyOutcome::Consumed;
        }
        if key.code == KeyCode::Enter || (key.mods.ctrl && key.code == KeyCode::Char('j')) {
            self.mode = MeowMode::Normal;
            if !query.is_empty() {
                let backward = self.take_negative();
                self.search_query = Some(query.clone());
                self.search_exact = false;
                self.exec_search(doc, backward, 1);
            }
            return EditKeyOutcome::Consumed;
        }
        if key.code == KeyCode::Backspace {
            query.pop();
            self.mode = MeowMode::VisitPrompt { query };
            return EditKeyOutcome::Consumed;
        }
        if !key.mods.ctrl && !key.mods.alt
            && let KeyCode::Char(c) = key.code
        {
            query.push(c);
            self.mode = MeowMode::VisitPrompt { query };
            return EditKeyOutcome::Consumed;
        }
        EditKeyOutcome::Consumed
    }

    fn handle_goto_line(
        &mut self,
        key: KeyStroke,
        doc: &mut TextDocument,
        mut digits: String,
    ) -> EditKeyOutcome {
        if key.code == KeyCode::Esc || (key.mods.ctrl && key.code == KeyCode::Char('g')) {
            self.mode = MeowMode::Normal;
            return EditKeyOutcome::Consumed;
        }
        if key.code == KeyCode::Enter || (key.mods.ctrl && key.code == KeyCode::Char('j')) {
            self.mode = MeowMode::Normal;
            if let Ok(line_num) = digits.parse::<usize>() {
                self.jump_to_1based_line(doc, line_num);
            }
            return EditKeyOutcome::Consumed;
        }
        if key.code == KeyCode::Backspace {
            digits.pop();
            self.mode = MeowMode::GotoLine { digits };
            return EditKeyOutcome::Consumed;
        }
        if !key.mods.ctrl && !key.mods.alt
            && let KeyCode::Char(c) = key.code
            && c.is_ascii_digit()
        {
            digits.push(c);
            self.mode = MeowMode::GotoLine { digits };
            return EditKeyOutcome::Consumed;
        }
        EditKeyOutcome::Consumed
    }

    fn handle_normal(&mut self, key: KeyStroke, doc: &mut TextDocument, single: bool) -> EditKeyOutcome {
        // Modifier shortcuts: allow C-g cancel, C-j submit in single-line, C-d/C-u page scroll in multi-line;
        // bubble everything else (Alt-h/j/k/l, Ctrl-s, Ctrl-q, Ctrl-RET, Alt-S, etc.) cleanly to Shell!
        if key.mods.ctrl || key.mods.alt || key.mods.super_key {
            if key.mods.ctrl && !key.mods.alt {
                match key.code {
                    KeyCode::Char('g') => {
                        self.clear_selection_and_args(doc);
                        return if single {
                            EditKeyOutcome::Cancelled
                        } else {
                            EditKeyOutcome::Consumed
                        };
                    }
                    KeyCode::Char('j') if single => return EditKeyOutcome::Submitted,
                    KeyCode::Char('d') if !single => {
                        self.clear_expand();
                        doc.move_down(15, false);
                        return EditKeyOutcome::Consumed;
                    }
                    KeyCode::Char('u') if !single => {
                        self.clear_expand();
                        doc.move_up(15, false);
                        return EditKeyOutcome::Consumed;
                    }
                    KeyCode::Char('/') | KeyCode::Char('_') => {
                        self.clear_expand();
                        doc.undo();
                        return EditKeyOutcome::Consumed;
                    }
                    _ => {}
                }
            }
            return EditKeyOutcome::Unhandled;
        }

        match key.code {
            KeyCode::Esc => {
                if self.negative_arg
                    || self.digit_arg.is_some()
                    || self.expand_kind.is_some()
                    || !doc.selections().primary().is_empty()
                {
                    self.clear_selection_and_args(doc);
                    EditKeyOutcome::Consumed
                } else if single {
                    EditKeyOutcome::Cancelled
                } else {
                    EditKeyOutcome::Consumed
                }
            }
            KeyCode::Enter if single => EditKeyOutcome::Submitted,
            KeyCode::Left => {
                self.clear_expand();
                let count = self.take_count();
                for _ in 0..count {
                    doc.move_left(key.mods.shift);
                }
                EditKeyOutcome::Consumed
            }
            KeyCode::Right => {
                self.clear_expand();
                let count = self.take_count();
                for _ in 0..count {
                    doc.move_right(key.mods.shift);
                }
                EditKeyOutcome::Consumed
            }
            KeyCode::Down if !single => {
                self.clear_expand();
                let count = self.take_count();
                doc.move_down(count, key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Up if !single => {
                self.clear_expand();
                let count = self.take_count();
                doc.move_up(count, key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Home => {
                self.clear_expand();
                doc.move_line_start(key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::End => {
                self.clear_expand();
                doc.move_line_end(key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::PageUp if !single => {
                self.clear_expand();
                doc.move_up(15, key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::PageDown if !single => {
                self.clear_expand();
                doc.move_down(15, key.mods.shift);
                EditKeyOutcome::Consumed
            }
            KeyCode::Char(c) => {
                if let Some(&cmd) = self.config.normal_keys.get(&c) {
                    self.dispatch_command(cmd, doc, single, true)
                } else {
                    // Unbound keys (`Space` Shell Leader, `:`, `?`, `/`, etc.) bubble cleanly to Shell!
                    EditKeyOutcome::Unhandled
                }
            }
            _ => EditKeyOutcome::Unhandled,
        }
    }

    fn dispatch_command(
        &mut self,
        cmd: MeowCommand,
        doc: &mut TextDocument,
        single: bool,
        record_repeat: bool,
    ) -> EditKeyOutcome {
        use MeowCommand::*;

        // Handle prefix argument accumulators without consuming them
        match cmd {
            NegativeArgument => {
                self.negative_arg = !self.negative_arg;
                return EditKeyOutcome::Consumed;
            }
            Expand(digit) => {
                if self.expand_kind.is_some() {
                    let targets = self.compute_expand_targets(doc);
                    let idx = if digit == 0 { 9 } else { (digit - 1) as usize };
                    if let Some(target) = targets.get(idx) {
                        self.push_history(doc);
                        doc.selections_mut().set_single(target.selection);
                    }
                    self.negative_arg = false;
                    self.digit_arg = None;
                    return EditKeyOutcome::Consumed;
                }
                // No expandable selection active -> accumulate numeric prefix argument
                let cur = self.digit_arg.unwrap_or(0);
                let next = cur.saturating_mul(10).saturating_add(digit as usize);
                self.digit_arg = Some(next.min(9999));
                return EditKeyOutcome::Consumed;
            }
            Repeat => {
                self.exec_repeat(doc, single);
                return EditKeyOutcome::Consumed;
            }
            _ => {}
        }

        let negative = self.take_negative();
        let explicit_count = self.digit_arg.take();
        let count = explicit_count.unwrap_or(1).max(1);

        let mut repeatable = false;

        let outcome = match cmd {
            Left => {
                self.clear_expand();
                for _ in 0..count {
                    if negative {
                        doc.move_right(false);
                    } else {
                        doc.move_left(false);
                    }
                }
                EditKeyOutcome::Consumed
            }
            Right => {
                self.clear_expand();
                for _ in 0..count {
                    if negative {
                        doc.move_left(false);
                    } else {
                        doc.move_right(false);
                    }
                }
                EditKeyOutcome::Consumed
            }
            Next => {
                if single {
                    return EditKeyOutcome::Unhandled;
                }
                self.clear_expand();
                if negative {
                    doc.move_up(count, false);
                } else {
                    doc.move_down(count, false);
                }
                EditKeyOutcome::Consumed
            }
            Prev => {
                if single {
                    return EditKeyOutcome::Unhandled;
                }
                self.clear_expand();
                if negative {
                    doc.move_down(count, false);
                } else {
                    doc.move_up(count, false);
                }
                EditKeyOutcome::Consumed
            }
            LeftExpand => {
                self.push_history(doc);
                self.expand_kind = None;
                for _ in 0..count {
                    if negative {
                        doc.move_right(true);
                    } else {
                        doc.move_left(true);
                    }
                }
                EditKeyOutcome::Consumed
            }
            RightExpand => {
                self.push_history(doc);
                self.expand_kind = None;
                for _ in 0..count {
                    if negative {
                        doc.move_left(true);
                    } else {
                        doc.move_right(true);
                    }
                }
                EditKeyOutcome::Consumed
            }
            NextExpand => {
                if single {
                    return EditKeyOutcome::Unhandled;
                }
                self.push_history(doc);
                if negative {
                    doc.move_up(count, true);
                } else {
                    doc.move_down(count, true);
                }
                self.expand_kind = Some(ExpandKind::Line);
                EditKeyOutcome::Consumed
            }
            PrevExpand => {
                if single {
                    return EditKeyOutcome::Unhandled;
                }
                self.push_history(doc);
                if negative {
                    doc.move_down(count, true);
                } else {
                    doc.move_up(count, true);
                }
                self.expand_kind = Some(ExpandKind::Line);
                EditKeyOutcome::Consumed
            }
            MarkWord => {
                self.exec_mark_token(doc, TokenKind::Word, negative);
                EditKeyOutcome::Consumed
            }
            MarkSymbol => {
                self.exec_mark_token(doc, TokenKind::Symbol, negative);
                EditKeyOutcome::Consumed
            }
            NextWord => {
                self.exec_step_token(doc, TokenKind::Word, negative, count);
                EditKeyOutcome::Consumed
            }
            NextSymbol => {
                self.exec_step_token(doc, TokenKind::Symbol, negative, count);
                EditKeyOutcome::Consumed
            }
            BackWord => {
                self.exec_step_token(doc, TokenKind::Word, !negative, count);
                EditKeyOutcome::Consumed
            }
            BackSymbol => {
                self.exec_step_token(doc, TokenKind::Symbol, !negative, count);
                EditKeyOutcome::Consumed
            }
            Line | LineExpand => {
                self.exec_select_line(doc, negative, count);
                EditKeyOutcome::Consumed
            }
            GotoLine => {
                if single {
                    return EditKeyOutcome::Consumed;
                }
                self.clear_expand();
                if let Some(target_line) = explicit_count {
                    self.jump_to_1based_line(doc, target_line);
                } else {
                    self.mode = MeowMode::GotoLine {
                        digits: String::new(),
                    };
                }
                EditKeyOutcome::Consumed
            }
            Join => {
                self.exec_join(doc, negative);
                EditKeyOutcome::Consumed
            }
            Block => {
                self.exec_block(doc, negative, count);
                EditKeyOutcome::Consumed
            }
            ToBlock => {
                self.exec_to_block(doc, negative);
                EditKeyOutcome::Consumed
            }
            Find => {
                self.mode = MeowMode::FindChar {
                    till: false,
                    backward: negative,
                };
                EditKeyOutcome::Consumed
            }
            Till => {
                self.mode = MeowMode::FindChar {
                    till: true,
                    backward: negative,
                };
                EditKeyOutcome::Consumed
            }
            Search => {
                self.exec_search(doc, negative, count);
                EditKeyOutcome::Consumed
            }
            Visit => {
                let selected = doc.primary_selected_text();
                if !selected.is_empty() {
                    self.search_query = Some(selected);
                    self.search_exact = true;
                    self.exec_search(doc, negative, count);
                } else {
                    self.negative_arg = negative;
                    self.mode = MeowMode::VisitPrompt {
                        query: String::new(),
                    };
                }
                EditKeyOutcome::Consumed
            }
            InnerOfThing => {
                self.mode = MeowMode::ThingSelect {
                    mode: ThingMode::Inner,
                };
                EditKeyOutcome::Consumed
            }
            BoundsOfThing => {
                self.mode = MeowMode::ThingSelect {
                    mode: ThingMode::Bounds,
                };
                EditKeyOutcome::Consumed
            }
            BeginningOfThing => {
                self.mode = MeowMode::ThingSelect {
                    mode: ThingMode::Beginning,
                };
                EditKeyOutcome::Consumed
            }
            EndOfThing => {
                self.mode = MeowMode::ThingSelect {
                    mode: ThingMode::End,
                };
                EditKeyOutcome::Consumed
            }
            Reverse => {
                doc.flip_selections();
                EditKeyOutcome::Consumed
            }
            CancelSelection => {
                self.clear_selection_and_args(doc);
                EditKeyOutcome::Consumed
            }
            PopSelection => {
                if let Some(prev) = self.selection_history.pop() {
                    let max = doc.len_chars();
                    let clamped = Selection::new(prev.selection.anchor.min(max), prev.selection.head.min(max));
                    doc.selections_mut().set_single(clamped);
                    self.expand_kind = prev.expand_kind;
                } else {
                    doc.collapse_selections();
                    self.expand_kind = None;
                }
                EditKeyOutcome::Consumed
            }
            Insert => {
                doc.selections_mut()
                    .transform(|s| Selection::point(s.start()));
                self.enter_insert(InsertEntry::Insert);
                EditKeyOutcome::Consumed
            }
            Append => {
                let target = self.append_point(doc);
                doc.selections_mut().set_single(Selection::point(target));
                self.enter_insert(InsertEntry::Append);
                EditKeyOutcome::Consumed
            }
            OpenBelow => {
                if single {
                    let target = self.append_point(doc);
                    doc.selections_mut().set_single(Selection::point(target));
                    self.enter_insert(InsertEntry::Append);
                } else {
                    doc.open_line_indented(false);
                    self.enter_insert(InsertEntry::OpenBelow);
                }
                EditKeyOutcome::Consumed
            }
            OpenAbove => {
                if single {
                    doc.selections_mut()
                        .transform(|s| Selection::point(s.start()));
                    self.enter_insert(InsertEntry::Insert);
                } else {
                    doc.open_line_indented(true);
                    self.enter_insert(InsertEntry::OpenAbove);
                }
                EditKeyOutcome::Consumed
            }
            Change => {
                doc.delete_selections_no_kill(true);
                self.enter_insert(InsertEntry::Change);
                EditKeyOutcome::Consumed
            }
            Delete => {
                for _ in 0..count {
                    doc.delete_selections_no_kill(true);
                }
                self.clear_expand();
                repeatable = true;
                EditKeyOutcome::Consumed
            }
            BackwardDelete => {
                for _ in 0..count {
                    doc.delete_backward_no_kill();
                }
                self.clear_expand();
                repeatable = true;
                EditKeyOutcome::Consumed
            }
            Kill => {
                for _ in 0..count {
                    if doc.selections().primary().is_empty() {
                        doc.kill_to_line_end();
                    } else {
                        doc.delete_selections_to_kill_ring(false);
                    }
                }
                self.clear_expand();
                repeatable = true;
                EditKeyOutcome::Consumed
            }
            Save => {
                doc.yank_selections();
                doc.collapse_selections();
                self.clear_expand();
                EditKeyOutcome::Consumed
            }
            Yank => {
                for _ in 0..count {
                    doc.paste(PasteMode::Before);
                }
                self.clear_expand();
                repeatable = true;
                EditKeyOutcome::Consumed
            }
            YankPop => {
                doc.yank_pop();
                self.clear_expand();
                EditKeyOutcome::Consumed
            }
            Replace => {
                doc.replace_selections_with_kill_ring();
                self.clear_expand();
                repeatable = true;
                EditKeyOutcome::Consumed
            }
            Undo => {
                for _ in 0..count {
                    doc.undo();
                }
                self.clear_expand();
                EditKeyOutcome::Consumed
            }
            Redo => {
                for _ in 0..count {
                    doc.redo();
                }
                self.clear_expand();
                EditKeyOutcome::Consumed
            }
            Grab => {
                self.exec_grab(doc);
                EditKeyOutcome::Consumed
            }
            SyncGrab => {
                doc.sync_secondary_from_primary();
                self.clear_expand();
                repeatable = true;
                EditKeyOutcome::Consumed
            }
            SwapGrab => {
                doc.swap_primary_and_secondary();
                self.clear_expand();
                repeatable = true;
                EditKeyOutcome::Consumed
            }
            Quit => {
                if !doc.selections().primary().is_empty() || self.expand_kind.is_some() {
                    self.clear_selection_and_args(doc);
                    EditKeyOutcome::Consumed
                } else {
                    EditKeyOutcome::Unhandled
                }
            }
            Ignore => EditKeyOutcome::Consumed,
            Expand(_) | NegativeArgument | Repeat => unreachable!(),
        };

        if record_repeat && repeatable {
            self.last_repeat = Some(RepeatAction::Command {
                cmd,
                negative,
                count,
            });
        }
        outcome
    }

    fn exec_repeat(&mut self, doc: &mut TextDocument, single: bool) {
        let Some(action) = self.last_repeat.clone() else {
            return;
        };
        match action {
            RepeatAction::Command {
                cmd,
                negative,
                count,
            } => {
                self.negative_arg = negative;
                self.digit_arg = if count > 1 { Some(count) } else { None };
                let _ = self.dispatch_command(cmd, doc, single, false);
            }
            RepeatAction::InsertSession(session) => {
                match session.entry {
                    InsertEntry::Insert => {
                        doc.selections_mut()
                            .transform(|s| Selection::point(s.start()));
                    }
                    InsertEntry::Append => {
                        let target = self.append_point(doc);
                        doc.selections_mut().set_single(Selection::point(target));
                    }
                    InsertEntry::Change => {
                        doc.delete_selections_no_kill(true);
                    }
                    InsertEntry::OpenBelow => {
                        if !single {
                            doc.open_line_indented(false);
                        }
                    }
                    InsertEntry::OpenAbove => {
                        if !single {
                            doc.open_line_indented(true);
                        }
                    }
                }
                for op in &session.ops {
                    match op {
                        InsertOp::Char(c) => doc.insert_char(*c),
                        InsertOp::Newline if !single => doc.insert_newline(),
                        InsertOp::Newline => {}
                        InsertOp::Backspace => doc.backspace(),
                        InsertOp::DeleteForward => doc.delete_forward(),
                        InsertOp::Tab if !single => doc.insert_str("    "),
                        InsertOp::Tab => {}
                    }
                }
                self.clear_expand();
            }
        }
    }

    fn append_point(&self, doc: &TextDocument) -> usize {
        let sel = doc.selections().primary();
        let len = doc.len_chars();
        if !sel.is_empty() {
            let end = sel.end();
            // When appending after a full-line selection that ends with '\n', stay at EOL before '\n'.
            if end > sel.start() && end <= len && doc.rope().char(end - 1) == '\n' {
                end - 1
            } else {
                end
            }
        } else {
            let (line, _) = doc.char_to_line_col(sel.head);
            let line_end_no_nl = doc.rope().line_to_char(line) + doc.line_len_chars_no_nl(line);
            (sel.head + 1).min(line_end_no_nl)
        }
    }

    fn take_negative(&mut self) -> bool {
        let n = self.negative_arg;
        self.negative_arg = false;
        n
    }

    fn take_count(&mut self) -> usize {
        self.digit_arg.take().unwrap_or(1).max(1)
    }

    fn clear_expand(&mut self) {
        self.expand_kind = None;
    }

    fn clear_selection_and_args(&mut self, doc: &mut TextDocument) {
        doc.collapse_selections();
        self.expand_kind = None;
        self.negative_arg = false;
        self.digit_arg = None;
    }

    fn push_history(&mut self, doc: &TextDocument) {
        let entry = SelectionHistoryEntry {
            selection: doc.selections().primary(),
            expand_kind: self.expand_kind.clone(),
        };
        if self.selection_history.last().is_some_and(|e| {
            e.selection == entry.selection && e.expand_kind == entry.expand_kind
        }) {
            return;
        }
        self.selection_history.push(entry);
        if self.selection_history.len() > 64 {
            self.selection_history.remove(0);
        }
    }

    fn jump_to_1based_line(&mut self, doc: &mut TextDocument, line_1based: usize) {
        self.push_history(doc);
        let idx = line_1based.saturating_sub(1);
        let pos = doc.line_col_to_char(idx, 0);
        doc.selections_mut().set_single(Selection::point(pos));
        self.clear_expand();
    }

    fn exec_mark_token(&mut self, doc: &mut TextDocument, kind: TokenKind, backward: bool) {
        let Some((s, e)) = find_token_around(doc, doc.selections().primary().head, kind, backward)
        else {
            return;
        };
        self.push_history(doc);
        let sel = if backward {
            Selection::new(e, s)
        } else {
            Selection::new(s, e)
        };
        doc.selections_mut().set_single(sel);
        let text = doc.rope().slice(s..e).to_string();
        if !text.is_empty() {
            self.search_query = Some(text);
            self.search_exact = true;
        }
        self.expand_kind = Some(match kind {
            TokenKind::Word => ExpandKind::Word,
            TokenKind::Symbol => ExpandKind::Symbol,
        });
    }

    fn exec_step_token(
        &mut self,
        doc: &mut TextDocument,
        kind: TokenKind,
        backward: bool,
        count: usize,
    ) {
        let anchor = doc.selections().primary().head;
        let mut head = anchor;
        let mut moved = false;
        for _ in 0..count {
            let next = if backward {
                prev_token_start(doc, head, kind)
            } else {
                next_token_end(doc, head, kind)
            };
            if let Some(pos) = next {
                head = pos;
                moved = true;
            } else {
                break;
            }
        }
        if moved {
            self.push_history(doc);
            doc.selections_mut().set_single(Selection::new(anchor, head));
            self.expand_kind = Some(match kind {
                TokenKind::Word => ExpandKind::Word,
                TokenKind::Symbol => ExpandKind::Symbol,
            });
        }
    }

    fn exec_select_line(&mut self, doc: &mut TextDocument, backward: bool, count: usize) {
        let max_line = doc.len_lines().saturating_sub(1);
        let sel = doc.selections().primary();
        let already_line = self.expand_kind == Some(ExpandKind::Line) && !sel.is_empty();

        self.push_history(doc);
        if already_line {
            let (first_line, last_line) = covered_line_range(doc, sel);
            let fwd = sel.head >= sel.anchor;
            let new_sel = if backward || !fwd {
                let target_first = first_line.saturating_sub(count);
                let end_char = line_end_with_opt_nl(doc, last_line);
                let start_char = doc.rope().line_to_char(target_first);
                Selection::new(end_char, start_char)
            } else {
                let target_last = (last_line + count).min(max_line);
                let start_char = doc.rope().line_to_char(first_line);
                let end_char = line_end_with_opt_nl(doc, target_last);
                Selection::new(start_char, end_char)
            };
            doc.selections_mut().set_single(new_sel);
        } else {
            let (cur_line, _) = doc.char_to_line_col(sel.head);
            let new_sel = if backward {
                let first = cur_line.saturating_sub(count.saturating_sub(1));
                let start_char = doc.rope().line_to_char(first);
                let end_char = line_end_with_opt_nl(doc, cur_line);
                Selection::new(end_char, start_char)
            } else {
                let last = (cur_line + count.saturating_sub(1)).min(max_line);
                let start_char = doc.rope().line_to_char(cur_line);
                let end_char = line_end_with_opt_nl(doc, last);
                Selection::new(start_char, end_char)
            };
            doc.selections_mut().set_single(new_sel);
        }
        self.expand_kind = Some(ExpandKind::Line);
    }

    fn exec_join(&mut self, doc: &mut TextDocument, backward: bool) {
        let (line, _) = doc.char_to_line_col(doc.selections().primary().head);
        let max_line = doc.len_lines().saturating_sub(1);
        self.push_history(doc);
        if backward {
            // `- m`: select from current line end forward to next line's first non-whitespace
            let cur_end = doc.rope().line_to_char(line) + doc.line_len_chars_no_nl(line);
            if line < max_line {
                let next_indent = line_first_non_ws_char(doc, line + 1);
                doc.selections_mut()
                    .set_single(Selection::new(cur_end, next_indent));
            } else {
                doc.selections_mut().set_single(Selection::point(cur_end));
            }
        } else if line > 0 {
            let cur_indent = line_first_non_ws_char(doc, line);
            let prev_end = doc.rope().line_to_char(line - 1) + doc.line_len_chars_no_nl(line - 1);
            doc.selections_mut()
                .set_single(Selection::new(cur_indent, prev_end));
        } else {
            let head = doc.selections().primary().head;
            let cur_indent = line_first_non_ws_char(doc, 0);
            doc.selections_mut()
                .set_single(Selection::new(head, cur_indent));
        }
        self.clear_expand();
    }

    fn exec_find_char(
        &mut self,
        doc: &mut TextDocument,
        target: char,
        till: bool,
        backward: bool,
        push_hist: bool,
    ) {
        let sel = doc.selections().primary();
        let anchor = sel.head;
        if let Some((new_head, _)) = find_char_step(doc, anchor, target, till, backward, true) {
            if push_hist {
                self.push_history(doc);
            }
            doc.selections_mut()
                .set_single(Selection::new(anchor, new_head));
            self.expand_kind = Some(ExpandKind::Find { ch: target, till });
        }
    }

    fn exec_search(&mut self, doc: &mut TextDocument, backward: bool, count: usize) {
        // If no search query yet, prime it from the current primary selection (or word under cursor).
        if self.search_query.is_none() {
            let selected = doc.primary_selected_text();
            if !selected.is_empty() {
                self.search_query = Some(selected);
                self.search_exact = true;
            } else if let Some((s, e)) =
                find_token_around(doc, doc.selections().primary().head, TokenKind::Symbol, false)
            {
                self.search_query = Some(doc.rope().slice(s..e).to_string());
                self.search_exact = true;
            }
        }
        let Some(query) = self.search_query.clone() else {
            return;
        };
        if query.is_empty() {
            return;
        }
        let exact = self.search_exact;
        let mut cur_sel = doc.selections().primary();
        let mut found_range: Option<(usize, usize)> = None;
        for _ in 0..count {
            let start_pos = if backward {
                cur_sel.start()
            } else {
                cur_sel.end()
            };
            if let Some((ms, me)) = find_pattern_in_doc(doc, &query, exact, start_pos, backward, true)
            {
                cur_sel = if backward {
                    Selection::new(me, ms)
                } else {
                    Selection::new(ms, me)
                };
                found_range = Some((ms, me));
            } else {
                break;
            }
        }
        if found_range.is_some() {
            self.push_history(doc);
            doc.selections_mut().set_single(cur_sel);
            self.expand_kind = Some(ExpandKind::Visit { query, exact });
        }
    }

    fn exec_block(&mut self, doc: &mut TextDocument, backward: bool, count: usize) {
        let sel = doc.selections().primary();
        let mut bounds = if self.expand_kind == Some(ExpandKind::Block) && !sel.is_empty() {
            Some((sel.start(), sel.end()))
        } else {
            None
        };
        let mut result: Option<(usize, usize)> = None;
        for _ in 0..count {
            let next = if let Some((s, e)) = bounds {
                find_enclosing_block(doc, s, Some((s, e)))
            } else {
                find_enclosing_block(doc, sel.head, None)
            };
            if let Some((l, r)) = next {
                bounds = Some((l, r + 1));
                result = Some((l, r + 1));
            } else {
                break;
            }
        }
        if let Some((s, e)) = result {
            self.push_history(doc);
            let new_sel = if backward {
                Selection::new(e, s)
            } else {
                Selection::new(s, e)
            };
            doc.selections_mut().set_single(new_sel);
            self.expand_kind = Some(ExpandKind::Block);
        }
    }

    fn exec_to_block(&mut self, doc: &mut TextDocument, backward: bool) {
        let head = doc.selections().primary().head;
        let Some((l, r)) = find_enclosing_block(doc, head, None) else {
            return;
        };
        self.push_history(doc);
        let new_sel = if backward {
            Selection::new(head, l)
        } else {
            Selection::new(head, (r + 1).min(doc.len_chars()))
        };
        doc.selections_mut().set_single(new_sel);
        self.expand_kind = Some(ExpandKind::Block);
    }

    fn exec_thing(&mut self, doc: &mut TextDocument, mode: ThingMode, spec: ThingSpec) {
        let head = doc.selections().primary().head;
        let Some((inner, bounds)) = resolve_thing_bounds(doc, head, spec) else {
            return;
        };
        self.push_history(doc);
        let new_sel = match mode {
            ThingMode::Inner => Selection::new(inner.0, inner.1),
            ThingMode::Bounds => Selection::new(bounds.0, bounds.1),
            ThingMode::Beginning => {
                let target = if head > inner.0 { inner.0 } else { bounds.0 };
                Selection::new(head, target)
            }
            ThingMode::End => {
                let target = if spec == ThingSpec::Line {
                    let (ln, _) = doc.char_to_line_col(head);
                    doc.rope().line_to_char(ln) + doc.line_len_chars_no_nl(ln)
                } else if head < inner.1 {
                    inner.1
                } else {
                    bounds.1
                };
                Selection::new(head, target)
            }
        };
        doc.selections_mut().set_single(new_sel);
        self.expand_kind = match spec {
            ThingSpec::Word => Some(ExpandKind::Word),
            ThingSpec::Symbol => Some(ExpandKind::Symbol),
            ThingSpec::Line => Some(ExpandKind::Line),
            ThingSpec::Pair(_, _) => Some(ExpandKind::Block),
            _ => None,
        };
    }

    fn exec_grab(&mut self, doc: &mut TextDocument) {
        let pri = doc.selections().primary();
        if !pri.is_empty() {
            if doc.secondary_selection() == Some(pri) {
                doc.set_secondary_selection(None);
            } else {
                doc.set_secondary_selection(Some(pri));
                doc.collapse_selections();
                self.clear_expand();
            }
        } else if doc.secondary_selection().is_some() {
            doc.set_secondary_selection(None);
        } else {
            // Grab current line when no selection & no existing grab
            let (line, _) = doc.char_to_line_col(pri.head);
            let s = doc.rope().line_to_char(line);
            let e = s + doc.line_len_chars_no_nl(line);
            if s < e {
                doc.set_secondary_selection(Some(Selection::new(s, e)));
            }
        }
    }

    fn compute_expand_targets(&self, doc: &TextDocument) -> Vec<ExpandTarget> {
        let limit = self.config.expand_hint_limit.min(10);
        if limit == 0 {
            return Vec::new();
        }
        let Some(ref kind) = self.expand_kind else {
            return Vec::new();
        };
        let sel = doc.selections().primary();
        let forward = sel.head >= sel.anchor;
        let mut out = Vec::new();

        match kind {
            ExpandKind::Word if self.config.expand_hints_for_word && !sel.is_empty() => {
                collect_token_targets(doc, sel, TokenKind::Word, forward, limit, &mut out);
            }
            ExpandKind::Symbol if self.config.expand_hints_for_symbol && !sel.is_empty() => {
                collect_token_targets(doc, sel, TokenKind::Symbol, forward, limit, &mut out);
            }
            ExpandKind::Line if self.config.expand_hints_for_line => {
                let (first_line, last_line) = covered_line_range(doc, sel);
                let max_line = doc.len_lines().saturating_sub(1);
                if forward {
                    for step in 1..=limit {
                        let target_line = last_line + step;
                        if target_line > max_line {
                            break;
                        }
                        let start_char = doc.rope().line_to_char(first_line);
                        let end_char = line_end_with_opt_nl(doc, target_line);
                        let hint_pos = doc.rope().line_to_char(target_line);
                        out.push(ExpandTarget {
                            selection: Selection::new(start_char, end_char),
                            hint_pos,
                        });
                    }
                } else {
                    for step in 1..=limit {
                        if first_line < step {
                            break;
                        }
                        let target_line = first_line - step;
                        let start_char = doc.rope().line_to_char(target_line);
                        let end_char = line_end_with_opt_nl(doc, last_line);
                        out.push(ExpandTarget {
                            selection: Selection::new(end_char, start_char),
                            hint_pos: start_char,
                        });
                    }
                }
            }
            ExpandKind::Find { ch, till }
                if self.config.expand_hints_for_find && !sel.is_empty() =>
            {
                let mut cur = sel.head;
                for _ in 0..limit {
                    let Some((next_head, match_pos)) =
                        find_char_step(doc, cur, *ch, *till, !forward, false)
                    else {
                        break;
                    };
                    out.push(ExpandTarget {
                        selection: Selection::new(sel.anchor, next_head),
                        hint_pos: match_pos,
                    });
                    cur = next_head;
                }
            }
            ExpandKind::Visit { query, exact }
                if self.config.expand_hints_for_visit && !query.is_empty() =>
            {
                let mut cur_sel = sel;
                for _ in 0..limit {
                    let from = if forward {
                        cur_sel.end()
                    } else {
                        cur_sel.start()
                    };
                    let Some((ms, me)) =
                        find_pattern_in_doc(doc, query, *exact, from, !forward, false)
                    else {
                        break;
                    };
                    let next_sel = if forward {
                        Selection::new(ms, me)
                    } else {
                        Selection::new(me, ms)
                    };
                    out.push(ExpandTarget {
                        selection: next_sel,
                        hint_pos: ms,
                    });
                    cur_sel = next_sel;
                }
            }
            ExpandKind::Block if self.config.expand_hints_for_block && !sel.is_empty() => {
                let mut cur = (sel.start(), sel.end());
                for _ in 0..limit {
                    let Some((l, r)) = find_enclosing_block(doc, cur.0, Some(cur)) else {
                        break;
                    };
                    let next = (l, r + 1);
                    let next_sel = if forward {
                        Selection::new(next.0, next.1)
                    } else {
                        Selection::new(next.1, next.0)
                    };
                    let hint_pos = if forward { r } else { l };
                    out.push(ExpandTarget {
                        selection: next_sel,
                        hint_pos,
                    });
                    cur = next;
                }
            }
            _ => {}
        }

        out
    }
}

fn hint_label_for_index(idx: usize) -> char {
    match idx {
        0..=8 => char::from(b'1' + idx as u8),
        _ => '0',
    }
}

fn is_token_char(c: char, kind: TokenKind) -> bool {
    match kind {
        TokenKind::Word => c.is_alphanumeric(),
        TokenKind::Symbol => c.is_alphanumeric() || c == '_' || c == '-',
    }
}

fn next_token_end(doc: &TextDocument, from: usize, kind: TokenKind) -> Option<usize> {
    let len = doc.len_chars();
    let mut i = from.min(len);
    while i < len && !is_token_char(doc.rope().char(i), kind) {
        i += 1;
    }
    if i >= len {
        return None;
    }
    while i < len && is_token_char(doc.rope().char(i), kind) {
        i += 1;
    }
    (i > from).then_some(i)
}

fn prev_token_start(doc: &TextDocument, from: usize, kind: TokenKind) -> Option<usize> {
    let mut i = from.min(doc.len_chars());
    while i > 0 && !is_token_char(doc.rope().char(i - 1), kind) {
        i -= 1;
    }
    if i == 0 {
        return None;
    }
    while i > 0 && is_token_char(doc.rope().char(i - 1), kind) {
        i -= 1;
    }
    (i < from).then_some(i)
}

fn find_token_around(
    doc: &TextDocument,
    pos: usize,
    kind: TokenKind,
    backward: bool,
) -> Option<(usize, usize)> {
    let len = doc.len_chars();
    if len == 0 {
        return None;
    }
    let anchor = if pos < len && is_token_char(doc.rope().char(pos), kind) {
        Some(pos)
    } else if pos > 0 && is_token_char(doc.rope().char(pos - 1), kind) {
        Some(pos - 1)
    } else if backward {
        (0..pos.min(len))
            .rev()
            .find(|&i| is_token_char(doc.rope().char(i), kind))
    } else {
        (pos.min(len)..len).find(|&i| is_token_char(doc.rope().char(i), kind))
    }?;
    let mut l = anchor;
    while l > 0 && is_token_char(doc.rope().char(l - 1), kind) {
        l -= 1;
    }
    let mut r = anchor + 1;
    while r < len && is_token_char(doc.rope().char(r), kind) {
        r += 1;
    }
    Some((l, r))
}

fn collect_token_targets(
    doc: &TextDocument,
    sel: Selection,
    kind: TokenKind,
    forward: bool,
    limit: usize,
    out: &mut Vec<ExpandTarget>,
) {
    let mut cur = sel.head;
    for _ in 0..limit {
        if forward {
            let Some(next) = next_token_end(doc, cur, kind) else {
                break;
            };
            out.push(ExpandTarget {
                selection: Selection::new(sel.anchor, next),
                hint_pos: next.saturating_sub(1),
            });
            cur = next;
        } else {
            let Some(next) = prev_token_start(doc, cur, kind) else {
                break;
            };
            out.push(ExpandTarget {
                selection: Selection::new(sel.anchor, next),
                hint_pos: next,
            });
            cur = next;
        }
    }
}

fn line_end_with_opt_nl(doc: &TextDocument, line: usize) -> usize {
    let start = doc.rope().line_to_char(line);
    start + doc.rope().line(line).len_chars()
}

fn line_first_non_ws_char(doc: &TextDocument, line: usize) -> usize {
    let start = doc.rope().line_to_char(line);
    let len_no_nl = doc.line_len_chars_no_nl(line);
    for col in 0..len_no_nl {
        let c = doc.rope().char(start + col);
        if !c.is_whitespace() {
            return start + col;
        }
    }
    start
}

fn covered_line_range(doc: &TextDocument, sel: Selection) -> (usize, usize) {
    let (start_line, _) = doc.char_to_line_col(sel.start());
    let (end_line, end_col) = doc.char_to_line_col(sel.end());
    let last_line = if sel.end() > sel.start() && end_col == 0 && end_line > start_line {
        end_line - 1
    } else {
        end_line
    };
    (start_line, last_line)
}

/// Find the next/previous occurrence of `target` from `from`.
/// Returns `Some((new_head, matched_char_pos))`.
fn find_char_step(
    doc: &TextDocument,
    from: usize,
    target: char,
    till: bool,
    backward: bool,
    initial: bool,
) -> Option<(usize, usize)> {
    let len = doc.len_chars();
    if len == 0 {
        return None;
    }
    if !backward {
        let start = if initial || (till && from < len && doc.rope().char(from) == target) {
            (from + 1).min(len)
        } else {
            from.min(len)
        };
        let idx = (start..len).find(|&i| doc.rope().char(i) == target)?;
        let new_head = if till { idx } else { (idx + 1).min(len) };
        Some((new_head, idx))
    } else {
        let end_excl = if till && from > 0 && doc.rope().char(from - 1) == target {
            from - 1
        } else {
            from.min(len)
        };
        let idx = (0..end_excl)
            .rev()
            .find(|&i| doc.rope().char(i) == target)?;
        let new_head = if till { (idx + 1).min(len) } else { idx };
        Some((new_head, idx))
    }
}

fn find_pattern_in_doc(
    doc: &TextDocument,
    pattern: &str,
    exact: bool,
    from_char: usize,
    backward: bool,
    wrap: bool,
) -> Option<(usize, usize)> {
    if pattern.is_empty() {
        return None;
    }
    let text = doc.text();
    let case_sensitive = exact || pattern.chars().any(|c| c.is_uppercase());
    let haystack_chars: Vec<char> = text.chars().collect();
    let needle_chars: Vec<char> = if case_sensitive {
        pattern.chars().collect()
    } else {
        pattern.to_lowercase().chars().collect()
    };
    let hlen = haystack_chars.len();
    let nlen = needle_chars.len();
    if nlen == 0 || nlen > hlen {
        return None;
    }

    let matches_at = |start: usize| -> bool {
        if case_sensitive {
            haystack_chars[start..start + nlen] == needle_chars[..]
        } else {
            haystack_chars[start..start + nlen]
                .iter()
                .zip(&needle_chars)
                .all(|(a, b)| a.to_lowercase().eq(std::iter::once(*b)))
        }
    };

    if !backward {
        let start_search = from_char.min(hlen);
        for i in start_search..=(hlen - nlen) {
            if matches_at(i) {
                return Some((i, i + nlen));
            }
        }
        if wrap {
            let wrap_limit = start_search.min(hlen - nlen + 1);
            for i in 0..wrap_limit {
                if matches_at(i) {
                    return Some((i, i + nlen));
                }
            }
        }
        None
    } else {
        let max_start = from_char.saturating_sub(nlen).min(hlen - nlen);
        if from_char >= nlen {
            for i in (0..=max_start).rev() {
                if matches_at(i) {
                    return Some((i, i + nlen));
                }
            }
        }
        if wrap {
            for i in (0..=(hlen - nlen)).rev() {
                if matches_at(i) {
                    return Some((i, i + nlen));
                }
            }
        }
        None
    }
}

fn find_pair_bounds(
    doc: &TextDocument,
    pos: usize,
    open: char,
    close: char,
    strictly_larger_than: Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let len = doc.len_chars();
    if len == 0 {
        return None;
    }
    let start_pos = pos.min(len - 1);
    let mut best: Option<(usize, usize)> = None;

    // Scan left from start_pos collecting candidate unmatched openers.
    let mut depth = 0usize;
    let mut search_from = start_pos;
    if let Some((es, _)) = strictly_larger_than {
        if es == 0 {
            return None;
        }
        search_from = es - 1;
    }

    let mut i = search_from;
    loop {
        let c = doc.rope().char(i);
        if c == close && !(strictly_larger_than.is_none() && i == start_pos) {
            depth += 1;
        } else if c == open {
            if depth == 0 {
                // Find matching close to the right of `i`
                let mut rdepth = 0usize;
                for j in (i + 1)..len {
                    let rc = doc.rope().char(j);
                    if rc == open {
                        rdepth += 1;
                    } else if rc == close {
                        if rdepth == 0 {
                            let valid = match strictly_larger_than {
                                Some((es, ee)) => i < es && (j + 1) > ee,
                                None => i <= start_pos && start_pos <= j,
                            };
                            if valid {
                                best = Some((i, j));
                            }
                            break;
                        }
                        rdepth -= 1;
                    }
                }
                if best.is_some() {
                    return best;
                }
            } else {
                depth -= 1;
            }
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    best
}

/// Find the innermost enclosing balanced block (`()`, `[]`, `{}`) containing `pos`
/// (or strictly larger than `strictly_larger_than` when expanding outward).
fn find_enclosing_block(
    doc: &TextDocument,
    pos: usize,
    strictly_larger_than: Option<(usize, usize)>,
) -> Option<(usize, usize)> {
    let candidates = [
        find_pair_bounds(doc, pos, '(', ')', strictly_larger_than),
        find_pair_bounds(doc, pos, '[', ']', strictly_larger_than),
        find_pair_bounds(doc, pos, '{', '}', strictly_larger_than),
    ];
    candidates
        .into_iter()
        .flatten()
        .min_by_key(|&(l, r)| r - l)
}

fn find_quote_bounds(doc: &TextDocument, pos: usize, quote: char) -> Option<(usize, usize)> {
    let len = doc.len_chars();
    if len == 0 {
        return None;
    }
    let clamped = pos.min(len - 1);
    let (line, _) = doc.char_to_line_col(clamped);
    let line_start = doc.rope().line_to_char(line);
    let line_end = line_start + doc.line_len_chars_no_nl(line);

    let find_in_range = |range_start: usize, range_end: usize| -> Option<(usize, usize)> {
        let mut positions = Vec::new();
        let mut escaped = false;
        for i in range_start..range_end {
            let c = doc.rope().char(i);
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if c == quote {
                positions.push(i);
            }
        }
        for pair in positions.as_chunks::<2>().0 {
            let (l, r) = (pair[0], pair[1]);
            if clamped >= l && clamped <= r {
                return Some((l, r));
            }
        }
        None
    };

    find_in_range(line_start, line_end).or_else(|| find_in_range(0, len))
}

/// Resolve `(inner_range, bounds_range)` for a [`ThingSpec`] at `pos`.
fn resolve_thing_bounds(
    doc: &TextDocument,
    pos: usize,
    spec: ThingSpec,
) -> Option<((usize, usize), (usize, usize))> {
    let len = doc.len_chars();
    match spec {
        ThingSpec::Pair(open, close) => {
            let (l, r) = find_pair_bounds(doc, pos, open, close, None)?;
            Some(((l + 1, r), (l, r + 1)))
        }
        ThingSpec::Quote(q) => {
            let (l, r) = find_quote_bounds(doc, pos, q)?;
            Some(((l + 1, r), (l, r + 1)))
        }
        ThingSpec::AnyString => {
            let (l, r) = ['"', '\'', '`']
                .into_iter()
                .filter_map(|q| find_quote_bounds(doc, pos, q))
                .min_by_key(|&(l, r)| r - l)?;
            Some(((l + 1, r), (l, r + 1)))
        }
        ThingSpec::Word => {
            let (l, r) = find_token_around(doc, pos, TokenKind::Word, false)?;
            let mut outer_r = r;
            while outer_r < len && doc.rope().char(outer_r).is_whitespace()
                && doc.rope().char(outer_r) != '\n'
            {
                outer_r += 1;
            }
            Some(((l, r), (l, outer_r)))
        }
        ThingSpec::Symbol => {
            let (l, r) = find_token_around(doc, pos, TokenKind::Symbol, false)?;
            let mut outer_r = r;
            while outer_r < len && doc.rope().char(outer_r).is_whitespace()
                && doc.rope().char(outer_r) != '\n'
            {
                outer_r += 1;
            }
            Some(((l, r), (l, outer_r)))
        }
        ThingSpec::Line => {
            let (line, _) = doc.char_to_line_col(pos);
            let line_start = doc.rope().line_to_char(line);
            let len_no_nl = doc.line_len_chars_no_nl(line);
            let line_end_no_nl = line_start + len_no_nl;
            let mut inner_l = line_start;
            while inner_l < line_end_no_nl && doc.rope().char(inner_l).is_whitespace() {
                inner_l += 1;
            }
            let mut inner_r = line_end_no_nl;
            while inner_r > inner_l && doc.rope().char(inner_r - 1).is_whitespace() {
                inner_r -= 1;
            }
            let bounds_end = line_end_with_opt_nl(doc, line);
            Some(((inner_l, inner_r), (line_start, bounds_end)))
        }
        ThingSpec::Paragraph => {
            let total_lines = doc.len_lines();
            let (cur_line, _) = doc.char_to_line_col(pos);
            let is_blank = |ln: usize| doc.line_text_no_newline(ln).trim().is_empty();
            let mut first = cur_line;
            if is_blank(cur_line) {
                // Select contiguous blank lines if cursor is on blank line
                while first > 0 && is_blank(first - 1) {
                    first -= 1;
                }
                let mut last = cur_line;
                while last + 1 < total_lines && is_blank(last + 1) {
                    last += 1;
                }
                let s = doc.rope().line_to_char(first);
                let e = line_end_with_opt_nl(doc, last);
                return Some(((s, e), (s, e)));
            }
            while first > 0 && !is_blank(first - 1) {
                first -= 1;
            }
            let mut last = cur_line;
            while last + 1 < total_lines && !is_blank(last + 1) {
                last += 1;
            }
            let inner_s = doc.rope().line_to_char(first);
            let inner_e = doc.rope().line_to_char(last) + doc.line_len_chars_no_nl(last);
            let mut outer_last = last;
            if outer_last + 1 < total_lines && is_blank(outer_last + 1) {
                outer_last += 1;
            }
            let bounds_e = line_end_with_opt_nl(doc, outer_last);
            Some(((inner_s, inner_e), (inner_s, bounds_e)))
        }
        ThingSpec::Buffer => Some(((0, len), (0, len))),
        ThingSpec::Defun => {
            // Find outermost enclosing `{ ... }` (Rust/C/JS functions), falling back to outermost `(...)` (Lisp), then Paragraph.
            let outermost_pair = |open: char, close: char| -> Option<(usize, usize)> {
                let mut cur = find_pair_bounds(doc, pos, open, close, None)?;
                while let Some(outer) =
                    find_pair_bounds(doc, cur.0, open, close, Some((cur.0, cur.1 + 1)))
                {
                    cur = outer;
                }
                Some(cur)
            };
            if let Some((l, r)) = outermost_pair('{', '}').or_else(|| outermost_pair('(', ')')) {
                Some(((l + 1, r), (l, r + 1)))
            } else {
                resolve_thing_bounds(doc, pos, ThingSpec::Paragraph)
            }
        }
    }
}
