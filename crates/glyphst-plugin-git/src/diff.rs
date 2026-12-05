use glyphst_sdk::{ListRow, RowElement, RowMarkStyle, StyledSpan, ThemeToken};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Added,
    Deleted,
    NoNewline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub old_path: String,
    pub new_path: String,
    pub header_lines: Vec<String>,
    pub is_binary: bool,
    pub is_untracked: bool,
    pub hunks: Vec<DiffHunk>,
}

/// Flattened navigable row rendered in the right-hand interactive Diff/Patch Inspector.
#[derive(Debug, Clone)]
pub enum DiffDisplayRow {
    Info {
        text: String,
        token: ThemeToken,
    },
    FileHeader {
        file_idx: usize,
        path: String,
        added: usize,
        deleted: usize,
    },
    HunkHeader {
        file_idx: usize,
        hunk_idx: usize,
        header: String,
    },
    Line {
        file_idx: usize,
        hunk_idx: usize,
        line_idx: usize,
        kind: DiffLineKind,
        old_line: Option<usize>,
        new_line: Option<usize>,
        text: String,
    },
}

impl DiffDisplayRow {
    pub fn hunk_ref(&self) -> Option<(usize, usize)> {
        match self {
            Self::HunkHeader {
                file_idx, hunk_idx, ..
            }
            | Self::Line {
                file_idx, hunk_idx, ..
            } => Some((*file_idx, *hunk_idx)),
            _ => None,
        }
    }

    pub fn line_ref(&self) -> Option<(usize, usize, usize)> {
        match self {
            Self::Line {
                file_idx,
                hunk_idx,
                line_idx,
                ..
            } => Some((*file_idx, *hunk_idx, *line_idx)),
            _ => None,
        }
    }

    pub fn target_line_zero_based(&self) -> Option<(usize, usize)> {
        match self {
            Self::Line {
                file_idx,
                old_line,
                new_line,
                ..
            } => {
                let ln = new_line.or(*old_line).unwrap_or(1).saturating_sub(1);
                Some((*file_idx, ln))
            }
            Self::HunkHeader { file_idx, .. } | Self::FileHeader { file_idx, .. } => {
                Some((*file_idx, 0))
            }
            Self::Info { .. } => None,
        }
    }
}

/// Parse standard `git diff` / `git show` unified diff output into structured `FileDiff`s.
pub fn parse_unified_diff(raw: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut cur_file: Option<FileDiff> = None;
    let mut cur_hunk: Option<DiffHunk> = None;
    let mut old_ln = 0usize;
    let mut new_ln = 0usize;

    let flush_hunk = |f: &mut Option<FileDiff>, h: &mut Option<DiffHunk>| {
        if let (Some(file), Some(hunk)) = (f.as_mut(), h.take()) {
            file.hunks.push(hunk);
        }
    };

    for line in raw.lines() {
        if line.starts_with("diff --git ") {
            flush_hunk(&mut cur_file, &mut cur_hunk);
            if let Some(f) = cur_file.take() {
                files.push(f);
            }
            let (old_path, new_path) = parse_diff_git_paths(line);
            cur_file = Some(FileDiff {
                old_path,
                new_path,
                header_lines: vec![line.to_string()],
                is_binary: false,
                is_untracked: false,
                hunks: Vec::new(),
            });
            continue;
        }

        let Some(file) = cur_file.as_mut() else {
            continue;
        };

        if cur_hunk.is_none() {
            if line.starts_with("@@ ") {
                if let Some((os, oc, ns, nc)) = parse_hunk_header(line) {
                    old_ln = os;
                    new_ln = ns;
                    cur_hunk = Some(DiffHunk {
                        old_start: os,
                        old_count: oc,
                        new_start: ns,
                        new_count: nc,
                        header: line.to_string(),
                        lines: Vec::new(),
                    });
                }
            } else {
                if let Some(p) = line.strip_prefix("--- a/") {
                    file.old_path = unquote_git_path(p);
                } else if let Some(p) = line.strip_prefix("+++ b/") {
                    file.new_path = unquote_git_path(p);
                } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
                    file.is_binary = true;
                }
                file.header_lines.push(line.to_string());
            }
            continue;
        }

        if line.starts_with("@@ ") {
            flush_hunk(&mut cur_file, &mut cur_hunk);
            if let Some((os, oc, ns, nc)) = parse_hunk_header(line) {
                old_ln = os;
                new_ln = ns;
                cur_hunk = Some(DiffHunk {
                    old_start: os,
                    old_count: oc,
                    new_start: ns,
                    new_count: nc,
                    header: line.to_string(),
                    lines: Vec::new(),
                });
            }
            continue;
        }

        if let Some(hunk) = cur_hunk.as_mut() {
            if let Some(rest) = line.strip_prefix('+') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_line: None,
                    new_line: Some(new_ln),
                    text: rest.to_string(),
                });
                new_ln += 1;
            } else if let Some(rest) = line.strip_prefix('-') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Deleted,
                    old_line: Some(old_ln),
                    new_line: None,
                    text: rest.to_string(),
                });
                old_ln += 1;
            } else if let Some(rest) = line.strip_prefix(' ') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(old_ln),
                    new_line: Some(new_ln),
                    text: rest.to_string(),
                });
                old_ln += 1;
                new_ln += 1;
            } else if line.starts_with("\\ No newline") {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::NoNewline,
                    old_line: None,
                    new_line: None,
                    text: line.to_string(),
                });
            } else if line.is_empty() {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(old_ln),
                    new_line: Some(new_ln),
                    text: String::new(),
                });
                old_ln += 1;
                new_ln += 1;
            }
        }
    }

    flush_hunk(&mut cur_file, &mut cur_hunk);
    if let Some(f) = cur_file.take() {
        files.push(f);
    }
    files
}

