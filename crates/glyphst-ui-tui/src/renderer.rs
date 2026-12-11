use crate::image_cache::{ImageLookup, ImageManager};
use glyphst_core::{
    split_two_lengths, AxisSerializable, MinibufferRenderData, OverlayRenderData, ScrollTarget,
    SplitNode, StatusBarRenderData, VerticoRow, WindowRenderSnapshot, WorkspaceRenderSnapshot,
};
use glyphst_sdk::{
    glyphs, Axis, ColorSpec, CursorShape, EditorRenderData, GridCell, GutterMarkKind, JobStatus,
    LayoutSize, ListRow, ModelineStyle, PickerLayout, RowElement, RowMarkStyle, TerminalCaps,
    TerminalRenderData, Theme, ThemeToken, TokenRef, TopBarStyle, UiNode, WindowBorderStyle,
    WindowId,
};
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect, Size};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;
use ratatui_image::Image;
use std::time::Instant;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Hit-test geometry for one rendered tiling window (outer frame + inner content area).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowHitArea {
    pub rect: Rect,
    pub content_rect: Rect,
    pub window_id: WindowId,
}

/// Hit-test geometry for a named `UiNode::ScrollRegion` rendered inside a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrollRegionArea {
    pub rect: Rect,
    pub window_id: WindowId,
    pub region_id: String,
}

/// Exact single-pass pointer hit-test map produced alongside each rendered frame.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HitTestMap {
    pub top_bar: Option<Rect>,
    pub vertico: Option<Rect>,
    pub modal_overlay: Option<Rect>,
    pub windows: Vec<WindowHitArea>,
    pub regions: Vec<ScrollRegionArea>,
}

fn rect_contains(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x
        && col < r.x.saturating_add(r.width)
        && row >= r.y
        && row < r.y.saturating_add(r.height)
}

impl HitTestMap {
    /// Resolve terminal cell coordinates `(col, row)` into a frontend-agnostic [`ScrollTarget`].
    pub fn resolve(&self, col: u16, row: u16) -> Option<ScrollTarget> {
        if self.modal_overlay.is_some() {
            return Some(ScrollTarget::ModalOverlay);
        }
        if let Some(vr) = self.vertico
            && rect_contains(vr, col, row)
        {
            return Some(ScrollTarget::Vertico);
        }
        if let Some(tb) = self.top_bar
            && rect_contains(tb, col, row)
        {
            return Some(ScrollTarget::TopBar);
        }
        if let Some(win) = self
            .windows
            .iter()
            .rev()
            .find(|w| rect_contains(w.rect, col, row))
        {
            let region_id = self
                .regions
                .iter()
                .rev()
                .find(|reg| reg.window_id == win.window_id && rect_contains(reg.rect, col, row))
                .map(|reg| reg.region_id.clone());
            let local_pos = rect_contains(win.content_rect, col, row)
                .then(|| (col - win.content_rect.x, row - win.content_rect.y));
            return Some(ScrollTarget::Window {
                window_id: win.window_id,
                region_id,
                local_pos,
            });
        }
        if self.vertico.is_some() {
            return Some(ScrollTarget::Vertico);
        }
        None
    }
}

/// Output metadata from rendering one frame (cursor style + pointer hit-test map).
#[derive(Debug, Default)]
pub struct RenderFrameMeta {
    pub cursor_shape: Option<CursorShape>,
    pub hit_map: HitTestMap,
}

struct UiRenderState<'a> {
    meta: RenderFrameMeta,
    image_mgr: Option<&'a mut ImageManager>,
    suppress_protocol_images: bool,
    current_window_id: Option<WindowId>,
}

/// Pure, testable renderer translating `WorkspaceRenderSnapshot` (`UiNode` IR + `Theme`)
/// into a calm Emacs TUI (Doom Modeline + Vertico) & Neovim-inspired layout.
pub fn render_workspace(frame: &mut Frame, snap: &WorkspaceRenderSnapshot) -> RenderFrameMeta {
    render_workspace_with_images(frame, snap, None)
}

/// Concrete Vertico docking placement resolved from [`PickerLayout`] + viewport aspect ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedVerticoDock {
    /// Standard compact bottom minibuffer (prompt + up to 10 candidate rows).
    BottomCompact,
    /// Top-down split pane (live preview workspace on top, Vertico on bottom).
    BottomSplit { height_percent: u16 },
    /// Left-right split pane (Vertico on left, live preview workspace on right).
    Left { width_percent: u16 },
    /// Right-left split pane (live preview workspace on left, Vertico on right).
    Right { width_percent: u16 },
}

/// Resolve a frontend-agnostic [`PickerLayout`] for `area` and `caps`.
pub fn resolve_vertico_dock(
    layout: PickerLayout,
    area: Rect,
    caps: &TerminalCaps,
) -> ResolvedVerticoDock {
    let can_side_split = area.width >= 44 && area.height >= 6;
    match layout {
        PickerLayout::Bottom => ResolvedVerticoDock::BottomCompact,
        PickerLayout::Left { width_percent } => {
            if can_side_split {
                ResolvedVerticoDock::Left {
                    width_percent: width_percent.clamp(20, 80),
                }
            } else {
                ResolvedVerticoDock::BottomCompact
            }
        }
        PickerLayout::Right { width_percent } => {
            if can_side_split {
                ResolvedVerticoDock::Right {
                    width_percent: width_percent.clamp(20, 80),
                }
            } else {
                ResolvedVerticoDock::BottomCompact
            }
        }
        PickerLayout::Adaptive {
            side_width_percent,
            bottom_height_percent,
        } => {
            if can_side_split && caps.is_landscape(area.width, area.height) {
                ResolvedVerticoDock::Left {
                    width_percent: side_width_percent.clamp(20, 80),
                }
            } else {
                ResolvedVerticoDock::BottomSplit {
                    height_percent: bottom_height_percent.clamp(20, 75),
                }
            }
        }
    }
}

/// Render workspace with live `ratatui-image` (`ImageManager`) support for `UiNode::Image`.
pub fn render_workspace_with_images(
    frame: &mut Frame,
    snap: &WorkspaceRenderSnapshot,
    image_mgr: Option<&mut ImageManager>,
) -> RenderFrameMeta {
    let area = frame.area();
    let theme = &snap.theme;
    let caps = &snap.terminal_caps;

    let canvas_bg = to_color(theme.resolve_core(ThemeToken::BgCanvas));
    frame.render_widget(Block::default().style(Style::default().bg(canvas_bg)), area);

    // Bottom stack (bottom-up):
    //   1. Minibuffer / Echo Area (1 row when idle/prompt; Vertico uses BottomCompact, BottomSplit, or Left/Right side-pane!)
    //   2. Optional Global Modeline (when ModelineStyle::Global | Both)
    //   3. Optional Plugin DockOverlays (e.g., full-width Emacs WhichKeyPlugin!)
    let (side_dock, mini_h): (Option<ResolvedVerticoDock>, u16) = if !snap.chrome.show_minibuffer {
        (None, 0)
    } else {
        match &snap.minibuffer {
            MinibufferRenderData::Echo { .. } | MinibufferRenderData::InlinePrompt(_) => (None, 1),
            MinibufferRenderData::Vertico { rows, layout, .. } => {
                match resolve_vertico_dock(*layout, area, caps) {
                    dock @ (ResolvedVerticoDock::Left { .. } | ResolvedVerticoDock::Right { .. }) => {
                        (Some(dock), 0)
                    }
                    ResolvedVerticoDock::BottomSplit { height_percent } => {
                        let target =
                            ((u32::from(area.height) * u32::from(height_percent)) / 100) as u16;
                        let max_h = area.height.saturating_sub(4).max(3).min(area.height);
                        let min_h = 4.min(max_h);
                        (None, target.clamp(min_h, max_h))
                    }
                    ResolvedVerticoDock::BottomCompact => {
                        // 1 divider/header + 1 prompt + up to 10 visible candidate/group rows
                        let mut distinct_groups = 0usize;
                        let mut last_g: Option<&str> = None;
                        for r in rows.iter().take(10) {
                            if let Some(ref g) = r.group
                                && last_g != Some(g.as_str())
                            {
                                distinct_groups += 1;
                                last_g = Some(g.as_str());
                            }
                        }
                        let vis = (rows.len() + distinct_groups).clamp(1, 10) as u16;
                        let h = (vis + 2).min(area.height / 2).max(3.min(area.height));
                        (None, h)
                    }
                }
            }
        }
    };

    let global_modeline_h: u16 = match snap.chrome.modeline {
        ModelineStyle::Global | ModelineStyle::Both => 1,
        ModelineStyle::PerWindow => 0,
    };

    let dock_total_h: u16 = snap
        .dock_overlays
        .iter()
        .map(|d| d.height)
        .sum::<u16>()
        .min(area.height / 2);

    let transient_dock_h: u16 = match &snap.overlay {
        Some(OverlayRenderData::Transient { spec, .. }) => {
            compute_transient_dock_height(spec, area.width).min(area.height / 2)
        }
        _ => 0,
    };

    let top_bar_h: u16 = match snap.chrome.top_bar {
        TopBarStyle::Always => 1,
        TopBarStyle::TabsOnly => u16::from(snap.tabs.len() > 1),
        TopBarStyle::Hidden => 0,
    };

    let mut constraints = Vec::with_capacity(6);
    if top_bar_h > 0 {
        constraints.push(Constraint::Length(top_bar_h));
    }
    constraints.push(Constraint::Min(3));
    if transient_dock_h > 0 {
        constraints.push(Constraint::Length(transient_dock_h));
    }
    if dock_total_h > 0 {
        constraints.push(Constraint::Length(dock_total_h));
    }
    if global_modeline_h > 0 {
        constraints.push(Constraint::Length(global_modeline_h));
    }
    if mini_h > 0 {
        constraints.push(Constraint::Length(mini_h));
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let mut idx = 0usize;
    let mut top_bar_rect = None;
    if top_bar_h > 0 {
        top_bar_rect = Some(chunks[idx]);
        render_top_header_bar(frame, chunks[idx], snap, theme, caps);
        idx += 1;
    }

    let main_area = chunks[idx];
    idx += 1;
    let is_modal_overlay = matches!(
        snap.overlay,
        Some(OverlayRenderData::ContextMenu { .. } | OverlayRenderData::JobManager { .. })
    );
    let mut rstate = UiRenderState {
        meta: RenderFrameMeta {
            cursor_shape: None,
            hit_map: HitTestMap {
                top_bar: top_bar_rect,
                ..HitTestMap::default()
            },
        },
        image_mgr,
        suppress_protocol_images: is_modal_overlay,
        current_window_id: None,
    };
    match side_dock {
        Some(ResolvedVerticoDock::Left { width_percent }) => {
            let max_side = main_area.width.saturating_sub(19).max(18);
            let picker_w = (((u32::from(main_area.width) * u32::from(width_percent)) / 100) as u16)
                .clamp(18.min(max_side), max_side);
            let panes = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(picker_w),
                    Constraint::Length(1),
                    Constraint::Min(1),
                ])
                .split(main_area);
            render_split_node(frame, panes[2], &snap.layout, snap, &mut rstate);
            render_vertico_side_divider(frame, panes[1], theme);
            render_minibuffer(frame, panes[0], &snap.minibuffer, theme, &mut rstate.meta);
        }
        Some(ResolvedVerticoDock::Right { width_percent }) => {
            let max_side = main_area.width.saturating_sub(19).max(18);
            let picker_w = (((u32::from(main_area.width) * u32::from(width_percent)) / 100) as u16)
                .clamp(18.min(max_side), max_side);
            let panes = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Min(1),
                    Constraint::Length(1),
                    Constraint::Length(picker_w),
                ])
                .split(main_area);
            render_split_node(frame, panes[0], &snap.layout, snap, &mut rstate);
            render_vertico_side_divider(frame, panes[1], theme);
            render_minibuffer(frame, panes[2], &snap.minibuffer, theme, &mut rstate.meta);
        }
        _ => {
            render_split_node(frame, main_area, &snap.layout, snap, &mut rstate);
        }
    }

    if transient_dock_h > 0 {
        let t_area = chunks[idx];
        idx += 1;
        if let Some(OverlayRenderData::Transient {
            spec,
            pending_prefix,
        }) = &snap.overlay
        {
            render_transient_dock(frame, t_area, spec, pending_prefix, theme);
        }
    }

    if dock_total_h > 0 {
        let dock_area = chunks[idx];
        idx += 1;
        let dock_constraints: Vec<Constraint> = snap
            .dock_overlays
            .iter()
            .map(|d| Constraint::Length(d.height))
            .collect();
        let dock_slots = Layout::default()
            .direction(Direction::Vertical)
            .constraints(dock_constraints)
            .split(dock_area);
        for (slot, dock) in dock_slots.iter().zip(snap.dock_overlays.iter()) {
            frame.render_widget(Clear, *slot);
            render_ui_node(frame, *slot, &dock.node, theme, caps, &mut rstate);
        }
    }

    if global_modeline_h > 0 {
        render_global_modeline(frame, chunks[idx], &snap.status_bar, theme, caps);
        idx += 1;
    }

    if mini_h > 0 {
        render_minibuffer(frame, chunks[idx], &snap.minibuffer, theme, &mut rstate.meta);
    }

    if let Some(ov) = &snap.overlay
        && !matches!(ov, OverlayRenderData::Transient { .. })
    {
        render_overlay(frame, main_area, ov, theme, caps, &mut rstate.meta);
    }

    rstate.meta
}

