use glyphst_core::{
    AxisSerializable, OverlayRenderData, SplitNode, StatusBarRenderData, WindowRenderSnapshot,
    WorkspaceRenderSnapshot,
};
use glyphst_sdk::{
    glyphs, Axis, ColorSpec, CursorShape, EditorRenderData, GridCell, JobStatus, LayoutSize,
    ListRow, RowElement, TerminalCaps, Theme, ThemeToken, TokenRef, UiNode,
};
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

/// Output metadata from rendering one frame (used to update terminal cursor style cleanly).
pub struct RenderFrameMeta {
    pub cursor_shape: Option<CursorShape>,
}

/// Pure, testable renderer translating `WorkspaceRenderSnapshot` (`UiNode` IR + `Theme`) to Ratatui.
pub fn render_workspace(frame: &mut Frame, snap: &WorkspaceRenderSnapshot) -> RenderFrameMeta {
    let area = frame.area();
    let theme = &snap.theme;

    let canvas_bg = to_color(theme.resolve_core(ThemeToken::BgCanvas));
    frame.render_widget(Block::default().style(Style::default().bg(canvas_bg)), area);

    // Reserve full-width bottom slots for plugin DockOverlays (e.g., Emacs-style WhichKeyPlugin!)
    // and optional Global Status Bar.
    let dock_total_h: u16 = snap
        .dock_overlays
        .iter()
        .map(|d| d.height)
        .sum::<u16>()
        .min(area.height / 2);
    let status_h: u16 = if snap.chrome.show_global_status_bar { 1 } else { 0 };

    let mut constraints = vec![Constraint::Min(3)];
    if dock_total_h > 0 {
        constraints.push(Constraint::Length(dock_total_h));
    }
    if status_h > 0 {
        constraints.push(Constraint::Length(status_h));
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let main_area = chunks[0];
    let mut meta = RenderFrameMeta { cursor_shape: None };
    render_split_node(frame, main_area, &snap.layout, snap, &mut meta);

    let mut next_chunk = 1usize;
    if dock_total_h > 0 {
        let dock_area = chunks[next_chunk];
        next_chunk += 1;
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
            render_ui_node(frame, *slot, &dock.node, theme, &snap.terminal_caps, &mut meta);
        }
    }

    if status_h > 0 {
        render_status_bar(
            frame,
            chunks[next_chunk],
            &snap.status_bar,
            theme,
            &snap.terminal_caps,
        );
    }

    if let Some(ov) = &snap.overlay {
        render_overlay(frame, main_area, ov, theme, &snap.terminal_caps, &mut meta);
    }

    meta
}

fn render_split_node(
    frame: &mut Frame,
    area: Rect,
    node: &SplitNode,
    snap: &WorkspaceRenderSnapshot,
    meta: &mut RenderFrameMeta,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    match node {
        SplitNode::Leaf(win_id) => {
            if let Some(win) = snap.windows.get(win_id) {
                render_window_frame(frame, area, win, snap, meta);
            }
        }
        SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let dir = match axis {
                AxisSerializable::Horizontal => Direction::Horizontal,
                AxisSerializable::Vertical => Direction::Vertical,
            };
            let r1 = (*ratio).clamp(10, 90);
            let parts = Layout::default()
                .direction(dir)
                .constraints([Constraint::Percentage(r1), Constraint::Percentage(100 - r1)])
                .split(area);
            render_split_node(frame, parts[0], first, snap, meta);
            render_split_node(frame, parts[1], second, snap, meta);
        }
    }
}