/// Build a synthetic unified `FileDiff` for an untracked working-tree file so it previews cleanly.
pub fn synthetic_untracked_diff(rel_path: &str, bytes: &[u8]) -> FileDiff {
    let sample = &bytes[..bytes.len().min(8 * 1024)];
    let is_binary = sample.contains(&0);
    let header_lines = vec![
        format!("diff --git a/{rel_path} b/{rel_path}"),
        "new file mode 100644".to_string(),
        "--- /dev/null".to_string(),
        format!("+++ b/{rel_path}"),
    ];
    if is_binary {
        return FileDiff {
            old_path: rel_path.to_string(),
            new_path: rel_path.to_string(),
            header_lines,
            is_binary: true,
            is_untracked: true,
            hunks: Vec::new(),
        };
    }

    let text = String::from_utf8_lossy(bytes);
    let raw_lines: Vec<&str> = text.lines().take(1200).collect();
    let count = raw_lines.len();
    let lines: Vec<DiffLine> = raw_lines
        .into_iter()
        .enumerate()
        .map(|(i, l)| DiffLine {
            kind: DiffLineKind::Added,
            old_line: None,
            new_line: Some(i + 1),
            text: l.to_string(),
        })
        .collect();
    let hunks = if count == 0 {
        Vec::new()
    } else {
        vec![DiffHunk {
            old_start: 0,
            old_count: 0,
            new_start: 1,
            new_count: count,
            header: format!("@@ -0,0 +1,{count} @@ (untracked)"),
            lines,
        }]
    };
    FileDiff {
        old_path: rel_path.to_string(),
        new_path: rel_path.to_string(),
        header_lines,
        is_binary: false,
        is_untracked: true,
        hunks,
    }
}

/// Format a synthetic unified diff string (used by `git://diff/<path>` for untracked files).
pub fn format_file_diff_as_unified(file: &FileDiff) -> String {
    let mut out = String::new();
    for h in &file.header_lines {
        out.push_str(h);
        out.push('\n');
    }
    if file.is_binary {
        out.push_str("Binary file (untracked)\n");
        return out;
    }
    for hunk in &file.hunks {
        out.push_str(&hunk.header);
        out.push('\n');
        for l in &hunk.lines {
            match l.kind {
                DiffLineKind::Context => {
                    out.push(' ');
                    out.push_str(&l.text);
                    out.push('\n');
                }
                DiffLineKind::Added => {
                    out.push('+');
                    out.push_str(&l.text);
                    out.push('\n');
                }
                DiffLineKind::Deleted => {
                    out.push('-');
                    out.push_str(&l.text);
                    out.push('\n');
                }
                DiffLineKind::NoNewline => {
                    out.push_str(&l.text);
                    out.push('\n');
                }
            }
        }
    }
    out
}

/// Build a valid single-hunk unified patch suitable for `git apply --cached` or `--reverse`.
pub fn build_hunk_patch(file: &FileDiff, hunk_idx: usize) -> Option<String> {
    let hunk = file.hunks.get(hunk_idx)?;
    let mut out = String::new();
    for h in &file.header_lines {
        out.push_str(h);
        out.push('\n');
    }
    out.push_str(&hunk.header);
    out.push('\n');
    for line in &hunk.lines {
        match line.kind {
            DiffLineKind::Context => {
                out.push(' ');
                out.push_str(&line.text);
                out.push('\n');
            }
            DiffLineKind::Added => {
                out.push('+');
                out.push_str(&line.text);
                out.push('\n');
            }
            DiffLineKind::Deleted => {
                out.push('-');
                out.push_str(&line.text);
                out.push('\n');
            }
            DiffLineKind::NoNewline => {
                out.push_str(&line.text);
                out.push('\n');
            }
        }
    }
    Some(out)
}