/// Persistent 1-row Top System & App Header Bar (macOS menu bar / Noctalia / Waybar style):
/// Left: App Switcher pills (`Files`, `Git`, external plugins...) · Center: Open Tabs · Right: Live Status Tray.
fn render_top_header_bar(
    frame: &mut Frame,
    area: Rect,
    snap: &WorkspaceRenderSnapshot,
    theme: &Theme,
    caps: &TerminalCaps,
) {
    let bar_bg = to_color(theme.resolve_core(ThemeToken::BgHeader));
    let active_bg = to_color(theme.resolve_core(ThemeToken::BgElevated));
    let accent = to_color(theme.resolve_core(ThemeToken::AccentPrimary));
    let accent2 = to_color(theme.resolve_core(ThemeToken::AccentSecondary));
    let border_fg = to_color(theme.resolve_core(ThemeToken::BorderSubtle));
    let fg = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let fg_sec = to_color(theme.resolve_core(ThemeToken::FgSecondary));
    let muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let warn = to_color(theme.resolve_core(ThemeToken::StatusWarning));

    let width = area.width as usize;
    let hb = &snap.header_bar;

    // 1. Build Right Status Tray first so we reserve exact room for it
    let mut right_spans: Vec<Span> = Vec::new();
    let mut right_w = 0usize;

    // Only show tray badges that aren't already displayed on an App Switcher pill
    let app_badge_texts: Vec<&str> = hb
        .apps
        .iter()
        .filter_map(|a| a.badge.as_ref().map(|b| b.text.as_str()))
        .collect();
    for b in &hb.tray_badges {
        if app_badge_texts.contains(&b.text.as_str()) {
            continue;
        }
        let txt = format!(" {} ", b.text);
        right_w += UnicodeWidthStr::width(txt.as_str());
        right_spans.push(Span::styled(
            txt,
            Style::default()
                .fg(to_color(theme.resolve(&b.token)))
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if hb.active_jobs > 0 {
        let jtxt = format!(
            " {} {} ",
            glyphs::JOB_RUNNING.resolve(caps.nerd_icons),
            hb.active_jobs
        );
        right_w += UnicodeWidthStr::width(jtxt.as_str());
        right_spans.push(Span::styled(
            jtxt,
            Style::default()
                .fg(warn)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if let Some(ref clip) = hb.clipboard_summary {
        let ctxt = format!(" {clip} ");
        right_w += UnicodeWidthStr::width(ctxt.as_str());
        right_spans.push(Span::styled(
            ctxt,
            Style::default()
                .fg(accent2)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if let Some(ref hm) = hb.clock_hm {
        let clk = format!(" {hm} ");
        right_w += UnicodeWidthStr::width(clk.as_str());
        right_spans.push(Span::styled(
            clk,
            Style::default().fg(fg_sec).bg(bar_bg),
        ));
    }

    // 2. Build Left App Switcher Pills + Center Tabs within remaining budget
    let mut spans: Vec<Span> = Vec::new();
    let mut used = 0usize;
    let max_left = width.saturating_sub(right_w + 1);

    // Home Hub anchor pill (`Alt-0` / `Space h`)
    let home_glyph = glyphs::VIRTUAL.resolve(caps.nerd_icons);
    let home_txt = format!(" {home_glyph} ");
    let home_w = UnicodeWidthStr::width(home_txt.as_str()) + usize::from(hb.home_active);
    if used + home_w <= max_left {
        if hb.home_active {
            spans.push(Span::styled("▌", Style::default().fg(accent).bg(active_bg)));
            spans.push(Span::styled(
                home_txt,
                Style::default()
                    .fg(accent)
                    .bg(active_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                home_txt,
                Style::default().fg(muted).bg(bar_bg),
            ));
        }
        used += home_w;
    }

    for app in &hb.apps {
        let icon = app.icon.resolve(caps.nerd_icons);
        let core_txt = format!(" {icon} {} ", app.label);
        let badge_txt = app
            .badge
            .as_ref()
            .map(|b| format!("{} ", b.text))
            .unwrap_or_default();
        let pill_w = usize::from(app.active)
            + UnicodeWidthStr::width(core_txt.as_str())
            + UnicodeWidthStr::width(badge_txt.as_str());
        if used + pill_w > max_left {
            break;
        }
        let pill_bg = if app.active { active_bg } else { bar_bg };
        let app_accent = to_color(theme.resolve_core(app.accent));
        if app.active {
            spans.push(Span::styled(
                "▌",
                Style::default().fg(app_accent).bg(pill_bg),
            ));
            spans.push(Span::styled(
                core_txt,
                Style::default()
                    .fg(fg)
                    .bg(pill_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                core_txt,
                Style::default().fg(fg_sec).bg(pill_bg),
            ));
        }
        if let Some(ref b) = app.badge {
            spans.push(Span::styled(
                badge_txt,
                Style::default()
                    .fg(to_color(theme.resolve(&b.token)))
                    .bg(pill_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        used += pill_w;
    }

    // Center Tabs (when 2+ tabs exist)
    if snap.tabs.len() > 1 && used + 6 < max_left {
        spans.push(Span::styled(" │ ", Style::default().fg(border_fg).bg(bar_bg)));
        used += 3;
        for t in &snap.tabs {
            let split_suffix = if t.window_count > 1 {
                format!("·{}", t.window_count)
            } else {
                String::new()
            };
            let label = format!(
                " {}: {}{} ",
                t.index + 1,
                truncate_str(&t.title, 16),
                split_suffix
            );
            let tab_w = usize::from(t.active) + UnicodeWidthStr::width(label.as_str()) + 1;
            if used + tab_w > max_left {
                break;
            }
            if t.active {
                spans.push(Span::styled("▌", Style::default().fg(accent).bg(active_bg)));
                spans.push(Span::styled(
                    label,
                    Style::default()
                        .fg(fg)
                        .bg(active_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::styled(label, Style::default().fg(muted).bg(bar_bg)));
            }
            spans.push(Span::styled(" ", Style::default().bg(bar_bg)));
            used += tab_w;
        }
    }

    // Fill space between left/center and right tray
    let pad = width.saturating_sub(used + right_w);
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bar_bg)));
    }
    spans.extend(right_spans);

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bar_bg)),
        area,
    );
}

fn render_split_node(
    frame: &mut Frame,
    area: Rect,
    node: &SplitNode,
    snap: &WorkspaceRenderSnapshot,
    rstate: &mut UiRenderState<'_>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    match node {
        SplitNode::Leaf(win_id) => {
            if let Some(win) = snap.windows.get(win_id) {
                render_window_frame(frame, area, win, snap, rstate);
            }
        }
        SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => match axis {
            AxisSerializable::Horizontal => {
                let has_div = snap.chrome.borders == WindowBorderStyle::MinimalDividers;
                let (w1, div, w2) = split_two_lengths(area.width, *ratio, has_div);
                if div > 0 {
                    let parts = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([
                            Constraint::Length(w1),
                            Constraint::Length(div),
                            Constraint::Length(w2),
                        ])
                        .split(area);
                    render_split_node(frame, parts[0], first, snap, rstate);
                    render_vertical_divider(frame, parts[1], &snap.theme);
                    render_split_node(frame, parts[2], second, snap, rstate);
                } else {
                    let parts = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([Constraint::Length(w1), Constraint::Length(w2)])
                        .split(area);
                    render_split_node(frame, parts[0], first, snap, rstate);
                    render_split_node(frame, parts[1], second, snap, rstate);
                }
            }
            AxisSerializable::Vertical => {
                let (h1, _, h2) = split_two_lengths(area.height, *ratio, false);
                let parts = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Length(h1), Constraint::Length(h2)])
                    .split(area);
                render_split_node(frame, parts[0], first, snap, rstate);
                render_split_node(frame, parts[1], second, snap, rstate);
            }
        },
    }
}

fn render_vertical_divider(frame: &mut Frame, area: Rect, theme: &Theme) {
    let fg = to_color(theme.resolve_core(ThemeToken::BorderSubtle));
    let bg = to_color(theme.resolve_core(ThemeToken::BgPanel));
    let lines: Vec<Line> = (0..area.height)
        .map(|_| Line::from(Span::styled("│", Style::default().fg(fg).bg(bg))))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_window_frame(
    frame: &mut Frame,
    area: Rect,
    win: &WindowRenderSnapshot,
    snap: &WorkspaceRenderSnapshot,
    rstate: &mut UiRenderState<'_>,
) {
    let theme = &snap.theme;
    let caps = &snap.terminal_caps;
    let show_per_win_modeline = matches!(
        snap.chrome.modeline,
        ModelineStyle::PerWindow | ModelineStyle::Both
    );

    match snap.chrome.borders {
        WindowBorderStyle::MinimalDividers => {
            if show_per_win_modeline && area.height > 1 {
                let parts = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(1), Constraint::Length(1)])
                    .split(area);
                rstate.meta.hit_map.windows.push(WindowHitArea {
                    rect: area,
                    content_rect: parts[0],
                    window_id: win.window_id,
                });
                rstate.current_window_id = Some(win.window_id);
                render_ui_node(frame, parts[0], &win.ui, theme, caps, rstate);
                rstate.current_window_id = None;
                render_window_modeline(frame, parts[1], win, snap);
            } else {
                rstate.meta.hit_map.windows.push(WindowHitArea {
                    rect: area,
                    content_rect: area,
                    window_id: win.window_id,
                });
                rstate.current_window_id = Some(win.window_id);
                render_ui_node(frame, area, &win.ui, theme, caps, rstate);
                rstate.current_window_id = None;
            }
        }
        WindowBorderStyle::RoundedBorders => {
            let border_token = if win.focused {
                ThemeToken::BorderFocusActive
            } else {
                ThemeToken::BorderFocusInactive
            };
            let title_token = if win.focused {
                ThemeToken::AccentPrimary
            } else {
                ThemeToken::FgMuted
            };
            let stack_hint = if win.history_depth > 0 {
                format!(" ←{}", win.history_depth)
            } else {
                String::new()
            };
            let zoom_hint = if snap.zoomed && win.focused { " [Z]" } else { "" };

            let mut block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(to_color(theme.resolve_core(border_token))))
                .title_top(Line::from(Span::styled(
                    format!(" {}{}{} ", win.title, stack_hint, zoom_hint),
                    Style::default()
                        .fg(to_color(theme.resolve_core(title_token)))
                        .add_modifier(if win.focused {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                )))
                .style(Style::default().bg(to_color(theme.resolve_core(ThemeToken::BgPanel))));

            if show_per_win_modeline {
                let mode_bg = to_color(theme.resolve_core(win.mode_token));
                let on_accent = to_color(theme.resolve_core(ThemeToken::FgOnAccent));
                block = block.title_bottom(Line::from(vec![
                    Span::raw(" "),
                    Span::styled(
                        format!(" {} ", win.mode_label),
                        Style::default()
                            .fg(on_accent)
                            .bg(mode_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" "),
                ]));
                if let Some(ref right) = win.status_right {
                    block = block.title_bottom(
                        Line::from(Span::styled(
                            format!(" {right} "),
                            Style::default().fg(to_color(theme.resolve_core(ThemeToken::FgMuted))),
                        ))
                        .right_aligned(),
                    );
                }
            }

            let inner = block.inner(area);
            frame.render_widget(block, area);
            rstate.meta.hit_map.windows.push(WindowHitArea {
                rect: area,
                content_rect: inner,
                window_id: win.window_id,
            });
            rstate.current_window_id = Some(win.window_id);
            render_ui_node(frame, inner, &win.ui, theme, caps, rstate);
            rstate.current_window_id = None;
        }
    }
}

/// Doom Emacs / Neovim Lualine-inspired calm 1-row per-window modeline (true left/right alignment!).
fn render_window_modeline(
    frame: &mut Frame,
    area: Rect,
    win: &WindowRenderSnapshot,
    snap: &WorkspaceRenderSnapshot,
) {
    let theme = &snap.theme;
    let caps = &snap.terminal_caps;
    let bg = to_color(theme.resolve_core(if win.focused {
        ThemeToken::BgElevated
    } else {
        ThemeToken::BgHeader
    }));
    let accent = to_color(theme.resolve_core(win.mode_token));
    let on_accent = to_color(theme.resolve_core(ThemeToken::FgOnAccent));
    let fg_primary = to_color(theme.resolve_core(if win.focused {
        ThemeToken::FgPrimary
    } else {
        ThemeToken::FgMuted
    }));
    let fg_muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let warn = to_color(theme.resolve_core(ThemeToken::StatusWarning));

    let mut left_spans = Vec::new();
    let mut left_len = 0usize;

    // Signature Doom Emacs active bar + compact mode pill
    if win.focused {
        left_spans.push(Span::styled("▌", Style::default().fg(accent).bg(bg)));
        left_len += 1;
        let pill = format!(" {} ", win.mode_label);
        left_len += pill.chars().count();
        left_spans.push(Span::styled(
            pill,
            Style::default()
                .fg(on_accent)
                .bg(accent)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        let pill = format!("  {} ", win.mode_label);
        left_len += pill.chars().count();
        left_spans.push(Span::styled(pill, Style::default().fg(fg_muted).bg(bg)));
    }

    let path_disp = shorten_uri_for_modeline(&win.uri);
    let dirty_dot = if win.dirty { " ●" } else { "" };
    let stack_str = if win.history_depth > 0 {
        format!(" ←{}", win.history_depth)
    } else {
        String::new()
    };
    let zoom_str = if snap.zoomed && win.focused { " [Z]" } else { "" };

    // Build right-aligned metadata first so we know exact remaining space for path
    let mut right_spans = Vec::new();
    let mut right_len = 0usize;

    if win.focused
        && let Some(ref clip) = snap.status_bar.clipboard_summary
    {
        let ctxt = format!(" {clip} ");
        right_len += ctxt.chars().count();
        right_spans.push(Span::styled(
            ctxt,
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::AccentSecondary)))
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if win.focused && snap.status_bar.active_jobs > 0 {
        let jtxt = format!(
            " {} {} ",
            glyphs::JOB_RUNNING.resolve(caps.nerd_icons),
            snap.status_bar.active_jobs
        );
        right_len += jtxt.chars().count();
        right_spans.push(Span::styled(
            jtxt,
            Style::default()
                .fg(warn)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if let Some(ref right) = win.status_right {
        let rtxt = format!(" {right} ");
        right_len += rtxt.chars().count();
        right_spans.push(Span::styled(rtxt, Style::default().fg(fg_muted).bg(bg)));
    }

    if win.focused {
        let scheme = format!(" {} ", snap.status_bar.edit_scheme);
        right_len += scheme.chars().count();
        right_spans.push(Span::styled(
            scheme,
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::AccentSecondary)))
                .bg(bg),
        ));
    }

    let width = area.width as usize;
    let badge_total_len: usize = win
        .plugin_badges
        .iter()
        .map(|b| b.text.chars().count() + 2)
        .sum();
    let suffix = format!("{dirty_dot}{stack_str}{zoom_str}");
    let avail_path = width.saturating_sub(
        left_len + right_len + suffix.chars().count() + badge_total_len + 2,
    );
    let path_txt = format!(" {}", truncate_str(&path_disp, avail_path));
    left_len += path_txt.chars().count();
    left_spans.push(Span::styled(
        path_txt,
        Style::default()
            .fg(fg_primary)
            .bg(bg)
            .add_modifier(if win.focused {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
    ));

    if !dirty_dot.is_empty() {
        left_len += dirty_dot.chars().count();
        left_spans.push(Span::styled(dirty_dot, Style::default().fg(warn).bg(bg)));
    }
    if !stack_str.is_empty() {
        left_len += stack_str.chars().count();
        left_spans.push(Span::styled(stack_str, Style::default().fg(fg_muted).bg(bg)));
    }
    if !zoom_str.is_empty() {
        left_len += zoom_str.chars().count();
        left_spans.push(Span::styled(
            zoom_str,
            Style::default().fg(accent).bg(bg).add_modifier(Modifier::BOLD),
        ));
    }
    for badge in &win.plugin_badges {
        let btxt = format!("  {}", badge.text);
        let blen = btxt.chars().count();
        if left_len + blen + right_len < width {
            left_len += blen;
            left_spans.push(Span::styled(
                btxt,
                Style::default()
                    .fg(to_color(theme.resolve(&badge.token)))
                    .bg(bg)
                    .add_modifier(if win.focused {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ));
        }
    }

    let pad = width.saturating_sub(left_len + right_len);
    if pad > 0 {
        left_spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
    }
    left_spans.extend(right_spans);

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(bg)),
        area,
    );
}

/// Neovim `laststatus=3` style unified full-width modeline (used when `ModelineStyle::Global | Both`).
fn render_global_modeline(
    frame: &mut Frame,
    area: Rect,
    bar: &StatusBarRenderData,
    theme: &Theme,
    caps: &TerminalCaps,
) {
    let bg = to_color(theme.resolve_core(ThemeToken::BgElevated));
    let accent = to_color(theme.resolve_core(bar.mode_token));
    let on_accent = to_color(theme.resolve_core(ThemeToken::FgOnAccent));
    let fg_primary = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let fg_muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let warn = to_color(theme.resolve_core(ThemeToken::StatusWarning));
    let err = to_color(theme.resolve_core(ThemeToken::StatusError));

    let mut left_spans = vec![
        Span::styled("▌", Style::default().fg(accent).bg(bg)),
        Span::styled(
            format!(" {} ", bar.mode_label),
            Style::default()
                .fg(on_accent)
                .bg(accent)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    let mut left_len = 1 + bar.mode_label.chars().count() + 2;

    let mut right_spans = Vec::new();
    let mut right_len = 0usize;

    if bar.conflict_count > 0 {
        let ctxt = format!(" ⚠ {} ", bar.conflict_count);
        right_len += ctxt.chars().count();
        right_spans.push(Span::styled(ctxt, Style::default().fg(err).bg(bg)));
    }
    if let Some(ref clip) = bar.clipboard_summary {
        let ctxt = format!(" {clip} ");
        right_len += ctxt.chars().count();
        right_spans.push(Span::styled(
            ctxt,
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::AccentSecondary)))
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if bar.active_jobs > 0 {
        let jtxt = format!(
            " {} {} ",
            glyphs::JOB_RUNNING.resolve(caps.nerd_icons),
            bar.active_jobs
        );
        right_len += jtxt.chars().count();
        right_spans.push(Span::styled(
            jtxt,
            Style::default()
                .fg(warn)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(ref right) = bar.status_right {
        let rtxt = format!(" {right} ");
        right_len += rtxt.chars().count();
        right_spans.push(Span::styled(rtxt, Style::default().fg(fg_muted).bg(bg)));
    }
    let buf_txt = format!(
        " {} {} ",
        glyphs::BUFFER.resolve(caps.nerd_icons),
        bar.buffer_count
    );
    right_len += buf_txt.chars().count();
    right_spans.push(Span::styled(buf_txt, Style::default().fg(fg_muted).bg(bg)));

    let scheme_txt = format!(" {} ", bar.edit_scheme);
    right_len += scheme_txt.chars().count();
    right_spans.push(Span::styled(
        scheme_txt,
        Style::default()
            .fg(to_color(theme.resolve_core(ThemeToken::AccentSecondary)))
            .bg(bg),
    ));

    let width = area.width as usize;
    let path_disp = shorten_uri_for_modeline(&bar.active_uri);
    let dirty = if bar.active_dirty { " ●" } else { "" };
    let stack = if bar.active_history_depth > 0 {
        format!(" ←{}", bar.active_history_depth)
    } else {
        String::new()
    };
    let badge_total_len: usize = bar
        .plugin_badges
        .iter()
        .map(|b| b.text.chars().count() + 2)
        .sum();
    let avail = width.saturating_sub(
        left_len + right_len + dirty.chars().count() + stack.chars().count() + badge_total_len + 2,
    );
    let ptxt = format!(" {}", truncate_str(&path_disp, avail));
    left_len += ptxt.chars().count();
    left_spans.push(Span::styled(
        ptxt,
        Style::default()
            .fg(fg_primary)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    ));
    if !dirty.is_empty() {
        left_len += dirty.chars().count();
        left_spans.push(Span::styled(dirty, Style::default().fg(warn).bg(bg)));
    }
    if !stack.is_empty() {
        left_len += stack.chars().count();
        left_spans.push(Span::styled(stack, Style::default().fg(fg_muted).bg(bg)));
    }
    for badge in &bar.plugin_badges {
        let btxt = format!("  {}", badge.text);
        let blen = btxt.chars().count();
        if left_len + blen + right_len < width {
            left_len += blen;
            left_spans.push(Span::styled(
                btxt,
                Style::default()
                    .fg(to_color(theme.resolve(&badge.token)))
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }

    let pad = width.saturating_sub(left_len + right_len);
    if pad > 0 {
        left_spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
    }
    left_spans.extend(right_spans);

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(bg)),
        area,
    );
}

/// Dedicated bottom Emacs Echo Area / Vertico Minibuffer (C-n/C-p completion, inline prompts, messages).
fn render_vertico_side_divider(frame: &mut Frame, area: Rect, theme: &Theme) {
    let div_fg = to_color(theme.resolve_core(ThemeToken::BorderFocusActive));
    let div_bg = to_color(theme.resolve_core(ThemeToken::BgCanvas));
    let style = Style::default().fg(div_fg).bg(div_bg);
    let lines: Vec<Line> = (0..area.height)
        .map(|_| Line::from(Span::styled("│", style)))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_minibuffer(
    frame: &mut Frame,
    area: Rect,
    mini: &MinibufferRenderData,
    theme: &Theme,
    meta: &mut RenderFrameMeta,
) {
    let bg = to_color(theme.resolve_core(ThemeToken::BgCanvas));
    let muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let ok = to_color(theme.resolve_core(ThemeToken::StatusSuccess));
    let err = to_color(theme.resolve_core(ThemeToken::StatusError));
    let leader = to_color(theme.resolve_core(ThemeToken::ModeLeader));
    let accent = to_color(theme.resolve_core(ThemeToken::AccentPrimary));
    let fg = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let sel_bg = to_color(theme.resolve_core(ThemeToken::BgSelection));

    match mini {
        MinibufferRenderData::Echo {
            message,
            pending_chord,
        } => {
            let mut spans = vec![Span::styled(" ", Style::default().bg(bg))];
            if let Some(chord) = pending_chord {
                spans.push(Span::styled(
                    chord.clone(),
                    Style::default()
                        .fg(leader)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if let Some((msg, is_err)) = message {
                spans.push(Span::styled(
                    msg.clone(),
                    Style::default().fg(if *is_err { err } else { ok }).bg(bg),
                ));
            }
            frame.render_widget(
                Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
                area,
            );
        }
        MinibufferRenderData::InlinePrompt(ed) => {
            render_text_editor(frame, area, ed, theme, meta);
        }
        MinibufferRenderData::Vertico {
            title,
            status_badge,
            hint,
            editor,
            rows,
            selected,
            total_count,
            ..
        } => {
            meta.hit_map.vertico = Some(area);
            frame.render_widget(Clear, area);
            let mini_bg = to_color(theme.resolve_core(ThemeToken::BgStatusBar));
            let accent2 = to_color(theme.resolve_core(ThemeToken::AccentSecondary));
            let border_fg = to_color(theme.resolve_core(ThemeToken::BorderSubtle));
            frame.render_widget(Block::default().style(Style::default().bg(mini_bg)), area);

            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1), // thin top separator with count + badge + hint
                    Constraint::Length(1), // prompt input (Vertico style: prompt on top, C-n moves down!)
                    Constraint::Min(1),    // candidate list
                ])
                .split(area);

            // Top thin Vertico separator (keep count & status badge visible even in narrow side-panes)
            let total_w = parts[0].width as usize;
            let count_str = format!(
                " ({}/{}) ",
                if *total_count == 0 { 0 } else { selected + 1 },
                total_count
            );
            let badge_str = status_badge
                .as_ref()
                .map(|b| format!("[{b}] "))
                .unwrap_or_default();
            let fixed_left_w = 3
                + UnicodeWidthStr::width(count_str.as_str())
                + UnicodeWidthStr::width(badge_str.as_str());
            let disp_title = if fixed_left_w < total_w {
                truncate_str(title, total_w - fixed_left_w)
            } else {
                truncate_str(title, total_w.saturating_sub(3))
            };
            let header_left = format!("── {disp_title}{count_str}");
            let header_hint = hint
                .as_deref()
                .map(|h| format!(" {h} ──"))
                .unwrap_or_else(|| " C-n/C-p select · Ret run · C-g cancel ──".to_string());
            let left_w = UnicodeWidthStr::width(header_left.as_str())
                + UnicodeWidthStr::width(badge_str.as_str());
            let hint_w = UnicodeWidthStr::width(header_hint.as_str());
            let mut hdr_spans = vec![Span::styled(
                header_left,
                Style::default()
                    .fg(accent)
                    .bg(mini_bg)
                    .add_modifier(Modifier::BOLD),
            )];
            if !badge_str.is_empty() {
                hdr_spans.push(Span::styled(
                    badge_str,
                    Style::default()
                        .fg(leader)
                        .bg(mini_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            if left_w + hint_w <= total_w {
                let fill = total_w.saturating_sub(left_w + hint_w);
                hdr_spans.push(Span::styled(
                    "─".repeat(fill),
                    Style::default().fg(muted).bg(mini_bg),
                ));
                hdr_spans.push(Span::styled(
                    header_hint,
                    Style::default().fg(muted).bg(mini_bg),
                ));
            } else {
                let fill = total_w.saturating_sub(left_w);
                if fill > 0 {
                    hdr_spans.push(Span::styled(
                        "─".repeat(fill),
                        Style::default().fg(muted).bg(mini_bg),
                    ));
                }
            }
            frame.render_widget(Paragraph::new(Line::from(hdr_spans)), parts[0]);

            render_text_editor(frame, parts[1], editor, theme, meta);

            let vis_h = parts[2].height as usize;
            if vis_h == 0 || rows.is_empty() {
                return;
            }

            // Compute start candidate index in O(vis_h) so `selected` + its group header are always visible.
            let sel_clamped = (*selected).min(rows.len() - 1);
            let start_idx = compute_vertico_start_index(rows, sel_clamped, vis_h);

            // Collect visible slots (group headers + candidate indices) up to `vis_h` lines.
            enum VerticoSlot<'a> {
                Group {
                    title: &'a str,
                    highlights: &'a [(usize, usize)],
                },
                Item(usize),
            }
            let mut slots: Vec<VerticoSlot<'_>> = Vec::with_capacity(vis_h);
            let mut active_group: Option<&str> = None;
            for (idx, row) in rows.iter().enumerate().skip(start_idx) {
                if slots.len() >= vis_h {
                    break;
                }
                if let Some(ref g) = row.group
                    && active_group != Some(g.as_str())
                {
                    if slots.len() + 1 >= vis_h && idx <= sel_clamped {
                        // Reserve last line for `selected` if needed; otherwise emit group header cleanly.
                    } else {
                        slots.push(VerticoSlot::Group {
                            title: g.as_str(),
                            highlights: row.group_highlights.as_slice(),
                        });
                    }
                    active_group = Some(g.as_str());
                    if slots.len() >= vis_h {
                        break;
                    }
                }
                slots.push(VerticoSlot::Item(idx));
            }

            let visible_rows: Vec<&VerticoRow> = slots
                .iter()
                .filter_map(|s| match s {
                    VerticoSlot::Item(i) => rows.get(*i),
                    VerticoSlot::Group { .. } => None,
                })
                .collect();

            let list_w = parts[2].width as usize;
            let has_shortcuts = visible_rows.iter().any(|r| r.shortcut.is_some());
            let any_detail = visible_rows.iter().any(|r| !r.detail.is_empty());
            let any_tag = visible_rows.iter().any(|r| !r.tag.is_empty());
            let shortcut_w: usize = if has_shortcuts { 13 } else { 0 };
            let tag_inner_w: usize = if any_tag {
                visible_rows
                    .iter()
                    .map(|r| r.tag.chars().count())
                    .max()
                    .unwrap_or(6)
                    .clamp(3, 8)
            } else {
                0
            };
            let tag_col_w: usize = if any_tag { tag_inner_w + 4 } else { 0 };
            let detail_gap_w: usize = usize::from(any_detail && !has_shortcuts && !any_tag);

            let primary_w: usize = if !any_detail {
                list_w.saturating_sub(2 + shortcut_w + tag_col_w).max(12)
            } else if visible_rows.iter().any(|r| r.primary.contains('→')) {
                38.min(list_w.saturating_sub(12))
            } else {
                let max_p = visible_rows
                    .iter()
                    .map(|r| UnicodeWidthStr::width(r.primary.as_str()))
                    .max()
                    .unwrap_or(1);
                let max_cap = ((list_w * 42) / 100).clamp(1, 44);
                max_p.clamp(1, max_cap)
            };

            let lines: Vec<Line> = slots
                .into_iter()
                .map(|slot| match slot {
                    VerticoSlot::Group { title, highlights } => {
                        // Emacs `vertico-group-format`: subtle separator rule + bold group title
                        // (with filename Orderless match highlights copied onto the header).
                        let sep_style = Style::default().fg(border_fg).bg(mini_bg);
                        let title_style = Style::default()
                            .fg(accent2)
                            .bg(mini_bg)
                            .add_modifier(Modifier::BOLD);
                        let group_hl_style = Style::default()
                            .fg(leader)
                            .bg(mini_bg)
                            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);

                        let lead = " ── ";
                        let lead_w = UnicodeWidthStr::width(lead);
                        let max_title_w = list_w.saturating_sub(lead_w + 2);
                        let (disp_title, disp_hl) =
                            truncate_group_title_with_highlights(title, highlights, max_title_w);
                        let title_w = UnicodeWidthStr::width(disp_title.as_str());

                        let mut spans = vec![Span::styled(lead, sep_style)];
                        push_highlighted_spans(
                            &mut spans,
                            &disp_title,
                            &disp_hl,
                            title_style,
                            group_hl_style,
                        );
                        let used = lead_w + title_w;
                        if used < list_w {
                            spans.push(Span::styled(" ", sep_style));
                            let pad = list_w.saturating_sub(used + 1);
                            if pad > 0 {
                                spans.push(Span::styled("─".repeat(pad), sep_style));
                            }
                        }
                        Line::from(spans)
                    }
                    VerticoSlot::Item(i) => {
                        let row = &rows[i];
                        let is_sel = i == sel_clamped;
                        let rbg = if is_sel { sel_bg } else { mini_bg };
                        let marker = if is_sel {
                            "▌"
                        } else if row.active_mark {
                            "*"
                        } else {
                            " "
                        };

                        let mut spans = vec![
                            Span::styled(
                                marker,
                                Style::default()
                                    .fg(if is_sel { accent } else { leader })
                                    .bg(rbg),
                            ),
                            Span::styled(" ", Style::default().bg(rbg)),
                        ];

                        // Render primary label with Orderless/Consult match char highlights!
                        let base_style = Style::default()
                            .fg(if is_sel {
                                fg
                            } else if any_detail {
                                accent
                            } else {
                                fg
                            })
                            .bg(rbg)
                            .add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            });
                        let hl_style = Style::default()
                            .fg(leader)
                            .bg(rbg)
                            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);

                        let truncated_primary = truncate_str(&row.primary, primary_w);
                        let p_w = UnicodeWidthStr::width(truncated_primary.as_str());
                        push_highlighted_spans(
                            &mut spans,
                            &truncated_primary,
                            &row.primary_highlights,
                            base_style,
                            hl_style,
                        );
                        if p_w < primary_w {
                            spans.push(Span::styled(
                                " ".repeat(primary_w - p_w),
                                Style::default().bg(rbg),
                            ));
                        }

                        // Optional keybinding shortcut or Marginalia annotation pill
                        if has_shortcuts {
                            if let Some(ref sc) = row.shortcut {
                                let pill =
                                    format!(" {:<11} ", format!("[{}]", truncate_str(sc, 9)));
                                spans.push(Span::styled(
                                    pill,
                                    Style::default()
                                        .fg(leader)
                                        .bg(rbg)
                                        .add_modifier(Modifier::BOLD),
                                ));
                            } else {
                                spans.push(Span::styled(
                                    " ".repeat(shortcut_w),
                                    Style::default().bg(rbg),
                                ));
                            }
                        }

                        if any_tag {
                            let tag_str = if row.tag.is_empty() {
                                " ".repeat(tag_col_w)
                            } else {
                                format!(
                                    " [{:<w$}] ",
                                    truncate_str(&row.tag, tag_inner_w),
                                    w = tag_inner_w
                                )
                            };
                            spans.push(Span::styled(tag_str, Style::default().fg(muted).bg(rbg)));
                        }

                        if detail_gap_w > 0 {
                            spans.push(Span::styled(" ", Style::default().bg(rbg)));
                        }

                        if any_detail {
                            let used_w = 2 + primary_w + detail_gap_w + shortcut_w + tag_col_w;
                            let avail_detail = list_w.saturating_sub(used_w);
                            let detail_str = truncate_str(&row.detail, avail_detail);
                            let d_w = UnicodeWidthStr::width(detail_str.as_str());
                            let detail_base = Style::default().fg(fg).bg(rbg);
                            push_highlighted_spans(
                                &mut spans,
                                &detail_str,
                                &row.detail_highlights,
                                detail_base,
                                hl_style,
                            );
                            let pad = avail_detail.saturating_sub(d_w);
                            if pad > 0 {
                                spans.push(Span::styled(
                                    " ".repeat(pad),
                                    Style::default().bg(rbg),
                                ));
                            }
                        }
                        Line::from(spans)
                    }
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), parts[2]);
        }
    }
}

fn compute_vertico_start_index(rows: &[VerticoRow], selected: usize, vis_h: usize) -> usize {
    if vis_h == 0 || selected == 0 {
        return 0;
    }
    // Check if `0..=selected` fits inside `vis_h` including group headers.
    let mut lines_from_zero = 0usize;
    let mut last_g: Option<&str> = None;
    for row in rows.iter().take(selected + 1) {
        if let Some(ref g) = row.group
            && last_g != Some(g.as_str())
        {
            lines_from_zero += 1;
            last_g = Some(g.as_str());
        }
        lines_from_zero += 1;
        if lines_from_zero > vis_h {
            break;
        }
    }
    if lines_from_zero <= vis_h {
        return 0;
    }

    // Walk backwards from `selected` to find the earliest `start` fitting in `vis_h`.
    let mut start = selected;
    let mut used = 1 + usize::from(rows[selected].group.is_some());
    while start > 0 {
        let prev = start - 1;
        let same_group = rows[prev].group == rows[start].group;
        // Adding `prev` costs 1 row, plus 1 header only if `prev` introduces a different group.
        let delta = if same_group {
            1
        } else {
            1 + usize::from(rows[prev].group.is_some())
        };
        if used + delta > vis_h {
            break;
        }
        used += delta;
        start = prev;
    }
    start
}

fn push_highlighted_spans(
    out: &mut Vec<Span<'static>>,
    text: &str,
    highlights: &[(usize, usize)],
    base_style: Style,
    hl_style: Style,
) {
    if highlights.is_empty() {
        out.push(Span::styled(text.to_string(), base_style));
        return;
    }
    let mut run = String::new();
    let mut run_hl: Option<bool> = None;
    for (idx, ch) in text.chars().enumerate() {
        let is_hl = highlights.iter().any(|&(s, e)| idx >= s && idx < e);
        if let Some(prev) = run_hl
            && prev != is_hl
        {
            out.push(Span::styled(
                std::mem::take(&mut run),
                if prev { hl_style } else { base_style },
            ));
        }
        run.push(ch);
        run_hl = Some(is_hl);
    }
    if let Some(prev) = run_hl {
        out.push(Span::styled(run, if prev { hl_style } else { base_style }));
    }
}

/// Truncate a Vertico group header cleanly to `max_cols` display width while preserving highlight spans.
/// File paths (containing `/`) are left-truncated with `…` so the trailing filename stays visible
/// inside narrow `vertico-multiform` side-panes.
fn truncate_group_title_with_highlights(
    title: &str,
    highlights: &[(usize, usize)],
    max_cols: usize,
) -> (String, Vec<(usize, usize)>) {
    if max_cols == 0 {
        return (String::new(), Vec::new());
    }
    if UnicodeWidthStr::width(title) <= max_cols {
        return (title.to_string(), highlights.to_vec());
    }
    if max_cols == 1 {
        return ("…".to_string(), Vec::new());
    }
    if title.contains('/') {
        let chars: Vec<char> = title.chars().collect();
        let target_w = max_cols - 1;
        let mut kept_w = 0usize;
        let mut start_idx = chars.len();
        while start_idx > 0 {
            let ch_w = UnicodeWidthChar::width(chars[start_idx - 1]).unwrap_or(0);
            if kept_w + ch_w > target_w {
                break;
            }
            kept_w += ch_w;
            start_idx -= 1;
        }
        let mut out = String::with_capacity(title.len());
        out.push('…');
        for &c in &chars[start_idx..] {
            out.push(c);
        }
        let mut adj = Vec::new();
        for &(s, e) in highlights {
            if e > start_idx {
                let ns = s.saturating_sub(start_idx) + 1;
                let ne = (e - start_idx) + 1;
                if ns < ne {
                    adj.push((ns, ne));
                }
            }
        }
        (out, adj)
    } else {
        let out = truncate_str(title, max_cols);
        let kept_body_chars = out.chars().count().saturating_sub(1);
        let mut adj = Vec::new();
        for &(s, e) in highlights {
            if s < kept_body_chars {
                let ne = e.min(kept_body_chars);
                if s < ne {
                    adj.push((s, ne));
                }
            }
        }
        (out, adj)
    }
}

fn render_ui_node(
    frame: &mut Frame,
    area: Rect,
    node: &UiNode,
    theme: &Theme,
    caps: &TerminalCaps,
    rstate: &mut UiRenderState<'_>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    match node {
        UiNode::Empty => {}
        UiNode::Container {
            axis,
            children,
            bg,
            border,
            title,
            border_bottom_left,
            border_bottom_right,
            ..
        } => {
            let mut inner = area;
            if border.is_some()
                || title.is_some()
                || bg.is_some()
                || border_bottom_left.is_some()
                || border_bottom_right.is_some()
            {
                let mut block = Block::default();
                if let Some(bg_tok) = bg {
                    block = block.style(Style::default().bg(to_color(theme.resolve(bg_tok))));
                }
                if let Some(b_tok) = border {
                    block = block
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(Style::default().fg(to_color(theme.resolve(b_tok))));
                }
                if let Some(t) = title {
                    block = block.title_top(Span::styled(
                        format!(" {t} "),
                        Style::default().fg(to_color(theme.resolve_core(ThemeToken::FgSecondary))),
                    ));
                }
                if let Some(bl) = border_bottom_left {
                    block = block.title_bottom(Span::styled(
                        format!(" {bl} "),
                        Style::default()
                            .fg(to_color(theme.resolve_core(ThemeToken::AccentPrimary)))
                            .add_modifier(Modifier::BOLD),
                    ));
                }
                if let Some(br) = border_bottom_right {
                    block = block.title_bottom(
                        Line::from(Span::styled(
                            format!(" {br} "),
                            Style::default().fg(to_color(theme.resolve_core(ThemeToken::FgMuted))),
                        ))
                        .right_aligned(),
                    );
                }
                inner = block.inner(area);
                frame.render_widget(block, area);
            }
            if children.is_empty() {
                return;
            }
            let dir = match axis {
                Axis::Horizontal => Direction::Horizontal,
                Axis::Vertical => Direction::Vertical,
            };
            let constraints: Vec<Constraint> = children
                .iter()
                .map(|c| match c.constraint {
                    LayoutSize::Fill(w) => Constraint::Fill(w.max(1)),
                    LayoutSize::Fixed(n) => Constraint::Length(n),
                    LayoutSize::Percent(p) => Constraint::Percentage(p),
                })
                .collect();
            let slots = Layout::default()
                .direction(dir)
                .constraints(constraints)
                .split(inner);
            for (slot, child) in slots.iter().zip(children.iter()) {
                render_ui_node(frame, *slot, &child.node, theme, caps, rstate);
            }
        }
        UiNode::Split {
            axis,
            ratios,
            children,
        } => {
            if children.is_empty() {
                return;
            }
            let dir = match axis {
                Axis::Horizontal => Direction::Horizontal,
                Axis::Vertical => Direction::Vertical,
            };
            // Render crisp 1-cell vertical dividers between horizontal Split children (e.g., Files' 3 columns!)
            if *axis == Axis::Horizontal && children.len() > 1 && area.width as usize >= children.len() * 4 {
                let mut constraints = Vec::with_capacity(children.len() * 2 - 1);
                for (i, &r) in ratios.iter().enumerate() {
                    if i > 0 {
                        constraints.push(Constraint::Length(1));
                    }
                    constraints.push(Constraint::Fill(r.max(1)));
                }
                let slots = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints(constraints)
                    .split(area);
                for (i, child) in children.iter().enumerate() {
                    if i > 0 {
                        render_vertical_divider(frame, slots[i * 2 - 1], theme);
                    }
                    render_ui_node(frame, slots[i * 2], child, theme, caps, rstate);
                }
            } else {
                let constraints: Vec<Constraint> =
                    ratios.iter().map(|&r| Constraint::Percentage(r)).collect();
                let slots = Layout::default()
                    .direction(dir)
                    .constraints(constraints)
                    .split(area);
                for (slot, child) in slots.iter().zip(children.iter()) {
                    render_ui_node(frame, *slot, child, theme, caps, rstate);
                }
            }
        }
        UiNode::VirtualList {
            items,
            scroll_offset,
            active,
            empty_text,
            bg,
            border,
            title,
        } => {
            render_virtual_list(
                frame,
                area,
                items,
                *scroll_offset,
                *active,
                empty_text,
                bg.as_ref(),
                border.as_ref(),
                title.as_deref(),
                theme,
                caps,
            );
        }
        UiNode::RichText {
            lines,
            scroll_offset,
            wrap,
            bg,
            border,
            title,
        } => {
            let mut block = Block::default();
            if let Some(bg_tok) = bg {
                block = block.style(Style::default().bg(to_color(theme.resolve(bg_tok))));
            }
            if let Some(b_tok) = border {
                block = block
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(to_color(theme.resolve(b_tok))));
            }
            if let Some(t) = title {
                block = block.title(Span::styled(
                    format!(" {t} "),
                    Style::default().fg(to_color(theme.resolve_core(ThemeToken::FgSecondary))),
                ));
            }
            let inner = block.inner(area);
            frame.render_widget(block, area);

            let rendered_lines: Vec<Line> = lines
                .iter()
                .skip(*scroll_offset)
                .take(inner.height as usize)
                .map(|spans| {
                    Line::from(
                        spans
                            .iter()
                            .map(|s| styled_span_to_ratatui(s, theme, None))
                            .collect::<Vec<_>>(),
                    )
                })
                .collect();

            let mut p = Paragraph::new(rendered_lines);
            if *wrap {
                p = p.wrap(Wrap { trim: false });
            }
            frame.render_widget(p, inner);
        }
        UiNode::TextEditor(ed) => {
            render_text_editor(frame, area, ed, theme, &mut rstate.meta);
        }
        UiNode::SectionHeader {
            title,
            count,
            collapsed,
        } => {
            let arrow = if *collapsed { "▸" } else { "▾" };
            let suffix = count.map(|c| format!(" ({c})")).unwrap_or_default();
            let line = Line::from(vec![
                Span::styled(
                    format!(" {arrow} {title}"),
                    Style::default()
                        .fg(to_color(theme.resolve_core(ThemeToken::AccentSecondary)))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    suffix,
                    Style::default().fg(to_color(theme.resolve_core(ThemeToken::FgMuted))),
                ),
            ]);
            frame.render_widget(Paragraph::new(line), area);
        }
        UiNode::Grid {
            columns,
            cells,
            bg,
            border,
            title,
        } => {
            render_grid(
                frame,
                area,
                *columns,
                cells,
                bg.as_ref(),
                border.as_ref(),
                title.as_deref(),
                theme,
            );
        }
        UiNode::Image {
            uri,
            caption,
            fallback,
            preload,
            bg,
            border,
            title,
        } => {
            render_image_node(
                frame,
                area,
                uri,
                caption.as_deref(),
                fallback,
                preload,
                bg.as_ref(),
                border.as_ref(),
                title.as_deref(),
                theme,
                rstate,
            );
        }
        UiNode::Terminal(term) => {
            render_terminal(frame, area, term, theme, &mut rstate.meta);
        }
        UiNode::ScrollRegion { id, child } => {
            if let Some(wid) = rstate.current_window_id {
                rstate.meta.hit_map.regions.push(ScrollRegionArea {
                    rect: area,
                    window_id: wid,
                    region_id: id.clone(),
                });
            }
            render_ui_node(frame, area, child, theme, caps, rstate);
        }
    }
}

fn render_terminal(
    frame: &mut Frame,
    area: Rect,
    term: &TerminalRenderData,
    theme: &Theme,
    meta: &mut RenderFrameMeta,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let fallback_bg = term
        .default_bg
        .map(to_color)
        .or_else(|| term.bg.as_ref().map(|t| to_color(theme.resolve(t))))
        .unwrap_or_else(|| to_color(theme.resolve_core(ThemeToken::BgCanvas)));
    let fallback_fg = term
        .default_fg
        .map(to_color)
        .unwrap_or_else(|| to_color(theme.resolve_core(ThemeToken::FgPrimary)));

    let mut block = Block::default().style(Style::default().fg(fallback_fg).bg(fallback_bg));
    if let Some(ref b_tok) = term.border {
        block = block
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(to_color(theme.resolve(b_tok))));
    }
    if let Some(ref t) = term.title {
        block = block.title(Span::styled(
            format!(" {t} "),
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::FgSecondary)))
                .bg(fallback_bg),
        ));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let needs_soft_wrap_fallback = term.cols > inner.width;
    let mut lines: Vec<Line> = Vec::with_capacity(inner.height as usize);
    for row_idx in 0..(inner.height as usize) {
        if let Some(row_spans) = term.lines.get(row_idx) {
            let mut spans = Vec::with_capacity(row_spans.len());
            for sp in row_spans {
                let mut fg = sp.fg.map(to_color).unwrap_or(fallback_fg);
                let mut bg = sp.bg.map(to_color).unwrap_or(fallback_bg);
                let mut st = if sp.inverse {
                    if fg == Color::Reset || bg == Color::Reset {
                        // Preserve native terminal inversion when background/foreground is Reset (transparent).
                        Style::default()
                            .fg(fg)
                            .bg(bg)
                            .add_modifier(Modifier::REVERSED)
                    } else {
                        std::mem::swap(&mut fg, &mut bg);
                        Style::default().fg(fg).bg(bg)
                    }
                } else {
                    Style::default().fg(fg).bg(bg)
                };
                if sp.bold {
                    st = st.add_modifier(Modifier::BOLD);
                }
                if sp.italic {
                    st = st.add_modifier(Modifier::ITALIC);
                }
                if sp.dim {
                    st = st.add_modifier(Modifier::DIM);
                }
                if sp.underline {
                    st = st.add_modifier(Modifier::UNDERLINED);
                }
                if sp.strikethrough {
                    st = st.add_modifier(Modifier::CROSSED_OUT);
                }
                spans.push(Span::styled(sp.text.clone(), st));
            }
            if needs_soft_wrap_fallback {
                // Trim unstyled trailing padding spaces so transient oversized frames wrap cleanly
                // without creating artificial blank wrapped rows.
                while let Some(last) = spans.last_mut() {
                    let is_plain_bg = last.style.bg == Some(fallback_bg)
                        && !last.style.add_modifier.contains(Modifier::REVERSED)
                        && !last.style.add_modifier.contains(Modifier::UNDERLINED)
                        && !last.style.add_modifier.contains(Modifier::CROSSED_OUT);
                    if !is_plain_bg {
                        break;
                    }
                    let trimmed = last.content.trim_end_matches(' ');
                    if trimmed.is_empty() {
                        spans.pop();
                    } else {
                        if trimmed.len() != last.content.len() {
                            last.content = trimmed.to_string().into();
                        }
                        break;
                    }
                }
            }
            lines.push(Line::from(spans));
        } else {
            lines.push(Line::from(Span::styled(
                "",
                Style::default().fg(fallback_fg).bg(fallback_bg),
            )));
        }
    }
    let mut para = Paragraph::new(lines).style(Style::default().fg(fallback_fg).bg(fallback_bg));
    if needs_soft_wrap_fallback {
        para = para.wrap(Wrap { trim: false });
    }
    frame.render_widget(para, inner);

    if term.scrollback_offset > 0 && inner.width >= 12 {
        let badge = format!(" SCROLL -{} ", term.scrollback_offset);
        let bw = (UnicodeWidthStr::width(badge.as_str()) as u16).min(inner.width);
        let badge_rect = Rect::new(inner.x + inner.width.saturating_sub(bw), inner.y, bw, 1);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                badge,
                Style::default()
                    .fg(to_color(theme.resolve_core(ThemeToken::FgOnAccent)))
                    .bg(to_color(theme.resolve_core(ThemeToken::StatusWarning)))
                    .add_modifier(Modifier::BOLD),
            ))),
            badge_rect,
        );
    }

    if term.focused
        && term.scrollback_offset == 0
        && let Some((cy, cx)) = term.cursor
        && cx < inner.width
        && cy < inner.height
    {
        frame.set_cursor_position(Position::new(inner.x + cx, inner.y + cy));
        meta.cursor_shape = Some(term.cursor_shape);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_image_node(
    frame: &mut Frame,
    area: Rect,
    uri: &glyphst_sdk::Uri,
    caption: Option<&str>,
    fallback: &[Vec<glyphst_sdk::StyledSpan>],
    preload: &[glyphst_sdk::Uri],
    bg: Option<&TokenRef>,
    border: Option<&TokenRef>,
    title: Option<&str>,
    theme: &Theme,
    rstate: &mut UiRenderState<'_>,
) {
    let mut block = Block::default();
    if let Some(bg_tok) = bg {
        block = block.style(Style::default().bg(to_color(theme.resolve(bg_tok))));
    }
    if let Some(b_tok) = border {
        block = block
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(to_color(theme.resolve(b_tok))));
    }
    if let Some(t) = title {
        block = block.title(Span::styled(
            format!(" {t} "),
            Style::default().fg(to_color(theme.resolve_core(ThemeToken::FgSecondary))),
        ));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let err_fg = to_color(theme.resolve_core(ThemeToken::StatusError));

    if rstate.suppress_protocol_images || rstate.image_mgr.is_none() {
        let mut lines: Vec<Line> = Vec::new();
        if let Some(cap) = caption {
            lines.push(Line::from(Span::styled(
                format!(" {cap}"),
                Style::default().fg(muted),
            )));
        }
        for row in fallback {
            lines.push(Line::from(
                row.iter()
                    .map(|s| styled_span_to_ratatui(s, theme, None))
                    .collect::<Vec<_>>(),
            ));
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }

    let (header_area, img_area) = if inner.height >= 2 {
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Min(1)])
            .split(inner);
        (Some(parts[0]), parts[1])
    } else {
        (None, inner)
    };

    let img_size = Size::new(img_area.width, img_area.height);
    let mgr = rstate.image_mgr.as_mut().unwrap();
    match mgr.resolve_or_schedule(uri, img_size, preload, Instant::now()) {
        ImageLookup::Ready {
            protocol,
            width,
            height,
            format,
        } => {
            if let Some(ha) = header_area {
                let header_text = match caption {
                    Some(cap) => format!(" {width}×{height} · {format} · {cap}"),
                    None => format!(" {width}×{height} · {format}"),
                };
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        truncate_str(&header_text, ha.width as usize),
                        Style::default().fg(muted),
                    ))),
                    ha,
                );
            }
            if img_area.width > 0 && img_area.height > 0 {
                // Pre-encoded `Protocol` blit (< 0.1ms on UI thread, zero resize/encode!).
                frame.render_widget(Image::new(protocol), img_area);
            }
        }
        ImageLookup::Loading => {
            let mut lines = Vec::new();
            if let Some(cap) = caption {
                lines.push(Line::from(Span::styled(
                    format!(" {cap}"),
                    Style::default().fg(muted),
                )));
            }
            lines.push(Line::from(Span::styled(
                " Previewing...",
                Style::default().fg(muted).add_modifier(Modifier::ITALIC),
            )));
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        ImageLookup::Failed(err) => {
            let mut lines: Vec<Line> = fallback
                .iter()
                .map(|row| {
                    Line::from(
                        row.iter()
                            .map(|s| styled_span_to_ratatui(s, theme, None))
                            .collect::<Vec<_>>(),
                    )
                })
                .collect();
            lines.push(Line::from(Span::styled(
                format!(" {err}"),
                Style::default().fg(err_fg),
            )));
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_grid(
    frame: &mut Frame,
    area: Rect,
    columns: usize,
    cells: &[GridCell],
    bg: Option<&TokenRef>,
    border: Option<&TokenRef>,
    title: Option<&str>,
    theme: &Theme,
) {
    let bg_color = bg
        .map(|t| to_color(theme.resolve(t)))
        .unwrap_or_else(|| to_color(theme.resolve_core(ThemeToken::BgElevated)));
    let mut block = Block::default().style(Style::default().bg(bg_color));
    if let Some(b_tok) = border {
        block = block
            .borders(Borders::TOP)
            .border_style(Style::default().fg(to_color(theme.resolve(b_tok))));
    }
    if let Some(t) = title {
        block = block.title(Span::styled(
            format!(" {t} "),
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::ModeLeader)))
                .add_modifier(Modifier::BOLD),
        ));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let cols = columns.max(1);
    let col_w = (inner.width as usize / cols).max(12);
    let fg = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let muted = to_color(theme.resolve_core(ThemeToken::FgMuted));

    let mut lines = Vec::new();
    for row_cells in cells.chunks(cols) {
        let mut spans = Vec::new();
        for cell in row_cells {
            let key_txt = format!(" {:<5}", cell.key);
            let arrow = "→ ";
            let max_lbl = col_w.saturating_sub(key_txt.chars().count() + 3);
            let lbl = truncate_str(&cell.label, max_lbl);
            let pad = col_w.saturating_sub(key_txt.chars().count() + 2 + lbl.chars().count());

            spans.push(Span::styled(
                key_txt,
                Style::default()
                    .fg(to_color(theme.resolve_core(cell.accent)))
                    .bg(bg_color)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(arrow, Style::default().fg(muted).bg(bg_color)));
            spans.push(Span::styled(lbl, Style::default().fg(fg).bg(bg_color)));
            if pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg_color)));
            }
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

#[allow(clippy::too_many_arguments)]
fn render_virtual_list(
    frame: &mut Frame,
    area: Rect,
    items: &[ListRow],
    scroll_offset: usize,
    active: bool,
    empty_text: &str,
    bg: Option<&TokenRef>,
    border: Option<&TokenRef>,
    title: Option<&str>,
    theme: &Theme,
    caps: &TerminalCaps,
) {
    let mut block = Block::default();
    if let Some(bg_tok) = bg {
        block = block.style(Style::default().bg(to_color(theme.resolve(bg_tok))));
    }
    if let Some(b_tok) = border {
        block = block
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(to_color(theme.resolve(b_tok))));
    }
    if let Some(t) = title {
        block = block.title(Span::styled(
            format!(" {t} "),
            Style::default().fg(to_color(theme.resolve_core(ThemeToken::FgSecondary))),
        ));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if items.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!(" {empty_text}"),
                Style::default()
                    .fg(to_color(theme.resolve_core(ThemeToken::FgMuted)))
                    .add_modifier(Modifier::ITALIC),
            )),
            inner,
        );
        return;
    }

    let sel_bg = to_color(theme.resolve_core(if active {
        ThemeToken::BgSelection
    } else {
        ThemeToken::BgSelectionInactive
    }));
    let muted_fg = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let warn_fg = to_color(theme.resolve_core(ThemeToken::StatusWarning));
    let visual_fg = to_color(theme.resolve_core(ThemeToken::ModeVisual));
    let err_fg = to_color(theme.resolve_core(ThemeToken::StatusError));

    let height = inner.height as usize;
    let width = inner.width as usize;
    let mut lines = Vec::with_capacity(height);

    for row in items.iter().skip(scroll_offset).take(height) {
        let row_bg = if row.selected { Some(sel_bg) } else { None };
        let bold_sel = row.selected && active;

        let spacer_pos = row
            .elements
            .iter()
            .position(|e| matches!(e, RowElement::Spacer));
        let (left_elems, right_elems) = match spacer_pos {
            Some(idx) => (&row.elements[..idx], &row.elements[(idx + 1)..]),
            None => (row.elements.as_slice(), &[][..]),
        };

        let mut right_spans: Vec<Span> = Vec::new();
        let mut right_len = 0usize;
        for elem in right_elems {
            push_row_element(
                elem,
                theme,
                caps,
                row_bg,
                false,
                &mut right_spans,
                &mut right_len,
            );
        }

        let mut spans: Vec<Span> = Vec::new();
        let effective_mark = if row.mark_style != RowMarkStyle::None {
            row.mark_style
        } else if row.marked {
            RowMarkStyle::Marked
        } else {
            RowMarkStyle::None
        };
        let (mark_str, mark_color) = match effective_mark {
            RowMarkStyle::None => (" ", muted_fg),
            RowMarkStyle::Marked => ("▌", warn_fg),
            RowMarkStyle::VisualSelect => ("▌", visual_fg),
            RowMarkStyle::VisualUnset => ("×", err_fg),
        };
        let mut mark_st = Style::default().fg(mark_color);
        if let Some(bgc) = row_bg {
            mark_st = mark_st.bg(bgc);
        }
        spans.push(Span::styled(mark_str, mark_st));
        let mut left_len = 1usize;

        let max_left = width.saturating_sub(right_len + 1);
        for elem in left_elems {
            if left_len >= max_left {
                break;
            }
            let remaining = max_left.saturating_sub(left_len);
            push_row_element_clamped(
                elem,
                theme,
                caps,
                row_bg,
                bold_sel,
                remaining,
                &mut spans,
                &mut left_len,
            );
        }

        let pad = width.saturating_sub(left_len + right_len);
        if pad > 0 {
            let mut pad_st = Style::default();
            if let Some(bgc) = row_bg {
                pad_st = pad_st.bg(bgc);
            }
            spans.push(Span::styled(" ".repeat(pad), pad_st));
        }

        spans.extend(right_spans);
        lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn push_row_element(
    elem: &RowElement,
    theme: &Theme,
    caps: &TerminalCaps,
    row_bg: Option<Color>,
    bold_sel: bool,
    out: &mut Vec<Span>,
    len: &mut usize,
) {
    push_row_element_clamped(elem, theme, caps, row_bg, bold_sel, usize::MAX, out, len);
}

#[allow(clippy::too_many_arguments)]
fn push_row_element_clamped(
    elem: &RowElement,
    theme: &Theme,
    caps: &TerminalCaps,
    row_bg: Option<Color>,
    bold_sel: bool,
    max_cols: usize,
    out: &mut Vec<Span>,
    len: &mut usize,
) {
    if max_cols == 0 {
        return;
    }
    match elem {
        RowElement::Text(s) => {
            let txt = truncate_str(&s.text, max_cols);
            *len += UnicodeWidthStr::width(txt.as_str());
            let mut st = styled_span_style(s, theme, row_bg);
            if bold_sel {
                st = st.add_modifier(Modifier::BOLD);
            }
            out.push(Span::styled(txt, st));
        }
        RowElement::Icon { glyph, fg } => {
            let txt = format!("{} ", glyph.resolve(caps.nerd_icons));
            let w = UnicodeWidthStr::width(txt.as_str());
            if w <= max_cols {
                *len += w;
                let color = fg
                    .as_ref()
                    .map(|t| to_color(theme.resolve(t)))
                    .unwrap_or_else(|| to_color(theme.resolve_core(ThemeToken::FgPrimary)));
                let mut st = Style::default().fg(color);
                if let Some(bgc) = row_bg {
                    st = st.bg(bgc);
                }
                out.push(Span::styled(txt, st));
            }
        }
        RowElement::Badge(b) => {
            let txt = format!("{} ", b.text);
            let w = UnicodeWidthStr::width(txt.as_str());
            if w <= max_cols {
                *len += w;
                let mut st = Style::default()
                    .fg(to_color(theme.resolve(&b.token)))
                    .add_modifier(Modifier::BOLD);
                if let Some(bgc) = row_bg {
                    st = st.bg(bgc);
                }
                out.push(Span::styled(txt, st));
            }
        }
        RowElement::Image { fallback, .. } => {
            let txt = truncate_str(&format!("[{fallback}] "), max_cols);
            *len += UnicodeWidthStr::width(txt.as_str());
            let mut st = Style::default().fg(to_color(theme.resolve_core(ThemeToken::SyntaxEmphasis)));
            if let Some(bgc) = row_bg {
                st = st.bg(bgc);
            }
            out.push(Span::styled(txt, st));
        }
        RowElement::ProgressBar { ratio, width, fg } => {
            let w = (*width as usize).min(max_cols.saturating_sub(1)).max(3);
            let filled = ((ratio.clamp(0.0, 1.0)) * (w as f32)).round() as usize;
            let bar = format!(
                "{}{} ",
                "█".repeat(filled.min(w)),
                "░".repeat(w.saturating_sub(filled))
            );
            *len += UnicodeWidthStr::width(bar.as_str());
            let mut st = Style::default().fg(to_color(theme.resolve_core(*fg)));
            if let Some(bgc) = row_bg {
                st = st.bg(bgc);
            }
            out.push(Span::styled(bar, st));
        }
        RowElement::Spacer => {}
    }
}

fn wrap_editor_chars(chars: &[char], max_width: usize) -> Vec<(usize, usize)> {
    if chars.is_empty() {
        return vec![(0, 0)];
    }
    let limit = max_width.max(1);
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut width = 0usize;
    for (i, &ch) in chars.iter().enumerate() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0).max(usize::from(ch == '\t'));
        if width > 0 && width + cw > limit {
            segments.push((start, i));
            start = i;
            width = cw;
        } else {
            width += cw;
        }
    }
    if start < chars.len() {
        segments.push((start, chars.len()));
    }
    segments
}

#[allow(clippy::too_many_arguments)]
fn push_editor_char_range(
    spans: &mut Vec<Span<'static>>,
    line_idx: usize,
    chars: &[char],
    start_col: usize,
    end_col: usize,
    max_width: usize,
    ed: &EditorRenderData,
    theme: &Theme,
    fg: Color,
    bg: Color,
    sel_bg: Color,
    accent: Color,
) -> usize {
    let line_highlights = ed.highlights.get(line_idx);
    let on_accent = to_color(theme.resolve_core(ThemeToken::FgOnAccent));
    let hint_bg = to_color(theme.resolve_core(ThemeToken::ModeLeader));
    let grab_bg = to_color(theme.resolve_core(ThemeToken::BgSelectionInactive));
    let hint_style = Style::default()
        .fg(on_accent)
        .bg(hint_bg)
        .add_modifier(Modifier::BOLD);

    let mut run_text = String::new();
    let mut run_style: Option<Style> = None;
    let mut used_width = 0usize;

    for (col, &ch) in chars.iter().enumerate().take(end_col).skip(start_col) {
        let ch_w = UnicodeWidthChar::width(ch).unwrap_or(0).max(usize::from(ch == '\t'));
        if let Some(hint) = ed
            .hints
            .iter()
            .find(|h| h.line == line_idx && h.col == col)
        {
            if let Some(prev) = run_style.take() {
                spans.push(Span::styled(std::mem::take(&mut run_text), prev));
            }
            let mut label_str = hint.label.to_string();
            if ch_w > 1 {
                label_str.push_str(&" ".repeat(ch_w - 1));
            }
            spans.push(Span::styled(label_str, hint_style));
            used_width += ch_w.max(1);
            continue;
        }

        let mut ch_fg = fg;
        if let Some(hls) = line_highlights {
            for &(hs, he, tok) in hls {
                if col >= hs && col < he {
                    ch_fg = to_color(theme.resolve_core(tok));
                    break;
                }
            }
        }
        let in_sel = is_in_selections(line_idx, col, &ed.selections);
        let in_grab = !in_sel
            && ed
                .secondary_selection
                .is_some_and(|g| is_in_selections(line_idx, col, std::slice::from_ref(&g)));
        let is_extra_cursor = ed.extra_cursors.contains(&(line_idx, col));
        let ch_bg = if is_extra_cursor {
            accent
        } else if in_sel {
            sel_bg
        } else if in_grab {
            grab_bg
        } else {
            bg
        };
        let mut st = Style::default()
            .fg(if is_extra_cursor { on_accent } else { ch_fg })
            .bg(ch_bg);
        if in_grab && !is_extra_cursor {
            st = st.add_modifier(Modifier::UNDERLINED);
        }

        if run_style == Some(st) {
            run_text.push(ch);
        } else {
            if let Some(prev) = run_style.take() {
                spans.push(Span::styled(std::mem::take(&mut run_text), prev));
            }
            run_text.push(ch);
            run_style = Some(st);
        }
        used_width += ch_w;
    }
    if let Some(prev) = run_style {
        spans.push(Span::styled(run_text, prev));
    }

    // Render hints targeting empty lines or end-of-line positions (`col >= chars.len()`).
    if end_col == chars.len()
        && start_col <= chars.len()
        && used_width < max_width
        && let Some(hint) = ed
            .hints
            .iter()
            .find(|h| h.line == line_idx && h.col >= chars.len())
    {
        spans.push(Span::styled(hint.label.to_string(), hint_style));
        return 1;
    }
    0
}

fn render_text_editor(
    frame: &mut Frame,
    area: Rect,
    ed: &EditorRenderData,
    theme: &Theme,
    meta: &mut RenderFrameMeta,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let bg = to_color(theme.resolve_core(if ed.single_line {
        ThemeToken::BgStatusBar
    } else {
        ThemeToken::BgPanel
    }));
    let fg = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let border_subtle = to_color(theme.resolve_core(ThemeToken::BorderSubtle));
    let sel_bg = to_color(theme.resolve_core(ThemeToken::BgSelection));
    let cur_line_bg = if !ed.single_line {
        to_color(theme.resolve_core(if ed.focused {
            ThemeToken::BgElevated
        } else {
            ThemeToken::BgSelectionInactive
        }))
    } else {
        bg
    };
    let accent = to_color(theme.resolve_core(ThemeToken::AccentPrimary));

    frame.render_widget(Block::default().style(Style::default().bg(bg)), area);

    let effective_lines = if ed.lines.len() > 1
        && ed.lines.last().is_some_and(String::is_empty)
        && ed.cursor.0 + 1 < ed.lines.len()
    {
        ed.lines.len() - 1
    } else {
        ed.lines.len()
    };
    let digits = glyphst_sdk::line_number_digits(effective_lines);
    let gutter_w: u16 = if ed.show_line_numbers && !ed.single_line {
        glyphst_sdk::line_gutter_width(effective_lines) as u16
    } else if let Some(ref prompt) = ed.prompt {
        prompt.chars().count() as u16
    } else {
        0
    };

    let visible_rows = area.height as usize;
    let text_width = area.width.saturating_sub(gutter_w) as usize;
    let mut rendered = Vec::with_capacity(visible_rows);

    if ed.soft_wrap && !ed.single_line && text_width > 0 {
        // Gutter-preserving visual soft wrap for multi-line EditorView!
        let (cl, cc) = ed.cursor;
        let start_line = ed.scroll_row.min(ed.lines.len().saturating_sub(1));

        struct VisualRow {
            line_idx: usize,
            seg_idx: usize,
            seg_start: usize,
            seg_end: usize,
            is_last_seg: bool,
        }

        // Collect visual rows starting at `start_line` through at least `visible_rows` and the cursor line.
        let mut vis_rows_buf: Vec<VisualRow> = Vec::with_capacity(visible_rows * 2);
        let mut cursor_vis_row: Option<(usize, usize)> = None;
        let max_line_scan = (start_line + visible_rows + 8)
            .max(cl + 2)
            .min(ed.lines.len());

        for (line_idx, line_str) in ed
            .lines
            .iter()
            .enumerate()
            .take(max_line_scan)
            .skip(start_line)
        {
            let chars: Vec<char> = line_str.chars().collect();
            let segs = wrap_editor_chars(&chars, text_width);
            let seg_count = segs.len();
            for (seg_idx, (seg_start, seg_end)) in segs.into_iter().enumerate() {
                let is_last_seg = seg_idx + 1 == seg_count;
                let vrow_idx = vis_rows_buf.len();
                if line_idx == cl
                    && ((cc >= seg_start && cc < seg_end) || (is_last_seg && cc >= seg_start))
                    && cursor_vis_row.is_none()
                {
                    let clamped_cc = cc.min(seg_end);
                    let disp_col: usize = chars[seg_start..clamped_cc]
                        .iter()
                        .map(|c| UnicodeWidthChar::width(*c).unwrap_or(0).max(usize::from(*c == '\t')))
                        .sum();
                    cursor_vis_row = Some((vrow_idx, disp_col));
                }
                vis_rows_buf.push(VisualRow {
                    line_idx,
                    seg_idx,
                    seg_start,
                    seg_end,
                    is_last_seg,
                });
            }
            if vis_rows_buf.len() >= visible_rows && line_idx >= cl {
                break;
            }
        }

        let vis_scroll = match cursor_vis_row {
            Some((cv, _)) if cv >= visible_rows => cv + 1 - visible_rows,
            _ => 0,
        };

        let mut cursor_screen_pos: Option<(u16, u16)> = None;
        for screen_row in 0..visible_rows {
            let vidx = vis_scroll + screen_row;
            let Some(vrow) = vis_rows_buf.get(vidx) else {
                rendered.push(Line::from(Span::styled(
                    " ~",
                    Style::default().fg(muted).bg(bg),
                )));
                continue;
            };
            let is_cur_line = vrow.line_idx == cl;
            let row_bg = if is_cur_line { cur_line_bg } else { bg };
            let mut spans = Vec::new();
            if ed.show_line_numbers {
                let mark = ed
                    .gutter_marks
                    .iter()
                    .find(|&&(ln, _)| ln == vrow.line_idx)
                    .map(|&(_, m)| m);
                if vrow.seg_idx == 0 {
                    let mut num_st = Style::default()
                        .fg(if is_cur_line { accent } else { muted })
                        .bg(row_bg);
                    if is_cur_line {
                        num_st = num_st.add_modifier(Modifier::BOLD);
                    }
                    spans.push(Span::styled(
                        format!(" {:>width$} ", vrow.line_idx + 1, width = digits),
                        num_st,
                    ));
                    spans.push(editor_gutter_sep_span(mark, false, theme, border_subtle, row_bg));
                } else {
                    spans.push(Span::styled(
                        format!(" {:>width$} ", "", width = digits),
                        Style::default().fg(muted).bg(row_bg),
                    ));
                    spans.push(editor_gutter_sep_span(mark, true, theme, border_subtle, row_bg));
                }
            }
            let chars: Vec<char> = ed.lines[vrow.line_idx].chars().collect();
            let extra_hint_w = push_editor_char_range(
                &mut spans,
                vrow.line_idx,
                &chars,
                vrow.seg_start,
                vrow.seg_end,
                text_width,
                ed,
                theme,
                fg,
                row_bg,
                sel_bg,
                accent,
            );
            if is_cur_line {
                let seg_w: usize = chars[vrow.seg_start..vrow.seg_end]
                    .iter()
                    .map(|c| UnicodeWidthChar::width(*c).unwrap_or(0).max(usize::from(*c == '\t')))
                    .sum();
                let pad = text_width.saturating_sub(seg_w + extra_hint_w);
                if pad > 0 {
                    spans.push(Span::styled(" ".repeat(pad), Style::default().bg(row_bg)));
                }
            }
            let _ = vrow.is_last_seg;
            rendered.push(Line::from(spans));

            if let Some((cv, disp_col)) = cursor_vis_row
                && cv == vidx
            {
                let screen_y = area.y + screen_row as u16;
                let screen_x = area.x + gutter_w + disp_col.min(text_width.saturating_sub(1)) as u16;
                if screen_x < area.x + area.width && screen_y < area.y + area.height {
                    cursor_screen_pos = Some((screen_x, screen_y));
                }
            }
        }

        frame.render_widget(Paragraph::new(rendered), area);
        if ed.focused
            && let Some((sx, sy)) = cursor_screen_pos
        {
            frame.set_cursor_position(Position::new(sx, sy));
            meta.cursor_shape = Some(ed.cursor_shape);
        }
        return;
    }

    for screen_row in 0..visible_rows {
        let line_idx = ed.scroll_row + screen_row;
        if line_idx >= ed.lines.len() {
            if !ed.single_line {
                rendered.push(Line::from(Span::styled(" ~", Style::default().fg(muted).bg(bg))));
            }
            continue;
        }

        let is_cur_line = !ed.single_line && line_idx == ed.cursor.0;
        let row_bg = if is_cur_line { cur_line_bg } else { bg };
        let mut spans = Vec::new();
        if ed.show_line_numbers && !ed.single_line {
            let mark = ed
                .gutter_marks
                .iter()
                .find(|&&(ln, _)| ln == line_idx)
                .map(|&(_, m)| m);
            let num_str = format!(" {:>width$} ", line_idx + 1, width = digits);
            let mut num_st = Style::default()
                .fg(if is_cur_line { accent } else { muted })
                .bg(row_bg);
            if is_cur_line {
                num_st = num_st.add_modifier(Modifier::BOLD);
            }
            spans.push(Span::styled(num_str, num_st));
            spans.push(editor_gutter_sep_span(mark, false, theme, border_subtle, row_bg));
        } else if let Some(ref prompt) = ed.prompt
            && screen_row == 0
        {
            spans.push(Span::styled(
                prompt.clone(),
                Style::default()
                    .fg(accent)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }

        let line_text = &ed.lines[line_idx];
        if line_text.is_empty()
            && ed.single_line
            && line_idx == 0
            && let Some(ref ph) = ed.placeholder
        {
            spans.push(Span::styled(
                truncate_str(ph, text_width),
                Style::default()
                    .fg(muted)
                    .bg(bg)
                    .add_modifier(Modifier::ITALIC),
            ));
            rendered.push(Line::from(spans));
            continue;
        }

        let chars: Vec<char> = line_text.chars().collect();
        let start_col = ed.scroll_col.min(chars.len());
        let end_col = (start_col + text_width).min(chars.len());
        let extra_hint_w = push_editor_char_range(
            &mut spans,
            line_idx,
            &chars,
            start_col,
            end_col,
            text_width,
            ed,
            theme,
            fg,
            row_bg,
            sel_bg,
            accent,
        );
        if is_cur_line {
            let seg_w: usize = chars[start_col..end_col]
                .iter()
                .map(|c| UnicodeWidthChar::width(*c).unwrap_or(0).max(usize::from(*c == '\t')))
                .sum();
            let pad = text_width.saturating_sub(seg_w + extra_hint_w);
            if pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), Style::default().bg(row_bg)));
            }
        }

        rendered.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(rendered), area);

    if ed.focused {
        let (cl, cc) = ed.cursor;
        if cl >= ed.scroll_row && cl < ed.scroll_row + visible_rows && cc >= ed.scroll_col {
            let screen_y = area.y + (cl - ed.scroll_row) as u16;
            let disp_col: usize = ed
                .lines
                .get(cl)
                .map(|line| {
                    line.chars()
                        .skip(ed.scroll_col)
                        .take(cc.saturating_sub(ed.scroll_col))
                        .map(|c| UnicodeWidthChar::width(c).unwrap_or(0).max(usize::from(c == '\t')))
                        .sum()
                })
                .unwrap_or(cc.saturating_sub(ed.scroll_col));
            let screen_x = area.x + gutter_w + disp_col as u16;
            if screen_x < area.x + area.width && screen_y < area.y + area.height {
                frame.set_cursor_position(Position::new(screen_x, screen_y));
                meta.cursor_shape = Some(ed.cursor_shape);
            }
        }
    }
}

fn editor_gutter_sep_span(
    mark: Option<GutterMarkKind>,
    is_continuation: bool,
    theme: &Theme,
    border_subtle: Color,
    bg: Color,
) -> Span<'static> {
    match mark {
        Some(GutterMarkKind::Added) => Span::styled(
            "▎ ",
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::DiffAddedFg)))
                .bg(bg),
        ),
        Some(GutterMarkKind::Modified) => Span::styled(
            "▎ ",
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::DiffModifiedFg)))
                .bg(bg),
        ),
        Some(GutterMarkKind::DeletedAbove) if !is_continuation => Span::styled(
            "▔ ",
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::DiffDeletedFg)))
                .bg(bg),
        ),
        Some(GutterMarkKind::DeletedBelow) if !is_continuation => Span::styled(
            "▁ ",
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::DiffDeletedFg)))
                .bg(bg),
        ),
        _ => Span::styled(
            if is_continuation { "┆ " } else { "│ " },
            Style::default().fg(border_subtle).bg(bg),
        ),
    }
}

