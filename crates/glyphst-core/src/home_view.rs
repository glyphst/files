//! Built-in Superfile-inspired Live Bento Card Grid (`home:///`).
//!
//! Displays every registered domain application (`Files`, `Git`, and external plugins
//! contributed via `GlobalPluginHook::app_entry` + `app_preview`) alongside a `Places & System`
//! quick-jump card in a responsive rounded-border 2×2 (or N-column) Bento Grid.
//!
//! Navigation:
//! - `h` / `j` / `k` / `l` (or arrows): 2D grid focus across cards
//! - `1`–`9`: jump directly to & launch card N
//! - `Enter`: launch focused application or open highlighted place
//! - `Tab`: cycle highlighted place inside `Places & System` (or advance card focus)
//! - `q` / `Esc`: return to previous view

use glyphst_sdk::action::universal;
use glyphst_sdk::{
    glyphs, ActionInvocation, ActionResult, AppEntry, Axis, FocusId, IconGlyph, KeyContext,
    LayoutSize, OpenTarget, PluginView, RenderCtx, StyledSpan, ThemeToken, UiChild, UiNode, Uri,
    ViewCtx, ViewFactory,
};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

pub const ACTION_HOME_LAUNCH_SLOT: &str = "home.launch_slot";
pub const ACTION_HOME_CYCLE_PLACE: &str = "home.cycle_place";

/// Single application card rendered inside the `home:///` Bento Grid with its live preview body.
#[derive(Debug, Clone)]
pub struct HomeAppCard {
    pub entry: AppEntry,
    pub preview: UiNode,
}

/// Shared live snapshot refreshed by `GlyphstApp` whenever a `home:///` view is visible.
#[derive(Debug, Clone, Default)]
pub struct HomeHubSnapshot {
    pub active_dir: Option<PathBuf>,
    pub apps: Vec<HomeAppCard>,
}

#[derive(Debug, Clone)]
struct PlaceEntry {
    label: String,
    subtitle: String,
    uri: Uri,
    icon: IconGlyph,
    accent: ThemeToken,
    preferred_view: Option<String>,
}

pub struct HomeHubFactory {
    snapshot: Arc<RwLock<HomeHubSnapshot>>,
}

impl HomeHubFactory {
    pub fn new(snapshot: Arc<RwLock<HomeHubSnapshot>>) -> Self {
        Self { snapshot }
    }
}

impl ViewFactory for HomeHubFactory {
    fn view_type(&self) -> &'static str {
        "home"
    }

    fn reusable(&self) -> bool {
        true
    }

    fn supports_uri(&self, uri: &Uri, _is_dir_hint: Option<bool>) -> Option<u32> {
        if uri.scheme() == "home" {
            Some(250)
        } else {
            None
        }
    }

    fn create(
        &self,
        uri: Uri,
        focus_id: FocusId,
        _edit_scheme: &str,
        _ctx: &mut ViewCtx,
    ) -> Box<dyn PluginView> {
        Box::new(HomeHubView {
            uri,
            focus_id,
            snapshot: self.snapshot.clone(),
            selected_card: 0,
            places_selected: 0,
            last_cols: AtomicUsize::new(2),
        })
    }
}

pub struct HomeHubView {
    uri: Uri,
    focus_id: FocusId,
    snapshot: Arc<RwLock<HomeHubSnapshot>>,
    selected_card: usize,
    places_selected: usize,
    last_cols: AtomicUsize,
}

impl HomeHubView {
    fn places(&self) -> Vec<PlaceEntry> {
        let mut out = Vec::new();
        let snap = self.snapshot.read().unwrap();
        if let Some(ref dir) = snap.active_dir {
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| dir.to_string_lossy().to_string());
            out.push(PlaceEntry {
                label: format!("Current ({name})"),
                subtitle: dir.display().to_string(),
                uri: Uri::file(dir),
                icon: glyphs::FOLDER_OPEN,
                accent: ThemeToken::AccentPrimary,
                preferred_view: Some("files".into()),
            });
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            let home_pb = PathBuf::from(&home);
            if snap.active_dir.as_ref() != Some(&home_pb) {
                out.push(PlaceEntry {
                    label: "Home (~)".into(),
                    subtitle: home.clone(),
                    uri: Uri::file(&home_pb),
                    icon: glyphs::FOLDER,
                    accent: ThemeToken::AccentPrimary,
                    preferred_view: Some("files".into()),
                });
            }
            let cfg_dir = std::env::var("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|_| home_pb.join(".config"))
                .join("glyphst-files");
            if cfg_dir.is_dir() {
                out.push(PlaceEntry {
                    label: "Config".into(),
                    subtitle: cfg_dir.display().to_string(),
                    uri: Uri::file(&cfg_dir),
                    icon: glyphs::CONFIG,
                    accent: ThemeToken::AccentSecondary,
                    preferred_view: Some("files".into()),
                });
            }
        }
        out.push(PlaceEntry {
            label: "System State".into(),
            subtitle: "state:/// · buffers, keybindings, themes, jobs".into(),
            uri: Uri::state("/"),
            icon: glyphs::VIRTUAL,
            accent: ThemeToken::StatusInfo,
            preferred_view: Some("files".into()),
        });
        out
    }