/// Build a surgical line-range unified patch for `start_line..=end_line` inside `hunk_idx`.
///
/// - When `reverse == false` (staging unstaged lines with `git apply --cached`):
///   selected `+`/`-` stay `+`/`-`; unselected `+` are omitted; unselected `-` become `' '` context.
/// - When `reverse == true` (unstaging staged lines or discarding unstaged lines with `git apply --reverse`):
///   selected `+`/`-` stay `+`/`-`; unselected `+` become `' '` context; unselected `-` are omitted.
pub fn build_line_range_patch(
    file: &FileDiff,
    hunk_idx: usize,
    start_line: usize,
    end_line: usize,
    reverse: bool,
) -> Option<String> {
    let hunk = file.hunks.get(hunk_idx)?;
    if hunk.lines.is_empty() {
        return None;
    }
    let lo = start_line.min(end_line).min(hunk.lines.len() - 1);
    let hi = start_line.max(end_line).min(hunk.lines.len() - 1);

    let mut body: Vec<(char, &str)> = Vec::with_capacity(hunk.lines.len());
    let mut old_count = 0usize;
    let mut new_count = 0usize;
    let mut has_change = false;
    let mut prev_emitted = false;

    for (idx, line) in hunk.lines.iter().enumerate() {
        let in_sel = idx >= lo && idx <= hi;
        match line.kind {
            DiffLineKind::Context => {
                body.push((' ', &line.text));
                old_count += 1;
                new_count += 1;
                prev_emitted = true;
            }
            DiffLineKind::Added => {
                if in_sel {
                    body.push(('+', &line.text));
                    new_count += 1;
                    has_change = true;
                    prev_emitted = true;
                } else if reverse {
                    body.push((' ', &line.text));
                    old_count += 1;
                    new_count += 1;
                    prev_emitted = true;
                } else {
                    prev_emitted = false;
                }
            }
            DiffLineKind::Deleted => {
                if in_sel {
                    body.push(('-', &line.text));
                    old_count += 1;
                    has_change = true;
                    prev_emitted = true;
                } else if !reverse {
                    body.push((' ', &line.text));
                    old_count += 1;
                    new_count += 1;
                    prev_emitted = true;
                } else {
                    prev_emitted = false;
                }
            }
            DiffLineKind::NoNewline => {
                if prev_emitted {
                    body.push(('\\', &line.text));
                }
            }
        }
    }

    if !has_change {
        return None;
    }

    // Adjust /dev/null & new/deleted file mode headers if partial selection leaves content on both sides.
    let mut out = String::new();
    let keep_old_file = old_count > 0;
    let keep_new_file = new_count > 0;
    for h in &file.header_lines {
        if keep_old_file && h.starts_with("new file mode ") {
            continue;
        }
        if keep_new_file && h.starts_with("deleted file mode ") {
            continue;
        }
        if h.starts_with("index ") {
            continue;
        }
        if keep_old_file && h == "--- /dev/null" {
            out.push_str(&format!("--- a/{}\n", file.new_path));
            continue;
        }
        if keep_new_file && h == "+++ /dev/null" {
            out.push_str(&format!("+++ b/{}\n", file.old_path));
            continue;
        }
        out.push_str(h);
        out.push('\n');
    }

    let old_start = if old_count == 0 {
        0
    } else {
        hunk.old_start.max(1)
    };
    let new_start = if new_count == 0 {
        0
    } else {
        hunk.new_start.max(1)
    };
    out.push_str(&format!(
        "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
    ));

    for (prefix, text) in body {
        if prefix == '\\' {
            out.push_str(text);
        } else {
            out.push(prefix);
            out.push_str(text);
        }
        out.push('\n');
    }
    Some(out)
}