fn render_overlay(
    frame: &mut Frame,
    area: Rect,
    overlay: &OverlayRenderData,
    theme: &Theme,
    caps: &TerminalCaps,
    meta: &mut RenderFrameMeta,
) {
    let bg = to_color(theme.resolve_core(ThemeToken::BgElevated));
    let border = to_color(theme.resolve_core(ThemeToken::AccentPrimary));
    let fg = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let sel_bg = to_color(theme.resolve_core(ThemeToken::BgSelection));
    let danger = to_color(theme.resolve_core(ThemeToken::StatusError));
    let leader = to_color(theme.resolve_core(ThemeToken::ModeLeader));
    let ok = to_color(theme.resolve_core(ThemeToken::StatusSuccess));
    let warn = to_color(theme.resolve_core(ThemeToken::StatusWarning));

    match overlay {
        OverlayRenderData::ContextMenu { spec, selected } => {
            let extra_seps = spec.items.iter().filter(|i| i.separator_after).count();
            let h = ((spec.items.len() + extra_seps) as u16 + 3)
                .min(area.height.saturating_sub(2))
                .max(4);
            let w = 48u16.min(area.width.saturating_sub(2));
            let popup = Rect {
                x: area.x + area.width.saturating_sub(w) / 2,
                y: area.y + area.height.saturating_sub(h) / 2,
                width: w,
                height: h,
            };
            meta.hit_map.modal_overlay = Some(popup);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .title(format!(
                    " {} {} ",
                    glyphs::MENU_OPEN.resolve(caps.nerd_icons),
                    spec.title
                ))
                .style(Style::default().bg(bg));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let mut lines = Vec::new();
            let mut selected_line_idx = 0usize;
            for (idx, item) in spec.items.iter().enumerate() {
                if idx == *selected {
                    selected_line_idx = lines.len();
                }
                let row_bg = if idx == *selected { sel_bg } else { bg };
                let label_fg = if item.danger { danger } else { fg };
                let key_badge = item
                    .key_hint
                    .map(|c| format!("[{c}] "))
                    .unwrap_or_else(|| "    ".to_string());
                let icon_str = item
                    .icon
                    .map(|g| format!("{} ", g.resolve(caps.nerd_icons)))
                    .unwrap_or_default();
                let pad = (inner.width as usize).saturating_sub(
                    1 + key_badge.chars().count()
                        + icon_str.chars().count()
                        + item.label.chars().count(),
                );
                lines.push(Line::from(vec![
                    Span::styled(" ", Style::default().bg(row_bg)),
                    Span::styled(
                        key_badge,
                        Style::default()
                            .fg(leader)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(icon_str, Style::default().fg(border).bg(row_bg)),
                    Span::styled(item.label.clone(), Style::default().fg(label_fg).bg(row_bg)),
                    Span::styled(" ".repeat(pad), Style::default().bg(row_bg)),
                ]));
                if item.separator_after {
                    lines.push(Line::from(Span::styled(
                        "─".repeat(inner.width as usize),
                        Style::default().fg(muted).bg(bg),
                    )));
                }
            }
            let vis_h = inner.height as usize;
            let scroll = if vis_h > 0 && selected_line_idx >= vis_h {
                selected_line_idx + 1 - vis_h
            } else {
                0
            };
            let visible_lines: Vec<Line> = lines.into_iter().skip(scroll).take(vis_h).collect();
            frame.render_widget(Paragraph::new(visible_lines), inner);
        }
        OverlayRenderData::JobManager { jobs, selected } => {
            let popup = centered_rect(78, 55, area);
            meta.hit_map.modal_overlay = Some(popup);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .title(format!(
                    " {} Background Jobs (C-n/C-p nav, c cancel, C clear, q/Esc close) ",
                    glyphs::JOB_RUNNING.resolve(caps.nerd_icons)
                ))
                .style(Style::default().bg(bg));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            if jobs.is_empty() {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        " No background jobs recorded yet.",
                        Style::default().fg(muted).add_modifier(Modifier::ITALIC),
                    )),
                    inner,
                );
                return;
            }

            let vis_h = inner.height as usize;
            let sel = (*selected).min(jobs.len().saturating_sub(1));
            let scroll = if vis_h > 0 && sel >= vis_h {
                sel + 1 - vis_h
            } else {
                0
            };
            let lines: Vec<Line> = jobs
                .iter()
                .enumerate()
                .skip(scroll)
                .take(vis_h)
                .map(|(i, j)| {
                    let row_bg = if i == *selected { sel_bg } else { bg };
                    let (icon, st_color, st_text) = match &j.status {
                        JobStatus::Pending => (
                            glyphs::JOB_RUNNING.resolve(caps.nerd_icons),
                            muted,
                            "Pending".to_string(),
                        ),
                        JobStatus::Running { progress, detail } => {
                            let bar = progress
                                .map(|p| {
                                    let filled = (p.clamp(0.0, 1.0) * 10.0).round() as usize;
                                    format!(
                                        "{}{} {:>3}% ",
                                        "█".repeat(filled),
                                        "░".repeat(10 - filled),
                                        (p * 100.0) as u32
                                    )
                                })
                                .unwrap_or_default();
                            (
                                glyphs::JOB_RUNNING.resolve(caps.nerd_icons),
                                warn,
                                format!("{bar}{detail}"),
                            )
                        }
                        JobStatus::Completed { summary } => (
                            glyphs::JOB_DONE.resolve(caps.nerd_icons),
                            ok,
                            summary.clone(),
                        ),
                        JobStatus::Failed { error } => (
                            glyphs::JOB_FAILED.resolve(caps.nerd_icons),
                            danger,
                            error.clone(),
                        ),
                        JobStatus::Cancelled => (
                            glyphs::JOB_CANCELLED.resolve(caps.nerd_icons),
                            muted,
                            "Cancelled".to_string(),
                        ),
                    };
                    Line::from(vec![
                        Span::styled(format!(" {icon} "), Style::default().fg(st_color).bg(row_bg)),
                        Span::styled(
                            format!("#{:<3} ", j.id.0),
                            Style::default().fg(muted).bg(row_bg),
                        ),
                        Span::styled(
                            format!("[{:<6}] ", j.category),
                            Style::default().fg(border).bg(row_bg),
                        ),
                        Span::styled(
                            format!("{:<26} ", truncate_str(&j.title, 26)),
                            Style::default().fg(fg).bg(row_bg),
                        ),
                        Span::styled(st_text, Style::default().fg(st_color).bg(row_bg)),
                    ])
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), inner);
        }
        OverlayRenderData::Transient { .. } => {
            // Rendered as a non-obscuring bottom-docked panel in `render_workspace_with_images`.
        }
    }
}

