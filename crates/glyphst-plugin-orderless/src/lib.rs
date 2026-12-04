use glyphst_sdk::{
    merge_char_spans, AppPlugin, CompletionCandidate, CompletionMatch, CompletionMatcher,
    PluginRegistrar,
};
use std::sync::Arc;

/// Configuration for `OrderlessPlugin` (inspired by Emacs `orderless`).
///
/// Users compose and customize this directly in Pure XMonad-Rust `main.rs`, or omit
/// `OrderlessPlugin` entirely to fall back to the kernel's basic `SubstringMatcher`.
#[derive(Debug, Clone)]
pub struct OrderlessConfig {
    /// `!term` excludes candidates matching `term`.
    pub enable_negation: bool,
    /// `^term` requires `term` at the start of primary or tag.
    pub enable_prefix: bool,
    /// `=term` requires an exact match against primary, tag, or a detail word.
    pub enable_exact: bool,
    /// `~term` matches characters in-order as a fuzzy flex subsequence.
    pub enable_flex: bool,
    /// When true, tokens containing uppercase characters match case-sensitively.
    pub smart_case: bool,
}

impl Default for OrderlessConfig {
    fn default() -> Self {
        Self {
            enable_negation: true,
            enable_prefix: true,
            enable_exact: true,
            enable_flex: true,
            smart_case: false,
        }
    }
}

/// Decoupled Emacs-style Orderless completion plugin depending exclusively on `glyphst-sdk`.
#[derive(Debug, Clone, Default)]
pub struct OrderlessPlugin {
    pub config: OrderlessConfig,
}

impl OrderlessPlugin {
    pub fn new(config: OrderlessConfig) -> Self {
        Self { config }
    }

    pub fn enable_negation(mut self, enabled: bool) -> Self {
        self.config.enable_negation = enabled;
        self
    }

    pub fn enable_prefix(mut self, enabled: bool) -> Self {
        self.config.enable_prefix = enabled;
        self
    }

    pub fn enable_exact(mut self, enabled: bool) -> Self {
        self.config.enable_exact = enabled;
        self
    }

    pub fn enable_flex(mut self, enabled: bool) -> Self {
        self.config.enable_flex = enabled;
        self
    }

    pub fn smart_case(mut self, enabled: bool) -> Self {
        self.config.smart_case = enabled;
        self
    }
}

impl AppPlugin for OrderlessPlugin {
    fn id(&self) -> &'static str {
        "orderless"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        reg.register_completion_matcher(Arc::new(OrderlessMatcher::new(self.config.clone())));
    }
}

/// Space-separated, out-of-order completion matcher with style dispatchers (`!`, `^`, `=`, `~`).
#[derive(Debug, Clone, Default)]
pub struct OrderlessMatcher {
    config: OrderlessConfig,
}

impl OrderlessMatcher {
    pub fn new(config: OrderlessConfig) -> Self {
        Self { config }
    }

    fn case_sensitive_for(&self, token: &str) -> bool {
        self.config.smart_case && token.chars().any(char::is_uppercase)
    }
}