/// Flatten parsed `FileDiff`s (and optional leading commit/stash preamble lines) into navigable rows.
pub fn flatten_diff_rows(
    preamble: &[(String, ThemeToken)],
    files: &[FileDiff],
) -> Vec<DiffDisplayRow> {
    let mut rows = Vec::new();
    for (text, token) in preamble {
        rows.push(DiffDisplayRow::Info {
            text: text.clone(),
            token: *token,
        });
    }
    for (fi, f) in files.iter().enumerate() {
        let mut added = 0usize;
        let mut deleted = 0usize;
        for h in &f.hunks {
            for l in &h.lines {
                match l.kind {
                    DiffLineKind::Added => added += 1,
                    DiffLineKind::Deleted => deleted += 1,
                    _ => {}
                }
            }
        }
        let path = if f.new_path != "/dev/null" && !f.new_path.is_empty() {
            f.new_path.clone()
        } else {
            f.old_path.clone()
        };
        rows.push(DiffDisplayRow::FileHeader {
            file_idx: fi,
            path,
            added,
            deleted,
        });
        if f.is_binary {
            rows.push(DiffDisplayRow::Info {
                text: "  Binary file differs".to_string(),
                token: ThemeToken::FgMuted,
            });
            continue;
        }
        for (hi, h) in f.hunks.iter().enumerate() {
            rows.push(DiffDisplayRow::HunkHeader {
                file_idx: fi,
                hunk_idx: hi,
                header: h.header.clone(),
            });
            for (li, l) in h.lines.iter().enumerate() {
                rows.push(DiffDisplayRow::Line {
                    file_idx: fi,
                    hunk_idx: hi,
                    line_idx: li,
                    kind: l.kind,
                    old_line: l.old_line,
                    new_line: l.new_line,
                    text: l.text.clone(),
                });
            }
        }
    }
    rows
}

/// Locate the `(file_idx, hunk_idx)` covering a 0-based buffer line number (for cursor-aware hunk actions in Editor/Pager).
pub fn find_hunk_at_line(files: &[FileDiff], line_zero_based: usize) -> Option<(usize, usize)> {
    let target_1based = line_zero_based + 1;
    for (fi, f) in files.iter().enumerate() {
        for (hi, h) in f.hunks.iter().enumerate() {
            let start = h.new_start.max(1);
            let end = if h.new_count == 0 {
                start
            } else {
                h.new_start + h.new_count - 1
            };
            if target_1based >= start && target_1based <= end {
                return Some((fi, hi));
            }
            // Pure deletion right above line 1 (`@@ -1,2 +0,0 @@`)
            if h.new_start == 0 && h.new_count == 0 && line_zero_based == 0 {
                return Some((fi, hi));
            }
        }
    }
    None
}

/// Convert a `DiffDisplayRow` into a `ListRow` styled cleanly with semantic `ThemeToken::Diff*`.
pub fn diff_row_to_list_row(
    idx: usize,
    row: &DiffDisplayRow,
    selected: bool,
    mark_style: RowMarkStyle,
) -> ListRow {
    let elements = match row {
        DiffDisplayRow::Info { text, token } => {
            vec![RowElement::Text(StyledSpan::plain(text.clone()).fg(*token))]
        }
        DiffDisplayRow::FileHeader {
            path,
            added,
            deleted,
            ..
        } => {
            let mut elems = vec![
                RowElement::Text(
                    StyledSpan::plain(format!("── {path} "))
                        .fg(ThemeToken::AccentPrimary)
                        .bold(),
                ),
                RowElement::Spacer,
            ];
            if *added > 0 {
                elems.push(RowElement::Text(
                    StyledSpan::plain(format!("+{added} "))
                        .fg(ThemeToken::DiffAddedFg)
                        .bold(),
                ));
            }
            if *deleted > 0 {
                elems.push(RowElement::Text(
                    StyledSpan::plain(format!("-{deleted} "))
                        .fg(ThemeToken::DiffDeletedFg)
                        .bold(),
                ));
            }
            elems
        }
        DiffDisplayRow::HunkHeader { header, .. } => {
            vec![RowElement::Text(
                StyledSpan::plain(header.clone())
                    .fg(ThemeToken::StatusInfo)
                    .bold(),
            )]
        }
        DiffDisplayRow::Line {
            kind,
            old_line,
            new_line,
            text,
            ..
        } => {
            let old_s = old_line
                .map(|n| format!("{n:>4}"))
                .unwrap_or_else(|| "    ".into());
            let new_s = new_line
                .map(|n| format!("{n:>4}"))
                .unwrap_or_else(|| "    ".into());
            let gutter = StyledSpan::plain(format!("{old_s} {new_s} │ ")).fg(ThemeToken::FgMuted);
            let content = match kind {
                DiffLineKind::Added => {
                    let s = StyledSpan::plain(format!("+{text}")).fg(ThemeToken::DiffAddedFg);
                    if selected { s } else { s.bg(ThemeToken::DiffAddedBg) }
                }
                DiffLineKind::Deleted => {
                    let s = StyledSpan::plain(format!("-{text}")).fg(ThemeToken::DiffDeletedFg);
                    if selected { s } else { s.bg(ThemeToken::DiffDeletedBg) }
                }
                DiffLineKind::Context => {
                    StyledSpan::plain(format!(" {text}")).fg(ThemeToken::FgPrimary)
                }
                DiffLineKind::NoNewline => StyledSpan::plain(text.clone())
                    .fg(ThemeToken::FgMuted)
                    .italic(),
            };
            vec![RowElement::Text(gutter), RowElement::Text(content)]
        }
    };

    ListRow::from_elements(
        format!("diff-{idx}"),
        elements,
        selected,
        mark_style != RowMarkStyle::None,
    )
    .with_mark_style(mark_style)
}

