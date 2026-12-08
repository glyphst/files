use glyphst_sdk::{
    ActionId, ActionInvocation, ActionMeta, ActionResult, AppPlugin, GlobalActionCtx,
    GlobalPluginHook, PickerLayout, PickerLayoutContext, PickerLayoutResolver, PluginRegistrar,
};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

pub mod actions {
    pub const TOGGLE: &str = "vertico.multiform.toggle";
    pub const CYCLE: &str = "vertico.multiform.cycle";
}

/// Dynamic Pure XMonad-Rust rule returning `Some(layout)` when it applies to `ctx`.
pub type MultiformRule =
    Arc<dyn Fn(&PickerLayoutContext<'_>) -> Option<PickerLayout> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum RuntimeOverride {
    /// Follow configured rules (normal `vertico-multiform-mode` operation).
    #[default]
    Rules,
    /// Temporarily force all pickers to compact `Bottom`.
    Disabled,
    /// Temporarily force all pickers to `PickerLayout::adaptive()`.
    ForceAdaptive,
    /// Temporarily force all pickers to `PickerLayout::left()`.
    ForceLeft,
}

impl RuntimeOverride {
    fn next(self) -> Self {
        match self {
            Self::Rules => Self::ForceAdaptive,
            Self::ForceAdaptive => Self::ForceLeft,
            Self::ForceLeft => Self::Disabled,
            Self::Disabled => Self::Rules,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Rules => "rules (configured)",
            Self::ForceAdaptive => "force adaptive (left-right / top-down)",
            Self::ForceLeft => "force left split (50%)",
            Self::Disabled => "disabled (compact bottom)",
        }
    }
}

/// Decoupled Emacs `vertico-multiform` plugin depending exclusively on `glyphst-sdk`.
///
/// Controls how Vertico / Consult / Zoxide / Command Palette pickers are placed based on
/// exact picker ID (`.command(...)` / `.commands(...)`), plugin namespace prefix (`.prefix(...)`),
/// or arbitrary viewport/context rules (`.rule(...)`), including adaptive landscape left-right
/// vs portrait top-down splits via [`PickerLayout::adaptive()`].
#[derive(Clone)]
pub struct VerticoMultiformPlugin {
    enabled: bool,
    default_layout: Option<PickerLayout>,
    commands: HashMap<String, PickerLayout>,
    prefixes: Vec<(String, PickerLayout)>,
    rules: Vec<MultiformRule>,
}

impl Default for VerticoMultiformPlugin {
    fn default() -> Self {
        Self {
            enabled: true,
            default_layout: None,
            commands: HashMap::new(),
            prefixes: Vec::new(),
            rules: Vec::new(),
        }
    }
}

impl VerticoMultiformPlugin {
    /// Preset matching Emacs `vertico-multiform` for Consult:
    /// all `consult.*` commands use `PickerLayout::adaptive()` (50/50 left-right panes when
    /// viewport width > height, top-down panes otherwise), while non-Consult pickers keep `Bottom`.
    pub fn adaptive_consult() -> Self {
        Self::default().prefix("consult.", PickerLayout::adaptive())
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Fallback layout for pickers not matched by any `.command`, `.prefix`, or `.rule`.
    pub fn default_layout(mut self, layout: PickerLayout) -> Self {
        self.default_layout = Some(layout);
        self
    }

    /// Assign a layout to a single picker/command ID (e.g. `"consult.line"`, `"consult.ripgrep"`,
    /// `"consult.outline"`, `"consult.buffer"`, `"zoxide.jump"`, `"cmd.palette"`).
    pub fn command(mut self, picker_id: impl Into<String>, layout: PickerLayout) -> Self {
        self.commands.insert(picker_id.into(), layout);
        self
    }

    /// Assign a shared layout to a batch of picker/command IDs
    /// (mirrors Emacs `vertico-multiform-commands` helpers).
    pub fn commands<I, S>(mut self, picker_ids: I, layout: PickerLayout) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for id in picker_ids {
            self.commands.insert(id.into(), layout);
        }
        self
    }

