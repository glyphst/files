use glyphst_sdk::TextSelectionRange;
use ropey::Rope;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditConstraint {
    SingleLine,
    MultiLine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextObject {
    Word,
    Paren,
    Bracket,
    Brace,
    DoubleQuote,
    SingleQuote,
    Backtick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteMode {
    Replace,
    After,
    Before,
}

/// Directed char-indexed selection (`anchor` -> `head`).
/// When `anchor == head`, this represents a zero-width caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn point(pos: usize) -> Self {
        Self {
            anchor: pos,
            head: pos,
        }
    }

    pub fn new(anchor: usize, head: usize) -> Self {
        Self { anchor, head }
    }

    pub fn start(&self) -> usize {
        self.anchor.min(self.head)
    }

    pub fn end(&self) -> usize {
        self.anchor.max(self.head)
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn flip(&self) -> Self {
        Self {
            anchor: self.head,
            head: self.anchor,
        }
    }
}

/// Non-empty set of selections supporting both multi-cursor (Helix) and single directed mark/region (Modern/Emacs/Meow).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionSet {
    ranges: Vec<Selection>,
    primary: usize,
}

impl SelectionSet {
    pub fn point(pos: usize) -> Self {
        Self {
            ranges: vec![Selection::point(pos)],
            primary: 0,
        }
    }

    pub fn primary(&self) -> Selection {
        self.ranges[self.primary]
    }

    pub fn ranges(&self) -> &[Selection] {
        &self.ranges
    }

    pub fn set_primary(&mut self, sel: Selection) {
        self.ranges[self.primary] = sel;
    }

    pub fn set_single(&mut self, sel: Selection) {
        self.ranges = vec![sel];
        self.primary = 0;
    }

    pub fn push(&mut self, sel: Selection) {
        self.ranges.push(sel);
        self.primary = self.ranges.len() - 1;
        self.normalize();
    }

    pub fn keep_primary(&mut self) {
        let p = self.primary();
        self.ranges = vec![p];
        self.primary = 0;
    }

    pub fn clamp(&mut self, max_char: usize) {
        for r in &mut self.ranges {
            r.anchor = r.anchor.min(max_char);
            r.head = r.head.min(max_char);
        }
        self.normalize();
    }

    pub fn transform(&mut self, mut f: impl FnMut(Selection) -> Selection) {
        for r in &mut self.ranges {
            *r = f(*r);
        }
        self.normalize();
    }

    fn normalize(&mut self) {
        if self.ranges.is_empty() {
            self.ranges.push(Selection::point(0));
            self.primary = 0;
            return;
        }
        let primary_sel = self.ranges[self.primary.min(self.ranges.len() - 1)];
        self.ranges.sort_by_key(|s| (s.start(), s.end()));

        let mut merged: Vec<Selection> = Vec::with_capacity(self.ranges.len());
        for sel in self.ranges.drain(..) {
            if let Some(last) = merged.last_mut()
                && (sel.start() < last.end() || (sel.start() == last.start() && sel.end() == last.end())) {
                    let s = last.start().min(sel.start());
                    let e = last.end().max(sel.end());
                    *last = if last.head >= last.anchor {
                        Selection::new(s, e)
                    } else {
                        Selection::new(e, s)
                    };
                    continue;
                }
            merged.push(sel);
        }
        self.ranges = merged;
        self.primary = self
            .ranges
            .iter()
            .position(|s| s.head == primary_sel.head || (s.start() <= primary_sel.head && primary_sel.head <= s.end()))
            .unwrap_or(0);
    }
}

#[derive(Debug, Clone)]
struct UndoSnapshot {
    rope: Rope,
    selections: SelectionSet,
}

/// Emacs-compatible Kill-Ring & clipboard store shared across editing schemes.
#[derive(Debug, Clone, Default)]
pub struct KillRing {
    entries: Vec<String>,
    cursor: usize,
    last_yank_range: Option<(usize, usize)>,
}

