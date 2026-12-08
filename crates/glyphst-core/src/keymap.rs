use glyphst_sdk::{
    ActionInvocation, BindingPriority, KeyBinding, KeyChord, KeyContext, KeyStroke,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct KeymapConflict {
    pub context: String,
    pub chord: KeyChord,
    pub priority: BindingPriority,
    pub first_source: String,
    pub first_action: String,
    pub second_source: String,
    pub second_action: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedBinding {
    pub chord: KeyChord,
    pub action: ActionInvocation,
    pub source: String,
    pub context: String,
    pub priority: BindingPriority,
    pub label: Option<String>,
}

#[derive(Debug, Clone)]
pub enum KeyDispatch {
    Matched(ActionInvocation),
    Pending {
        prefix: Vec<KeyStroke>,
        hints: Vec<(KeyStroke, String)>,
    },
    Unbound,
    NoMatch,
}

/// Context-scored, focus-bubbling keymap engine with chord trie, Which-Key hints,
/// user overrides/unbinds, and startup conflict diagnostics.
#[derive(Debug, Default)]
pub struct KeymapEngine {
    bindings: Vec<KeyBinding>,
    pending: Vec<KeyStroke>,
}

impl KeymapEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_bindings(&mut self, mut list: Vec<KeyBinding>) {
        self.bindings.append(&mut list);
    }

    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    pub fn pending_prefix(&self) -> &[KeyStroke] {
        &self.pending
    }

    /// Detect ambiguous conflicts (same priority + identical context + identical chord + differing action).
    pub fn detect_conflicts(&self) -> Vec<KeymapConflict> {
        let mut seen: BTreeMap<(u8, String, String), (&str, String)> = BTreeMap::new();
        let mut conflicts = Vec::new();
        for b in &self.bindings {
            let Some(ref act) = b.action else {
                continue;
            };
            let key = (b.priority as u8, b.context.clone(), b.chord.to_string());
            let act_str = act.id.0.clone();
            if let Some((prev_src, prev_act)) = seen.get(&key) {
                if *prev_act != act_str {
                    conflicts.push(KeymapConflict {
                        context: b.context.clone(),
                        chord: b.chord.clone(),
                        priority: b.priority,
                        first_source: (*prev_src).to_string(),
                        first_action: prev_act.clone(),
                        second_source: b.source.clone(),
                        second_action: act_str,
                    });
                }
            } else {
                seen.insert(key, (&b.source, act_str));
            }
        }
        conflicts
    }

    /// Resolve all effective bindings for the current focus `KeyContext` (used by `?` Inspector & `state:///keybindings`).
    pub fn active_bindings(&self, ctx: &KeyContext) -> Vec<ResolvedBinding> {
        let mut best_by_chord: BTreeMap<String, (BindingPriority, usize, usize, &KeyBinding)> =
            BTreeMap::new();
        for (order, b) in self.bindings.iter().enumerate() {
            let Some(spec) = ctx.matches(&b.context) else {
                continue;
            };
            let chord_key = b.chord.to_string();
            let candidate = (b.priority, spec, order, b);
            match best_by_chord.get(&chord_key) {
                Some(existing) if (existing.0, existing.1, existing.2) > (candidate.0, candidate.1, candidate.2) => {}
                _ => {
                    best_by_chord.insert(chord_key, candidate);
                }
            }
        }

        let mut resolved = Vec::new();
        for (_, (_, _, _, b)) in best_by_chord {
            if let Some(ref act) = b.action {
                resolved.push(ResolvedBinding {
                    chord: b.chord.clone(),
                    action: act.clone(),
                    source: b.source.clone(),
                    context: b.context.clone(),
                    priority: b.priority,
                    label: b.label.clone(),
                });
            }
        }
        resolved.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.chord.to_string().cmp(&b.chord.to_string()))
        });
        resolved
    }

    /// Return formatted active key shortcuts bound to `action_id` in `ctx`
    /// (used to display Emacs Marginalia-style shortcut hints inside Command Palette).
    pub fn shortcuts_for_action(&self, ctx: &KeyContext, action_id: &str) -> Vec<String> {
        let mut matches: Vec<ResolvedBinding> = self
            .active_bindings(ctx)
            .into_iter()
            .filter(|b| b.action.id.as_str() == action_id)
            .collect();
        // Prefer concise single-stroke shortcuts first, then higher priority, then alphabetical.
        matches.sort_by(|a, b| {
            a.chord
                .0
                .len()
                .cmp(&b.chord.0.len())
                .then_with(|| b.priority.cmp(&a.priority))
                .then_with(|| a.chord.to_string().cmp(&b.chord.to_string()))
        });
        let mut out = Vec::new();
        for m in matches {
            let s = m.chord.to_string();
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out
    }

    /// Check only ShellProtected bindings (escape hatches plugins can never swallow).
    pub fn match_shell_protected(&self, key: KeyStroke, ctx: &KeyContext) -> Option<ActionInvocation> {
        if !self.pending.is_empty() {
            return None;
        }
        let mut best: Option<(usize, usize, &KeyBinding)> = None;
        for (order, b) in self.bindings.iter().enumerate() {
            if b.priority != BindingPriority::ShellProtected || b.chord.0.len() != 1 || b.chord.0[0] != key {
                continue;
            }
            if let Some(spec) = ctx.matches(&b.context)
                && best.map(|(s, o, _)| (spec, order) >= (s, o)).unwrap_or(true) {
                    best = Some((spec, order, b));
                }
        }
        best.and_then(|(_, _, b)| b.action.clone())
    }

    /// Advance chord resolution with `key` in `ctx`.
    pub fn step(&mut self, key: KeyStroke, ctx: &KeyContext) -> KeyDispatch {
        let mut seq = self.pending.clone();
        seq.push(key);

        let mut best_exact: Option<(BindingPriority, usize, usize, &KeyBinding)> = None;
        for (order, b) in self.bindings.iter().enumerate() {
            let Some(spec) = ctx.matches(&b.context) else {
                continue;
            };
            if b.chord.0 == seq {
                let cand = (b.priority, spec, order, b);
                if best_exact
                    .map(|e| (cand.0, cand.1, cand.2) >= (e.0, e.1, e.2))
                    .unwrap_or(true)
                {
                    best_exact = Some(cand);
                }
            }
        }

        let mut exact_unbound = false;
        if let Some((_, _, _, b)) = best_exact {
            match &b.action {
                Some(act) => {
                    self.pending.clear();
                    return KeyDispatch::Matched(act.clone());
                }
                None => {
                    exact_unbound = true;
                }
            }
        }

        // Build Which-Key hints from resolved active bindings so overrides, context rules,
        // and user unbinds are always reflected accurately.
        struct PrefixAcc {
            stroke: KeyStroke,
            leaf_label: Option<String>,
            group_namespaces: Vec<String>,
        }

        let mut grouped: BTreeMap<String, PrefixAcc> = BTreeMap::new();
        for b in self.active_bindings(ctx) {
            if b.chord.0.len() > seq.len() && b.chord.0[..seq.len()] == seq[..] {
                let next_key = b.chord.0[seq.len()];
                let key_str = next_key.to_string();
                let acc = grouped.entry(key_str).or_insert_with(|| PrefixAcc {
                    stroke: next_key,
                    leaf_label: None,
                    group_namespaces: Vec::new(),
                });
                if b.chord.0.len() == seq.len() + 1 {
                    let desc = b.label.unwrap_or_else(|| b.action.id.0.clone());
                    acc.leaf_label = Some(desc);
                } else {
                    let ns = b
                        .action
                        .id
                        .0
                        .split('.')
                        .next()
                        .unwrap_or("prefix")
                        .to_string();
                    if !acc.group_namespaces.contains(&ns) {
                        acc.group_namespaces.push(ns);
                    }
                }
            }
        }

        if !grouped.is_empty() {
            self.pending = seq.clone();
            let mut hints: Vec<(KeyStroke, String)> = grouped
                .into_values()
                .map(|acc| {
                    let label = if let Some(leaf) = acc.leaf_label {
                        leaf
                    } else {
                        format_group_label(acc.stroke, &acc.group_namespaces)
                    };
                    (acc.stroke, label)
                })
                .collect();
            hints.sort_by_key(|(ka, _)| hint_sort_key(ka));
            return KeyDispatch::Pending {
                prefix: seq,
                hints,
            };
        }

        self.pending.clear();
        if exact_unbound {
            KeyDispatch::Unbound
        } else {
            KeyDispatch::NoMatch
        }
    }
}

