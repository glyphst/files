use crate::action::{ActionId, ActionInvocation};
use crate::input::KeyChord;
use serde_json::Value;
use std::collections::BTreeMap;

/// Context tags pushed along the focus tree (GPUI-inspired `KeyContext`).
/// Example: `view="miller"`, `mode="normal"`, `uri.scheme="file"`, `edit.scheme="modern"`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyContext {
    tags: BTreeMap<String, String>,
}

impl KeyContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.tags.insert(key.into(), value.into());
    }

    pub fn with(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.set(key, value);
        self
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.tags.get(key).map(String::as_str)
    }

    pub fn merge(&mut self, child: &KeyContext) {
        for (k, v) in &child.tags {
            self.tags.insert(k.clone(), v.clone());
        }
    }

    pub fn tags(&self) -> &BTreeMap<String, String> {
        &self.tags
    }

    /// Evaluate simple context predicates:
    /// - `"global"` or `""` -> always matches (specificity 0)
    /// - `key == "val"` / `key == 'val'` / `key != "val"`
    /// - conjunctions with `&&`
    ///
    /// Returns `Some(specificity)` when matched, where higher specificity wins.
    pub fn matches(&self, predicate: &str) -> Option<usize> {
        let pred = predicate.trim();
        if pred.is_empty() || pred.eq_ignore_ascii_case("global") {
            return Some(0);
        }

        let mut score = 0usize;
        for clause in pred.split("&&") {
            let c = clause.trim();
            if c.is_empty() {
                continue;
            }
            if let Some((lhs, rhs)) = c.split_once("==") {
                let k = lhs.trim();
                let v = strip_quotes(rhs.trim());
                if self.get(k) != Some(v) {
                    return None;
                }
                score += 2;
            } else if let Some((lhs, rhs)) = c.split_once("!=") {
                let k = lhs.trim();
                let v = strip_quotes(rhs.trim());
                if self.get(k) == Some(v) {
                    return None;
                }
                score += 1;
            } else if let Some(rest) = c.strip_prefix('!') {
                if self.tags.contains_key(rest.trim()) {
                    return None;
                }
                score += 1;
            } else {
                if !self.tags.contains_key(c) {
                    return None;
                }
                score += 1;
            }
        }
        Some(score)
    }
}

fn strip_quotes(s: &str) -> &str {
    if (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')) {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BindingPriority {
    GlobalDefault = 1,
    Universal = 2,
    PluginDefault = 3,
    UserOverride = 4,
    ShellProtected = 5,
}

#[derive(Debug, Clone)]
pub struct KeyBinding {
    pub context: String,
    pub chord: KeyChord,
    /// `None` represents an explicit unbind that suppresses lower-priority bindings.
    pub action: Option<ActionInvocation>,
    pub priority: BindingPriority,
    pub source: String,
    pub label: Option<String>,
}

/// Fluent Pure-Rust builder used by both plugins and user XMonad-style config.
#[derive(Debug, Default)]
pub struct KeymapBuilder {
    bindings: Vec<KeyBinding>,
    default_priority: Option<BindingPriority>,
    default_source: Option<String>,
}

impl KeymapBuilder {
    pub fn new(priority: BindingPriority, source: impl Into<String>) -> Self {
        Self {
            bindings: Vec::new(),
            default_priority: Some(priority),
            default_source: Some(source.into()),
        }
    }

    pub fn bind(
        &mut self,
        context: impl Into<String>,
        chord: &str,
        action: impl Into<ActionId>,
    ) -> &mut Self {
        self.bind_labeled(context, chord, action, Value::Null, None)
    }

    pub fn bind_with_args(
        &mut self,
        context: impl Into<String>,
        chord: &str,
        action: impl Into<ActionId>,
        args: Value,
    ) -> &mut Self {
        self.bind_labeled(context, chord, action, args, None)
    }

    pub fn bind_labeled(
        &mut self,
        context: impl Into<String>,
        chord: &str,
        action: impl Into<ActionId>,
        args: Value,
        label: Option<String>,
    ) -> &mut Self {
        let parsed = KeyChord::parse(chord)
            .unwrap_or_else(|e| panic!("invalid keybinding chord '{chord}': {e}"));
        self.bindings.push(KeyBinding {
            context: context.into(),
            chord: parsed,
            action: Some(ActionInvocation::with_args(action, args)),
            priority: self.default_priority.unwrap_or(BindingPriority::UserOverride),
            source: self
                .default_source
                .clone()
                .unwrap_or_else(|| "user".to_string()),
            label,
        });
        self
    }

    pub fn unbind(&mut self, context: impl Into<String>, chord: &str) -> &mut Self {
        let parsed = KeyChord::parse(chord)
            .unwrap_or_else(|e| panic!("invalid unbind chord '{chord}': {e}"));
        self.bindings.push(KeyBinding {
            context: context.into(),
            chord: parsed,
            action: None,
            priority: self.default_priority.unwrap_or(BindingPriority::UserOverride),
            source: self
                .default_source
                .clone()
                .unwrap_or_else(|| "user".to_string()),
            label: None,
        });
        self
    }

    pub fn into_bindings(self) -> Vec<KeyBinding> {
        self.bindings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_predicate_scoring() {
        let ctx = KeyContext::new()
            .with("view", "miller")
            .with("mode", "normal");

        assert_eq!(ctx.matches("global"), Some(0));
        assert_eq!(ctx.matches("view == 'miller'"), Some(2));
        assert_eq!(
            ctx.matches("view == 'miller' && mode == 'normal'"),
            Some(4)
        );
        assert_eq!(ctx.matches("view == 'editor'"), None);
        assert_eq!(ctx.matches("view != 'editor'"), Some(1));
    }
}