impl KillRing {
    pub fn push(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        self.entries.push(text);
        if self.entries.len() > 64 {
            self.entries.remove(0);
        }
        self.cursor = self.entries.len() - 1;
        self.last_yank_range = None;
    }

    pub fn latest(&self) -> Option<&str> {
        self.entries.last().map(String::as_str)
    }

    pub fn cycle_prev(&mut self) -> Option<&str> {
        if self.entries.is_empty() {
            return None;
        }
        if self.cursor == 0 {
            self.cursor = self.entries.len() - 1;
        } else {
            self.cursor -= 1;
        }
        self.entries.get(self.cursor).map(String::as_str)
    }

    pub fn clear_yank_tracking(&mut self) {
        self.last_yank_range = None;
    }
}

/// Core Rope-backed text document shared across every plugin input & code editor.
#[derive(Debug, Clone)]
pub struct TextDocument {
    rope: Rope,
    constraint: EditConstraint,
    selections: SelectionSet,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
    kill_ring: KillRing,
    dirty: bool,
}

impl TextDocument {
    pub fn new(text: &str, constraint: EditConstraint) -> Self {
        let normalized = match constraint {
            EditConstraint::SingleLine => text.replace(['\r', '\n'], " "),
            EditConstraint::MultiLine => text.replace("\r\n", "\n"),
        };
        Self {
            rope: Rope::from_str(&normalized),
            constraint,
            selections: SelectionSet::point(0),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            kill_ring: KillRing::default(),
            dirty: false,
        }
    }

    pub fn single_line(text: &str) -> Self {
        let mut doc = Self::new(text, EditConstraint::SingleLine);
        let end = doc.len_chars();
        doc.selections.set_single(Selection::point(end));
        doc
    }

    pub fn multi_line(text: &str) -> Self {
        Self::new(text, EditConstraint::MultiLine)
    }

    pub fn constraint(&self) -> EditConstraint {
        self.constraint
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines().max(1)
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    pub fn selections(&self) -> &SelectionSet {
        &self.selections
    }

    pub fn selections_mut(&mut self) -> &mut SelectionSet {
        &mut self.selections
    }

    pub fn kill_ring(&self) -> &KillRing {
        &self.kill_ring
    }

    pub fn line_text_no_newline(&self, line_idx: usize) -> String {
        if line_idx >= self.rope.len_lines() {
            return String::new();
        }
        let s = self.rope.line(line_idx).to_string();
        s.trim_end_matches(['\n', '\r']).to_string()
    }

    pub fn char_to_line_col(&self, char_idx: usize) -> (usize, usize) {
        let clamped = char_idx.min(self.len_chars());
        let line = self.rope.char_to_line(clamped);
        let line_start = self.rope.line_to_char(line);
        (line, clamped.saturating_sub(line_start))
    }

    pub fn line_col_to_char(&self, line: usize, col: usize) -> usize {
        let max_line = self.rope.len_lines().saturating_sub(1);
        let l = line.min(max_line);
        let line_start = self.rope.line_to_char(l);
        let line_len = self.line_len_chars_no_nl(l);
        line_start + col.min(line_len)
    }

    pub fn line_len_chars_no_nl(&self, line: usize) -> usize {
        if line >= self.rope.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line);
        let mut len = slice.len_chars();
        while len > 0 && matches!(slice.char(len - 1), '\n' | '\r') {
            len -= 1;
        }
        len
    }

