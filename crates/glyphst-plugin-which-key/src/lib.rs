use glyphst_sdk::{
    AppEvent, AppPlugin, DockOverlay, GlobalPluginHook, GridCell, PluginRegistrar, ThemeToken,
    UiNode,
};
use std::time::{Duration, Instant};

/// Decoupled Emacs-style full-width bottom Which-Key plugin.
/// Users can customize delay (including `Duration::ZERO`), column count, or disable it entirely
/// simply by setting `.enabled(false)` or omitting the plugin from `GlyphstApp::add_plugins(...)`.
#[derive(Debug, Clone)]
pub struct WhichKeyPlugin {
    pub enabled: bool,
    pub delay: Duration,
    pub max_columns: usize,
    pub max_height: u16,
}

impl Default for WhichKeyPlugin {
    fn default() -> Self {
        Self {
            enabled: true,
            delay: Duration::from_millis(250),
            max_columns: 4,
            max_height: 10,
        }
    }
}

impl WhichKeyPlugin {
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn max_columns(mut self, max_columns: usize) -> Self {
        self.max_columns = max_columns.max(1);
        self
    }

    pub fn max_height(mut self, max_height: u16) -> Self {
        self.max_height = max_height.max(3);
        self
    }
}

impl AppPlugin for WhichKeyPlugin {
    fn id(&self) -> &'static str {
        "which-key"
    }

    fn build(&self, reg: &mut dyn PluginRegistrar) {
        if self.enabled {
            reg.register_hook(Box::new(WhichKeyHook {
                delay: self.delay,
                max_columns: self.max_columns,
                max_height: self.max_height,
                pending: None,
            }));
        }
    }
}

struct PendingChord {
    prefix: String,
    hints: Vec<(String, String)>,
    show_at: Instant,
    visible: bool,
}

struct WhichKeyHook {
    delay: Duration,
    max_columns: usize,
    max_height: u16,
    pending: Option<PendingChord>,
}

impl GlobalPluginHook for WhichKeyHook {
    fn id(&self) -> &'static str {
        "which-key"
    }

    fn on_event(&mut self, event: &AppEvent, now: Instant) {
        match event {
            AppEvent::ChordPending { prefix, hints } => {
                let prefix_str = prefix
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                let formatted: Vec<(String, String)> = hints
                    .iter()
                    .map(|(k, d)| (k.to_string(), d.clone()))
                    .collect();
                let visible = self.delay.is_zero();
                self.pending = Some(PendingChord {
                    prefix: prefix_str,
                    hints: formatted,
                    show_at: now + self.delay,
                    visible,
                });
            }
            AppEvent::ChordCleared => {
                self.pending = None;
            }
            _ => {}
        }
    }

    fn on_tick(&mut self, now: Instant) -> bool {
        if let Some(ref mut p) = self.pending
            && !p.visible
            && now >= p.show_at
        {
            p.visible = true;
            return true;
        }
        false
    }

    fn next_wakeup(&self) -> Option<Instant> {
        self.pending
            .as_ref()
            .and_then(|p| (!p.visible).then_some(p.show_at))
    }

    fn dock_overlay(&self, width: u16) -> Option<DockOverlay> {
        let p = self.pending.as_ref()?;
        if !p.visible || p.hints.is_empty() {
            return None;
        }
        let cols = ((width as usize) / 28).clamp(1, self.max_columns);
        let rows_needed = p.hints.len().div_ceil(cols) as u16;
        let height = (rows_needed + 1).min(self.max_height).max(2);
        let title = format!("Which-Key: {} ...", p.prefix);

        let cells: Vec<GridCell> = p
            .hints
            .iter()
            .map(|(k, label)| GridCell {
                key: k.clone(),
                label: label.clone(),
                accent: ThemeToken::ModeLeader,
            })
            .collect();

        Some(DockOverlay {
            plugin_id: "which-key".to_string(),
            title: title.clone(),
            height,
            node: UiNode::Grid {
                columns: cols,
                cells,
                bg: Some(ThemeToken::BgElevated.into()),
                border: Some(ThemeToken::ModeLeader.into()),
                title: Some(title),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::KeyStroke;

    #[test]
    fn which_key_respects_delay_and_renders_full_width_grid() {
        let mut hook = WhichKeyHook {
            delay: Duration::from_millis(300),
            max_columns: 4,
            max_height: 8,
            pending: None,
        };
        let t0 = Instant::now();
        hook.on_event(
            &AppEvent::ChordPending {
                prefix: vec![KeyStroke::char(' ')],
                hints: vec![
                    (KeyStroke::char('w'), "Window".into()),
                    (KeyStroke::char('b'), "Buffer".into()),
                    (KeyStroke::char('j'), "Jobs".into()),
                    (KeyStroke::char('t'), "Theme".into()),
                ],
            },
            t0,
        );
        // Hidden before delay expires
        assert!(hook.dock_overlay(120).is_none());
        assert!(hook.next_wakeup().is_some());
        assert!(!hook.on_tick(t0 + Duration::from_millis(100)));
        assert!(hook.dock_overlay(120).is_none());

        // Becomes visible right at delay deadline
        assert!(hook.on_tick(t0 + Duration::from_millis(300)));
        assert!(hook.next_wakeup().is_none());
        let ov = hook.dock_overlay(120).expect("overlay visible after delay");
        assert_eq!(ov.plugin_id, "which-key");
        match ov.node {
            UiNode::Grid { columns, cells, .. } => {
                assert_eq!(columns, 4);
                assert_eq!(cells.len(), 4);
            }
            other => panic!("expected Grid, got {other:?}"),
        }

        hook.on_event(&AppEvent::ChordCleared, t0 + Duration::from_millis(350));
        assert!(hook.dock_overlay(120).is_none());
    }
}
