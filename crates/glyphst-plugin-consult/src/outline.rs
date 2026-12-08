use glyphst_sdk::{
    CompletionCandidate, CompletionMatcher, KeyCode, KeyStroke, LivePickerItem, LivePickerView,
    OpenTarget, PickerDecision, PickerKeyCtx, PickerSession, PreviewMode, PreviewTarget, Uri,
    ViewCommand,
};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineSymbol {
    pub line: usize,
    pub kind: &'static str,
    pub label: String,
    pub depth: usize,
}

/// Extract structural headings & code symbols from `text` based on `ext` (Emacs `consult-outline` / `consult-imenu`).
pub fn extract_outline(ext: Option<&str>, text: &str) -> Vec<OutlineSymbol> {
    let ext_lower = ext.map(str::to_lowercase);
    match ext_lower.as_deref() {
        Some("md" | "markdown" | "mdx") => extract_markdown_outline(text),
        Some("rs") => extract_rust_outline(text),
        Some("py") => extract_python_outline(text),
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs") => extract_js_ts_outline(text),
        Some("go") => extract_go_outline(text),
        Some("toml" | "ini" | "cfg") => extract_toml_outline(text),
        Some("json") => extract_json_outline(text),
        _ => extract_generic_outline(text),
    }
}

fn extract_markdown_outline(text: &str) -> Vec<OutlineSymbol> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let title = trimmed[hashes..].trim().trim_end_matches('#').trim();
            if !title.is_empty() {
                let kind = match hashes {
                    1 => "H1",
                    2 => "H2",
                    3 => "H3",
                    4 => "H4",
                    5 => "H5",
                    _ => "H6",
                };
                out.push(OutlineSymbol {
                    line: idx,
                    kind,
                    label: title.to_string(),
                    depth: hashes - 1,
                });
            }
        }
    }
    out
}

fn extract_rust_outline(text: &str) -> Vec<OutlineSymbol> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let indent = line.chars().take_while(|c| *c == ' ').count() / 4;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        let rest = strip_rust_vis_and_qualifiers(trimmed);
        let matched = if let Some(after) = rest.strip_prefix("fn ") {
            Some(("fn", take_rust_sig(after)))
        } else if let Some(after) = rest.strip_prefix("struct ") {
            Some(("struct", take_ident_header(after)))
        } else if let Some(after) = rest.strip_prefix("enum ") {
            Some(("enum", take_ident_header(after)))
        } else if let Some(after) = rest.strip_prefix("trait ") {
            Some(("trait", take_ident_header(after)))
        } else if let Some(after) = rest.strip_prefix("impl")
            && (after.starts_with(' ') || after.starts_with('<'))
        {
            let hdr = trimmed.trim_end_matches('{').trim();
            Some(("impl", hdr.to_string()))
        } else if let Some(after) = rest.strip_prefix("mod ") {
            Some(("mod", take_ident_header(after)))
        } else if let Some(after) = rest.strip_prefix("type ") {
            Some(("type", take_ident_header(after)))
        } else if let Some(after) = rest.strip_prefix("const ") {
            Some(("const", take_ident_header(after)))
        } else {
            rest.strip_prefix("macro_rules! ")
                .map(|after| ("macro", take_ident_header(after)))
        };

        if let Some((kind, label)) = matched
            && !label.is_empty()
        {
            out.push(OutlineSymbol {
                line: idx,
                kind,
                label,
                depth: indent.min(3),
            });
        }
    }
    out
}