    fn grid_columns(total_cards: usize, viewport_width: u16) -> usize {
        if viewport_width < 76 || total_cards <= 1 {
            1
        } else if total_cards <= 4 {
            2
        } else if viewport_width >= 136 {
            3
        } else {
            2
        }
    }

    fn total_cards(&self) -> usize {
        // Registered App cards + 1 built-in `Places & System` Bento card
        self.snapshot.read().unwrap().apps.len() + 1
    }

    fn strip_inner_chrome(node: UiNode) -> UiNode {
        match node {
            UiNode::RichText {
                lines,
                scroll_offset,
                wrap,
                bg,
                ..
            } => UiNode::RichText {
                lines,
                scroll_offset,
                wrap,
                bg,
                border: None,
                title: None,
            },
            UiNode::VirtualList {
                items,
                scroll_offset,
                active,
                empty_text,
                bg,
                ..
            } => UiNode::VirtualList {
                items,
                scroll_offset,
                active,
                empty_text,
                bg,
                border: None,
                title: None,
            },
            other => other,
        }
    }

    fn build_app_bento_card(
        &self,
        slot_idx: usize,
        card: &HomeAppCard,
        focused: bool,
        nerd: bool,
    ) -> UiNode {
        let icon = card.entry.icon.resolve(nerd);
        let badge_suffix = card
            .entry
            .badge
            .as_ref()
            .map(|b| format!(" · {}", b.text))
            .unwrap_or_default();
        let title = format!("[{}] {} {}{}", slot_idx + 1, icon, card.entry.label, badge_suffix);
        let border = if focused {
            ThemeToken::BorderFocusActive
        } else {
            ThemeToken::BorderSubtle
        };
        let bottom_left = (!card.entry.summary.is_empty()).then(|| card.entry.summary.clone());
        let bottom_right = focused.then(|| "Enter: Launch".to_string());

        UiNode::Container {
            axis: Axis::Vertical,
            children: vec![UiChild {
                constraint: LayoutSize::Fill(1),
                node: Self::strip_inner_chrome(card.preview.clone()),
            }],
            bg: Some(ThemeToken::BgPanel.into()),
            border: Some(border.into()),
            title: Some(title),
            border_bottom_left: bottom_left,
            border_bottom_right: bottom_right,
            key_context: Vec::new(),
            focus_id: None,
        }
    }

