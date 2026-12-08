use glyphst_sdk::{find_case_insensitive_char_span, merge_char_spans};

/// Parsed Emacs Consult Perl-style async search input:
/// `[#]<async_term> [-- <extra_args>][#<local_orderless_filter>]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAsyncQuery {
    /// Whether the input began with the split delimiter (e.g. `#`).
    pub has_prefix: bool,
    /// Search pattern forwarded to the async backend (`rg` / `fd`).
    pub async_term: String,
    /// Extra CLI arguments following `--` (e.g. `-t rust`, `-g '*.rs'`).
    pub extra_args: Vec<String>,
    /// Local refinement string scored in real time by the active `CompletionMatcher` (`Orderless`).
    pub local_filter: String,
}

/// Parse an async Consult input string using `split_char` (default `'#'`).
///
/// Examples with `split_char = '#'`:
/// - `"#foo bar"` -> `async_term = "foo bar"`, `extra_args = []`, `local_filter = ""`
/// - `"#foo#src !test"` -> `async_term = "foo"`, `extra_args = []`, `local_filter = "src !test"`
/// - `"#fn main -- -t rust#core"` -> `async_term = "fn main"`, `extra_args = ["-t", "rust"]`, `local_filter = "core"`
/// - `"#a\\#b#c"` -> `async_term = "a#b"`, `extra_args = []`, `local_filter = "c"`
/// - `"plain text"` -> `has_prefix = false`, `async_term = "plain text"`, `local_filter = ""`
pub fn parse_async_query(raw: &str, split_char: char) -> ParsedAsyncQuery {
    let (has_prefix, rest) = if let Some(stripped) = raw.strip_prefix(split_char) {
        (true, stripped)
    } else {
        (false, raw)
    };

    let (async_part, local_filter) = if has_prefix {
        split_unescaped(rest, split_char)
    } else {
        (rest.to_string(), String::new())
    };

    let (async_term, extra_args) = split_cli_flags(&async_part);

    ParsedAsyncQuery {
        has_prefix,
        async_term,
        extra_args,
        local_filter: local_filter.trim().to_string(),
    }
}

/// Split `input` at the first unescaped occurrence of `delim`, unescaping `\<delim>` in the first part.
fn split_unescaped(input: &str, delim: char) -> (String, String) {
    let mut left = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\'
            && let Some(&(_, next_ch)) = chars.peek()
            && next_ch == delim
        {
            left.push(delim);
            chars.next();
            continue;
        }
        if ch == delim {
            let right_start = idx + ch.len_utf8();
            return (left, input[right_start..].to_string());
        }
        left.push(ch);
    }
    (left, String::new())
}

/// Split `<term> -- <flags...>` into `(term, tokenized_flags)`.
fn split_cli_flags(input: &str) -> (String, Vec<String>) {
    let trimmed = input.trim();
    if let Some(rest) = trimmed.strip_prefix("--")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return (String::new(), split_shell_words(rest));
    }
    if let Some(pos) = trimmed.find(" --") {
        let after = &trimmed[pos + 3..];
        if after.is_empty() || after.starts_with(char::is_whitespace) {
            let term = trimmed[..pos].trim().to_string();
            let flags = split_shell_words(after);
            return (term, flags);
        }
    }
    (trimmed.to_string(), Vec::new())
}

/// Lightweight quote-aware shell flag splitter (handles `'...'`, `"..."`, and `\` escapes).
pub fn split_shell_words(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in s.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if !cur.is_empty() {
                args.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

/// Compute highlighted character spans inside a detail/snippet string for BOTH the async query term
/// and any positive Orderless refinement tokens.
pub fn find_detail_highlights(
    text: &str,
    async_term: &str,
    local_filter: &str,
) -> Vec<(usize, usize)> {
    let haystack: Vec<char> = text.chars().collect();
    if haystack.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();

    let trimmed_async = async_term.trim();
    if !trimmed_async.is_empty() {
        let needle: Vec<char> = trimmed_async.to_lowercase().chars().collect();
        collect_all_spans(&haystack, &needle, &mut spans);
        if spans.is_empty() && trimmed_async.contains(char::is_whitespace) {
            for part in trimmed_async.split_whitespace() {
                let n: Vec<char> = part.to_lowercase().chars().collect();
                collect_all_spans(&haystack, &n, &mut spans);
            }
        }
    }

    for raw_tok in local_filter.split_whitespace() {
        if raw_tok.starts_with('!') {
            continue;
        }
        let body = raw_tok
            .strip_prefix('^')
            .or_else(|| raw_tok.strip_prefix('='))
            .or_else(|| raw_tok.strip_prefix('~'))
            .unwrap_or(raw_tok);
        if body.is_empty() {
            continue;
        }
        let needle: Vec<char> = body.to_lowercase().chars().collect();
        if let Some(span) = find_case_insensitive_char_span(&haystack, &needle) {
            spans.push(span);
        }
    }

    merge_char_spans(spans)
}

fn collect_all_spans(haystack: &[char], needle_lower: &[char], out: &mut Vec<(usize, usize)>) {
    if needle_lower.is_empty() || needle_lower.len() > haystack.len() {
        return;
    }
    let hay_lower: Vec<char> = haystack
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let mut i = 0usize;
    while i + needle_lower.len() <= hay_lower.len() {
        if hay_lower[i..i + needle_lower.len()] == *needle_lower {
            out.push((i, i + needle_lower.len()));
            i += needle_lower.len();
        } else {
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_consult_perl_two_part_and_cli_flags() {
        let p = parse_async_query("#fn main -- -t rust -g '*.rs'#core !test", '#');
        assert!(p.has_prefix);
        assert_eq!(p.async_term, "fn main");
        assert_eq!(p.extra_args, vec!["-t", "rust", "-g", "*.rs"]);
        assert_eq!(p.local_filter, "core !test");

        let p2 = parse_async_query("#color\\#123#css", '#');
        assert_eq!(p2.async_term, "color#123");
        assert_eq!(p2.local_filter, "css");

        let p3 = parse_async_query("#", '#');
        assert!(p3.has_prefix);
        assert!(p3.async_term.is_empty());
        assert!(p3.extra_args.is_empty());
        assert!(p3.local_filter.is_empty());

        let p4 = parse_async_query("plain query", '#');
        assert!(!p4.has_prefix);
        assert_eq!(p4.async_term, "plain query");
        assert!(p4.local_filter.is_empty());
    }

    #[test]
    fn highlights_async_and_orderless_terms_in_detail() {
        let spans = find_detail_highlights("pub fn handle_overlay_key(k: Key)", "overlay", "key !foo");
        assert_eq!(spans, vec![(14, 21), (22, 25)]);
    }
}