    /// Assign a layout to every picker whose ID starts with `prefix` (e.g. `"consult."`).
    /// Longest matching prefix wins when multiple prefixes match.
    pub fn prefix(mut self, prefix: impl Into<String>, layout: PickerLayout) -> Self {
        let p = prefix.into();
        if let Some(existing) = self.prefixes.iter_mut().find(|(k, _)| *k == p) {
            existing.1 = layout;
        } else {
            self.prefixes.push((p, layout));
        }
        self
    }

    /// Register a Pure XMonad-Rust dynamic rule evaluated against [`PickerLayoutContext`].
    /// Rules are evaluated after registration; the last matching rule overrides static entries.
    pub fn rule(
        mut self,
        f: impl Fn(&PickerLayoutContext<'_>) -> Option<PickerLayout> + Send + Sync + 'static,
    ) -> Self {
        self.rules.push(Arc::new(f));
        self
    }
}

impl AppPlugin for VerticoMultiformPlugin {
    fn id(&self) -> &'static str {
        "vertico-multiform"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        let initial_state = if self.enabled {
            RuntimeOverride::Rules
        } else {
            RuntimeOverride::Disabled
        };
        let state = Arc::new(RwLock::new(initial_state));

        reg.register_picker_layout_resolver(Arc::new(VerticoMultiformResolver {
            state: state.clone(),
            default_layout: self.default_layout,
            commands: self.commands.clone(),
            prefixes: self.prefixes.clone(),
            rules: self.rules.clone(),
        }));

        reg.register_hook(Box::new(VerticoMultiformHook { state }));

        reg.register_action(ActionMeta {
            id: ActionId::new(actions::TOGGLE),
            description: "Toggle Vertico Multiform adaptive/split picker layouts on or off".into(),
            category: "vertico".into(),
        });
        reg.register_action(ActionMeta {
            id: ActionId::new(actions::CYCLE),
            description: "Cycle Vertico Multiform layout mode (rules / adaptive / left / bottom)"
                .into(),
            category: "vertico".into(),
        });
    }
}

struct VerticoMultiformResolver {
    state: Arc<RwLock<RuntimeOverride>>,
    default_layout: Option<PickerLayout>,
    commands: HashMap<String, PickerLayout>,
    prefixes: Vec<(String, PickerLayout)>,
    rules: Vec<MultiformRule>,
}

impl PickerLayoutResolver for VerticoMultiformResolver {
    fn id(&self) -> &'static str {
        "vertico-multiform"
    }

    fn resolve(&self, ctx: &PickerLayoutContext<'_>) -> PickerLayout {
        let mode = self.state.read().map(|g| *g).unwrap_or_default();
        match mode {
            RuntimeOverride::Disabled => return PickerLayout::Bottom,
            RuntimeOverride::ForceAdaptive => return PickerLayout::adaptive(),
            RuntimeOverride::ForceLeft => return PickerLayout::left(),
            RuntimeOverride::Rules => {}
        }

        // Dynamic Pure-Rust rules have highest priority (last matching wins, Emacs hook style).
        let mut dynamic_match: Option<PickerLayout> = None;
        for rule in &self.rules {
            if let Some(layout) = rule(ctx) {
                dynamic_match = Some(layout);
            }
        }
        if let Some(layout) = dynamic_match {
            return layout;
        }

        // Exact picker/command match beats prefix match.
        if let Some(&layout) = self.commands.get(ctx.picker_id) {
            return layout;
        }

        // Longest matching namespace prefix (e.g. `"consult."`).
        if let Some((_, layout)) = self
            .prefixes
            .iter()
            .filter(|(p, _)| ctx.picker_id.starts_with(p.as_str()))
            .max_by_key(|(p, _)| p.len())
        {
            return *layout;
        }

        self.default_layout.unwrap_or(ctx.default_layout)
    }
}

struct VerticoMultiformHook {
    state: Arc<RwLock<RuntimeOverride>>,
}