    pub fn selection_ranges_for_render(&self) -> Vec<TextSelectionRange> {
        self.selections
            .ranges()
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| {
                let (sl, sc) = self.char_to_line_col(s.start());
                let (el, ec) = self.char_to_line_col(s.end());
                TextSelectionRange {
                    start_line: sl,
                    start_col: sc,
                    end_line: el,
                    end_col: ec,
                }
            })
            .collect()
    }

    fn push_undo(&mut self) {
        self.undo_stack.push(UndoSnapshot {
            rope: self.rope.clone(),
            selections: self.selections.clone(),
        });
        if self.undo_stack.len() > 256 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.kill_ring.clear_yank_tracking();
    }

    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(UndoSnapshot {
                rope: self.rope.clone(),
                selections: self.selections.clone(),
            });
            self.rope = prev.rope;
            self.selections = prev.selections;
            self.dirty = true;
            self.kill_ring.clear_yank_tracking();
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(UndoSnapshot {
                rope: self.rope.clone(),
                selections: self.selections.clone(),
            });
            self.rope = next.rope;
            self.selections = next.selections;
            self.dirty = true;
            self.kill_ring.clear_yank_tracking();
            true
        } else {
            false
        }
    }

    // ---- Motions ----

    pub fn move_left(&mut self, extend: bool) {
        self.kill_ring.clear_yank_tracking();
        self.selections.transform(|s| {
            let next = s.head.saturating_sub(1);
            if extend {
                Selection::new(s.anchor, next)
            } else if !s.is_empty() {
                Selection::point(s.start())
            } else {
                Selection::point(next)
            }
        });
    }

    pub fn move_right(&mut self, extend: bool) {
        self.kill_ring.clear_yank_tracking();
        let max = self.len_chars();
        self.selections.transform(|s| {
            let next = (s.head + 1).min(max);
            if extend {
                Selection::new(s.anchor, next)
            } else if !s.is_empty() {
                Selection::point(s.end())
            } else {
                Selection::point(next)
            }
        });
    }

    pub fn move_up(&mut self, lines: usize, extend: bool) {
        if self.constraint == EditConstraint::SingleLine {
            return;
        }
        self.kill_ring.clear_yank_tracking();
        let mut updated = Vec::with_capacity(self.selections.ranges().len());
        for &s in self.selections.ranges() {
            let (line, col) = self.char_to_line_col(s.head);
            let target_line = line.saturating_sub(lines);
            let next = self.line_col_to_char(target_line, col);
            updated.push(if extend {
                Selection::new(s.anchor, next)
            } else {
                Selection::point(next)
            });
        }
        self.apply_selection_vec(updated);
    }

    pub fn move_down(&mut self, lines: usize, extend: bool) {
        if self.constraint == EditConstraint::SingleLine {
            return;
        }
        self.kill_ring.clear_yank_tracking();
        let max_line = self.rope.len_lines().saturating_sub(1);
        let mut updated = Vec::with_capacity(self.selections.ranges().len());
        for &s in self.selections.ranges() {
            let (line, col) = self.char_to_line_col(s.head);
            let target_line = (line + lines).min(max_line);
            let next = self.line_col_to_char(target_line, col);
            updated.push(if extend {
                Selection::new(s.anchor, next)
            } else {
                Selection::point(next)
            });
        }
        self.apply_selection_vec(updated);
    }

    pub fn move_line_start(&mut self, extend: bool) {
        self.kill_ring.clear_yank_tracking();
        let mut updated = Vec::new();
        for &s in self.selections.ranges() {
            let (line, _) = self.char_to_line_col(s.head);
            let next = self.rope.line_to_char(line);
            updated.push(if extend {
                Selection::new(s.anchor, next)
            } else {
                Selection::point(next)
            });
        }
        self.apply_selection_vec(updated);
    }

    pub fn move_line_end(&mut self, extend: bool) {
        self.kill_ring.clear_yank_tracking();
        let mut updated = Vec::new();
        for &s in self.selections.ranges() {
            let (line, _) = self.char_to_line_col(s.head);
            let next = self.rope.line_to_char(line) + self.line_len_chars_no_nl(line);
            updated.push(if extend {
                Selection::new(s.anchor, next)
            } else {
                Selection::point(next)
            });
        }
        self.apply_selection_vec(updated);
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        self.kill_ring.clear_yank_tracking();
        self.selections.transform(|s| {
            if extend {
                Selection::new(s.anchor, 0)
            } else {
                Selection::point(0)
            }
        });
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        self.kill_ring.clear_yank_tracking();
        let max = self.len_chars();
        self.selections.transform(|s| {
            if extend {
                Selection::new(s.anchor, max)
            } else {
                Selection::point(max)
            }
        });
    }

    pub fn select_all(&mut self) {
        self.kill_ring.clear_yank_tracking();
        let max = self.len_chars();
        self.selections.set_single(Selection::new(0, max));
    }

    pub fn collapse_selections(&mut self) {
        self.selections.transform(|s| Selection::point(s.head));
    }

    pub fn flip_selections(&mut self) {
        self.selections.transform(|s| s.flip());
    }

    /// Word jump (used by Modern `Ctrl+Right`, Emacs `M-f`, and Helix `w`).
    /// When `select_span` is true (Helix `w`), anchor moves to the previous head so the traversed word is selected.
    pub fn move_word_forward(&mut self, extend: bool, select_span: bool) {
        self.kill_ring.clear_yank_tracking();
        let len = self.len_chars();
        let mut updated = Vec::new();
        for &s in self.selections.ranges() {
            let mut i = s.head.min(len);
            if i < len {
                let first_class = char_class(self.rope.char(i));
                if first_class != CharClass::Whitespace {
                    while i < len && char_class(self.rope.char(i)) == first_class {
                        i += 1;
                    }
                }
                while i < len && char_class(self.rope.char(i)) == CharClass::Whitespace {
                    i += 1;
                }
            }
            let next = if extend {
                Selection::new(s.anchor, i)
            } else if select_span {
                Selection::new(s.head, i)
            } else {
                Selection::point(i)
            };
            updated.push(next);
        }
        self.apply_selection_vec(updated);
    }

    pub fn move_word_end(&mut self, extend: bool, select_span: bool) {
        self.kill_ring.clear_yank_tracking();
        let len = self.len_chars();
        let mut updated = Vec::new();
        for &s in self.selections.ranges() {
            let mut i = s.head.min(len);
            while i < len && char_class(self.rope.char(i)) == CharClass::Whitespace {
                i += 1;
            }
            if i < len {
                let cls = char_class(self.rope.char(i));
                while i < len && char_class(self.rope.char(i)) == cls {
                    i += 1;
                }
            }
            let next = if extend {
                Selection::new(s.anchor, i)
            } else if select_span {
                Selection::new(s.head, i)
            } else {
                Selection::point(i)
            };
            updated.push(next);
        }
        self.apply_selection_vec(updated);
    }

    pub fn move_word_backward(&mut self, extend: bool, select_span: bool) {
        self.kill_ring.clear_yank_tracking();
        let mut updated = Vec::new();
        for &s in self.selections.ranges() {
            let mut i = s.head;
            while i > 0 && char_class(self.rope.char(i - 1)) == CharClass::Whitespace {
                i -= 1;
            }
            if i > 0 {
                let cls = char_class(self.rope.char(i - 1));
                while i > 0 && char_class(self.rope.char(i - 1)) == cls {
                    i -= 1;
                }
            }
            let next = if extend {
                Selection::new(s.anchor, i)
            } else if select_span {
                Selection::new(s.head, i)
            } else {
                Selection::point(i)
            };
            updated.push(next);
        }
        self.apply_selection_vec(updated);
    }

    /// Helix-style `x`: selects current full line, or extends downward by one line if already at line end.
    pub fn select_line_extend(&mut self) {
        self.kill_ring.clear_yank_tracking();
        let max_line = self.rope.len_lines().saturating_sub(1);
        let mut updated = Vec::new();
        for &s in self.selections.ranges() {
            let (start_line, _) = self.char_to_line_col(s.start());
            let (mut end_line, end_col) = self.char_to_line_col(s.end());
            let line_start = self.rope.line_to_char(start_line);
            let cur_line_end = self.rope.line_to_char(end_line) + self.rope.line(end_line).len_chars();
            if s.start() == line_start && s.end() == cur_line_end && end_line < max_line && end_col == 0 {
                // Already ends at newline boundary of previous line
                let next_end = self.rope.line_to_char(end_line) + self.rope.line(end_line).len_chars();
                updated.push(Selection::new(line_start, next_end));
            } else {
                if s.start() == line_start && s.end() == cur_line_end && end_line < max_line {
                    end_line += 1;
                }
                let next_end = self.rope.line_to_char(end_line) + self.rope.line(end_line).len_chars();
                updated.push(Selection::new(line_start, next_end));
            }
        }
        self.apply_selection_vec(updated);
    }

    pub fn find_char(&mut self, target: char, inclusive: bool, backward: bool, extend: bool) {
        self.kill_ring.clear_yank_tracking();
        let len = self.len_chars();
        let mut updated = Vec::new();
        for &s in self.selections.ranges() {
            let found = if !backward {
                let start = (s.head + 1).min(len);
                (start..len).find(|&i| self.rope.char(i) == target).map(|i| {
                    if inclusive { (i + 1).min(len) } else { i }
                })
            } else {
                (0..s.head).rev().find(|&i| self.rope.char(i) == target).map(|i| {
                    if inclusive { i } else { (i + 1).min(len) }
                })
            };
            if let Some(pos) = found {
                updated.push(if extend {
                    Selection::new(s.anchor, pos)
                } else {
                    Selection::new(s.head, pos)
                });
            } else {
                updated.push(s);
            }
        }
        self.apply_selection_vec(updated);
    }

    pub fn select_text_object(&mut self, inner: bool, obj: TextObject) {
        self.kill_ring.clear_yank_tracking();
        let len = self.len_chars();
        let mut updated = Vec::new();
        for &s in self.selections.ranges() {
            let pos = s.head.min(len.saturating_sub(1));
            let range = match obj {
                TextObject::Word => {
                    if len == 0 {
                        None
                    } else {
                        let cls = char_class(self.rope.char(pos));
                        let mut l = pos;
                        while l > 0 && char_class(self.rope.char(l - 1)) == cls {
                            l -= 1;
                        }
                        let mut r = pos + 1;
                        while r < len && char_class(self.rope.char(r)) == cls {
                            r += 1;
                        }
                        if !inner {
                            while r < len && char_class(self.rope.char(r)) == CharClass::Whitespace {
                                r += 1;
                            }
                        }
                        Some((l, r))
                    }
                }
                TextObject::Paren => self.find_pair_around(pos, '(', ')', inner),
                TextObject::Bracket => self.find_pair_around(pos, '[', ']', inner),
                TextObject::Brace => self.find_pair_around(pos, '{', '}', inner),
                TextObject::DoubleQuote => self.find_quote_around(pos, '"', inner),
                TextObject::SingleQuote => self.find_quote_around(pos, '\'', inner),
                TextObject::Backtick => self.find_quote_around(pos, '`', inner),
            };
            if let Some((a, b)) = range {
                updated.push(Selection::new(a, b));
            } else {
                updated.push(s);
            }
        }
        self.apply_selection_vec(updated);
    }

    fn find_pair_around(&self, pos: usize, open: char, close: char, inner: bool) -> Option<(usize, usize)> {
        let len = self.len_chars();
        if len == 0 {
            return None;
        }
        let mut depth = 0usize;
        let mut left = None;
        for i in (0..=pos).rev() {
            let c = self.rope.char(i);
            if c == close && i != pos {
                depth += 1;
            } else if c == open {
                if depth == 0 {
                    left = Some(i);
                    break;
                }
                depth -= 1;
            }
        }
        let l = left?;
        let mut depth = 0usize;
        let mut right = None;
        for i in (l + 1)..len {
            let c = self.rope.char(i);
            if c == open {
                depth += 1;
            } else if c == close {
                if depth == 0 {
                    right = Some(i);
                    break;
                }
                depth -= 1;
            }
        }
        let r = right?;
        if inner {
            Some((l + 1, r))
        } else {
            Some((l, r + 1))
        }
    }

    fn find_quote_around(&self, pos: usize, quote: char, inner: bool) -> Option<(usize, usize)> {
        let (line, _) = self.char_to_line_col(pos);
        let line_start = self.rope.line_to_char(line);
        let line_end = line_start + self.line_len_chars_no_nl(line);
        let quotes: Vec<usize> = (line_start..line_end)
            .filter(|&i| self.rope.char(i) == quote)
            .collect();
        for pair in quotes.as_chunks::<2>().0 {
            let (l, r) = (pair[0], pair[1]);
            if pos >= l && pos <= r {
                return Some(if inner { (l + 1, r) } else { (l, r + 1) });
            }
        }
        None
    }

    /// Helix `C`: duplicate primary cursor onto the line directly below.
    pub fn add_cursor_below(&mut self) {
        if self.constraint == EditConstraint::SingleLine {
            return;
        }
        let max_line = self.rope.len_lines().saturating_sub(1);
        let p = self.selections.primary();
        let (line, col) = self.char_to_line_col(p.head);
        if line < max_line {
            let next_pos = self.line_col_to_char(line + 1, col);
            self.selections.push(Selection::point(next_pos));
        }
    }

    // ---- Edits ----

    pub fn insert_str(&mut self, text: &str) {
        let filtered = match self.constraint {
            EditConstraint::SingleLine => text.replace(['\r', '\n'], ""),
            EditConstraint::MultiLine => text.replace("\r\n", "\n"),
        };
        if filtered.is_empty() {
            return;
        }
        self.push_undo();
        let inserted_len = filtered.chars().count();
        let ranges = self.selections.ranges().to_vec();
        let mut new_ranges = vec![Selection::point(0); ranges.len()];

        // Apply edits from end to start so earlier char offsets remain valid
        let mut delta_after: Vec<(usize, isize)> = Vec::with_capacity(ranges.len());
        for (idx, sel) in ranges.iter().enumerate().rev() {
            let s = sel.start();
            let e = sel.end();
            if s < e {
                self.rope.remove(s..e);
            }
            self.rope.insert(s, &filtered);
            let net = inserted_len as isize - (e - s) as isize;
            delta_after.push((idx, net));
            new_ranges[idx] = Selection::point(s + inserted_len);
        }

        // Shift later cursors by cumulative delta from earlier edits
        delta_after.reverse();
        let mut cum: isize = 0;
        for (idx, net) in delta_after {
            let adjusted = (new_ranges[idx].head as isize + cum).max(0) as usize;
            new_ranges[idx] = Selection::point(adjusted);
            cum += net;
        }

        self.apply_selection_vec(new_ranges);
        self.dirty = true;
    }

    pub fn insert_char(&mut self, c: char) {
        let mut buf = [0u8; 4];
        self.insert_str(c.encode_utf8(&mut buf));
    }

    pub fn insert_newline(&mut self) {
        if self.constraint == EditConstraint::MultiLine {
            self.insert_str("\n");
        }
    }

    pub fn backspace(&mut self) {
        self.push_undo();
        let ranges = self.selections.ranges().to_vec();
        let mut deleted_any = false;
        let mut new_ranges = Vec::with_capacity(ranges.len());
        let mut deltas: Vec<(usize, isize)> = Vec::new();

        for (idx, sel) in ranges.iter().enumerate().rev() {
            let (s, e) = if !sel.is_empty() {
                (sel.start(), sel.end())
            } else if sel.head > 0 {
                (sel.head - 1, sel.head)
            } else {
                (0, 0)
            };
            if s < e {
                self.rope.remove(s..e);
                deleted_any = true;
                deltas.push((idx, -((e - s) as isize)));
            } else {
                deltas.push((idx, 0));
            }
            new_ranges.push((idx, Selection::point(s)));
        }

        if !deleted_any {
            self.undo_stack.pop();
            return;
        }

        new_ranges.sort_by_key(|(idx, _)| *idx);
        deltas.sort_by_key(|(idx, _)| *idx);
        let mut cum: isize = 0;
        let mut final_ranges = Vec::with_capacity(new_ranges.len());
        for ((_, sel), (_, d)) in new_ranges.into_iter().zip(deltas) {
            let pos = (sel.head as isize + cum).max(0) as usize;
            final_ranges.push(Selection::point(pos));
            cum += d;
        }
        self.apply_selection_vec(final_ranges);
        self.dirty = true;
    }

    pub fn delete_forward(&mut self) {
        self.push_undo();
        let ranges = self.selections.ranges().to_vec();
        let mut deleted_any = false;
        let mut new_ranges = Vec::with_capacity(ranges.len());
        let mut deltas: Vec<(usize, isize)> = Vec::new();

        for (idx, sel) in ranges.iter().enumerate().rev() {
            let cur_len = self.rope.len_chars();
            let (s, e) = if !sel.is_empty() {
                (sel.start(), sel.end())
            } else if sel.head < cur_len {
                (sel.head, sel.head + 1)
            } else {
                (sel.head, sel.head)
            };
            if s < e {
                self.rope.remove(s..e);
                deleted_any = true;
                deltas.push((idx, -((e - s) as isize)));
            } else {
                deltas.push((idx, 0));
            }
            new_ranges.push((idx, Selection::point(s)));
        }

        if !deleted_any {
            self.undo_stack.pop();
            return;
        }

        new_ranges.sort_by_key(|(idx, _)| *idx);
        deltas.sort_by_key(|(idx, _)| *idx);
        let mut cum: isize = 0;
        let mut final_ranges = Vec::with_capacity(new_ranges.len());
        for ((_, sel), (_, d)) in new_ranges.into_iter().zip(deltas) {
            let pos = (sel.head as isize + cum).max(0) as usize;
            final_ranges.push(Selection::point(pos));
            cum += d;
        }
        self.apply_selection_vec(final_ranges);
        self.dirty = true;
    }

    pub fn delete_word_backward(&mut self) {
        self.move_word_backward(true, false);
        let _ = self.delete_selections_to_kill_ring(false);
    }

    pub fn delete_word_forward(&mut self) {
        self.move_word_forward(true, false);
        let _ = self.delete_selections_to_kill_ring(true);
    }

    /// Yank selected text into KillRing (without modifying document).
    pub fn yank_selections(&mut self) -> String {
        let mut parts = Vec::new();
        for sel in self.selections.ranges() {
            if !sel.is_empty() {
                parts.push(self.rope.slice(sel.start()..sel.end()).to_string());
            } else if sel.head < self.len_chars() {
                parts.push(self.rope.slice(sel.head..(sel.head + 1)).to_string());
            }
        }
        let joined = parts.join("\n");
        if !joined.is_empty() {
            self.kill_ring.push(joined.clone());
        }
        joined
    }

    /// Delete active selections (or char under cursor if `delete_char_if_empty`).
    pub fn delete_selections_to_kill_ring(&mut self, delete_char_if_empty: bool) -> String {
        let mut deleted_parts = Vec::new();
        self.push_undo();
        let ranges = self.selections.ranges().to_vec();
        let mut new_ranges = Vec::with_capacity(ranges.len());
        let mut deltas: Vec<(usize, isize)> = Vec::new();
        let mut any = false;

        for (idx, sel) in ranges.iter().enumerate().rev() {
            let cur_len = self.rope.len_chars();
            let (s, e) = if !sel.is_empty() {
                (sel.start(), sel.end())
            } else if delete_char_if_empty && sel.head < cur_len {
                (sel.head, sel.head + 1)
            } else {
                (sel.head, sel.head)
            };
            if s < e {
                let text = self.rope.slice(s..e).to_string();
                deleted_parts.push(text);
                self.rope.remove(s..e);
                any = true;
                deltas.push((idx, -((e - s) as isize)));
            } else {
                deltas.push((idx, 0));
            }
            new_ranges.push((idx, Selection::point(s)));
        }

        if !any {
            self.undo_stack.pop();
            return String::new();
        }

        deleted_parts.reverse();
        let joined = deleted_parts.join("\n");
        self.kill_ring.push(joined.clone());

        new_ranges.sort_by_key(|(idx, _)| *idx);
        deltas.sort_by_key(|(idx, _)| *idx);
        let mut cum: isize = 0;
        let mut final_ranges = Vec::with_capacity(new_ranges.len());
        for ((_, sel), (_, d)) in new_ranges.into_iter().zip(deltas) {
            let pos = (sel.head as isize + cum).max(0) as usize;
            final_ranges.push(Selection::point(pos));
            cum += d;
        }
        self.apply_selection_vec(final_ranges);
        self.dirty = true;
        joined
    }

    /// Emacs `C-k`: kill from cursor to end of line (or the newline itself if already at EOL).
    pub fn kill_to_line_end(&mut self) -> String {
        let p = self.selections.primary();
        let (line, _) = self.char_to_line_col(p.head);
        let line_start = self.rope.line_to_char(line);
        let line_end_no_nl = line_start + self.line_len_chars_no_nl(line);
        let target = if p.head < line_end_no_nl {
            line_end_no_nl
        } else {
            (p.head + 1).min(self.len_chars())
        };
        if target > p.head {
            self.selections.set_single(Selection::new(p.head, target));
            self.delete_selections_to_kill_ring(false)
        } else {
            String::new()
        }
    }

    pub fn paste(&mut self, mode: PasteMode) -> bool {
        let Some(text) = self.kill_ring.latest().map(str::to_string) else {
            return false;
        };
        match mode {
            PasteMode::Replace => {
                let start_before = self.selections.primary().start();
                self.insert_str(&text);
                let end_after = self.selections.primary().head;
                self.kill_ring.last_yank_range = Some((start_before, end_after));
            }
            PasteMode::After => {
                let max = self.len_chars();
                self.selections.transform(|s| {
                    let pos = if s.is_empty() {
                        (s.head + 1).min(max)
                    } else {
                        s.end()
                    };
                    Selection::point(pos)
                });
                let start_before = self.selections.primary().start();
                self.insert_str(&text);
                let end_after = self.selections.primary().head;
                self.kill_ring.last_yank_range = Some((start_before, end_after));
            }
            PasteMode::Before => {
                self.selections.transform(|s| Selection::point(s.start()));
                let start_before = self.selections.primary().start();
                self.insert_str(&text);
                let end_after = self.selections.primary().head;
                self.kill_ring.last_yank_range = Some((start_before, end_after));
            }
        }
        true
    }

    /// Emacs `M-y`: replace the just-yanked range with the previous Kill-Ring entry.
    pub fn yank_pop(&mut self) -> bool {
        let Some((s, e)) = self.kill_ring.last_yank_range else {
            return false;
        };
        let Some(prev) = self.kill_ring.cycle_prev().map(str::to_string) else {
            return false;
        };
        if e <= self.len_chars() && s <= e {
            self.push_undo();
            self.rope.remove(s..e);
            self.rope.insert(s, &prev);
            let new_end = s + prev.chars().count();
            self.selections.set_single(Selection::point(new_end));
            self.kill_ring.last_yank_range = Some((s, new_end));
            self.dirty = true;
            true
        } else {
            false
        }
    }

    pub fn open_line(&mut self, above: bool) {
        if self.constraint == EditConstraint::SingleLine {
            return;
        }
        if above {
            self.move_line_start(false);
            self.insert_str("\n");
            self.move_left(false);
        } else {
            self.move_line_end(false);
            self.insert_str("\n");
        }
    }

    fn apply_selection_vec(&mut self, ranges: Vec<Selection>) {
        self.selections.ranges = ranges;
        self.selections.clamp(self.len_chars());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,
    Punct,
}

fn char_class(c: char) -> CharClass {
    if c.is_whitespace() {
        CharClass::Whitespace
    } else if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}
