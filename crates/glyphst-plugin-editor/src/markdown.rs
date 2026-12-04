use crate::highlight::TreeSitterHighlighter;
use glyphst_sdk::{StyledSpan, ThemeToken};

/// Render Markdown into formatted, theme-aware `RichText` lines with Tree-sitter highlighted fenced code blocks.
pub fn render_markdown_reader(
    source: &str,
    highlighter: &TreeSitterHighlighter,
) -> Vec<Vec<StyledSpan>> {
    let mut out: Vec<Vec<StyledSpan>> = Vec::new();
    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut code_buf: Vec<String> = Vec::new();

    for raw in source.lines() {
        let trimmed = raw.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if !in_code_block {
                in_code_block = true;
                code_lang = rest.trim().to_ascii_lowercase();
                code_buf.clear();
                let header = if code_lang.is_empty() {
                    "┌─ code".to_string()
                } else {
                    format!("┌─ {code_lang}")
                };
                out.push(vec![StyledSpan::plain(header).fg(ThemeToken::FgMuted)]);
            } else {
                flush_code_block(&code_lang, &code_buf, highlighter, &mut out);
                out.push(vec![StyledSpan::plain("└─").fg(ThemeToken::FgMuted)]);
                in_code_block = false;
                code_lang.clear();
                code_buf.clear();
            }
            continue;
        }

        if in_code_block {
            code_buf.push(raw.to_string());
            continue;
        }

        if let Some(h1) = trimmed.strip_prefix("# ") {
            out.push(vec![StyledSpan::plain(h1.to_string())
                .fg(ThemeToken::SyntaxHeading)
                .bold()]);
            out.push(vec![StyledSpan::plain("═".repeat(h1.chars().count().min(60)))
                .fg(ThemeToken::AccentPrimary)]);
        } else if let Some(h2) = trimmed.strip_prefix("## ") {
            out.push(vec![StyledSpan::plain(h2.to_string())
                .fg(ThemeToken::SyntaxHeading)
                .bold()]);
            out.push(vec![StyledSpan::plain("─".repeat(h2.chars().count().min(50)))
                .fg(ThemeToken::BorderSubtle)]);
        } else if let Some(h3) = trimmed.strip_prefix("### ") {
            out.push(vec![StyledSpan::plain(format!("▸ {h3}"))
                .fg(ThemeToken::AccentSecondary)
                .bold()]);
        } else if let Some(quote) = trimmed.strip_prefix("> ") {
            out.push(vec![
                StyledSpan::plain("│ ").fg(ThemeToken::AccentSecondary),
                StyledSpan::plain(quote.to_string())
                    .fg(ThemeToken::FgSecondary)
                    .italic(),
            ]);
        } else if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* "))
        {
            let indent = raw.len().saturating_sub(trimmed.len());
            let mut spans = vec![
                StyledSpan::plain(" ".repeat(indent)),
                StyledSpan::plain("• ").fg(ThemeToken::AccentPrimary).bold(),
            ];
            spans.extend(parse_inline_markdown(item));
            out.push(spans);
        } else if trimmed == "---" || trimmed == "***" {
            out.push(vec![StyledSpan::plain("────────────────────────────────────")
                .fg(ThemeToken::BorderSubtle)]);
        } else {
            out.push(parse_inline_markdown(raw));
        }
    }

    if in_code_block {
        flush_code_block(&code_lang, &code_buf, highlighter, &mut out);
    }

    out
}

fn flush_code_block(
    lang: &str,
    lines: &[String],
    highlighter: &TreeSitterHighlighter,
    out: &mut Vec<Vec<StyledSpan>>,
) {
    let joined = lines.join("\n");
    let ts_lang = match lang {
        "rs" | "rust" => Some("rust"),
        "json" => Some("json"),
        "md" | "markdown" => Some("markdown"),
        _ => None,
    };
    let hl_lines = ts_lang.map(|l| highlighter.highlight_lines(l, &joined));

    for (idx, line) in lines.iter().enumerate() {
        let mut spans = vec![StyledSpan::plain("│ ").fg(ThemeToken::FgMuted)];
        let chars: Vec<char> = line.chars().collect();
        if let Some(hl) = hl_lines.as_ref().and_then(|v| v.get(idx))
            && !hl.is_empty() {
                let mut cur_col = 0usize;
                for &(s, e, tok) in hl {
                    let s = s.min(chars.len());
                    let e = e.min(chars.len());
                    if s > cur_col {
                        spans.push(StyledSpan::plain(chars[cur_col..s].iter().collect::<String>()));
                    }
                    if e > s {
                        spans.push(
                            StyledSpan::plain(chars[s..e].iter().collect::<String>()).fg(tok),
                        );
                    }
                    cur_col = cur_col.max(e);
                }
                if cur_col < chars.len() {
                    spans.push(StyledSpan::plain(chars[cur_col..].iter().collect::<String>()));
                }
                out.push(spans);
                continue;
            }
        spans.push(StyledSpan::plain(line.clone()).fg(ThemeToken::SyntaxString));
        out.push(spans);
    }
}

fn parse_inline_markdown(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    let mut plain = String::new();

    let flush_plain = |plain: &mut String, spans: &mut Vec<StyledSpan>| {
        if !plain.is_empty() {
            spans.push(StyledSpan::plain(std::mem::take(plain)));
        }
    };

    while i < chars.len() {
        // Inline code: `...`
        if chars[i] == '`'
            && let Some(end) = ((i + 1)..chars.len()).find(|&j| chars[j] == '`') {
                flush_plain(&mut plain, &mut spans);
                let inner: String = chars[(i + 1)..end].iter().collect();
                spans.push(
                    StyledSpan::plain(format!(" {inner} "))
                        .fg(ThemeToken::SyntaxString)
                        .bg(ThemeToken::BgElevated),
                );
                i = end + 1;
                continue;
            }
        // Bold: **...**
        if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '*'
            && let Some(end) = ((i + 2)..chars.len().saturating_sub(1))
                .find(|&j| chars[j] == '*' && chars[j + 1] == '*')
            {
                flush_plain(&mut plain, &mut spans);
                let inner: String = chars[(i + 2)..end].iter().collect();
                spans.push(
                    StyledSpan::plain(inner)
                        .fg(ThemeToken::SyntaxEmphasis)
                        .bold(),
                );
                i = end + 2;
                continue;
            }
        plain.push(chars[i]);
        i += 1;
    }
    flush_plain(&mut plain, &mut spans);
    if spans.is_empty() {
        spans.push(StyledSpan::plain(""));
    }
    spans
}
