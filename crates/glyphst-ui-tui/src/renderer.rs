use glyphst_core::{
    AxisSerializable, OverlayRenderData, SplitNode, StatusBarRenderData, WorkspaceRenderSnapshot,
};
use glyphst_sdk::{
    Axis, ColorSpec, CursorShape, EditorRenderData, LayoutSize, ListRow, Theme, ThemeToken,
    TokenRef, UiNode,
};
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

/// Output metadata from rendering one frame (used to update terminal cursor style cleanly).
pub struct RenderFrameMeta {
    pub cursor_shape: Option<CursorShape>,
}

/// Pure, testable renderer translating `WorkspaceRenderSnapshot` (`UiNode` IR + `Theme`) to Ratatui.
pub fn render_workspace(frame: &mut Frame, snap: &WorkspaceRenderSnapshot) -> RenderFrameMeta {
    let area = frame.area();
    let theme = &snap.theme;

    // Fill canvas background
    let canvas_bg = to_color(theme.resolve_core(ThemeToken::BgCanvas));
    frame.render_widget(
        Block::default().style(Style::default().bg(canvas_bg)),
        area,
    );

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(area);

    let mut meta = RenderFrameMeta { cursor_shape: None };
    render_split_node(frame, chunks[0], &snap.layout, snap, &mut meta);
    render_status_bar(frame, chunks[1], &snap.status_bar, theme);

    if let Some(ov) = &snap.overlay {
        render_overlay(frame, chunks[0], ov, theme, &mut meta);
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
        SplitNode::Leaf(pane_id) => {
            if let Some(pane) = snap.panes.get(pane_id) {
                let border_token = if pane.focused {
                    ThemeToken::BorderFocusActive
                } else {
                    ThemeToken::BorderFocusInactive
                };
                let title_token = if pane.focused {
                    ThemeToken::AccentPrimary
                } else {
                    ThemeToken::FgMuted
                };
                let block = Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(to_color(snap.theme.resolve_core(border_token))))
                    .title(Span::styled(
                        format!(" {} ", pane.title),
                        Style::default()
                            .fg(to_color(snap.theme.resolve_core(title_token)))
                            .add_modifier(if pane.focused {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ))
                    .style(Style::default().bg(to_color(snap.theme.resolve_core(ThemeToken::BgPanel))));

                let inner = block.inner(area);
                frame.render_widget(block, area);
                render_ui_node(frame, inner, &pane.ui, &snap.theme, meta);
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

fn render_ui_node(
    frame: &mut Frame,
    area: Rect,
    node: &UiNode,
    theme: &Theme,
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
            ..
        } => {
            let mut inner = area;
            if border.is_some() || title.is_some() || bg.is_some() {
                let mut block = Block::default();
                if let Some(bg_tok) = bg {
                    block = block.style(Style::default().bg(to_color(theme.resolve(bg_tok))));
                }
                if let Some(b_tok) = border {
                    block = block
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(to_color(theme.resolve(b_tok))));
                }
                if let Some(t) = title {
                    block = block.title(Span::styled(
                        format!(" {t} "),
                        Style::default().fg(to_color(theme.resolve_core(ThemeToken::FgSecondary))),
                    ));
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
                render_ui_node(frame, *slot, &child.node, theme, meta);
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
            let constraints: Vec<Constraint> = ratios
                .iter()
                .map(|&r| Constraint::Percentage(r))
                .collect();
            let slots = Layout::default()
                .direction(dir)
                .constraints(constraints)
                .split(area);
            for (slot, child) in slots.iter().zip(children.iter()) {
                render_ui_node(frame, *slot, child, theme, meta);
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
                            .map(|s| {
                                let mut st = Style::default();
                                if let Some(fg) = &s.fg {
                                    st = st.fg(to_color(theme.resolve(fg)));
                                } else {
                                    st = st.fg(to_color(theme.resolve_core(ThemeToken::FgPrimary)));
                                }
                                if let Some(bg) = &s.bg {
                                    st = st.bg(to_color(theme.resolve(bg)));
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
                                Span::styled(s.text.clone(), st)
                            })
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
    }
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
) {
    let mut block = Block::default();
    if let Some(bg_tok) = bg {
        block = block.style(Style::default().bg(to_color(theme.resolve(bg_tok))));
    }
    if let Some(b_tok) = border {
        block = block
            .borders(Borders::ALL)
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
    let default_fg = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let muted_fg = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let warn_fg = to_color(theme.resolve_core(ThemeToken::StatusWarning));

    let height = inner.height as usize;
    let width = inner.width as usize;
    let mut lines = Vec::with_capacity(height);

    for row in items.iter().skip(scroll_offset).take(height) {
        let row_bg = if row.selected { Some(sel_bg) } else { None };
        let base_fg = row
            .fg
            .as_ref()
            .map(|t| to_color(theme.resolve(t)))
            .unwrap_or(default_fg);

        let mut spans: Vec<Span> = Vec::new();
        let mark_str = if row.marked { "▌" } else { " " };
        let mut mark_st = Style::default().fg(if row.marked { warn_fg } else { muted_fg });
        if let Some(bgc) = row_bg {
            mark_st = mark_st.bg(bgc);
        }
        spans.push(Span::styled(mark_str, mark_st));

        let mut used = 1usize;
        if let Some(icon) = &row.icon {
            let txt = format!("{icon} ");
            used += txt.chars().count();
            let mut st = Style::default().fg(base_fg);
            if let Some(bgc) = row_bg {
                st = st.bg(bgc);
            }
            spans.push(Span::styled(txt, st));
        }

        // Compute right-aligned badges + secondary column width
        let mut right_len = 0usize;
        for b in &row.badges {
            right_len += b.text.chars().count() + 1;
        }
        if let Some(sec) = &row.secondary {
            right_len += sec.chars().count() + 1;
        }

        let max_primary = width.saturating_sub(used + right_len + 1);
        let primary_disp = truncate_str(&row.primary, max_primary);
        let primary_len = primary_disp.chars().count();
        used += primary_len;

        let mut p_style = Style::default().fg(base_fg);
        if row.selected && active {
            p_style = p_style.add_modifier(Modifier::BOLD);
        }
        if let Some(bgc) = row_bg {
            p_style = p_style.bg(bgc);
        }
        spans.push(Span::styled(primary_disp, p_style));

        let pad = width.saturating_sub(used + right_len);
        if pad > 0 {
            let mut pad_st = Style::default();
            if let Some(bgc) = row_bg {
                pad_st = pad_st.bg(bgc);
            }
            spans.push(Span::styled(" ".repeat(pad), pad_st));
        }

        for b in &row.badges {
            let mut st = Style::default()
                .fg(to_color(theme.resolve(&b.token)))
                .add_modifier(Modifier::BOLD);
            if let Some(bgc) = row_bg {
                st = st.bg(bgc);
            }
            spans.push(Span::styled(format!("{} ", b.text), st));
        }

        if let Some(sec) = &row.secondary {
            let mut st = Style::default().fg(muted_fg);
            if let Some(bgc) = row_bg {
                st = st.bg(bgc);
            }
            spans.push(Span::styled(format!("{sec} "), st));
        }

        lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(lines), inner);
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
            let num_str = format!("{:>width$} ", line_idx + 1, width = (gutter_w as usize).saturating_sub(1));
            let is_cur_line = line_idx == ed.cursor.0;
            spans.push(Span::styled(
                num_str,
                Style::default()
                    .fg(if is_cur_line { accent } else { muted })
                    .bg(bg),
            ));
        } else if let Some(ref prompt) = ed.prompt
            && screen_row == 0 {
                spans.push(Span::styled(
                    prompt.clone(),
                    Style::default()
                        .fg(accent)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }

        let line_text = &ed.lines[line_idx];
        if line_text.is_empty() && ed.single_line && line_idx == 0
            && let Some(ref ph) = ed.placeholder {
                spans.push(Span::styled(
                    truncate_str(ph, text_width),
                    Style::default().fg(muted).bg(bg).add_modifier(Modifier::ITALIC),
                ));
                rendered.push(Line::from(spans));
                continue;
            }

        let chars: Vec<char> = line_text.chars().collect();
        let line_highlights = ed.highlights.get(line_idx);

        // Render visible slice char-by-char coalesced into styled runs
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
) {
    let bg = to_color(theme.resolve_core(ThemeToken::BgStatusBar));
    let on_accent = to_color(theme.resolve_core(ThemeToken::FgOnAccent));
    let mode_bg = to_color(theme.resolve_core(bar.mode_token));
    let fg_primary = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let fg_muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let accent = to_color(theme.resolve_core(ThemeToken::AccentSecondary));
    let err_fg = to_color(theme.resolve_core(ThemeToken::StatusError));
    let ok_fg = to_color(theme.resolve_core(ThemeToken::StatusSuccess));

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
        Span::styled("│ ", Style::default().fg(fg_muted).bg(bg)),
        Span::styled(bar.active_uri.clone(), Style::default().fg(fg_primary).bg(bg)),
    ];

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
            format!("  ⚠ {} keymap conflict(s)", bar.conflict_count),
            Style::default().fg(err_fg).bg(bg),
        ));
    }

    spans.push(Span::styled(
        format!("   [{} | ? keys | : cmd | Alt-h/l panes]", bar.theme_name),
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
    meta: &mut RenderFrameMeta,
) {
    let bg = to_color(theme.resolve_core(ThemeToken::BgElevated));
    let border = to_color(theme.resolve_core(ThemeToken::AccentPrimary));
    let fg = to_color(theme.resolve_core(ThemeToken::FgPrimary));
    let muted = to_color(theme.resolve_core(ThemeToken::FgMuted));
    let sel_bg = to_color(theme.resolve_core(ThemeToken::BgSelection));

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
                            format!(" {:<26}", id),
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
        OverlayRenderData::KeyInspector {
            context_summary,
            rows,
            scroll,
        } => {
            let popup = centered_rect(82, 75, area);
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border))
                .title(format!(" Key Inspector [ {context_summary} ] (j/k scroll, q/Esc close) "))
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
                                .fg(to_color(theme.resolve_core(ThemeToken::ModeLeader)))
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
        OverlayRenderData::WhichKey { prefix, hints } => {
            let h = (hints.len() as u16 + 2).min(area.height / 2).max(3);
            let w = 48u16.min(area.width);
            let popup = Rect {
                x: area.x + area.width.saturating_sub(w + 1),
                y: area.y + area.height.saturating_sub(h),
                width: w,
                height: h,
            };
            frame.render_widget(Clear, popup);
            let block = Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(to_color(theme.resolve_core(ThemeToken::ModeLeader))))
                .title(format!(" {prefix} ... "))
                .style(Style::default().bg(bg));
            let inner = block.inner(popup);
            frame.render_widget(block, popup);

            let lines: Vec<Line> = hints
                .iter()
                .take(inner.height as usize)
                .map(|(k, desc)| {
                    Line::from(vec![
                        Span::styled(
                            format!(" {:<6}", k),
                            Style::default()
                                .fg(to_color(theme.resolve_core(ThemeToken::ModeLeader)))
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(" -> ", Style::default().fg(muted).bg(bg)),
                        Span::styled(desc.clone(), Style::default().fg(fg).bg(bg)),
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
                    let st_color = if f.enabled {
                        to_color(theme.resolve_core(ThemeToken::StatusSuccess))
                    } else {
                        fg
                    };
                    lines.push(Line::from(vec![
                        Span::styled(format!("  {}  ", f.key), Style::default().fg(border).add_modifier(Modifier::BOLD)),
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
                    Span::styled(format!("  {}  ", a.key), Style::default().fg(border).add_modifier(Modifier::BOLD)),
                    Span::styled(a.description.clone(), Style::default().fg(fg)),
                ]));
            }
            frame.render_widget(Paragraph::new(lines), inner);
        }
    }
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