impl CompletionMatcher for OrderlessMatcher {
    fn id(&self) -> &'static str {
        "orderless"
    }

    fn score(&self, query: &str, candidate: &CompletionCandidate<'_>) -> Option<CompletionMatch> {
        let tokens: Vec<&str> = query.split_whitespace().collect();
        if tokens.is_empty() {
            return Some(CompletionMatch {
                score: 0,
                primary_spans: Vec::new(),
            });
        }

        let primary_chars: Vec<char> = candidate.primary.chars().collect();
        let tag_chars: Vec<char> = candidate.tag.chars().collect();
        let detail_chars: Vec<char> = candidate.detail.chars().collect();

        let mut total_score = 0i64;
        let mut spans: Vec<(usize, usize)> = Vec::new();

        for raw in tokens {
            if self.config.enable_negation
                && let Some(body) = raw.strip_prefix('!')
            {
                if body.is_empty() {
                    // Mid-typing `!`: do not hide everything until a character follows.
                    continue;
                }
                let cs = self.case_sensitive_for(body);
                let needle: Vec<char> = normalize_chars(body, cs);
                if find_span(&primary_chars, &needle, cs).is_some()
                    || find_span(&tag_chars, &needle, cs).is_some()
                    || find_span(&detail_chars, &needle, cs).is_some()
                {
                    return None;
                }
                total_score += 10;
                continue;
            }

            if self.config.enable_prefix
                && let Some(body) = raw.strip_prefix('^')
            {
                if body.is_empty() {
                    continue;
                }
                let cs = self.case_sensitive_for(body);
                let needle: Vec<char> = normalize_chars(body, cs);
                if starts_with_chars(&primary_chars, &needle, cs) {
                    spans.push((0, needle.len()));
                    total_score += 280;
                    continue;
                }
                if starts_with_chars(&tag_chars, &needle, cs) {
                    total_score += 140;
                    continue;
                }
                return None;
            }

            if self.config.enable_exact
                && let Some(body) = raw.strip_prefix('=')
            {
                if body.is_empty() {
                    continue;
                }
                let cs = self.case_sensitive_for(body);
                let needle: Vec<char> = normalize_chars(body, cs);
                if equals_chars(&primary_chars, &needle, cs) {
                    spans.push((0, primary_chars.len()));
                    total_score += 420;
                    continue;
                }
                if equals_chars(&tag_chars, &needle, cs) {
                    total_score += 200;
                    continue;
                }
                if candidate.detail.split_whitespace().any(|word| {
                    let w: Vec<char> = word.chars().collect();
                    equals_chars(&w, &needle, cs)
                }) {
                    total_score += 130;
                    continue;
                }
                return None;
            }

            if self.config.enable_flex
                && let Some(body) = raw.strip_prefix('~')
            {
                if body.is_empty() {
                    continue;
                }
                let cs = self.case_sensitive_for(body);
                let needle: Vec<char> = normalize_chars(body, cs);
                if let Some((flex_score, flex_spans)) = flex_match(&primary_chars, &needle, cs) {
                    spans.extend(flex_spans);
                    total_score += 160 + flex_score;
                    continue;
                }
                if let Some((flex_score, _)) = flex_match(&tag_chars, &needle, cs) {
                    total_score += 80 + flex_score / 2;
                    continue;
                }
                if let Some((flex_score, _)) = flex_match(&detail_chars, &needle, cs) {
                    total_score += 50 + flex_score / 3;
                    continue;
                }
                return None;
            }

            // Default Orderless literal component: substring match anywhere in primary, tag, or detail.
            let cs = self.case_sensitive_for(raw);
            let needle: Vec<char> = normalize_chars(raw, cs);
            if let Some((start, end)) = find_span(&primary_chars, &needle, cs) {
                let mut token_score = 220 - (start as i64 * 2).min(80);
                if start == 0 {
                    token_score += 110;
                } else if is_word_boundary(primary_chars[start - 1]) {
                    token_score += 65;
                }
                if end == primary_chars.len() && start == 0 {
                    token_score += 150;
                }
                spans.push((start, end));
                total_score += token_score;
                continue;
            }

            if let Some((start, _)) = find_span(&tag_chars, &needle, cs) {
                total_score += 110 - (start as i64).min(30);
                continue;
            }

            if let Some((start, _)) = find_span(&detail_chars, &needle, cs) {
                total_score += 75 - (start as i64 / 2).min(30);
                continue;
            }

            return None;
        }

        // Mild preference for shorter, more specific primaries when scores tie.
        total_score -= (primary_chars.len() as i64).min(60) / 2;

        Some(CompletionMatch {
            score: total_score,
            primary_spans: merge_char_spans(spans),
        })
    }
}

