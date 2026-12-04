/// Candidate text fields exposed to any pluggable `CompletionMatcher` (e.g. `OrderlessPlugin`).
#[derive(Debug, Clone, Copy)]
pub struct CompletionCandidate<'a> {
    /// Primary label (e.g. command id `"pane.split_v"`, buffer title, or key chord).
    pub primary: &'a str,
    /// Short category/context tag (e.g. `"Window"`, `"files"`, `"global"`).
    pub tag: &'a str,
    /// Secondary description / path / target action detail.
    pub detail: &'a str,
}

/// Result returned when a `CompletionMatcher` matches a candidate against a query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompletionMatch {
    /// Higher score sorts closer to the top of Vertico completion lists.
    pub score: i64,
    /// Half-open character index spans `(start_char, end_char)` in `candidate.primary`
    /// to highlight inside the Minibuffer / Vertico UI.
    pub primary_spans: Vec<(usize, usize)>,
}

/// Pluggable completion matching strategy (Emacs `completion-styles` equivalent).
///
/// `glyphst-core` defaults to `SubstringMatcher`. Loading `glyphst-plugin-orderless`
/// registers `OrderlessMatcher`, which can be customized or cleanly unloaded by the user.
pub trait CompletionMatcher: Send + Sync + 'static {
    fn id(&self) -> &'static str;
    fn score(&self, query: &str, candidate: &CompletionCandidate<'_>) -> Option<CompletionMatch>;
}

/// Built-in fallback substring matcher used when no completion plugin (such as `OrderlessPlugin`) is loaded.
#[derive(Debug, Default, Clone, Copy)]
pub struct SubstringMatcher;

impl CompletionMatcher for SubstringMatcher {
    fn id(&self) -> &'static str {
        "substring"
    }

    fn score(&self, query: &str, candidate: &CompletionCandidate<'_>) -> Option<CompletionMatch> {
        let q = query.trim();
        if q.is_empty() {
            return Some(CompletionMatch {
                score: 0,
                primary_spans: Vec::new(),
            });
        }

        let q_lower = q.to_lowercase();
        let primary_chars: Vec<char> = candidate.primary.chars().collect();
        let needle_chars: Vec<char> = q_lower.chars().collect();

        if let Some((start, end)) = find_case_insensitive_char_span(&primary_chars, &needle_chars) {
            let mut score = 200 - (start as i64 * 2);
            if start == 0 {
                score += 120;
            }
            if candidate.primary.eq_ignore_ascii_case(q) {
                score += 200;
            }
            return Some(CompletionMatch {
                score,
                primary_spans: vec![(start, end)],
            });
        }

        if candidate.tag.to_lowercase().contains(&q_lower) {
            return Some(CompletionMatch {
                score: 90,
                primary_spans: Vec::new(),
            });
        }

        if candidate.detail.to_lowercase().contains(&q_lower) {
            return Some(CompletionMatch {
                score: 60,
                primary_spans: Vec::new(),
            });
        }

        None
    }
}

/// Find the first case-insensitive char span `(start_char, end_char)` of `needle` inside `haystack`.
/// Works cleanly across UTF-8 characters without invalid byte-offset slicing.
pub fn find_case_insensitive_char_span(
    haystack: &[char],
    needle_lower: &[char],
) -> Option<(usize, usize)> {
    if needle_lower.is_empty() || needle_lower.len() > haystack.len() {
        return None;
    }
    let hay_lower: Vec<char> = haystack
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();

    for start in 0..=(hay_lower.len() - needle_lower.len()) {
        if hay_lower[start..start + needle_lower.len()] == *needle_lower {
            return Some((start, start + needle_lower.len()));
        }
    }
    None
}

/// Merge overlapping or adjacent half-open char spans so renderers get clean monotonic intervals.
pub fn merge_char_spans(mut spans: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    spans.retain(|(s, e)| s < e);
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (s, e) in spans {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
            continue;
        }
        merged.push((s, e));
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substring_matcher_scores_and_highlights_primary() {
        let matcher = SubstringMatcher;
        let cand = CompletionCandidate {
            primary: "pane.split_v",
            tag: "Window",
            detail: "Split pane vertically",
        };
        let m = matcher.score("split", &cand).expect("must match");
        assert_eq!(m.primary_spans, vec![(5, 10)]);
        assert!(m.score > 100);

        let m_detail = matcher.score("vertically", &cand).expect("must match detail");
        assert!(m_detail.primary_spans.is_empty());
        assert!(m.score > m_detail.score);

        assert!(matcher.score("nonexistent", &cand).is_none());
    }
}