fn hint_sort_key(stroke: &KeyStroke) -> (String, bool, String) {
    let disp = stroke.to_string();
    let lower = disp.to_ascii_lowercase();
    let is_single_upper =
        disp.chars().count() == 1 && disp.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    (lower, is_single_upper, disp)
}

fn format_group_label(stroke: KeyStroke, namespaces: &[String]) -> String {
    if namespaces.len() == 1 {
        let pretty = match namespaces[0].as_str() {
            "pane" => "window",
            "app" => "reload",
            other => other,
        };
        return format!("+{pretty}");
    }
    let disp = stroke.to_string();
    match disp.as_str() {
        "g" => "+git".into(),
        "w" => "+window".into(),
        "b" => "+buffer".into(),
        "e" => "+edit".into(),
        "f" => "+files".into(),
        "m" => "+mode".into(),
        "r" => "+reload".into(),
        "s" => "+search".into(),
        "c" => "+consult".into(),
        "M-g" => "+goto".into(),
        "TAB" => "+tab".into(),
        _ => "+prefix".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::KeymapBuilder;

    #[test]
    fn user_override_and_unbind_beat_plugin_defaults() {
        let mut engine = KeymapEngine::new();

        let mut plugin = KeymapBuilder::new(BindingPriority::PluginDefault, "files");
        plugin.bind("view == 'files'", "d", "item.delete");
        plugin.bind("view == 'files'", "g g", "nav.top");
        engine.add_bindings(plugin.into_bindings());

        let mut user = KeymapBuilder::new(BindingPriority::UserOverride, "user");
        user.unbind("view == 'files'", "d");
        engine.add_bindings(user.into_bindings());

        let ctx = KeyContext::new().with("view", "files");
        assert!(matches!(
            engine.step(KeyStroke::char('d'), &ctx),
            KeyDispatch::Unbound
        ));

        // Multi-stroke chord yields Pending hints then Matched
        assert!(matches!(
            engine.step(KeyStroke::char('g'), &ctx),
            KeyDispatch::Pending { .. }
        ));
        match engine.step(KeyStroke::char('g'), &ctx) {
            KeyDispatch::Matched(inv) => assert_eq!(inv.id.as_str(), "nav.top"),
            other => panic!("expected Matched, got {other:?}"),
        }

        // Shortcut lookup respects unbinds and reports live chords!
        assert!(engine.shortcuts_for_action(&ctx, "item.delete").is_empty());
        assert_eq!(engine.shortcuts_for_action(&ctx, "nav.top"), vec!["g g"]);
    }

    #[test]
    fn conflict_detector_reports_same_priority_collision() {
        let mut engine = KeymapEngine::new();
        let mut p1 = KeymapBuilder::new(BindingPriority::PluginDefault, "p1");
        p1.bind("global", "space x", "p1.run");
        let mut p2 = KeymapBuilder::new(BindingPriority::PluginDefault, "p2");
        p2.bind("global", "space x", "p2.run");
        engine.add_bindings(p1.into_bindings());
        engine.add_bindings(p2.into_bindings());

        let conflicts = engine.detect_conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].first_source, "p1");
        assert_eq!(conflicts[0].second_source, "p2");
    }

    #[test]
    fn which_key_hints_sort_lowercase_first_group_prefixes_and_respect_unbind() {
        let mut engine = KeymapEngine::new();
        let mut git = KeymapBuilder::new(BindingPriority::PluginDefault, "git");
        git.bind_labeled("mode == 'normal'", "space g S", "git.status_split", serde_json::Value::Null, Some("Git status (split)".into()))
            .bind_labeled("mode == 'normal'", "space g s", "git.status", serde_json::Value::Null, Some("Git status".into()))
            .bind_labeled("mode == 'normal'", "space g z", "git.stash_menu", serde_json::Value::Null, Some("Git stash".into()))
            .bind_labeled("mode == 'normal'", "space w v", "pane.split_h", serde_json::Value::Null, Some("Split".into()));
        engine.add_bindings(git.into_bindings());

        let mut user = KeymapBuilder::new(BindingPriority::UserOverride, "user");
        user.unbind("mode == 'normal'", "space g z");
        engine.add_bindings(user.into_bindings());

        let ctx = KeyContext::new().with("mode", "normal");

        // Pressing `space` emits `+git` and `+window` group labels (not arbitrary first leaf labels!)
        match engine.step(KeyStroke::parse("space").unwrap(), &ctx) {
            KeyDispatch::Pending { hints, .. } => {
                let pairs: Vec<(String, String)> =
                    hints.into_iter().map(|(k, l)| (k.to_string(), l)).collect();
                assert!(pairs.contains(&("g".into(), "+git".into())), "got {pairs:?}");
                assert!(pairs.contains(&("w".into(), "+window".into())), "got {pairs:?}");
            }
            other => panic!("expected Pending, got {other:?}"),
        }

        // Pressing `g` emits lowercase `s` BEFORE uppercase `S`, and hides unbound `z`!
        match engine.step(KeyStroke::char('g'), &ctx) {
            KeyDispatch::Pending { hints, .. } => {
                let keys: Vec<String> = hints.iter().map(|(k, _)| k.to_string()).collect();
                assert_eq!(keys, vec!["s", "S"]);
                assert_eq!(hints[0].1, "Git status");
                assert_eq!(hints[1].1, "Git status (split)");
            }
            other => panic!("expected Pending, got {other:?}"),
        }
    }
}