fn strip_rust_vis_and_qualifiers(mut s: &str) -> &str {
    loop {
        if let Some(rest) = s.strip_prefix("pub(")
            && let Some(close) = rest.find(')')
        {
            s = rest[close + 1..].trim_start();
            continue;
        }
        let mut stripped = false;
        for kw in ["pub ", "async ", "unsafe ", "const ", "extern \"C\" ", "default "] {
            if let Some(rest) = s.strip_prefix(kw) {
                // Keep `const ` when defining a constant item rather than `const fn`.
                if kw == "const " && !rest.starts_with("fn ") && !rest.starts_with("unsafe ") {
                    continue;
                }
                s = rest.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    s
}

fn take_rust_sig(after_fn: &str) -> String {
    after_fn
        .split('{')
        .next()
        .unwrap_or(after_fn)
        .trim_end_matches(';')
        .trim()
        .to_string()
}

fn take_ident_header(after_kw: &str) -> String {
    after_kw
        .split(['{', ';', '=', '(', '<', ':'])
        .next()
        .unwrap_or(after_kw)
        .trim()
        .to_string()
}

fn extract_python_outline(text: &str) -> Vec<OutlineSymbol> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let indent = line.chars().take_while(|c| *c == ' ').count() / 4;
        let trimmed = line.trim();
        let matched = if let Some(after) = trimmed.strip_prefix("class ") {
            Some(("class", after.trim_end_matches(':').trim().to_string()))
        } else if let Some(after) = trimmed.strip_prefix("async def ") {
            Some(("async", after.trim_end_matches(':').trim().to_string()))
        } else {
            trimmed
                .strip_prefix("def ")
                .map(|after| ("def", after.trim_end_matches(':').trim().to_string()))
        };
        if let Some((kind, label)) = matched
            && !label.is_empty()
        {
            out.push(OutlineSymbol {
                line: idx,
                kind,
                label,
                depth: indent.min(3),
            });
        }
    }
    out
}

fn extract_js_ts_outline(text: &str) -> Vec<OutlineSymbol> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let indent = line.chars().take_while(|c| *c == ' ').count() / 2;
        let mut s = line.trim();
        for kw in ["export ", "default ", "async ", "declare "] {
            if let Some(rest) = s.strip_prefix(kw) {
                s = rest.trim_start();
            }
        }
        let matched = if let Some(after) = s.strip_prefix("function ") {
            Some(("fn", take_rust_sig(after)))
        } else if let Some(after) = s.strip_prefix("class ") {
            Some(("class", take_ident_header(after)))
        } else if let Some(after) = s.strip_prefix("interface ") {
            Some(("iface", take_ident_header(after)))
        } else if let Some(after) = s.strip_prefix("type ") {
            Some(("type", take_ident_header(after)))
        } else {
            s.strip_prefix("enum ")
                .map(|after| ("enum", take_ident_header(after)))
        };
        if let Some((kind, label)) = matched
            && !label.is_empty()
        {
            out.push(OutlineSymbol {
                line: idx,
                kind,
                label,
                depth: indent.min(3),
            });
        }
    }
    out
}

fn extract_go_outline(text: &str) -> Vec<OutlineSymbol> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(after) = trimmed.strip_prefix("func ") {
            out.push(OutlineSymbol {
                line: idx,
                kind: "func",
                label: take_rust_sig(after),
                depth: 0,
            });
        } else if let Some(after) = trimmed.strip_prefix("type ") {
            out.push(OutlineSymbol {
                line: idx,
                kind: "type",
                label: after.trim_end_matches('{').trim().to_string(),
                depth: 0,
            });
        }
    }
    out
}

fn extract_toml_outline(text: &str) -> Vec<OutlineSymbol> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 3 {
            let label = trimmed.trim_matches(['[', ']']).trim();
            let depth = label.matches('.').count().min(3);
            out.push(OutlineSymbol {
                line: idx,
                kind: "sec",
                label: trimmed.to_string(),
                depth,
            });
        }
    }
    out
}

fn extract_json_outline(text: &str) -> Vec<OutlineSymbol> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let leading = line.chars().take_while(|c| *c == ' ').count();
        let trimmed = line.trim();
        if leading <= 4
            && let Some(rest) = trimmed.strip_prefix('"')
            && let Some(end) = rest.find("\":")
        {
            let key = &rest[..end];
            if !key.is_empty() {
                out.push(OutlineSymbol {
                    line: idx,
                    kind: "key",
                    label: key.to_string(),
                    depth: (leading / 2).min(2),
                });
            }
        }
    }
    out
}

fn extract_generic_outline(text: &str) -> Vec<OutlineSymbol> {
    let mut out = extract_markdown_outline(text);
    if !out.is_empty() {
        return out;
    }
    out = extract_toml_outline(text);
    if !out.is_empty() {
        return out;
    }
    extract_rust_outline(text)
}

/// Emacs `consult-outline` / `consult-imenu`: jump to Markdown headings or code symbols with live preview.
pub struct ConsultOutlineSession {
    uri: Uri,
    title: String,
    symbols: Vec<OutlineSymbol>,
    orig_line: usize,
    preview_mode: PreviewMode,
}

impl ConsultOutlineSession {
    pub fn new(uri: Uri, text: &str, orig_line: usize, preview_mode: PreviewMode) -> Self {
        let title = uri.file_name().unwrap_or_else(|| uri.path()).to_string();
        let symbols = extract_outline(uri.extension(), text);
        Self {
            uri,
            title,
            symbols,
            orig_line,
            preview_mode,
        }
    }
}