impl GlobalPluginHook for VerticoMultiformHook {
    fn id(&self) -> &'static str {
        "vertico-multiform"
    }

    fn handle_action(
        &mut self,
        action: &ActionInvocation,
        gctx: &mut GlobalActionCtx<'_>,
    ) -> ActionResult {
        match action.id.as_str() {
            actions::TOGGLE => {
                if let Ok(mut st) = self.state.write() {
                    *st = if *st == RuntimeOverride::Disabled {
                        RuntimeOverride::Rules
                    } else {
                        RuntimeOverride::Disabled
                    };
                    gctx.ctx
                        .set_status(format!("Vertico Multiform: {}", st.label()));
                }
                ActionResult::Handled
            }
            actions::CYCLE => {
                if let Ok(mut st) = self.state.write() {
                    *st = st.next();
                    gctx.ctx
                        .set_status(format!("Vertico Multiform: {}", st.label()));
                }
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::TerminalCaps;

    fn make_ctx<'a>(id: &'a str, caps: &'a TerminalCaps) -> PickerLayoutContext<'a> {
        PickerLayoutContext {
            picker_id: id,
            default_layout: PickerLayout::Bottom,
            viewport_width: 140,
            viewport_height: 40,
            terminal_caps: caps,
        }
    }

    #[test]
    fn resolves_precedence_rules_command_prefix_and_default() {
        let plugin = VerticoMultiformPlugin::adaptive_consult()
            .command("consult.buffer", PickerLayout::Bottom)
            .command("zoxide.jump", PickerLayout::right())
            .rule(|ctx| {
                (ctx.picker_id == "consult.ripgrep" && ctx.viewport_width < 80)
                    .then_some(PickerLayout::Bottom)
            });

        let resolver = VerticoMultiformResolver {
            state: Arc::new(RwLock::new(RuntimeOverride::Rules)),
            default_layout: plugin.default_layout,
            commands: plugin.commands,
            prefixes: plugin.prefixes,
            rules: plugin.rules,
        };
        let caps = TerminalCaps::default();

        // Prefix match (`consult.`) -> Adaptive
        assert_eq!(
            resolver.resolve(&make_ctx("consult.line", &caps)),
            PickerLayout::adaptive()
        );
        // Exact command overrides prefix (`consult.buffer` -> Bottom)
        assert_eq!(
            resolver.resolve(&make_ctx("consult.buffer", &caps)),
            PickerLayout::Bottom
        );
        // Exact command (`zoxide.jump` -> Right)
        assert_eq!(
            resolver.resolve(&make_ctx("zoxide.jump", &caps)),
            PickerLayout::right()
        );
        // Unmatched core picker stays at its default (`Bottom`)
        assert_eq!(
            resolver.resolve(&make_ctx("cmd.palette", &caps)),
            PickerLayout::Bottom
        );
        // Dynamic rule overrides prefix on narrow viewport
        let narrow = PickerLayoutContext {
            picker_id: "consult.ripgrep",
            default_layout: PickerLayout::Bottom,
            viewport_width: 60,
            viewport_height: 30,
            terminal_caps: &caps,
        };
        assert_eq!(resolver.resolve(&narrow), PickerLayout::Bottom);
    }

    #[test]
    fn batch_commands_match_emacs_multiform_style() {
        let plugin = VerticoMultiformPlugin::default().commands(
            [
                "consult.line",
                "consult.line_multi",
                "consult.outline",
                "consult.ripgrep",
            ],
            PickerLayout::adaptive_with(50, 45),
        );
        let resolver = VerticoMultiformResolver {
            state: Arc::new(RwLock::new(RuntimeOverride::Rules)),
            default_layout: plugin.default_layout,
            commands: plugin.commands,
            prefixes: plugin.prefixes,
            rules: plugin.rules,
        };
        let caps = TerminalCaps::default();
        assert_eq!(
            resolver.resolve(&make_ctx("consult.outline", &caps)),
            PickerLayout::adaptive_with(50, 45)
        );
        assert_eq!(
            resolver.resolve(&make_ctx("consult.fd", &caps)),
            PickerLayout::Bottom
        );
    }
}
