use crate::git_cli::CommitEntry;
use glyphst_sdk::{StyledSpan, TerminalCaps, ThemeToken};
use std::collections::HashSet;

const START_COMMIT_HASH: &str = "__START__";
const EMPTY_TREE_HASH: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

const LANE_TOKENS: [ThemeToken; 6] = [
    ThemeToken::AccentPrimary,
    ThemeToken::AccentSecondary,
    ThemeToken::StatusSuccess,
    ThemeToken::StatusWarning,
    ThemeToken::StatusInfo,
    ThemeToken::SyntaxEmphasis,
];

/// Rendering glyph set for the ported `lazygit` single-row commit graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphStyle {
    /// Rounded Unicode box-drawing (`○`, `◎`, `│`, `─`, `╮`, `╯`, `╭`, `╰`, `┴`, `┬`) — works on every terminal.
    #[default]
    BoxDrawing,
    /// Kitty / Ghostty PUA branch-drawing glyphs (`U+F5D0..U+F60D`) supporting seamless line crossings.
    BranchDrawing,
    /// Auto-select `BranchDrawing` on Kitty/Ghostty and `BoxDrawing` elsewhere.
    Auto,
}

impl GraphStyle {
    pub fn resolve(self, caps: &TerminalCaps) -> ResolvedGraphStyle {
        match self {
            Self::BoxDrawing => ResolvedGraphStyle::BoxDrawing,
            Self::BranchDrawing => ResolvedGraphStyle::BranchDrawing,
            Self::Auto => {
                if matches!(caps.term_program.as_str(), "kitty" | "ghostty") {
                    ResolvedGraphStyle::BranchDrawing
                } else {
                    ResolvedGraphStyle::BoxDrawing
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedGraphStyle {
    BoxDrawing,
    BranchDrawing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PipeKind {
    Terminates = 0,
    Starts = 1,
    Continues = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipe {
    pub from_hash: String,
    pub to_hash: String,
    pub color_idx: usize,
    pub from_pos: i16,
    pub to_pos: i16,
    pub kind: PipeKind,
}

impl Pipe {
    fn left(&self) -> i16 {
        self.from_pos.min(self.to_pos)
    }

    fn right(&self) -> i16 {
        self.from_pos.max(self.to_pos)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellType {
    Connection,
    Commit,
    Merge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VerticalLine {
    NoLine,
    Straight,
    ToLeft,
    ToRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellStyle {
    Default,
    Lane(usize),
    Highlight,
}

#[derive(Debug, Clone, Copy)]
struct Cell {
    up: VerticalLine,
    down: VerticalLine,
    left: bool,
    right: bool,
    horizontal: bool,
    horizontal_on_top: bool,
    cell_type: CellType,
    style: CellStyle,
    right_style: Option<CellStyle>,
}

impl Cell {
    fn new() -> Self {
        Self {
            up: VerticalLine::NoLine,
            down: VerticalLine::NoLine,
            left: false,
            right: false,
            horizontal: false,
            horizontal_on_top: false,
            cell_type: CellType::Connection,
            style: CellStyle::Default,
            right_style: None,
        }
    }

    fn reset(&mut self) {
        self.up = VerticalLine::NoLine;
        self.down = VerticalLine::NoLine;
        self.left = false;
        self.right = false;
        self.horizontal = false;
        self.horizontal_on_top = false;
    }

    fn set_up(&mut self, style: CellStyle, line: VerticalLine) {
        self.up = line;
        self.style = style;
    }

    fn set_down(&mut self, style: CellStyle, line: VerticalLine) {
        self.down = line;
        self.style = style;
    }

    fn set_left(&mut self, style: CellStyle) {
        self.left = true;
        if self.up == VerticalLine::NoLine && self.down == VerticalLine::NoLine {
            self.style = style;
        }
    }

    fn set_right(&mut self, style: CellStyle, override_style: bool) {
        self.right = true;
        if self.right_style.is_none() || override_style {
            self.right_style = Some(style);
        }
    }

    fn set_horizontal(&mut self, style: CellStyle, override_right_style: bool) {
        self.horizontal = true;
        self.set_left(style);
        self.set_right(style, override_right_style);
    }

    fn chars(&self, style: ResolvedGraphStyle) -> (&'static str, &'static str) {
        match style {
            ResolvedGraphStyle::BoxDrawing => self.box_drawing_chars(),
            ResolvedGraphStyle::BranchDrawing => self.branch_drawing_chars(),
        }
    }

    fn box_drawing_chars(&self) -> (&'static str, &'static str) {
        let (first, second) = get_box_drawing_chars(
            self.up != VerticalLine::NoLine,
            self.down != VerticalLine::NoLine,
            self.left,
            self.right,
        );
        match self.cell_type {
            CellType::Commit => ("○", second),
            CellType::Merge => ("◎", second),
            CellType::Connection => (first, second),
        }
    }

    fn branch_drawing_chars(&self) -> (&'static str, &'static str) {
        const H: &str = "\u{f5d0}";
        let second = if self.right { H } else { " " };
        match self.cell_type {
            CellType::Commit | CellType::Merge => {
                let up = self.up != VerticalLine::NoLine;
                let down = self.down != VerticalLine::NoLine;
                let (commit, merge) = match (up, down, self.left, self.right) {
                    (false, false, false, false) => ("\u{f5ef}", "\u{f5ee}"),
                    (false, false, false, true) => ("\u{f5f1}", "\u{f5f0}"),
                    (false, false, true, false) => ("\u{f5f3}", "\u{f5f2}"),
                    (false, false, true, true) => ("\u{f5f5}", "\u{f5f4}"),
                    (false, true, false, false) => ("\u{f5f7}", "\u{f5f6}"),
                    (true, false, false, false) => ("\u{f5f9}", "\u{f5f8}"),
                    (true, true, false, false) => ("\u{f5fb}", "\u{f5fa}"),
                    (false, true, false, true) => ("\u{f5fd}", "\u{f5fc}"),
                    (false, true, true, false) => ("\u{f5ff}", "\u{f5fe}"),
                    (true, false, false, true) => ("\u{f601}", "\u{f600}"),
                    (true, false, true, false) => ("\u{f603}", "\u{f602}"),
                    (true, true, false, true) => ("\u{f605}", "\u{f604}"),
                    (true, true, true, false) => ("\u{f607}", "\u{f606}"),
                    (false, true, true, true) => ("\u{f609}", "\u{f608}"),
                    (true, false, true, true) => ("\u{f60b}", "\u{f60a}"),
                    (true, true, true, true) => ("\u{f60d}", "\u{f60c}"),
                };
                let first = if self.cell_type == CellType::Merge {
                    merge
                } else {
                    commit
                };
                (first, second)
            }
            CellType::Connection => {
                if self.horizontal_on_top {
                    return (H, second);
                }
                let first = match (self.up, self.down, self.horizontal) {
                    (VerticalLine::NoLine, VerticalLine::NoLine, false) => Some(" "),
                    (VerticalLine::NoLine, VerticalLine::NoLine, true) => Some(H),
                    (VerticalLine::Straight, VerticalLine::Straight, _) => Some("\u{f5d1}"),
                    (VerticalLine::ToLeft, VerticalLine::NoLine, false) => Some("\u{f5d9}"),
                    (VerticalLine::ToRight, VerticalLine::NoLine, false) => Some("\u{f5d8}"),
                    (VerticalLine::NoLine, VerticalLine::ToLeft, false) => Some("\u{f5d7}"),
                    (VerticalLine::NoLine, VerticalLine::ToRight, false) => Some("\u{f5d6}"),
                    (VerticalLine::ToLeft, VerticalLine::NoLine, true) => Some("\u{f5e3}"),
                    (VerticalLine::ToRight, VerticalLine::NoLine, true) => Some("\u{f5e4}"),
                    (VerticalLine::NoLine, VerticalLine::ToLeft, true) => Some("\u{f5e0}"),
                    (VerticalLine::NoLine, VerticalLine::ToRight, true) => Some("\u{f5e1}"),
                    (VerticalLine::ToLeft, VerticalLine::ToLeft, false) => Some("\u{f5df}"),
                    (VerticalLine::ToRight, VerticalLine::ToRight, false) => Some("\u{f5dc}"),
                    (VerticalLine::ToLeft, VerticalLine::ToLeft, true) => Some("\u{f5e8}"),
                    (VerticalLine::ToRight, VerticalLine::ToRight, true) => Some("\u{f5e9}"),
                    (VerticalLine::ToLeft, VerticalLine::ToRight, true) => Some("\u{f5ec}"),
                    (VerticalLine::ToRight, VerticalLine::ToLeft, true) => Some("\u{f5ed}"),
                    _ => None,
                };
                let ch = first.unwrap_or_else(|| {
                    get_box_drawing_chars(
                        self.up != VerticalLine::NoLine,
                        self.down != VerticalLine::NoLine,
                        self.left,
                        self.right,
                    )
                    .0
                });
                (ch, second)
            }
        }
    }
}

fn get_box_drawing_chars(up: bool, down: bool, left: bool, right: bool) -> (&'static str, &'static str) {
    match (up, down, left, right) {
        (true, true, true, true) => ("│", "─"),
        (true, true, true, false) => ("│", " "),
        (true, true, false, true) => ("│", "─"),
        (true, true, false, false) => ("│", " "),
        (true, false, true, true) => ("┴", "─"),
        (true, false, true, false) => ("╯", " "),
        (true, false, false, true) => ("╰", "─"),
        (true, false, false, false) => ("╵", " "),
        (false, true, true, true) => ("┬", "─"),
        (false, true, true, false) => ("╮", " "),
        (false, true, false, true) => ("╭", "─"),
        (false, true, false, false) => ("╷", " "),
        (false, false, true, true) => ("─", "─"),
        (false, false, true, false) => ("─", " "),
        (false, false, false, true) => ("╶", "─"),
        (false, false, false, false) => (" ", " "),
    }
}

fn line_towards(pos: i16, other_pos: i16) -> VerticalLine {
    if other_pos < pos {
        VerticalLine::ToLeft
    } else if other_pos > pos {
        VerticalLine::ToRight
    } else {
        VerticalLine::Straight
    }
}

/// Deterministic lane/author color index (ported from lazygit's author-based pipe coloring).
fn color_for_commit(commit: &CommitEntry) -> usize {
    let key = if !commit.author.is_empty() {
        commit.author.as_bytes()
    } else {
        commit.sha.as_bytes()
    };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in key {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash as usize) % LANE_TOKENS.len()
}

/// Compute single-row-per-commit `Pipe` sets for a topologically ordered commit list
/// (faithful Rust port of `lazygit`'s `graph.GetPipeSets`).
pub fn compute_pipe_sets(commits: &[CommitEntry]) -> Vec<Vec<Pipe>> {
    if commits.is_empty() {
        return Vec::new();
    }

    let mut pipes = vec![Pipe {
        from_pos: 0,
        to_pos: 0,
        from_hash: START_COMMIT_HASH.to_string(),
        to_hash: commits[0].sha.clone(),
        kind: PipeKind::Starts,
        color_idx: 0,
    }];

    let mut out = Vec::with_capacity(commits.len());
    for commit in commits {
        pipes = get_next_pipes(&pipes, commit);
        out.push(pipes.clone());
    }
    out
}

fn get_next_pipes(prev_pipes: &[Pipe], commit: &CommitEntry) -> Vec<Pipe> {
    let current_pipes: Vec<&Pipe> = prev_pipes
        .iter()
        .filter(|p| p.kind != PipeKind::Terminates && p.to_hash != EMPTY_TREE_HASH)
        .collect();

    let max_pos = current_pipes
        .iter()
        .map(|p| p.to_pos)
        .max()
        .unwrap_or(-1);

    let pos = current_pipes
        .iter()
        .find(|p| p.to_hash == commit.sha)
        .map(|p| p.to_pos)
        .unwrap_or(max_pos + 1);

    let mut new_pipes = Vec::with_capacity(current_pipes.len() + commit.parents.len().max(1));
    let mut taken_spots: HashSet<i16> = HashSet::new();
    let mut traversed_spots: HashSet<i16> = HashSet::new();

    let commit_color = color_for_commit(commit);
    let first_parent = commit
        .parents
        .first()
        .cloned()
        .unwrap_or_else(|| EMPTY_TREE_HASH.to_string());

    new_pipes.push(Pipe {
        from_pos: pos,
        to_pos: pos,
        from_hash: commit.sha.clone(),
        to_hash: first_parent,
        kind: PipeKind::Starts,
        color_idx: commit_color,
    });

    let mut traversed_for_continuing: HashSet<i16> = HashSet::new();
    for pipe in &current_pipes {
        if pipe.to_hash != commit.sha {
            traversed_for_continuing.insert(pipe.to_pos);
        }
    }

    let traverse = |from: i16,
                    to: i16,
                    traversed: &mut HashSet<i16>,
                    taken: &mut HashSet<i16>| {
        let (lo, hi) = if from <= to { (from, to) } else { (to, from) };
        for i in lo..=hi {
            traversed.insert(i);
        }
        taken.insert(to);
    };

    for pipe in &current_pipes {
        if pipe.to_hash == commit.sha {
            new_pipes.push(Pipe {
                from_pos: pipe.to_pos,
                to_pos: pos,
                from_hash: pipe.from_hash.clone(),
                to_hash: pipe.to_hash.clone(),
                kind: PipeKind::Terminates,
                color_idx: pipe.color_idx,
            });
            traverse(pipe.to_pos, pos, &mut traversed_spots, &mut taken_spots);
        } else if pipe.to_pos < pos {
            let mut avail: i16 = 0;
            while traversed_spots.contains(&avail) {
                avail += 1;
            }
            new_pipes.push(Pipe {
                from_pos: pipe.to_pos,
                to_pos: avail,
                from_hash: pipe.from_hash.clone(),
                to_hash: pipe.to_hash.clone(),
                kind: PipeKind::Continues,
                color_idx: pipe.color_idx,
            });
            traverse(pipe.to_pos, avail, &mut traversed_spots, &mut taken_spots);
        }
    }

    // Secondary parents for merge commits
    if commit.parents.len() > 1 {
        for parent in &commit.parents[1..] {
            let mut avail: i16 = 0;
            while taken_spots.contains(&avail) || traversed_for_continuing.contains(&avail) {
                avail += 1;
            }
            new_pipes.push(Pipe {
                from_pos: pos,
                to_pos: avail,
                from_hash: commit.sha.clone(),
                to_hash: parent.clone(),
                kind: PipeKind::Starts,
                color_idx: commit_color,
            });
            taken_spots.insert(avail);
        }
    }

    for pipe in &current_pipes {
        if pipe.to_hash != commit.sha && pipe.to_pos > pos {
            let mut last = pipe.to_pos;
            let mut i = pipe.to_pos;
            while i > pos {
                if taken_spots.contains(&i) || traversed_spots.contains(&i) {
                    break;
                }
                last = i;
                i -= 1;
            }
            new_pipes.push(Pipe {
                from_pos: pipe.to_pos,
                to_pos: last,
                from_hash: pipe.from_hash.clone(),
                to_hash: pipe.to_hash.clone(),
                kind: PipeKind::Continues,
                color_idx: pipe.color_idx,
            });
            traverse(pipe.to_pos, last, &mut traversed_spots, &mut taken_spots);
        }
    }

    new_pipes.sort_by(|a, b| a.to_pos.cmp(&b.to_pos).then_with(|| a.kind.cmp(&b.kind)));
    new_pipes
}

/// Render a single commit's graph prefix into semantic `StyledSpan`s, dynamically highlighting
/// all outgoing parent pipes sourced from `selected_sha` (lazygit's signature lineage highlight).
pub fn render_pipe_set(
    pipes: &[Pipe],
    selected_sha: Option<&str>,
    prev_commit_sha: Option<&str>,
    style: ResolvedGraphStyle,
) -> Vec<StyledSpan> {
    if pipes.is_empty() {
        return Vec::new();
    }

    let mut max_pos: i16 = 0;
    let mut commit_pos: i16 = 0;
    let mut start_count = 0usize;
    for pipe in pipes {
        if pipe.kind == PipeKind::Starts {
            start_count += 1;
            commit_pos = pipe.from_pos;
        } else if pipe.kind == PipeKind::Terminates {
            commit_pos = pipe.to_pos;
        }
        if pipe.right() > max_pos {
            max_pos = pipe.right();
        }
    }
    let is_merge = start_count > 1;
    let mut cells = vec![Cell::new(); (max_pos.max(0) as usize) + 1];

    let render_pipe = |cells: &mut [Cell], pipe: &Pipe, cstyle: CellStyle, override_right: bool| {
        let left = pipe.left() as usize;
        let right = pipe.right() as usize;
        if left != right {
            for cell in cells.iter_mut().take(right).skip(left + 1) {
                cell.set_horizontal(cstyle, override_right);
            }
            cells[left].set_right(cstyle, override_right);
            cells[right].set_left(cstyle);
        }
        if pipe.kind == PipeKind::Starts || pipe.kind == PipeKind::Continues {
            cells[pipe.to_pos as usize]
                .set_down(cstyle, line_towards(pipe.to_pos, pipe.from_pos));
        }
        if pipe.kind == PipeKind::Terminates || pipe.kind == PipeKind::Continues {
            cells[pipe.from_pos as usize]
                .set_up(cstyle, line_towards(pipe.from_pos, pipe.to_pos));
        }
    };

    // Only highlight lineage on the immediately following commit if there is an actual visible
    // pipe involved (prevents lighting up two contiguous linear commits unnecessarily).
    let mut highlight = true;
    if let (Some(prev), Some(sel)) = (prev_commit_sha, selected_sha)
        && prev == sel
    {
        highlight = false;
        for pipe in pipes {
            if pipe.from_hash == sel
                && (pipe.kind != PipeKind::Terminates || pipe.from_pos != pipe.to_pos)
            {
                highlight = true;
            }
        }
    }

    let mut selected_pipes: Vec<&Pipe> = Vec::new();
    let mut non_selected_pipes: Vec<&Pipe> = Vec::new();
    for pipe in pipes {
        if highlight && selected_sha.is_some_and(|sel| pipe.from_hash == sel) {
            selected_pipes.push(pipe);
        } else {
            non_selected_pipes.push(pipe);
        }
    }

    for pipe in &non_selected_pipes {
        if pipe.kind == PipeKind::Starts {
            render_pipe(&mut cells, pipe, CellStyle::Lane(pipe.color_idx), true);
        }
    }
    for pipe in &non_selected_pipes {
        if pipe.kind == PipeKind::Starts {
            continue;
        }
        if pipe.kind == PipeKind::Terminates
            && pipe.from_pos == commit_pos
            && pipe.to_pos == commit_pos
        {
            if pipe.from_hash != START_COMMIT_HASH {
                cells[commit_pos as usize].up = VerticalLine::Straight;
            }
            continue;
        }
        render_pipe(&mut cells, pipe, CellStyle::Lane(pipe.color_idx), false);
    }

    if style == ResolvedGraphStyle::BoxDrawing {
        for pipe in &selected_pipes {
            for i in pipe.left()..=pipe.right() {
                cells[i as usize].reset();
            }
        }
    }
    for pipe in &selected_pipes {
        render_pipe(&mut cells, pipe, CellStyle::Highlight, true);
        if pipe.to_pos == commit_pos {
            cells[pipe.to_pos as usize].style = CellStyle::Highlight;
        }
    }

    // Root commits have no downward pipe below them.
    for pipe in pipes {
        if pipe.kind == PipeKind::Starts && pipe.to_hash == EMPTY_TREE_HASH {
            cells[pipe.to_pos as usize].down = VerticalLine::NoLine;
        }
    }

    // In BranchDrawing mode, draw highlighted horizontal pipes over non-highlighted verticals.
    if style == ResolvedGraphStyle::BranchDrawing {
        for pipe in &selected_pipes {
            let left = pipe.left() as usize;
            let right = pipe.right() as usize;
            for cell in cells.iter_mut().take(right).skip(left + 1) {
                if cell.up == VerticalLine::Straight
                    && cell.down == VerticalLine::Straight
                    && cell.style != CellStyle::Highlight
                {
                    cell.horizontal_on_top = true;
                    cell.style = CellStyle::Highlight;
                }
            }
        }
    }

    cells[commit_pos as usize].cell_type = if is_merge {
        CellType::Merge
    } else {
        CellType::Commit
    };

    // Emit coalesced StyledSpans
    let mut spans: Vec<StyledSpan> = Vec::with_capacity(cells.len() * 2);
    let mut cur_text = String::new();
    let mut cur_style: Option<CellStyle> = None;

    let flush = |text: &mut String, st: Option<CellStyle>, out: &mut Vec<StyledSpan>| {
        if text.is_empty() {
            return;
        }
        let chunk = std::mem::take(text);
        let span = match st.unwrap_or(CellStyle::Default) {
            CellStyle::Default => StyledSpan::plain(chunk).fg(ThemeToken::FgMuted),
            CellStyle::Lane(idx) => StyledSpan::plain(chunk).fg(LANE_TOKENS[idx % LANE_TOKENS.len()]),
            CellStyle::Highlight => StyledSpan::plain(chunk)
                .fg(ThemeToken::FgPrimary)
                .bold(),
        };
        out.push(span);
    };

    for cell in &cells {
        let (first, second) = cell.chars(style);
        let first_style = cell.style;
        let second_style = if second == " " {
            CellStyle::Default
        } else {
            cell.right_style.unwrap_or(cell.style)
        };

        for (ch, st) in [(first, first_style), (second, second_style)] {
            if cur_style != Some(st) {
                flush(&mut cur_text, cur_style, &mut spans);
                cur_style = Some(st);
            }
            cur_text.push_str(ch);
        }
    }
    flush(&mut cur_text, cur_style, &mut spans);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(sha: &str, parents: &[&str]) -> CommitEntry {
        CommitEntry {
            sha: sha.to_string(),
            parents: parents.iter().map(|s| (*s).to_string()).collect(),
            short_sha: sha.to_string(),
            author: "dev".to_string(),
            relative_time: "1m".to_string(),
            refs: String::new(),
            subject: format!("commit {sha}"),
        }
    }

    fn render_plain(commits: &[CommitEntry]) -> Vec<String> {
        let pipe_sets = compute_pipe_sets(commits);
        pipe_sets
            .iter()
            .enumerate()
            .map(|(i, ps)| {
                let prev = i.checked_sub(1).map(|p| commits[p].sha.as_str());
                let spans = render_pipe_set(ps, None, prev, ResolvedGraphStyle::BoxDrawing);
                let s: String = spans.into_iter().map(|sp| sp.text).collect();
                s.trim_end().to_string()
            })
            .collect()
    }

    #[test]
    fn renders_lazygit_merges_and_lane_compaction() {
        let commits = vec![
            mk("1", &["2"]),
            mk("2", &["3", "4"]),
            mk("4", &["3", "5"]),
            mk("3", &["5"]),
            mk("5", &["6"]),
            mk("6", &["7"]),
        ];
        assert_eq!(
            render_plain(&commits),
            vec![
                "○",
                "◎─╮",
                "│ ◎─╮",
                "○─╯ │",
                "○───╯",
                "○",
            ]
        );
    }

    #[test]
    fn renders_lazygit_unrelated_history_and_crossings() {
        let commits = vec![
            mk("1", &["2"]),
            mk("2", &["3", "4"]),
            mk("3", &["5", "4"]),
            mk("5", &["7", "8"]),
            mk("4", &["7"]),
            mk("7", &["11"]),
        ];
        assert_eq!(
            render_plain(&commits),
            vec![
                "○",
                "◎─╮",
                "◎─│─╮",
                "◎─│─│─╮",
                "│ ○─╯ │",
                "○─╯ ╭─╯",
            ]
        );
    }

    #[test]
    fn highlights_selected_commit_lineage_pipes() {
        let commits = vec![
            mk("m1", &["p1", "p2"]),
            mk("p2", &["p1"]),
            mk("p1", &[]),
        ];
        let pipe_sets = compute_pipe_sets(&commits);
        let spans = render_pipe_set(
            &pipe_sets[0],
            Some("m1"),
            None,
            ResolvedGraphStyle::BoxDrawing,
        );
        assert!(spans.iter().any(|s| s.bold && s.text.contains('◎')));
        assert!(spans.iter().any(|s| s.bold && s.text.contains('╮')));

        // Verify BranchDrawing PUA glyphs also produce valid output for Kitty/Ghostty
        let pua_spans = render_pipe_set(
            &pipe_sets[0],
            Some("m1"),
            None,
            ResolvedGraphStyle::BranchDrawing,
        );
        let pua_text: String = pua_spans.into_iter().map(|s| s.text).collect();
        assert!(pua_text.contains('\u{f5fc}')); // merge with down + right
    }
}