    fn build_places_bento_card(&self, slot_idx: usize, focused: bool, nerd: bool) -> UiNode {
        let places = self.places();
        let sel = self.places_selected.min(places.len().saturating_sub(1));
        let mut lines: Vec<Vec<StyledSpan>> = Vec::new();
        lines.push(vec![
            StyledSpan::plain(" Quick Places & Runtime Inspection")
                .fg(ThemeToken::FgMuted)
                .italic(),
        ]);
        lines.push(Vec::new());

        for (idx, p) in places.iter().enumerate() {
            let is_cur = idx == sel;
            let marker = if is_cur && focused {
                "▌ "
            } else if is_cur {
                "▸ "
            } else {
                "  "
            };
            let icon = p.icon.resolve(nerd);
            let mut row = vec![
                StyledSpan::plain(marker)
                    .fg(if focused {
                        ThemeToken::AccentPrimary
                    } else {
                        ThemeToken::FgMuted
                    })
                    .bold(),
                StyledSpan::plain(format!("{icon} ")).fg(p.accent),
                StyledSpan::plain(p.label.clone())
                    .fg(if is_cur && focused {
                        ThemeToken::AccentPrimary
                    } else {
                        ThemeToken::FgPrimary
                    })
                    .bold(),
            ];
            if !p.subtitle.is_empty() {
                let compact: String = p.subtitle.chars().take(42).collect();
                row.push(StyledSpan::plain(format!("  {compact}")).fg(ThemeToken::FgMuted));
            }
            lines.push(row);
        }

        lines.push(Vec::new());
        lines.push(vec![
            StyledSpan::plain(" Keys: ")
                .fg(ThemeToken::FgMuted)
                .bold(),
            StyledSpan::plain("h/j/k/l grid · 1-9 launch · Tab cycle place · q close")
                .fg(ThemeToken::FgMuted),
        ]);

        let icon = glyphs::VIRTUAL.resolve(nerd);
        let border = if focused {
            ThemeToken::BorderFocusActive
        } else {
            ThemeToken::BorderSubtle
        };
        UiNode::Container {
            axis: Axis::Vertical,
            children: vec![UiChild {
                constraint: LayoutSize::Fill(1),
                node: UiNode::RichText {
                    lines,
                    scroll_offset: 0,
                    wrap: false,
                    bg: Some(ThemeToken::BgPanel.into()),
                    border: None,
                    title: None,
                },
            }],
            bg: Some(ThemeToken::BgPanel.into()),
            border: Some(border.into()),
            title: Some(format!("[{}] {icon} Places & System", slot_idx + 1)),
            border_bottom_left: places.get(sel).map(|p| p.label.clone()),
            border_bottom_right: focused.then(|| "Enter: Open · Tab: Next Place".into()),
            key_context: Vec::new(),
            focus_id: None,
        }
        .with_scroll_id("places")
    }

    fn launch_card(&self, card_idx: usize, ctx: &mut ViewCtx) {
        let apps = self.snapshot.read().unwrap().apps.clone();
        if let Some(card) = apps.get(card_idx) {
            ctx.dispatch_action(ActionInvocation::new(card.entry.launch_action.clone()));
            return;
        }
        // Built-in `Places & System` card
        let places = self.places();
        let sel = self.places_selected.min(places.len().saturating_sub(1));
        if let Some(place) = places.get(sel) {
            ctx.open_uri(
                place.uri.clone(),
                place.preferred_view.clone(),
                OpenTarget::SameWindow,
            );
        }
    }
}

