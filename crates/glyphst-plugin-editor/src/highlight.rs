use glyphst_sdk::ThemeToken;
use std::collections::HashMap;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

const HIGHLIGHT_NAMES: &[&str] = &[
    "attribute",
    "comment",
    "constant",
    "constant.builtin",
    "constructor",
    "escape",
    "function",
    "function.builtin",
    "function.macro",
    "function.method",
    "keyword",
    "label",
    "markup.heading",
    "markup.italic",
    "markup.link",
    "markup.link.label",
    "markup.link.url",
    "markup.list",
    "markup.quote",
    "markup.raw",
    "markup.strong",
    "number",
    "operator",
    "property",
    "punctuation",
    "punctuation.bracket",
    "punctuation.delimiter",
    "punctuation.special",
    "string",
    "string.special",
    "type",
    "type.builtin",
    "variable",
    "variable.builtin",
    "variable.parameter",
];

fn capture_to_token(idx: usize) -> ThemeToken {
    let name = HIGHLIGHT_NAMES.get(idx).copied().unwrap_or("");
    match name {
        "keyword" => ThemeToken::SyntaxKeyword,
        "string" | "string.special" | "escape" => ThemeToken::SyntaxString,
        "function" | "function.builtin" | "function.macro" | "function.method" => {
            ThemeToken::SyntaxFunction
        }
        "type" | "type.builtin" | "constructor" => ThemeToken::SyntaxType,
        "comment" | "markup.quote" => ThemeToken::SyntaxComment,
        "number" => ThemeToken::SyntaxNumber,
        "operator" => ThemeToken::SyntaxOperator,
        "constant" | "constant.builtin" => ThemeToken::SyntaxConstant,
        "attribute" | "label" => ThemeToken::SyntaxAttribute,
        "punctuation" | "punctuation.bracket" | "punctuation.delimiter" | "punctuation.special" => {
            ThemeToken::SyntaxPunctuation
        }
        "markup.heading" => ThemeToken::SyntaxHeading,
        "markup.link" | "markup.link.label" | "markup.link.url" => ThemeToken::SyntaxLink,
        "markup.italic" | "markup.strong" | "markup.list" => ThemeToken::SyntaxEmphasis,
        "markup.raw" => ThemeToken::SyntaxString,
        "property" => ThemeToken::AccentPrimary,
        _ => ThemeToken::SyntaxVariable,
    }
}

/// Tree-sitter syntax highlighter mapping captures directly to semantic `ThemeToken`s.
pub struct TreeSitterHighlighter {
    configs: HashMap<&'static str, HighlightConfiguration>,
}

impl Default for TreeSitterHighlighter {
    fn default() -> Self {
        Self::new()
    }
}

impl TreeSitterHighlighter {
    pub fn new() -> Self {
        let mut configs = HashMap::new();

        if let Ok(mut rust_cfg) = HighlightConfiguration::new(
            tree_sitter_rust::LANGUAGE.into(),
            "rust",
            tree_sitter_rust::HIGHLIGHTS_QUERY,
            tree_sitter_rust::INJECTIONS_QUERY,
            "",
        ) {
            rust_cfg.configure(HIGHLIGHT_NAMES);
            configs.insert("rust", rust_cfg);
        }

        if let Ok(mut json_cfg) = HighlightConfiguration::new(
            tree_sitter_json::LANGUAGE.into(),
            "json",
            tree_sitter_json::HIGHLIGHTS_QUERY,
            "",
            "",
        ) {
            json_cfg.configure(HIGHLIGHT_NAMES);
            configs.insert("json", json_cfg);
        }

        if let Ok(mut md_cfg) = HighlightConfiguration::new(
            tree_sitter_md::LANGUAGE.into(),
            "markdown",
            tree_sitter_md::HIGHLIGHT_QUERY_BLOCK,
            tree_sitter_md::INJECTION_QUERY_BLOCK,
            "",
        ) {
            md_cfg.configure(HIGHLIGHT_NAMES);
            configs.insert("markdown", md_cfg);
        }

        if let Ok(mut md_inline_cfg) = HighlightConfiguration::new(
            tree_sitter_md::INLINE_LANGUAGE.into(),
            "markdown_inline",
            tree_sitter_md::HIGHLIGHT_QUERY_INLINE,
            "",
            "",
        ) {
            md_inline_cfg.configure(HIGHLIGHT_NAMES);
            configs.insert("markdown_inline", md_inline_cfg);
        }

        Self { configs }
    }

    pub fn language_for_ext(ext: Option<&str>) -> Option<&'static str> {
        match ext?.to_ascii_lowercase().as_str() {
            "rs" => Some("rust"),
            "json" => Some("json"),
            "md" | "markdown" => Some("markdown"),
            _ => None,
        }
    }

    /// Highlight `source` and return per-line `(start_char_col, end_char_col, ThemeToken)` spans.
    pub fn highlight_lines(&self, lang: &str, source: &str) -> Vec<Vec<(usize, usize, ThemeToken)>> {
        let line_count = source.split('\n').count().max(1);
        let mut per_line: Vec<Vec<(usize, usize, ThemeToken)>> = vec![Vec::new(); line_count];

        let Some(cfg) = self.configs.get(lang) else {
            return per_line;
        };

        // Precompute byte offset of each line start
        let mut line_starts = vec![0usize];
        for (idx, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(idx + 1);
            }
        }

        let mut highlighter = Highlighter::new();
        let Ok(events) = highlighter.highlight(cfg, source.as_bytes(), None, None, |inj_lang| {
            let key = match inj_lang {
                "rs" | "rust" => "rust",
                "json" => "json",
                "markdown_inline" => "markdown_inline",
                _ => inj_lang,
            };
            self.configs.get(key)
        }) else {
            return per_line;
        };

        let mut stack: Vec<ThemeToken> = Vec::new();
        for ev in events {
            let Ok(ev) = ev else { break };
            match ev {
                HighlightEvent::HighlightStart(h) => stack.push(capture_to_token(h.0)),
                HighlightEvent::HighlightEnd => {
                    stack.pop();
                }
                HighlightEvent::Source { start, end } => {
                    let Some(&tok) = stack.last() else {
                        continue;
                    };
                    if start >= end || end > source.len() {
                        continue;
                    }
                    push_byte_span_to_lines(source, &line_starts, start, end, tok, &mut per_line);
                }
            }
        }

        per_line
    }
}

fn push_byte_span_to_lines(
    source: &str,
    line_starts: &[usize],
    start: usize,
    end: usize,
    token: ThemeToken,
    out: &mut [Vec<(usize, usize, ThemeToken)>],
) {
    let mut cur = start;
    while cur < end {
        let line_idx = match line_starts.binary_search(&cur) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = line_starts[line_idx];
        let next_line_start = line_starts
            .get(line_idx + 1)
            .copied()
            .unwrap_or(source.len());
        let line_end_no_nl = if next_line_start > line_start
            && source.as_bytes().get(next_line_start - 1) == Some(&b'\n')
        {
            next_line_start - 1
        } else {
            next_line_start
        };

        let seg_end = end.min(line_end_no_nl);
        if cur < seg_end && source.is_char_boundary(cur) && source.is_char_boundary(seg_end) {
            let col_start = source[line_start..cur].chars().count();
            let col_end = col_start + source[cur..seg_end].chars().count();
            if let Some(bucket) = out.get_mut(line_idx) {
                bucket.push((col_start, col_end, token));
            }
        }
        cur = next_line_start.max(cur + 1);
    }
}