fn compute_transient_dock_height(spec: &glyphst_sdk::TransientSpec, width: u16) -> u16 {
    let cols = ((width as usize) / 34).clamp(1, 3);
    let mut rows = 1usize; // top border
    if !spec.flags.is_empty() {
        rows += 1; // "Arguments" header
        rows += spec.flags.len().div_ceil(cols);
    }
    if !spec.actions.is_empty() {
        rows += 1; // "Actions" header
        rows += spec.actions.len().div_ceil(cols);
    }
    (rows as u16 + 1).max(4)
}

/// Magit-style bottom-docked Transient menu keeping the workspace & diff completely visible above.
fn render_transient_dock(
    frame: &mut Frame,
    area: Rect,
    spec: &glyphst_sdk::TransientSpec,
    pending_prefix: &str,
    theme: &Theme,
) {
    frame.render_widget(Clear, area);
    let bg = to_color(theme.resolve_core(ThemeToken::BgElevated));
    let border = to_color(theme.resolve_core(ThemeToken::AccentPrimary));
    let fg = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let leader = to_color(theme.resolve_core(ThemeToken::ModeLeader));
    let ok = to_color(theme.resolve_core(ThemeToken::StatusSuccess));
    let danger = to_color(theme.resolve_core(ThemeToken::StatusError));
    let accent2 = to_color(theme.resolve_core(ThemeToken::AccentSecondary));

    let active_flags: Vec<&str> = spec
        .flags
        .iter()
        .filter(|f| f.enabled)
        .map(|f| f.flag.as_str())
        .collect();
    let mut title_spans = vec![Span::styled(
        format!(" {} ", spec.title),
        Style::default().fg(border).add_modifier(Modifier::BOLD),
    )];
    if !active_flags.is_empty() {
        title_spans.push(Span::styled(
            format!("[{}] ", active_flags.join(" ")),
            Style::default().fg(ok).add_modifier(Modifier::BOLD),
        ));
    }
    if !pending_prefix.is_empty() {
        title_spans.push(Span::styled(
            format!("prefix:{pending_prefix} "),
            Style::default().fg(leader).add_modifier(Modifier::BOLD),
        ));
    }
    title_spans.push(Span::styled("(Esc cancel) ", Style::default().fg(muted)));

    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(border))
        .title_top(Line::from(title_spans))
        .style(Style::default().bg(bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let cols = ((inner.width as usize) / 34).clamp(1, 3);
    let col_w = (inner.width as usize / cols).max(20);
    let mut lines = Vec::new();

    if !spec.flags.is_empty() {
        lines.push(Line::from(Span::styled(
            " Arguments",
            Style::default().fg(accent2).bg(bg).add_modifier(Modifier::BOLD),
        )));
        for chunk in spec.flags.chunks(cols) {
            let mut spans = Vec::new();
            for f in chunk {
                let prefix_match = !pending_prefix.is_empty() && f.key.starts_with(pending_prefix);
                let key_txt = format!("  {:<4} ", f.key);
                let marker = if f.enabled { "● " } else { "○ " };
                let desc_max = col_w.saturating_sub(
                    key_txt.chars().count() + marker.chars().count() + f.flag.chars().count() + 2,
                );
                let desc = truncate_str(&f.description, desc_max);
                let used = key_txt.chars().count()
                    + marker.chars().count()
                    + f.flag.chars().count()
                    + 1
                    + desc.chars().count();
                let pad = col_w.saturating_sub(used);

                spans.push(Span::styled(
                    key_txt,
                    Style::default()
                        .fg(if prefix_match { leader } else { border })
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(
                    marker,
                    Style::default().fg(if f.enabled { ok } else { muted }).bg(bg),
                ));
                spans.push(Span::styled(
                    format!("{} ", f.flag),
                    Style::default()
                        .fg(if f.enabled { ok } else { fg })
                        .bg(bg)
                        .add_modifier(if f.enabled {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ));
                spans.push(Span::styled(desc, Style::default().fg(muted).bg(bg)));
                if pad > 0 {
                    spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
                }
            }
            lines.push(Line::from(spans));
        }
    }

    if !spec.actions.is_empty() {
        lines.push(Line::from(Span::styled(
            " Actions",
            Style::default().fg(accent2).bg(bg).add_modifier(Modifier::BOLD),
        )));
        for chunk in spec.actions.chunks(cols) {
            let mut spans = Vec::new();
            for a in chunk {
                let prefix_match = !pending_prefix.is_empty() && a.key.starts_with(pending_prefix);
                let key_txt = format!("  {:<4} ", a.key);
                let desc_max = col_w.saturating_sub(key_txt.chars().count() + 1);
                let desc = truncate_str(&a.description, desc_max);
                let used = key_txt.chars().count() + desc.chars().count();
                let pad = col_w.saturating_sub(used);

                spans.push(Span::styled(
                    key_txt,
                    Style::default()
                        .fg(if a.danger {
                            danger
                        } else if prefix_match {
                            leader
                        } else {
                            border
                        })
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
                spans.push(Span::styled(
                    desc,
                    Style::default()
                        .fg(if a.danger { danger } else { fg })
                        .bg(bg),
                ));
                if pad > 0 {
                    spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
                }
            }
            lines.push(Line::from(spans));
        }
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn shorten_uri_for_modeline(uri: &str) -> String {
    if let Some(path) = uri.strip_prefix("file://") {
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
            && let Some(rest) = path.strip_prefix(&home)
        {
            return if rest.is_empty() {
                "~".to_string()
            } else {
                format!("~{rest}")
            };
        }
        return path.to_string();
    }
    uri.to_string()
}

fn styled_span_style(
    s: &glyphst_sdk::StyledSpan,
    theme: &Theme,
    fallback_bg: Option<Color>,
) -> Style {
    let mut st = Style::default();
    if let Some(fg) = &s.fg {
        st = st.fg(to_color(theme.resolve(fg)));
    } else {
        st = st.fg(to_color(theme.resolve_core(ThemeToken::FgPrimary)));
    }
    if let Some(bg) = &s.bg {
        st = st.bg(to_color(theme.resolve(bg)));
    } else if let Some(fbg) = fallback_bg {
        st = st.bg(fbg);
    }
    if s.bold {
        st = st.add_modifier(Modifier::BOLD);
    }
    if s.italic {
        st = st.add_modifier(Modifier::ITALIC);
    }
    if s.underline {
        st = st.add_modifier(Modifier::UNDERLINED);
    }
    if s.dim {
        st = st.add_modifier(Modifier::DIM);
    }
    st
}

fn styled_span_to_ratatui(
    s: &glyphst_sdk::StyledSpan,
    theme: &Theme,
    fallback_bg: Option<Color>,
) -> Span<'static> {
    Span::styled(s.text.clone(), styled_span_style(s, theme, fallback_bg))
}

fn is_in_selections(line: usize, col: usize, sels: &[glyphst_sdk::TextSelectionRange]) -> bool {
    for s in sels {
        let after_start = line > s.start_line || (line == s.start_line && col >= s.start_col);
        let before_end = line < s.end_line || (line == s.end_line && col < s.end_col);
        if after_start && before_end {
            return true;
        }
    }
    false
}

fn to_color(spec: ColorSpec) -> Color {
    match spec {
        ColorSpec::Rgb(r, g, b) => Color::Rgb(r, g, b),
        ColorSpec::Reset => Color::Reset,
    }
}

fn truncate_str(s: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max_cols {
        return s.to_string();
    }
    if max_cols == 1 {
        return "…".to_string();
    }
    let budget = max_cols - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > budget {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

fn centered_rect(pct_x: u16, pct_y: u16, area: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - pct_y) / 2),
            Constraint::Percentage(pct_y),
            Constraint::Percentage((100 - pct_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pct_x) / 2),
            Constraint::Percentage(pct_x),
            Constraint::Percentage((100 - pct_x) / 2),
        ])
        .split(vert[1])[1]
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyphst_sdk::{themes, StyledSpan};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn virtual_list_cjk_rows_keep_right_aligned_metadata_visible() {
        let backend = TestBackend::new(40, 3);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = themes::catppuccin_mocha();
        let caps = TerminalCaps::default();
        let rows = vec![
            ListRow::from_elements(
                "r1",
                vec![
                    RowElement::Text(StyledSpan::plain("● 张三  会议纪要与下周架构评审详情汇总超长标题")),
                    RowElement::Spacer,
                    RowElement::Text(StyledSpan::plain(" 14:20")),
                ],
                true,
                false,
            ),
            ListRow::from_elements(
                "r2",
                vec![
                    RowElement::Text(StyledSpan::plain("  Alice Short subject")),
                    RowElement::Spacer,
                    RowElement::Text(StyledSpan::plain(" Nov 28")),
                ],
                false,
                false,
            ),
        ];

        terminal
            .draw(|f| {
                render_virtual_list(
                    f,
                    f.area(),
                    &rows,
                    0,
                    true,
                    "empty",
                    None,
                    None,
                    None,
                    &theme,
                    &caps,
                );
            })
            .unwrap();

        let buf = terminal.backend().buffer();
        let row0: String = (0..40).map(|x| buf[(x, 0)].symbol()).collect();
        let row1: String = (0..40).map(|x| buf[(x, 1)].symbol()).collect();
        assert!(
            row0.ends_with("14:20"),
            "CJK row should keep right-aligned date flush at right edge, got: {row0:?}"
        );
        assert!(
            row1.ends_with("Nov 28"),
            "ASCII row should keep right-aligned date flush at right edge, got: {row1:?}"
        );
    }

    #[test]
    fn top_header_bar_renders_app_pills_tabs_and_status_tray() {
        use glyphst_core::{HeaderAppPill, HeaderBarRenderData, TabSummary};
        use glyphst_sdk::{Badge, ShellChromeConfig, TabId, WindowId};
        use std::collections::HashMap;

        let backend = TestBackend::new(100, 1);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = themes::catppuccin_mocha();
        let caps = TerminalCaps {
            nerd_icons: false,
            ..Default::default()
        };
        let snap = WorkspaceRenderSnapshot {
            header_bar: HeaderBarRenderData {
                apps: vec![
                    HeaderAppPill {
                        id: "files".into(),
                        label: "Files".into(),
                        icon: glyphs::FOLDER,
                        accent: ThemeToken::AccentPrimary,
                        badge: None,
                        active: true,
                    },
                    HeaderAppPill {
                        id: "git".into(),
                        label: "Git".into(),
                        icon: glyphs::GIT,
                        accent: ThemeToken::AccentSecondary,
                        badge: Some(Badge::new("main", ThemeToken::StatusSuccess)),
                        active: false,
                    },
                    HeaderAppPill {
                        id: "tasks".into(),
                        label: "Tasks".into(),
                        icon: glyphs::VIRTUAL,
                        accent: ThemeToken::AccentPrimary,
                        badge: Some(Badge::new("3", ThemeToken::StatusInfo)),
                        active: false,
                    },
                ],
                home_active: false,
                tray_badges: vec![Badge::new("Syncing", ThemeToken::StatusInfo)],
                active_jobs: 0,
                clipboard_summary: None,
                clock_hm: Some("17:45".into()),
            },
            tabs: vec![
                TabSummary {
                    id: TabId(1),
                    index: 0,
                    title: "proj".into(),
                    window_count: 1,
                    active: true,
                },
                TabSummary {
                    id: TabId(2),
                    index: 1,
                    title: "Tasks".into(),
                    window_count: 1,
                    active: false,
                },
            ],
            layout: SplitNode::Leaf(WindowId(1)),
            active_window: WindowId(1),
            zoomed: false,
            windows: HashMap::new(),
            status_bar: StatusBarRenderData {
                mode_label: "FILES".into(),
                mode_token: ThemeToken::AccentPrimary,
                edit_scheme: "modern".into(),
                theme_name: "test".into(),
                active_uri: "file:///tmp".into(),
                active_title: "tmp".into(),
                active_dirty: false,
                active_history_depth: 0,
                status_right: None,
                plugin_badges: vec![],
                clipboard_summary: None,
                buffer_count: 1,
                active_jobs: 0,
                zoomed: false,
                conflict_count: 0,
            },
            minibuffer: MinibufferRenderData::Echo {
                message: None,
                pending_chord: None,
            },
            dock_overlays: vec![],
            overlay: None,
            chrome: ShellChromeConfig::default(),
            terminal_caps: caps.clone(),
            theme: theme.clone(),
        };

        terminal
            .draw(|f| render_top_header_bar(f, f.area(), &snap, &theme, &caps))
            .unwrap();
        let buf = terminal.backend().buffer();
        let line: String = (0..100).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(line.contains("Files"), "missing Files pill: {line:?}");
        assert!(line.contains("Git"), "missing Git pill: {line:?}");
        assert!(line.contains("Tasks"), "missing Tasks pill: {line:?}");
        assert!(line.contains("1: proj"), "missing Tab 1: {line:?}");
        assert!(line.contains("Syncing"), "missing Syncing tray badge: {line:?}");
        assert!(line.ends_with("17:45 "), "clock should sit flush right: {line:?}");
    }

    #[test]
    fn vertico_renders_consult_groups_status_badge_and_detail_highlights_with_scrolling() {
        let backend = TestBackend::new(100, 10);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = themes::catppuccin_mocha();
        let mut meta = RenderFrameMeta::default();

        let rows: Vec<VerticoRow> = (0..8)
            .map(|i| VerticoRow {
                primary: format!("item-{i}"),
                tag: if i < 4 { "buf".into() } else { "file".into() },
                detail: format!("detail match-{i} text"),
                shortcut: None,
                group: Some(if i < 4 { "Buffers".into() } else { "Project".into() }),
                group_highlights: Vec::new(),
                primary_highlights: vec![(0, 4)],
                detail_highlights: vec![(7, 12)],
                active_mark: i == 0,
            })
            .collect();

        let mini = MinibufferRenderData::Vertico {
            title: "Consult Buffer [orderless]".into(),
            status_badge: Some("narrow: Project".into()),
            hint: Some("Ret open · M-o split · C-g cancel".into()),
            editor: EditorRenderData {
                lines: vec!["p match".into()],
                scroll_row: 0,
                scroll_col: 0,
                cursor: (0, 7),
                extra_cursors: vec![],
                cursor_shape: CursorShape::Bar,
                selections: vec![],
                secondary_selection: None,
                highlights: vec![],
                gutter_marks: vec![],
                hints: vec![],
                mode_label: "MODERN".into(),
                mode_token: ThemeToken::ModeNormal,
                single_line: true,
                show_line_numbers: false,
                soft_wrap: false,
                prompt: Some("Switch to: ".into()),
                placeholder: None,
                focused: true,
            },
            rows,
            selected: 6,
            total_count: 8,
            layout: PickerLayout::Bottom,
        };

        terminal
            .draw(|f| render_minibuffer(f, f.area(), &mini, &theme, &mut meta))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("[narrow: Project]"), "missing status badge:\n{screen}");
        assert!(screen.contains("── Project "), "missing Project group header:\n{screen}");
        assert!(screen.contains("▌ item-6"), "selected row item-6 must stay visible:\n{screen}");
        assert!(screen.contains("detail match-6"), "detail text must render:\n{screen}");
    }

    #[test]
    fn text_editor_renders_meow_expand_hints_empty_line_and_grab_selection() {
        use glyphst_sdk::{ExpandHint, TextSelectionRange};

        let backend = TestBackend::new(40, 6);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = themes::catppuccin_mocha();
        let mut meta = RenderFrameMeta::default();

        let ed = EditorRenderData {
            lines: vec![
                "alpha beta".into(),
                String::new(), // empty line with EOL/col-0 hint!
                "gamma delta".into(),
            ],
            scroll_row: 0,
            scroll_col: 0,
            cursor: (0, 5),
            extra_cursors: vec![],
            cursor_shape: CursorShape::Block,
            selections: vec![TextSelectionRange {
                start_line: 0,
                start_col: 0,
                end_line: 0,
                end_col: 5,
            }],
            secondary_selection: Some(TextSelectionRange {
                start_line: 2,
                start_col: 0,
                end_line: 2,
                end_col: 5,
            }),
            highlights: vec![],
            gutter_marks: vec![],
            hints: vec![
                ExpandHint {
                    line: 0,
                    col: 9,
                    label: '1',
                },
                ExpandHint {
                    line: 1,
                    col: 0,
                    label: '2',
                },
                ExpandHint {
                    line: 2,
                    col: 10,
                    label: '3',
                },
            ],
            mode_label: "MEOW:NOR[G]".into(),
            mode_token: ThemeToken::ModeSelect,
            single_line: false,
            show_line_numbers: true,
            soft_wrap: true,
            prompt: None,
            placeholder: None,
            focused: true,
        };

        terminal
            .draw(|f| render_text_editor(f, f.area(), &ed, &theme, &mut meta))
            .unwrap();
        let buf = terminal.backend().buffer();
        let gutter = glyphst_sdk::line_gutter_width(3) as u16;
        let leader_bg = to_color(theme.resolve_core(ThemeToken::ModeLeader));
        let grab_bg = to_color(theme.resolve_core(ThemeToken::BgSelectionInactive));

        // Hint '1' overlays col 9 of line 0 ("alpha bet1") with ModeLeader bg + BOLD
        let c1 = &buf[(gutter + 9, 0)];
        assert_eq!(c1.symbol(), "1");
        assert_eq!(c1.bg, leader_bg);
        assert!(c1.modifier.contains(Modifier::BOLD));

        // Hint '2' renders visibly on empty line 1 at col 0!
        let c2 = &buf[(gutter, 1)];
        assert_eq!(c2.symbol(), "2");
        assert_eq!(c2.bg, leader_bg);

        // Secondary Grab selection ("gamma") on line 2 uses BgSelectionInactive + UNDERLINED
        let cg = &buf[(gutter, 2)];
        assert_eq!(cg.symbol(), "g");
        assert_eq!(cg.bg, grab_bg);
        assert!(cg.modifier.contains(Modifier::UNDERLINED));

        // Hint '3' overlays col 10 of line 2
        let c3 = &buf[(gutter + 10, 2)];
        assert_eq!(c3.symbol(), "3");
        assert_eq!(c3.bg, leader_bg);
    }

    #[test]
    fn vertico_adaptive_renders_left_right_when_landscape_and_top_down_when_portrait() {
        use glyphst_core::HeaderBarRenderData;
        use glyphst_sdk::{BufferId, ShellChromeConfig, StyledSpan, WindowId};
        use std::collections::HashMap;

        let make_snap = |layout: PickerLayout, caps: TerminalCaps| -> WorkspaceRenderSnapshot {
            let mut windows = HashMap::new();
            windows.insert(
                WindowId(1),
                WindowRenderSnapshot {
                    window_id: WindowId(1),
                    buffer_id: BufferId(1),
                    title: "PreviewBuffer".into(),
                    uri: "file:///demo.rs".into(),
                    focused: false,
                    dirty: false,
                    history_depth: 0,
                    mode_label: "EDIT".into(),
                    mode_token: ThemeToken::ModeNormal,
                    status_right: None,
                    plugin_badges: vec![],
                    ui: UiNode::RichText {
                        lines: vec![vec![StyledSpan::plain("PREVIEW_CONTENT_RIGHT_OR_TOP")]],
                        scroll_offset: 0,
                        wrap: false,
                        bg: None,
                        border: None,
                        title: None,
                    },
                },
            );
            WorkspaceRenderSnapshot {
                header_bar: HeaderBarRenderData::default(),
                tabs: vec![],
                layout: SplitNode::Leaf(WindowId(1)),
                active_window: WindowId(1),
                zoomed: false,
                windows,
                status_bar: StatusBarRenderData {
                    mode_label: "EDIT".into(),
                    mode_token: ThemeToken::ModeNormal,
                    edit_scheme: "meow".into(),
                    theme_name: "catppuccin-mocha".into(),
                    active_uri: "file:///demo.rs".into(),
                    active_title: "PreviewBuffer".into(),
                    active_dirty: false,
                    active_history_depth: 0,
                    status_right: None,
                    plugin_badges: vec![],
                    clipboard_summary: None,
                    buffer_count: 1,
                    active_jobs: 0,
                    zoomed: false,
                    conflict_count: 0,
                },
                minibuffer: MinibufferRenderData::Vertico {
                    title: "Consult Line [orderless]".into(),
                    status_badge: None,
                    hint: None,
                    editor: EditorRenderData {
                        lines: vec!["needle".into()],
                        scroll_row: 0,
                        scroll_col: 0,
                        cursor: (0, 6),
                        extra_cursors: vec![],
                        cursor_shape: CursorShape::Bar,
                        selections: vec![],
                        secondary_selection: None,
                        highlights: vec![],
                        gutter_marks: vec![],
                        hints: vec![],
                        mode_label: "MEOW:INS".into(),
                        mode_token: ThemeToken::ModeInsert,
                        single_line: true,
                        show_line_numbers: false,
                        soft_wrap: false,
                        prompt: Some("Line: ".into()),
                        placeholder: None,
                        focused: true,
                    },
                    rows: vec![VerticoRow {
                        primary: "VERTICO_CANDIDATE_ROW".into(),
                        tag: "L1".into(),
                        detail: String::new(),
                        shortcut: None,
                        group: None,
                        group_highlights: vec![],
                        primary_highlights: vec![],
                        detail_highlights: vec![],
                        active_mark: false,
                    }],
                    selected: 0,
                    total_count: 1,
                    layout,
                },
                dock_overlays: vec![],
                overlay: None,
                chrome: ShellChromeConfig {
                    top_bar: TopBarStyle::Hidden,
                    ..Default::default()
                },
                terminal_caps: caps,
                theme: themes::catppuccin_mocha(),
            }
        };

        // 1. Landscape (`120x30`, default 1:2 cell ratio => 120 > 60): Left Vertico + divider + Right Preview!
        let caps = TerminalCaps::default();
        assert_eq!(
            resolve_vertico_dock(PickerLayout::adaptive(), Rect::new(0, 0, 120, 30), &caps),
            ResolvedVerticoDock::Left { width_percent: 50 }
        );
        let snap_land = make_snap(PickerLayout::adaptive(), caps.clone());
        let mut term_land = Terminal::new(TestBackend::new(120, 30)).unwrap();
        term_land
            .draw(|f| {
                render_workspace(f, &snap_land);
            })
            .unwrap();
        let buf_land = term_land.backend().buffer();
        let row_text = |buf: &ratatui::buffer::Buffer, y: u16, x0: u16, x1: u16| -> String {
            (x0..x1).map(|x| buf[(x, y)].symbol()).collect()
        };
        // Candidate appears in left half (cols 0..60) at top rows; preview appears in right half (cols 61..120)!
        let left_top: String = (0..6).map(|y| row_text(buf_land, y, 0, 60)).collect();
        let right_top: String = (0..6).map(|y| row_text(buf_land, y, 61, 120)).collect();
        assert!(left_top.contains("VERTICO_CANDIDATE_ROW"), "left_top={left_top}");
        assert!(right_top.contains("PREVIEW_CONTENT_RIGHT_OR_TOP"), "right_top={right_top}");
        assert_eq!(buf_land[(60, 0)].symbol(), "│");

        // 2. Portrait (`60x40`, default 1:2 cell ratio => 60 <= 80): Top Preview + Bottom Vertico!
        assert_eq!(
            resolve_vertico_dock(PickerLayout::adaptive(), Rect::new(0, 0, 60, 40), &caps),
            ResolvedVerticoDock::BottomSplit { height_percent: 45 }
        );
        let snap_port = make_snap(PickerLayout::adaptive(), caps);
        let mut term_port = Terminal::new(TestBackend::new(60, 40)).unwrap();
        term_port
            .draw(|f| {
                render_workspace(f, &snap_port);
            })
            .unwrap();
        let buf_port = term_port.backend().buffer();
        let top_half: String = (0..20).map(|y| row_text(buf_port, y, 0, 60)).collect();
        let bottom_half: String = (20..40).map(|y| row_text(buf_port, y, 0, 60)).collect();
        assert!(top_half.contains("PREVIEW_CONTENT_RIGHT_OR_TOP"), "top_half={top_half}");
        assert!(!top_half.contains("VERTICO_CANDIDATE_ROW"));
        assert!(bottom_half.contains("VERTICO_CANDIDATE_ROW"), "bottom_half={bottom_half}");

        // 3. Explicit terminal pixel cell size `(10, 22)` flips accurately at true pixel width vs height
        let real_px_caps = TerminalCaps {
            cell_size_px: Some((10, 22)),
            ..Default::default()
        };
        // 70 cols * 10px = 700px <= 40 rows * 22px = 880px -> portrait (BottomSplit)
        assert_eq!(
            resolve_vertico_dock(PickerLayout::adaptive(), Rect::new(0, 0, 70, 40), &real_px_caps),
            ResolvedVerticoDock::BottomSplit { height_percent: 45 }
        );
        // 100 cols * 10px = 1000px > 40 rows * 22px = 880px -> landscape (Left 50%)
        assert_eq!(
            resolve_vertico_dock(PickerLayout::adaptive(), Rect::new(0, 0, 100, 40), &real_px_caps),
            ResolvedVerticoDock::Left { width_percent: 50 }
        );
    }

    #[test]
    fn vertico_grouped_ripgrep_renders_compact_lines_and_left_truncated_highlighted_path() {
        let backend = TestBackend::new(42, 8);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = themes::catppuccin_mocha();
        let mut meta = RenderFrameMeta::default();

        // Long path (> 42 cols) where `"lib.rs"` is at char indices 44..50
        let long_path = "crates/glyphst-plugin-vertico-multiform/src/lib.rs";
        let lib_start = long_path.find("lib.rs").unwrap();
        let rows = vec![
            VerticoRow {
                primary: "57:".into(),
                tag: String::new(),
                detail: "pub struct VerticoMultiformPlugin {".into(),
                shortcut: None,
                group: Some(long_path.into()),
                group_highlights: vec![(lib_start, lib_start + 3)],
                primary_highlights: vec![],
                detail_highlights: vec![(11, 18)],
                active_mark: false,
            },
            VerticoRow {
                primary: "139:".into(),
                tag: String::new(),
                detail: "impl AppPlugin for VerticoMultiform".into(),
                shortcut: None,
                group: Some(long_path.into()),
                group_highlights: vec![(lib_start, lib_start + 3)],
                primary_highlights: vec![],
                detail_highlights: vec![(19, 26)],
                active_mark: false,
            },
            VerticoRow {
                primary: "13:".into(),
                tag: String::new(),
                detail: "use glyphst_plugin_vertico_multiform;".into(),
                shortcut: None,
                group: Some("src/main.rs".into()),
                group_highlights: vec![],
                primary_highlights: vec![],
                detail_highlights: vec![],
                active_mark: false,
            },
        ];

        let mini = MinibufferRenderData::Vertico {
            title: "Consult Ripgrep · files [orderless]".into(),
            status_badge: None,
            hint: None,
            editor: EditorRenderData {
                lines: vec!["#Vertico#lib".into()],
                scroll_row: 0,
                scroll_col: 0,
                cursor: (0, 12),
                extra_cursors: vec![],
                cursor_shape: CursorShape::Bar,
                selections: vec![],
                secondary_selection: None,
                highlights: vec![],
                gutter_marks: vec![],
                hints: vec![],
                mode_label: "MODERN".into(),
                mode_token: ThemeToken::ModeNormal,
                single_line: true,
                show_line_numbers: false,
                soft_wrap: false,
                prompt: Some("Ripgrep: ".into()),
                placeholder: None,
                focused: true,
            },
            rows,
            selected: 0,
            total_count: 3,
            layout: PickerLayout::left(),
        };

        terminal
            .draw(|f| render_minibuffer(f, f.area(), &mini, &theme, &mut meta))
            .unwrap();
        let buf = terminal.backend().buffer();
        let row_str = |y: u16| -> String { (0..42).map(|x| buf[(x, y)].symbol()).collect() };

        // Row 0 keeps `(1/3)` count visible even on narrow 42-col pane
        assert!(row_str(0).contains("(1/3)"), "header={}", row_str(0));
        // Row 2 is left-truncated path header keeping `src/lib.rs` visible and highlighting `lib`
        let hdr = row_str(2);
        assert!(
            hdr.contains("…") && hdr.contains("src/lib.rs"),
            "long path header must left-truncate preserving filename:\n{hdr}"
        );
        let leader = to_color(theme.resolve_core(ThemeToken::ModeLeader));
        let lib_col = hdr
            .chars()
            .collect::<Vec<_>>()
            .windows(3)
            .position(|w| w == ['l', 'i', 'b'])
            .expect("lib must be present in truncated group header") as u16;
        assert_eq!(buf[(lib_col, 2)].fg, leader);
        assert!(buf[(lib_col, 2)].modifier.contains(Modifier::UNDERLINED));

        // Rows 3 & 4 show tight `<line>:  <snippet>` with NO repeated filename and NO 18-col dead padding!
        let r3 = row_str(3);
        let r4 = row_str(4);
        assert!(
            r3.contains("▌ 57:  pub struct Vertico"),
            "row 3 must have compact line number + snippet:\n{r3}"
        );
        assert!(
            r4.contains("  139: impl AppPlugin"),
            "row 4 must align cleanly with compact gap:\n{r4}"
        );
        assert!(!r3.contains("lib.rs") && !r4.contains("lib.rs"));
        // Row 5 is the second file group header
        assert!(row_str(5).contains("── src/main.rs "), "row 5={}", row_str(5));
        assert!(row_str(6).contains("  13:  use glyphst_plugin"), "row 6={}", row_str(6));
    }

    #[test]
    fn transparent_theme_renders_color_reset_surfaces_and_reversed_terminal_cells() {
        use glyphst_core::HeaderBarRenderData;
        use glyphst_sdk::{
            BufferId, ShellChromeConfig, TerminalSpan, WindowId,
        };
        use std::collections::HashMap;
        use std::sync::Arc;

        let term_data = Arc::new(TerminalRenderData {
            cols: 40,
            rows: 4,
            lines: vec![vec![
                TerminalSpan {
                    text: "normal ".into(),
                    fg: None,
                    bg: None,
                    bold: false,
                    italic: false,
                    dim: false,
                    underline: false,
                    strikethrough: false,
                    inverse: false,
                },
                TerminalSpan {
                    text: "INV".into(),
                    fg: None,
                    bg: None,
                    bold: false,
                    italic: false,
                    dim: false,
                    underline: false,
                    strikethrough: false,
                    inverse: true,
                },
            ]],
            cursor: Some((0, 0)),
            cursor_shape: CursorShape::Block,
            scrollback_offset: 0,
            is_alt_screen: false,
            focused: true,
            default_fg: None,
            default_bg: None,
            bg: Some(ThemeToken::BgCanvas.into()),
            border: None,
            title: None,
        });

        let mut windows = HashMap::new();
        windows.insert(
            WindowId(1),
            WindowRenderSnapshot {
                window_id: WindowId(1),
                buffer_id: BufferId(1),
                title: "term".into(),
                uri: "term:///tmp".into(),
                focused: true,
                dirty: false,
                history_depth: 0,
                mode_label: "TERMINAL".into(),
                mode_token: ThemeToken::ModeInsert,
                status_right: None,
                plugin_badges: vec![],
                ui: UiNode::Terminal(term_data),
            },
        );
        let snap = WorkspaceRenderSnapshot {
            header_bar: HeaderBarRenderData::default(),
            tabs: vec![],
            layout: SplitNode::Leaf(WindowId(1)),
            active_window: WindowId(1),
            zoomed: false,
            windows,
            status_bar: StatusBarRenderData {
                mode_label: "TERMINAL".into(),
                mode_token: ThemeToken::ModeInsert,
                edit_scheme: "modern".into(),
                theme_name: "catppuccin-mocha".into(),
                active_uri: "term:///tmp".into(),
                active_title: "term".into(),
                active_dirty: false,
                active_history_depth: 0,
                status_right: None,
                plugin_badges: vec![],
                clipboard_summary: None,
                buffer_count: 1,
                active_jobs: 0,
                zoomed: false,
                conflict_count: 0,
            },
            minibuffer: MinibufferRenderData::Echo {
                message: None,
                pending_chord: None,
            },
            dock_overlays: vec![],
            overlay: None,
            chrome: ShellChromeConfig::default(),
            terminal_caps: TerminalCaps::default(),
            theme: themes::catppuccin_mocha(),
        };

        let mut terminal = Terminal::new(TestBackend::new(40, 10)).unwrap();
        terminal
            .draw(|f| {
                render_workspace(f, &snap);
            })
            .unwrap();
        let buf = terminal.backend().buffer();

        // Top bar (y=0), terminal body (y=1..7), and echo area (y=9) all use `Color::Reset` (transparent!)
        assert_eq!(buf[(35, 0)].bg, Color::Reset, "top header bar must be transparent");
        assert_eq!(buf[(0, 1)].bg, Color::Reset, "terminal body must be transparent");
        assert_eq!(buf[(0, 9)].bg, Color::Reset, "echo area must be transparent");

        // Inverse terminal cell (`INV` at x=7..10, y=1) must use `Modifier::REVERSED` on Reset bg!
        assert_eq!(buf[(7, 1)].symbol(), "I");
        assert_eq!(buf[(7, 1)].bg, Color::Reset);
        assert!(
            buf[(7, 1)].modifier.contains(Modifier::REVERSED),
            "inverse cell on transparent bg must set Modifier::REVERSED"
        );
    }
}