fn parse_diff_git_paths(line: &str) -> (String, String) {
    let rest = line.strip_prefix("diff --git ").unwrap_or(line);
    if let Some((a, b)) = rest.split_once(" b/") {
        let old = a.strip_prefix("a/").unwrap_or(a);
        return (unquote_git_path(old), unquote_git_path(b));
    }
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() >= 2 {
        let old = parts[0].trim_matches('"').strip_prefix("a/").unwrap_or(parts[0]);
        let new = parts[1].trim_matches('"').strip_prefix("b/").unwrap_or(parts[1]);
        return (old.to_string(), new.to_string());
    }
    (String::new(), String::new())
}

fn unquote_git_path(raw: &str) -> String {
    raw.trim().trim_matches('"').to_string()
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    // Format: @@ -old_start[,old_count] +new_start[,new_count] @@[ optional context]
    let rest = line.strip_prefix("@@ ")?;
    let end = rest.find(" @@")?;
    let range_part = &rest[..end];
    let mut parts = range_part.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let (os, oc) = parse_range_pair(old_part)?;
    let (ns, nc) = parse_range_pair(new_part)?;
    Some((os, oc, ns, nc))
}

fn parse_range_pair(s: &str) -> Option<(usize, usize)> {
    if let Some((a, b)) = s.split_once(',') {
        Some((a.parse().ok()?, b.parse().ok()?))
    } else {
        Some((s.parse().ok()?, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_DIFF: &str = "\
diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,5 +1,6 @@ fn main() {
 line1
-old_a
-old_b
+new_a
+new_b
+new_c
 line4
 line5
";

    #[test]
    fn parses_hunks_and_line_numbers() {
        let files = parse_unified_diff(SAMPLE_DIFF);
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!(f.new_path, "src/lib.rs");
        assert_eq!(f.hunks.len(), 1);
        let h = &f.hunks[0];
        assert_eq!((h.old_start, h.old_count, h.new_start, h.new_count), (1, 5, 1, 6));
        assert_eq!(h.lines.len(), 8);
        assert_eq!(h.lines[0].old_line, Some(1));
        assert_eq!(h.lines[0].new_line, Some(1));
        assert_eq!(h.lines[1].kind, DiffLineKind::Deleted);
        assert_eq!(h.lines[1].old_line, Some(2));
        assert_eq!(h.lines[3].kind, DiffLineKind::Added);
        assert_eq!(h.lines[3].new_line, Some(2));
    }

    #[test]
    fn forward_line_range_patch_stages_only_selected_lines() {
        let files = parse_unified_diff(SAMPLE_DIFF);
        // Select only `new_b` (line index 4)
        let patch = build_line_range_patch(&files[0], 0, 4, 4, false).unwrap();
        // Unselected deletions (`old_a`, `old_b`) become context; unselected additions (`new_a`, `new_c`) omitted.
        assert!(patch.contains("@@ -1,5 +1,6 @@"));
        assert!(patch.contains(" old_a\n"));
        assert!(patch.contains(" old_b\n"));
        assert!(patch.contains("+new_b\n"));
        assert!(!patch.contains("+new_a\n"));
        assert!(!patch.contains("+new_c\n"));
    }

    #[test]
    fn reverse_line_range_patch_unstages_only_selected_lines() {
        let files = parse_unified_diff(SAMPLE_DIFF);
        // Unstage only `new_a` (line index 3)
        let patch = build_line_range_patch(&files[0], 0, 3, 3, true).unwrap();
        // Unselected deletions omitted; unselected additions (`new_b`, `new_c`) become context!
        assert!(patch.contains("+new_a\n"));
        assert!(patch.contains(" new_b\n"));
        assert!(patch.contains(" new_c\n"));
        assert!(!patch.contains("old_a"));
        assert!(!patch.contains("old_b"));
    }
}
