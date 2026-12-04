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
        let mut prefix_hints: BTreeMap<String, (KeyStroke, String)> = BTreeMap::new();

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
            } else if b.chord.0.len() > seq.len() && b.chord.0[..seq.len()] == seq[..]
                && let Some(ref act) = b.action {
                    let next_key = b.chord.0[seq.len()];
                    let desc = b
                        .label
                        .clone()
                        .unwrap_or_else(|| act.id.0.clone());
                    prefix_hints
                        .entry(next_key.to_string())
                        .or_insert((next_key, desc));
                }
        }

        if let Some((_, _, _, b)) = best_exact {
            self.pending.clear();
            return match &b.action {
                Some(act) => KeyDispatch::Matched(act.clone()),
                None => KeyDispatch::Unbound,
            };
        }

        if !prefix_hints.is_empty() {
            self.pending = seq.clone();
            let hints = prefix_hints.into_values().collect();
            return KeyDispatch::Pending {
                prefix: seq,
                hints,
            };
        }

        self.pending.clear();
        KeyDispatch::NoMatch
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
}