fn render_window_frame(
    frame: &mut Frame,
    area: Rect,
    win: &WindowRenderSnapshot,
    snap: &WorkspaceRenderSnapshot,
    meta: &mut RenderFrameMeta,
) {
    let theme = &snap.theme;
    let caps = &snap.terminal_caps;

    if snap.chrome.show_window_borders {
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
            .title_top(Line::from(vec![
                Span::styled(
                    format!(" {}{}{} ", win.title, stack_hint, zoom_hint),
                    Style::default()
                        .fg(to_color(theme.resolve_core(title_token)))
                        .add_modifier(if win.focused {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
            ]))
            .style(Style::default().bg(to_color(theme.resolve_core(ThemeToken::BgPanel))));

        // Optional per-window mode line embedded directly onto the pane border!
        if snap.chrome.show_window_mode_line {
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
        render_ui_node(frame, inner, &win.ui, theme, caps, meta);
    } else if snap.chrome.show_window_mode_line && area.height > 1 {
        // Borderless mode with optional 1-row per-pane mode strip (Emacs window modeline style)
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(area);
        render_ui_node(frame, split[0], &win.ui, theme, caps, meta);

        let bg = to_color(theme.resolve_core(ThemeToken::BgHeader));
        let mode_bg = to_color(theme.resolve_core(win.mode_token));
        let on_accent = to_color(theme.resolve_core(ThemeToken::FgOnAccent));
        let fg = to_color(theme.resolve_core(if win.focused {
            ThemeToken::FgPrimary
        } else {
            ThemeToken::FgMuted
        }));
        let mut spans = vec![
            Span::styled(
                format!(" {} ", win.mode_label),
                Style::default()
                    .fg(on_accent)
                    .bg(mode_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {} ", win.title), Style::default().fg(fg).bg(bg)),
        ];
        if let Some(ref right) = win.status_right {
            spans.push(Span::styled(
                format!(" │ {right}"),
                Style::default()
                    .fg(to_color(theme.resolve_core(ThemeToken::FgMuted)))
                    .bg(bg),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
            split[1],
        );
    } else {
        render_ui_node(frame, area, &win.ui, theme, caps, meta);
    }
}

fn render_ui_node(
    frame: &mut Frame,
    area: Rect,
    node: &UiNode,
    theme: &Theme,
    caps: &TerminalCaps,
    meta: &mut RenderFrameMeta,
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
                render_ui_node(frame, *slot, &child.node, theme, caps, meta);
            }
        }
        UiNode::Split {
            axis,
            ratios,
            children,
        } => {
            let dir = match axis {
                Axis::Horizontal => Direction::Horizontal,
                Axis::Vertical => Direction::Vertical,
            };
            let constraints: Vec<Constraint> =
                ratios.iter().map(|&r| Constraint::Percentage(r)).collect();
            let slots = Layout::default()
                .direction(dir)
                .constraints(constraints)
                .split(area);
            for (slot, child) in slots.iter().zip(children.iter()) {
                render_ui_node(frame, *slot, child, theme, caps, meta);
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
            render_text_editor(frame, area, ed, theme, meta);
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
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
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

    let height = inner.height as usize;
    let width = inner.width as usize;
    let mut lines = Vec::with_capacity(height);

    for row in items.iter().skip(scroll_offset).take(height) {
        let row_bg = if row.selected { Some(sel_bg) } else { None };
        let bold_sel = row.selected && active;

        // Partition RowElements around `RowElement::Spacer` into left-aligned and right-aligned runs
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
        let mark_str = if row.marked { "▌" } else { " " };
        let mut mark_st = Style::default().fg(if row.marked { warn_fg } else { muted_fg });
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
    max_chars: usize,
    out: &mut Vec<Span>,
    len: &mut usize,
) {
    if max_chars == 0 {
        return;
    }
    match elem {
        RowElement::Text(s) => {
            let txt = truncate_str(&s.text, max_chars);
            *len += txt.chars().count();
            let mut st = styled_span_style(s, theme, row_bg);
            if bold_sel {
                st = st.add_modifier(Modifier::BOLD);
            }
            out.push(Span::styled(txt, st));
        }
        RowElement::Icon { glyph, fg } => {
            let txt = format!("{} ", glyph.resolve(caps.nerd_icons));
            let c = txt.chars().count();
            if c <= max_chars {
                *len += c;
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
            let c = txt.chars().count();
            if c <= max_chars {
                *len += c;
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
            // TUI fallback for future GUI image/thumbnail elements
            let txt = truncate_str(&format!("[{fallback}] "), max_chars);
            *len += txt.chars().count();
            let mut st = Style::default().fg(to_color(theme.resolve_core(ThemeToken::SyntaxEmphasis)));
            if let Some(bgc) = row_bg {
                st = st.bg(bgc);
            }
            out.push(Span::styled(txt, st));
        }
        RowElement::ProgressBar { ratio, width, fg } => {
            let w = (*width as usize).min(max_chars.saturating_sub(1)).max(3);
            let filled = ((ratio.clamp(0.0, 1.0)) * (w as f32)).round() as usize;
            let bar = format!(
                "{}{} ",
                "█".repeat(filled.min(w)),
                "░".repeat(w.saturating_sub(filled))
            );
            *len += bar.chars().count();
            let mut st = Style::default().fg(to_color(theme.resolve_core(*fg)));
            if let Some(bgc) = row_bg {
                st = st.bg(bgc);
            }
            out.push(Span::styled(bar, st));
        }
        RowElement::Spacer => {}
    }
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
        ThemeToken::BgElevated
    } else {
        ThemeToken::BgPanel
    }));
    let fg = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let sel_bg = to_color(theme.resolve_core(ThemeToken::BgSelection));
    let accent = to_color(theme.resolve_core(ThemeToken::AccentPrimary));

    frame.render_widget(Block::default().style(Style::default().bg(bg)), area);

    let gutter_w: u16 = if ed.show_line_numbers && !ed.single_line {
        let digits = ed.lines.len().max(1).to_string().len();
        (digits + 2) as u16
    } else if let Some(ref prompt) = ed.prompt {
        prompt.chars().count() as u16
    } else {
        0
    };

    let visible_rows = area.height as usize;
    let text_width = area.width.saturating_sub(gutter_w) as usize;
    let mut rendered = Vec::with_capacity(visible_rows);

    for screen_row in 0..visible_rows {
        let line_idx = ed.scroll_row + screen_row;
        if line_idx >= ed.lines.len() {
            if !ed.single_line {
                rendered.push(Line::from(Span::styled("~", Style::default().fg(muted).bg(bg))));
            }
            continue;
        }

        let mut spans = Vec::new();
        if ed.show_line_numbers && !ed.single_line {
            let num_str = format!(
                "{:>width$} ",
                line_idx + 1,
                width = (gutter_w as usize).saturating_sub(1)
            );
            let is_cur_line = line_idx == ed.cursor.0;
            spans.push(Span::styled(
                num_str,
                Style::default()
                    .fg(if is_cur_line { accent } else { muted })
                    .bg(bg),
            ));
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
        let line_highlights = ed.highlights.get(line_idx);

        let start_col = ed.scroll_col;
        let end_col = (start_col + text_width).min(chars.len());
        let mut run_text = String::new();
        let mut run_style: Option<Style> = None;

        for (col, &ch) in chars.iter().enumerate().take(end_col).skip(start_col) {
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
            let is_extra_cursor = ed.extra_cursors.contains(&(line_idx, col));
            let ch_bg = if is_extra_cursor {
                accent
            } else if in_sel {
                sel_bg
            } else {
                bg
            };
            let st = Style::default()
                .fg(if is_extra_cursor {
                    to_color(theme.resolve_core(ThemeToken::FgOnAccent))
                } else {
                    ch_fg
                })
                .bg(ch_bg);

            if run_style == Some(st) {
                run_text.push(ch);
            } else {
                if let Some(prev) = run_style.take() {
                    spans.push(Span::styled(std::mem::take(&mut run_text), prev));
                }
                run_text.push(ch);
                run_style = Some(st);
            }
        }
        if let Some(prev) = run_style {
            spans.push(Span::styled(run_text, prev));
        }

        rendered.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(rendered), area);

    if ed.focused {
        let (cl, cc) = ed.cursor;
        if cl >= ed.scroll_row && cl < ed.scroll_row + visible_rows && cc >= ed.scroll_col {
            let screen_y = area.y + (cl - ed.scroll_row) as u16;
            let screen_x = area.x + gutter_w + (cc - ed.scroll_col) as u16;
            if screen_x < area.x + area.width && screen_y < area.y + area.height {
                frame.set_cursor_position(Position::new(screen_x, screen_y));
                meta.cursor_shape = Some(ed.cursor_shape);
            }
        }
    }
}

fn render_status_bar(
    frame: &mut Frame,
    area: Rect,
    bar: &StatusBarRenderData,
    theme: &Theme,
    caps: &TerminalCaps,
) {
    let bg = to_color(theme.resolve_core(ThemeToken::BgStatusBar));
    let on_accent = to_color(theme.resolve_core(ThemeToken::FgOnAccent));
    let mode_bg = to_color(theme.resolve_core(bar.mode_token));
    let fg_primary = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let fg_muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let accent = to_color(theme.resolve_core(ThemeToken::AccentSecondary));
    let err_fg = to_color(theme.resolve_core(ThemeToken::StatusError));
    let ok_fg = to_color(theme.resolve_core(ThemeToken::StatusSuccess));
    let warn_fg = to_color(theme.resolve_core(ThemeToken::StatusWarning));

    let mut spans = vec![
        Span::styled(
            format!(" {} ", bar.mode_label),
            Style::default()
                .fg(on_accent)
                .bg(mode_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {} ", bar.edit_scheme),
            Style::default().fg(accent).bg(bg),
        ),
        Span::styled(
            format!(
                " {} {} ",
                glyphs::BUFFER.resolve(caps.nerd_icons),
                bar.buffer_count
            ),
            Style::default().fg(fg_muted).bg(bg),
        ),
        Span::styled("│ ", Style::default().fg(fg_muted).bg(bg)),
        Span::styled(bar.active_uri.clone(), Style::default().fg(fg_primary).bg(bg)),
    ];

    if bar.active_jobs > 0 {
        spans.push(Span::styled(
            format!(
                "  {} {} job(s)",
                glyphs::JOB_RUNNING.resolve(caps.nerd_icons),
                bar.active_jobs
            ),
            Style::default()
                .fg(warn_fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if let Some(ref hud) = bar.pending_hud {
        spans.push(Span::styled(
            format!("  [{hud}]"),
            Style::default()
                .fg(to_color(theme.resolve_core(ThemeToken::ModeLeader)))
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if let Some((ref msg, is_err)) = bar.message {
        spans.push(Span::styled(
            format!("  {msg}"),
            Style::default()
                .fg(if is_err { err_fg } else { ok_fg })
                .bg(bg),
        ));
    }

    if bar.conflict_count > 0 {
        spans.push(Span::styled(
            format!("  ⚠ {} conflict(s)", bar.conflict_count),
            Style::default().fg(err_fg).bg(bg),
        ));
    }

    spans.push(Span::styled(
        format!(
            "   [{} | Alt-b bufs | Alt-[ back | m menu | F1/? keys]",
            bar.theme_name
        ),
        Style::default().fg(fg_muted).bg(bg),
    ));

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
        area,
    );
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
        OverlayRenderData::CommandPalette {
            editor,
            items,
            selected,
        } => {
            let popup = centered_rect(72, 60, area);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .title(" Command Palette (Esc close, Enter run) ")
                .style(Style::default().bg(bg));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(1)])
                .split(inner);

            render_text_editor(frame, parts[0], editor, theme, meta);

            let lines: Vec<Line> = items
                .iter()
                .enumerate()
                .take(parts[1].height as usize)
                .map(|(i, (id, desc, cat))| {
                    let row_bg = if i == *selected { sel_bg } else { bg };
                    Line::from(vec![
                        Span::styled(
                            format!(" {:<28}", id),
                            Style::default()
                                .fg(border)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("[{cat:<6}] "), Style::default().fg(muted).bg(row_bg)),
                        Span::styled(desc.clone(), Style::default().fg(fg).bg(row_bg)),
                    ])
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), parts[1]);
        }
        OverlayRenderData::BufferSwitcher {
            editor,
            buffers,
            selected,
        } => {
            let popup = centered_rect(76, 55, area);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .title(format!(
                    " {} Buffers (Enter switch, Ctrl-k kill, Esc close) ",
                    glyphs::BUFFER.resolve(caps.nerd_icons)
                ))
                .style(Style::default().bg(bg));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let parts = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(1)])
                .split(inner);
            render_text_editor(frame, parts[0], editor, theme, meta);

            let lines: Vec<Line> = buffers
                .iter()
                .enumerate()
                .take(parts[1].height as usize)
                .map(|(i, b)| {
                    let row_bg = if i == *selected { sel_bg } else { bg };
                    let active_mark = if b.active_in_focused_window { "*" } else { " " };
                    let dirty = if b.dirty { " [mod]" } else { "" };
                    Line::from(vec![
                        Span::styled(
                            format!(" {active_mark} #{:<2} ", b.id.0),
                            Style::default().fg(leader).bg(row_bg),
                        ),
                        Span::styled(
                            format!("[{:<6}] ", b.view_type),
                            Style::default().fg(border).bg(row_bg),
                        ),
                        Span::styled(
                            format!("{}{dirty}  ", b.title),
                            Style::default()
                                .fg(fg)
                                .bg(row_bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(b.uri.to_string(), Style::default().fg(muted).bg(row_bg)),
                    ])
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), parts[1]);
        }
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
            for (idx, item) in spec.items.iter().enumerate() {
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
            frame.render_widget(Paragraph::new(lines), inner);
        }
        OverlayRenderData::JobManager { jobs, selected } => {
            let popup = centered_rect(78, 55, area);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .title(format!(
                    " {} Background Jobs (c cancel, C clear finished, q/Esc close) ",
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

            let lines: Vec<Line> = jobs
                .iter()
                .enumerate()
                .take(inner.height as usize)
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
                            format!("[{:<4}] ", j.category),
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
        OverlayRenderData::KeyInspector {
            context_summary,
            rows,
            scroll,
        } => {
            let popup = centered_rect(84, 75, area);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .title(format!(
                    " Key Inspector [ {context_summary} ] (j/k scroll, q/Esc close) "
                ))
                .style(Style::default().bg(bg));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let lines: Vec<Line> = rows
                .iter()
                .skip(*scroll)
                .take(inner.height as usize)
                .map(|(chord, act, src, ctx)| {
                    Line::from(vec![
                        Span::styled(
                            format!(" {:<16}", chord),
                            Style::default()
                                .fg(leader)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("{:<28}", act), Style::default().fg(fg).bg(bg)),
                        Span::styled(format!("[{src:<10}] "), Style::default().fg(border).bg(bg)),
                        Span::styled(ctx.clone(), Style::default().fg(muted).bg(bg)),
                    ])
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), inner);
        }
        OverlayRenderData::Transient(spec) => {
            let popup = centered_rect(65, 45, area);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .title(format!(" {} (Esc/q cancel) ", spec.title))
                .style(Style::default().bg(bg));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let mut lines = Vec::new();
            if !spec.flags.is_empty() {
                lines.push(Line::from(Span::styled(
                    " Flags:",
                    Style::default().fg(muted).add_modifier(Modifier::BOLD),
                )));
                for f in &spec.flags {
                    let st_color = if f.enabled { ok } else { fg };
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("  {}  ", f.key),
                            Style::default().fg(border).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("{:<16}", f.flag), Style::default().fg(st_color)),
                        Span::styled(f.description.clone(), Style::default().fg(muted)),
                    ]));
                }
            }
            lines.push(Line::from(Span::styled(
                " Actions:",
                Style::default().fg(muted).add_modifier(Modifier::BOLD),
            )));
            for a in &spec.actions {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {}  ", a.key),
                        Style::default().fg(border).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(a.description.clone(), Style::default().fg(fg)),
                ]));
            }
            frame.render_widget(Paragraph::new(lines), inner);
        }
    }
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

fn truncate_str(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else if max_chars == 1 {
        "…".to_string()
    } else {
        let mut out: String = s.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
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