impl PluginView for HomeHubView {
    fn view_type(&self) -> &'static str {
        "home"
    }

    fn title(&self) -> String {
        "Home".into()
    }

    fn uri(&self) -> Uri {
        self.uri.clone()
    }

    fn focus_id(&self) -> FocusId {
        self.focus_id
    }

    fn key_context(&self) -> KeyContext {
        KeyContext::new()
            .with("view", "home")
            .with("mode", "normal")
            .with("uri.scheme", "home")
    }

    fn mode_badge(&self) -> (String, ThemeToken) {
        ("HOME".into(), ThemeToken::AccentPrimary)
    }

    fn pane_status_right(&self) -> Option<String> {
        let total = self.total_cards();
        let sel = self.selected_card.min(total.saturating_sub(1)) + 1;
        Some(format!("card {sel}/{total} · h/j/k/l · 1-{total} · Enter"))
    }

    fn render(&self, ctx: &RenderCtx) -> UiNode {
        let apps = self.snapshot.read().unwrap().apps.clone();
        let total = apps.len() + 1;
        let sel = self.selected_card.min(total.saturating_sub(1));
        let nerd = ctx.terminal_caps.nerd_icons;
        let cols = Self::grid_columns(total, ctx.viewport_width);
        self.last_cols.store(cols, Ordering::Relaxed);

        let mut cards: Vec<UiNode> = Vec::with_capacity(total);
        for (idx, app_card) in apps.iter().enumerate() {
            cards.push(self.build_app_bento_card(idx, app_card, idx == sel && ctx.focused, nerd));
        }
        cards.push(self.build_places_bento_card(apps.len(), apps.len() == sel && ctx.focused, nerd));

        if cols == 1 {
            let per = (100u16 / cards.len().max(1) as u16).max(1);
            let ratios = vec![per; cards.len()];
            return UiNode::Split {
                axis: Axis::Vertical,
                ratios,
                children: cards,
            };
        }

        // Group cards into balanced horizontal rows of `cols` cards each (Superfile Bento Grid).
        let mut row_nodes: Vec<UiNode> = Vec::new();
        let mut iter = cards.into_iter().peekable();
        while iter.peek().is_some() {
            let mut row_children: Vec<UiNode> = Vec::with_capacity(cols);
            for _ in 0..cols {
                if let Some(c) = iter.next() {
                    row_children.push(c);
                }
            }
            if row_children.len() == 1 {
                row_nodes.push(row_children.remove(0));
            } else {
                let per = (100u16 / row_children.len() as u16).max(1);
                let ratios = vec![per; row_children.len()];
                row_nodes.push(UiNode::Split {
                    axis: Axis::Horizontal,
                    ratios,
                    children: row_children,
                });
            }
        }

        if row_nodes.len() == 1 {
            row_nodes.remove(0)
        } else {
            let per = (100u16 / row_nodes.len() as u16).max(1);
            let ratios = vec![per; row_nodes.len()];
            UiNode::Split {
                axis: Axis::Vertical,
                ratios,
                children: row_nodes,
            }
        }
    }

    fn handle_action(&mut self, action: &ActionInvocation, ctx: &mut ViewCtx) -> ActionResult {
        let total = self.total_cards();
        if total == 0 {
            return ActionResult::Ignored;
        }
        let cols = self.last_cols.load(Ordering::Relaxed).max(1);
        if self.selected_card >= total {
            self.selected_card = total - 1;
        }

        match action.id.as_str() {
            universal::NAV_LEFT => {
                self.selected_card = self.selected_card.saturating_sub(1);
                ActionResult::Handled
            }
            universal::NAV_RIGHT => {
                if self.selected_card + 1 < total {
                    self.selected_card += 1;
                }
                ActionResult::Handled
            }
            universal::NAV_DOWN => {
                if self.selected_card + cols < total {
                    self.selected_card += cols;
                } else {
                    let cur_row = self.selected_card / cols;
                    let last_row = (total - 1) / cols;
                    if cur_row < last_row {
                        self.selected_card = total - 1;
                    }
                }
                ActionResult::Handled
            }
            universal::NAV_UP => {
                if self.selected_card >= cols {
                    self.selected_card -= cols;
                }
                ActionResult::Handled
            }
            universal::NAV_TOP => {
                self.selected_card = 0;
                ActionResult::Handled
            }
            universal::NAV_BOTTOM => {
                self.selected_card = total - 1;
                ActionResult::Handled
            }
            universal::ITEM_OPEN => {
                self.launch_card(self.selected_card, ctx);
                ActionResult::Handled
            }
            ACTION_HOME_LAUNCH_SLOT => {
                if let Some(slot) = action.args.get("slot").and_then(Value::as_u64) {
                    let idx = (slot as usize).saturating_sub(1);
                    if idx < total {
                        self.selected_card = idx;
                        self.launch_card(idx, ctx);
                    }
                }
                ActionResult::Handled
            }
            ACTION_HOME_CYCLE_PLACE => {
                let places_card_idx = total - 1;
                if self.selected_card == places_card_idx {
                    let len = self.places().len();
                    if len > 0 {
                        self.places_selected = (self.places_selected + 1) % len;
                    }
                } else {
                    self.selected_card = (self.selected_card + 1) % total;
                }
                ActionResult::Handled
            }
            universal::SELECT_CLEAR | universal::VIEW_QUIT => {
                ctx.dismiss_view(false);
                ActionResult::Handled
            }
            _ => ActionResult::Ignored,
        }
    }

    fn handle_scroll(
        &mut self,
        event: &glyphst_sdk::ScrollEvent,
        _ctx: &mut ViewCtx,
    ) -> ActionResult {
        let delta: isize = match event.direction {
            glyphst_sdk::ScrollDirection::Up | glyphst_sdk::ScrollDirection::Left => {
                -(event.ticks.max(1) as isize)
            }
            glyphst_sdk::ScrollDirection::Down | glyphst_sdk::ScrollDirection::Right => {
                event.ticks.max(1) as isize
            }
        };

        if event.region() == Some("places") {
            let len = self.places().len();
            if len > 0 {
                self.places_selected =
                    (self.places_selected as isize + delta).clamp(0, (len - 1) as isize) as usize;
                let total = self.total_cards();
                if total > 0 {
                    self.selected_card = total - 1;
                }
            }
            return ActionResult::Handled;
        }

        let total = self.total_cards();
        if total > 0 {
            self.selected_card =
                (self.selected_card as isize + delta).clamp(0, (total - 1) as isize) as usize;
        }
        ActionResult::Handled
    }
}