fn norm_char(c: char, case_sensitive: bool) -> char {
    if case_sensitive {
        c
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

fn normalize_chars(s: &str, case_sensitive: bool) -> Vec<char> {
    s.chars().map(|c| norm_char(c, case_sensitive)).collect()
}

fn is_word_boundary(prev: char) -> bool {
    matches!(prev, '.' | '_' | '-' | '/' | ':' | ' ')
}

fn starts_with_chars(haystack: &[char], needle: &[char], case_sensitive: bool) -> bool {
    if needle.len() > haystack.len() {
        return false;
    }
    haystack[..needle.len()]
        .iter()
        .zip(needle.iter())
        .all(|(&h, &n)| norm_char(h, case_sensitive) == n)
}

fn equals_chars(haystack: &[char], needle: &[char], case_sensitive: bool) -> bool {
    if needle.len() != haystack.len() {
        return false;
    }
    starts_with_chars(haystack, needle, case_sensitive)
}

fn find_span(haystack: &[char], needle: &[char], case_sensitive: bool) -> Option<(usize, usize)> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let hay_norm: Vec<char> = haystack
        .iter()
        .map(|&c| norm_char(c, case_sensitive))
        .collect();
    // Prefer a word-boundary match when multiple occurrences exist.
    let mut first_match = None;
    for start in 0..=(hay_norm.len() - needle.len()) {
        if hay_norm[start..start + needle.len()] == *needle {
            if start == 0 || is_word_boundary(haystack[start - 1]) {
                return Some((start, start + needle.len()));
            }
            if first_match.is_none() {
                first_match = Some((start, start + needle.len()));
            }
        }
    }
    first_match
}

fn flex_match(
    haystack: &[char],
    needle: &[char],
    case_sensitive: bool,
) -> Option<(i64, Vec<(usize, usize)>)> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let mut spans = Vec::with_capacity(needle.len());
    let mut score = 0i64;
    let mut h_idx = 0usize;
    let mut last_match: Option<usize> = None;

    for &n in needle {
        let mut found = None;
        while h_idx < haystack.len() {
            if norm_char(haystack[h_idx], case_sensitive) == n {
                found = Some(h_idx);
                h_idx += 1;
                break;
            }
            h_idx += 1;
        }
        let pos = found?;
        spans.push((pos, pos + 1));
        score += 15;
        if pos == 0 {
            score += 25;
        } else if is_word_boundary(haystack[pos - 1]) {
            score += 20;
        }
        if let Some(prev) = last_match {
            if pos == prev + 1 {
                score += 18;
            } else {
                score -= ((pos - prev - 1) as i64).min(12);
            }
        }
        last_match = Some(pos);
    }

    Some((score, spans))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_candidates() -> Vec<CompletionCandidate<'static>> {
        vec![
            CompletionCandidate {
                primary: "pane.split_v",
                tag: "Window",
                detail: "Split active window side by side",
            },
            CompletionCandidate {
                primary: "pane.close",
                tag: "Window",
                detail: "Close active window",
            },
            CompletionCandidate {
                primary: "tab.new",
                tag: "Tab",
                detail: "Open a new workspace tab",
            },
        ]
    }

    #[test]
    fn matches_out_of_order_space_separated_tokens() {
        let matcher = OrderlessMatcher::default();
        let cands = sample_candidates();
        let m1 = matcher.score("split pane", &cands[0]).expect("should match");
        let m2 = matcher.score("pane split", &cands[0]).expect("should match");
        assert_eq!(m1.primary_spans, vec![(0, 4), (5, 10)]);
        assert_eq!(m2.primary_spans, vec![(0, 4), (5, 10)]);
        assert!(matcher.score("split pane", &cands[1]).is_none());
    }

    #[test]
    fn matches_across_primary_tag_and_detail() {
        let matcher = OrderlessMatcher::default();
        let cands = sample_candidates();
        let m = matcher
            .score("window side", &cands[0])
            .expect("should match tag + detail");
        assert!(m.primary_spans.is_empty());
        assert!(matcher.score("window side", &cands[1]).is_none());
    }

    #[test]
    fn supports_negation_prefix_exact_and_flex_dispatchers() {
        let matcher = OrderlessMatcher::default();
        let cands = sample_candidates();

        // Negation: `!close`
        assert!(matcher.score("pane !close", &cands[0]).is_some());
        assert!(matcher.score("pane !close", &cands[1]).is_none());
        // Mid-typing bare `!` does not filter out candidates
        assert!(matcher.score("pane !", &cands[1]).is_some());

        // Prefix: `^tab`
        let prefix = matcher.score("^tab", &cands[2]).expect("prefix should match");
        assert_eq!(prefix.primary_spans, vec![(0, 3)]);
        assert!(matcher.score("^split", &cands[0]).is_none());

        // Exact: `=pane.close`
        let exact = matcher
            .score("=pane.close", &cands[1])
            .expect("exact should match");
        assert_eq!(exact.primary_spans, vec![(0, "pane.close".len())]);
        assert!(matcher.score("=pane", &cands[1]).is_none());

        // Flex fuzzy: `~psv` -> `p`ane.`s`plit_`v`
        let flex = matcher.score("~psv", &cands[0]).expect("flex should match");
        assert_eq!(flex.primary_spans, vec![(0, 1), (5, 6), (11, 12)]);
        assert!(matcher.score("~psv", &cands[1]).is_none());
    }

    #[test]
    fn ranks_prefix_and_exact_higher_than_detail_match() {
        let matcher = OrderlessMatcher::default();
        let exact_cand = CompletionCandidate {
            primary: "tab.new",
            tag: "Tab",
            detail: "Open a new workspace tab",
        };
        let detail_cand = CompletionCandidate {
            primary: "pane.split_v",
            tag: "Window",
            detail: "Split window instead of new tab",
        };
        let s_exact = matcher.score("tab", &exact_cand).unwrap().score;
        let s_detail = matcher.score("tab", &detail_cand).unwrap().score;
        assert!(s_exact > s_detail);
    }
}