impl PickerSession for ConsultOutlineSession {
    fn id(&self) -> &'static str {
        "consult.outline"
    }

    fn prompt(&self) -> String {
        "Outline: ".into()
    }

    fn placeholder(&self) -> String {
        "Orderless heading / symbol jump (Ret jump, M-o split, M-e edit, M-E export)".into()
    }

    fn preview_mode(&self) -> PreviewMode {
        self.preview_mode
    }

    fn preview_debounce(&self) -> Duration {
        Duration::ZERO
    }

    fn view(&self, query: &str, matcher: &dyn CompletionMatcher) -> LivePickerView {
        let mut items = Vec::new();
        let mut nearest_idx: Option<usize> = None;

        for (idx, sym) in self.symbols.iter().enumerate() {
            let indent = "  ".repeat(sym.depth);
            let display = format!("{indent}{}", sym.label);
            let line_pill = format!("L{}", sym.line + 1);
            let cand = CompletionCandidate {
                primary: &display,
                tag: sym.kind,
                detail: &line_pill,
            };
            if let Some(m) = matcher.score(query, &cand) {
                if sym.line <= self.orig_line {
                    nearest_idx = Some(items.len());
                }
                items.push(
                    LivePickerItem::new(idx, display, sym.kind, "")
                        .with_annotation(line_pill)
                        .with_primary_highlights(m.primary_spans)
                        .with_preview(PreviewTarget::SameBufferLine(sym.line)),
                );
            }
        }

        LivePickerView {
            title: format!("Consult Outline · {}", self.title),
            status_badge: self.symbols.is_empty().then(|| "no headings/symbols found".into()),
            hint: Some("C-n/C-p · Ret jump · M-o split · M-e edit · M-E export · C-g cancel".into()),
            total_unfiltered: Some(self.symbols.len()),
            initial_selected: if query.trim().is_empty() {
                nearest_idx
            } else {
                None
            },
            items,
        }
    }

    fn on_submit(
        &mut self,
        _query: &str,
        selected: Option<&LivePickerItem>,
        _items: &[LivePickerItem],
    ) -> PickerDecision {
        if let Some(item) = selected
            && let Some(sym) = self.symbols.get(item.id)
        {
            return PickerDecision::CommitSameBufferLine(sym.line);
        }
        PickerDecision::Cancel
    }

    fn on_key(&mut self, key: KeyStroke, ctx: &PickerKeyCtx<'_>) -> Option<PickerDecision> {
        if key.mods.alt && !key.mods.ctrl && key.mods.shift && key.code == KeyCode::Char('e') {
            let mut out = format!("# Consult Outline Export: {}\n\n", self.uri);
            for item in ctx.items {
                if let Some(sym) = self.symbols.get(item.id) {
                    out.push_str(&format!(
                        "L{:<5} [{}] {}{}\n",
                        sym.line + 1,
                        sym.kind,
                        "  ".repeat(sym.depth),
                        sym.label
                    ));
                }
            }
            return Some(PickerDecision::CommitCommands(vec![
                ViewCommand::OpenScratchBuffer {
                    title: format!("consult-outline-{}.txt", self.title),
                    content: out,
                    language: None,
                    target: OpenTarget::SplitHorizontal,
                },
            ]));
        }

        let item = ctx.selected?;
        let sym = self.symbols.get(item.id)?;
        if !key.mods.shift
            && key.code == KeyCode::Char('o')
            && ((key.mods.alt && !key.mods.ctrl) || (key.mods.ctrl && !key.mods.alt))
        {
            return Some(PickerDecision::CommitUri {
                uri: self.uri.clone(),
                preferred_view: None,
                target: OpenTarget::SplitHorizontal,
                line: Some(sym.line),
            });
        }
        if key.mods.alt && !key.mods.ctrl && !key.mods.shift && key.code == KeyCode::Char('e') {
            return Some(PickerDecision::CommitUri {
                uri: self.uri.clone(),
                preferred_view: Some("editor".into()),
                target: OpenTarget::SameWindow,
                line: Some(sym.line),
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_markdown_and_rust_outlines() {
        let md = "# Intro\n```rust\n# not heading\n```\n## Details\n### Deep\n";
        let syms = extract_outline(Some("md"), md);
        assert_eq!(syms.len(), 3);
        assert_eq!(syms[0].kind, "H1");
        assert_eq!(syms[0].label, "Intro");
        assert_eq!(syms[1].kind, "H2");
        assert_eq!(syms[2].depth, 2);

        let rs = "pub struct Foo {}\nimpl Foo {\n    pub async fn bar(&self) {}\n}\n";
        let rsyms = extract_outline(Some("rs"), rs);
        assert_eq!(rsyms.len(), 3);
        assert_eq!(rsyms[0].kind, "struct");
        assert_eq!(rsyms[1].kind, "impl");
        assert_eq!(rsyms[2].kind, "fn");
        assert_eq!(rsyms[2].line, 2);
    }
}
