use std::path::Path;
use std::time::Instant;

use ansi_to_tui::IntoText;
use chrono::{DateTime, Utc};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::detector::parsers::strip_ansi_lines;
use crate::model::{AgentState, DetectionSource, HostHealth, TrackedPane};
use crate::supervisor::HostInfo;
use crate::ui::app::{AppState, DragState, FilterMode, InputMode, TextPos};
use crate::ui::theme::{adapt_preview_colors, Theme};

#[derive(Debug, Clone)]
pub struct WrappedPreview {
    pub lines: Vec<Line<'static>>,
    pub plain_lines: Vec<String>,
    pub soft_wrapped: Vec<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedComposer {
    pub visual_lines: Vec<String>,
    pub cursor_visual_row: usize,
    pub cursor_visual_col: usize,
}

pub fn draw(frame: &mut Frame, state: &mut AppState, now: Instant) {
    let area = frame.area();
    if area.width < 4 || area.height < 4 {
        return;
    }

    let theme = Theme::from_name(state.theme_name);
    if theme.bg != Color::Reset {
        frame.render_widget(
            Block::default().style(Style::default().bg(theme.bg).fg(theme.text)),
            area,
        );
    }

    let bottom_height = if state.mode == InputMode::Compose {
        let inner_width = area.width.saturating_sub(2) as usize;
        let wrapped = wrap_composer_lines(
            &state.composer_lines,
            inner_width,
            state.composer_row,
            state.composer_col,
        );
        let text_rows = wrapped.visual_lines.len().clamp(3, 7) as u16;
        let attachment_rows = u16::from(!state.composer_attachments.is_empty());
        let desired_outer = text_rows + attachment_rows + 2;
        let max_composer_outer = area.height.saturating_sub(2 + 5).max(3);
        desired_outer.min(max_composer_outer)
    } else if state.mode == InputMode::QuickAction {
        4.min(area.height.saturating_sub(5).max(3))
    } else {
        1
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(bottom_height),
        ])
        .split(area);

    render_top_bar(frame, state, chunks[0], &theme);
    render_main_split(frame, state, chunks[1], &theme);

    match state.mode {
        InputMode::Compose => render_composer(frame, state, chunks[2], &theme),
        InputMode::QuickAction => render_quick_action_bar(frame, state, chunks[2], now, &theme),
        InputMode::Browse | InputMode::Help => {
            render_bottom_bar(frame, state, chunks[2], now, &theme)
        }
    }

    if state.mode == InputMode::Help {
        render_help_modal(frame, area, &theme);
    }
}

fn render_top_bar(frame: &mut Frame, state: &AppState, area: Rect, theme: &Theme) {
    let bg_style = Style::default().bg(theme.header_bg).fg(theme.text);
    frame.render_widget(Block::default().style(bg_style), area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(area);

    // Line 1: Brand + host health pills.
    let mut host_spans = vec![
        Span::styled(
            " atm ",
            Style::default()
                .bg(theme.accent)
                .fg(theme.badge_fg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", bg_style),
    ];

    if state.snapshot.hosts.is_empty() {
        host_spans.push(Span::styled(
            "connecting...",
            Style::default().fg(theme.muted).bg(theme.header_bg),
        ));
    } else {
        for (idx, host) in state.snapshot.hosts.iter().enumerate() {
            if idx > 0 {
                host_spans.push(Span::styled("  ", bg_style));
            }
            host_spans.extend(host_pill_spans(host, theme));
        }
    }

    frame.render_widget(
        Paragraph::new(Line::from(host_spans)).style(bg_style),
        rows[0],
    );

    // Line 2: Attention counts + theme/filter/sort indicator.
    let counts = state.state_counts();
    let left_spans = vec![
        Span::styled(
            " WAIT: ",
            Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            counts.waiting.to_string(),
            Style::default().fg(if counts.waiting > 0 {
                theme.wait
            } else {
                theme.muted
            }),
        ),
        Span::styled(
            "  ERR: ",
            Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            counts.error.to_string(),
            Style::default().fg(if counts.error > 0 {
                theme.err
            } else {
                theme.muted
            }),
        ),
        Span::styled(
            "  DONE: ",
            Style::default().fg(theme.done).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            counts.done.to_string(),
            Style::default().fg(if counts.done > 0 {
                theme.done
            } else {
                theme.muted
            }),
        ),
        Span::styled("  WORK: ", Style::default().fg(theme.work)),
        Span::styled(
            counts.working.to_string(),
            Style::default().fg(if counts.working > 0 {
                theme.work
            } else {
                theme.muted
            }),
        ),
        Span::styled("  IDLE: ", Style::default().fg(theme.idle)),
        Span::styled(counts.idle.to_string(), Style::default().fg(theme.muted)),
    ];

    let filter_sort_text = format!(
        "theme: {} | filter: {} | sort: {} ",
        state.theme_name.as_str(),
        state.filter.label(),
        state.sort.label()
    );
    let mut right_spans = Vec::new();
    let mut right_width = filter_sort_text.width();
    if !state.mouse_capture_enabled {
        let mouse_badge = "[mouse:off]";
        let sep = " | ";
        right_width += mouse_badge.width() + sep.width();
        right_spans.push(Span::styled(
            mouse_badge,
            Style::default()
                .fg(theme.wait)
                .bg(theme.header_bg)
                .add_modifier(Modifier::BOLD),
        ));
        right_spans.push(Span::styled(
            sep,
            Style::default().fg(theme.muted).bg(theme.header_bg),
        ));
    }
    right_spans.push(Span::styled(
        filter_sort_text,
        Style::default().fg(theme.muted).bg(theme.header_bg),
    ));
    let right_width = right_width.min(u16::MAX as usize) as u16;

    let line2_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(10),
            Constraint::Length(right_width.min(rows[1].width)),
        ])
        .split(rows[1]);

    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(bg_style),
        line2_chunks[0],
    );
    frame.render_widget(
        Paragraph::new(Line::from(right_spans))
            .alignment(Alignment::Right)
            .style(bg_style),
        line2_chunks[1],
    );
}

fn host_pill_spans(host: &HostInfo, theme: &Theme) -> Vec<Span<'static>> {
    let bg = theme.header_bg;
    let auto_suffix = if host.auto_detected { " [auto]" } else { "" };

    match &host.health {
        HostHealth::Connected => vec![
            Span::styled("● ", Style::default().fg(theme.done).bg(bg)),
            Span::styled(
                format!("{}{auto_suffix}", host.name),
                Style::default().fg(theme.text).bg(bg),
            ),
            Span::styled(
                format!(" ({})", host.agent_count),
                Style::default().fg(theme.muted).bg(bg),
            ),
        ],
        HostHealth::Connecting => vec![
            Span::styled("◌ ", Style::default().fg(theme.work).bg(bg)),
            Span::styled(
                format!("{}{auto_suffix} [connecting]", host.name),
                Style::default().fg(theme.muted).bg(bg),
            ),
        ],
        HostHealth::Degraded(_) => vec![
            Span::styled("◆ ", Style::default().fg(theme.wait).bg(bg)),
            Span::styled(
                format!("{}{auto_suffix} [degraded]", host.name),
                Style::default().fg(theme.wait).bg(bg),
            ),
        ],
        HostHealth::Offline(_) => vec![
            Span::styled("✕ ", Style::default().fg(theme.err).bg(bg)),
            Span::styled(
                format!("{}{auto_suffix} [offline]", host.name),
                Style::default().fg(theme.err).bg(bg),
            ),
        ],
    }
}

fn render_main_split(frame: &mut Frame, state: &mut AppState, area: Rect, theme: &Theme) {
    let min_left = 18.min(area.width / 2);
    let max_left = area.width.saturating_sub(20).max(min_left);
    let target = ((area.width as u32) * (state.split_percent as u32) / 100) as u16;
    let left_width = target.clamp(min_left, max_left);

    let split = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(left_width), Constraint::Min(1)])
        .split(area);

    state.layout.main_area = area;
    state.layout.roster_area = split[0];
    state.layout.preview_area = split[1];
    state.layout.split_divider_x = split[1].x;

    render_roster(frame, state, split[0], theme);
    render_preview(frame, state, split[1], theme);
}

fn render_roster(frame: &mut Frame, state: &mut AppState, area: Rect, theme: &Theme) {
    let visible = state.visible_panes();
    let total = state.snapshot.panes.len();
    let title = if state.filter == FilterMode::All {
        format!(" Agents ({}) ", visible.len())
    } else {
        format!(" Agents ({}/{}) ", visible.len(), total)
    };

    let border_color = if state.drag_state == DragState::ResizingSplit {
        theme.accent
    } else if state.mode == InputMode::Browse {
        theme.border_focus
    } else {
        theme.border
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));

    let roster_inner = block.inner(area);

    if visible.is_empty() {
        let empty_text = if total > 0 {
            Text::from(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "No panes match the active filter.",
                    Style::default().fg(theme.wait),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "Press [f] to cycle filter.",
                    Style::default().fg(theme.muted),
                )),
            ])
        } else {
            Text::from(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "No coding agents detected in tmux.",
                    Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "Start an agent in any tmux pane:",
                    Style::default().fg(theme.muted),
                )),
                Line::from(Span::styled(
                    "  claude, codex, opencode, pi, hermes, agy",
                    Style::default().fg(theme.work),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "Add remote hosts:",
                    Style::default().fg(theme.muted),
                )),
                Line::from(Span::styled(
                    "  atm --host <ssh-target>",
                    Style::default().fg(theme.done),
                )),
                Line::from(Span::styled(
                    "  atm init  (~/.config/atm/config.toml)",
                    Style::default().fg(theme.done),
                )),
            ])
        };

        let paragraph = Paragraph::new(empty_text)
            .block(block)
            .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, area);
        state.layout.roster_inner = roster_inner;
        state.layout.roster_scroll_offset = 0;
        return;
    }

    let now = Utc::now();
    let selected_idx = state.selected_index();

    let items: Vec<ListItem<'_>> = visible
        .iter()
        .enumerate()
        .map(|(idx, pane)| build_roster_item(pane, Some(idx) == selected_idx, now, theme))
        .collect();

    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default().bg(theme.selected_bg));

    let mut list_state = ListState::default();
    list_state.select(selected_idx);

    frame.render_stateful_widget(list, area, &mut list_state);
    state.layout.roster_inner = roster_inner;
    state.layout.roster_scroll_offset = list_state.offset();
}

fn build_roster_item<'a>(
    pane: &'a TrackedPane,
    selected: bool,
    now: DateTime<Utc>,
    theme: &Theme,
) -> ListItem<'a> {
    let (badge, badge_color) = state_badge(&pane.state, theme);
    let marker = if selected { "▸ " } else { "  " };
    let loc = format!(
        "{} / {}:{}.{}",
        pane.key.host, pane.raw.session_name, pane.raw.window_index, pane.raw.pane_index
    );

    let line1 = Line::from(vec![
        Span::styled(
            marker,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            badge,
            Style::default()
                .fg(badge_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!("{:<8}", pane.agent.as_str()),
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(loc, Style::default().fg(theme.text)),
    ]);

    let cwd_base = path_basename(&pane.raw.pane_current_path);
    let elapsed = format_elapsed(pane.state_since, now);
    let (tier_tag, tier_color) = source_badge(pane.source, theme);
    let detail = pane.state.detail().unwrap_or("");

    let mut line2_spans = vec![
        Span::raw("    "),
        Span::styled(cwd_base, Style::default().fg(theme.muted)),
        Span::styled("  ", Style::default().fg(theme.muted)),
        Span::styled(elapsed, Style::default().fg(theme.idle)),
        Span::styled("  ", Style::default().fg(theme.muted)),
        Span::styled(tier_tag, Style::default().fg(tier_color)),
    ];

    if !detail.is_empty() {
        line2_spans.push(Span::styled("  ", Style::default().fg(theme.muted)));
        line2_spans.push(Span::styled(
            truncate_chars(detail, 28),
            Style::default().fg(badge_color),
        ));
    }

    let item = ListItem::new(vec![line1, Line::from(line2_spans)]);
    if selected {
        item.style(Style::default().bg(theme.selected_bg))
    } else {
        item
    }
}

fn render_preview(frame: &mut Frame, state: &mut AppState, area: Rect, theme: &Theme) {
    let selected = state.selected_pane().cloned();
    let border_color = if state.drag_state == DragState::ResizingSplit {
        theme.accent
    } else {
        theme.border
    };

    let Some(pane) = selected else {
        let mut block = Block::default()
            .title(" Preview ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color));
        if theme.preview_bg != Color::Reset {
            block = block.style(Style::default().bg(theme.preview_bg));
        }
        state.last_preview_max_scroll = 0;
        state.layout.preview_inner = block.inner(area);
        state.layout.preview_scroll_y = 0;
        state.preview_plain_lines.clear();
        state.preview_soft_wrapped.clear();
        let mut empty = Paragraph::new(Line::from(Span::styled(
            "Select an agent pane to view live terminal output.",
            Style::default().fg(theme.muted),
        )))
        .block(block)
        .alignment(Alignment::Center);
        if theme.preview_bg != Color::Reset {
            empty = empty.style(Style::default().bg(theme.preview_bg));
        }
        frame.render_widget(empty, area);
        return;
    };

    let state_desc = match pane.state.detail() {
        Some(detail) if !detail.trim().is_empty() => {
            format!("{} ({})", pane.state, truncate_chars(detail.trim(), 32))
        }
        _ => pane.state.to_string(),
    };

    let title = format!(
        " {} | {}:{}.{} ({}) | {} | {} | {} ",
        pane.key.host,
        pane.raw.session_name,
        pane.raw.window_index,
        pane.raw.pane_index,
        pane.raw.pane_id,
        pane.agent,
        compact_path(&pane.raw.pane_current_path),
        state_desc,
    );

    let mut block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));
    if theme.preview_bg != Color::Reset {
        block = block.style(Style::default().bg(theme.preview_bg));
    }

    let has_selection = state.preview_selection.is_some_and(|s| s.is_non_empty());
    let is_scrolled = state.preview_scroll.is_some();
    let sel_badge = " [SELECTED - y to copy / Esc clear] ";
    let scroll_badge = " [SCROLLED - press G / scroll down] ";

    if has_selection
        && is_scrolled
        && (area.width.saturating_sub(2) as usize) < sel_badge.len() + scroll_badge.len()
    {
        block = block.title_bottom(
            Line::from(vec![
                Span::styled(
                    " [SELECTED: y/Esc ",
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "| SCROLLED: G] ",
                    Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
                ),
            ])
            .alignment(Alignment::Right),
        );
    } else {
        if has_selection {
            block = block.title_bottom(
                Line::from(Span::styled(
                    sel_badge,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ))
                .alignment(Alignment::Left),
            );
        }

        if is_scrolled {
            block = block.title_bottom(
                Line::from(Span::styled(
                    scroll_badge,
                    Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
                ))
                .alignment(Alignment::Right),
            );
        }
    }

    let inner = block.inner(area);
    let raw_preview_text = match pane.raw.captured_ansi.as_deref() {
        Some(raw_ansi) if !raw_ansi.is_empty() => {
            let mut parsed = parse_ansi_preview(raw_ansi);
            adapt_preview_colors(&mut parsed, theme, state.preview_colors);
            parsed
        }
        _ => Text::from(Line::from(Span::styled(
            "(waiting for pane capture...)",
            Style::default().fg(theme.muted),
        ))),
    };

    let wrapped = wrap_styled_text(raw_preview_text, inner.width as usize);
    state.preview_plain_lines = wrapped.plain_lines;
    state.preview_soft_wrapped = wrapped.soft_wrapped;
    let mut preview_text = Text::from(wrapped.lines);

    let total_lines = preview_text.lines.len().min(u16::MAX as usize) as u16;
    let max_scroll = total_lines.saturating_sub(inner.height);
    state.last_preview_max_scroll = max_scroll;

    let scroll_y = match state.preview_scroll {
        Some(offset) => offset.min(max_scroll),
        None => max_scroll,
    };

    state.layout.preview_inner = inner;
    state.layout.preview_scroll_y = scroll_y;

    if let Some(sel) = state.preview_selection {
        if sel.is_non_empty() {
            let (start, end) = sel.normalized_range();
            let sel_style = Style::default()
                .bg(theme.preview_sel_bg)
                .fg(theme.preview_sel_fg);
            apply_selection_highlight(&mut preview_text, start, end, sel_style);
        }
    }

    let mut paragraph = Paragraph::new(preview_text)
        .block(block)
        .scroll((scroll_y, 0));
    if theme.preview_bg != Color::Reset {
        paragraph = paragraph.style(Style::default().bg(theme.preview_bg));
    }
    frame.render_widget(paragraph, area);
}

fn render_bottom_bar(frame: &mut Frame, state: &AppState, area: Rect, now: Instant, theme: &Theme) {
    let bg = Style::default().bg(theme.header_bg).fg(theme.muted);
    let hints = " j/k nav  Tab next  a act  i prompt  [/] split  m mouse  c copy  f filter  s sort  t theme  ? help  q quit";

    if let Some((toast_msg, is_error)) = state.active_toast(now) {
        let toast_display = format!(" {toast_msg} ");
        let toast_width = (toast_display.width() as u16).min(area.width);
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(0), Constraint::Length(toast_width)])
            .split(area);

        frame.render_widget(Paragraph::new(hints).style(bg), chunks[0]);
        let toast_style = if is_error {
            Style::default()
                .bg(theme.err)
                .fg(theme.badge_fg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .bg(theme.done)
                .fg(theme.badge_fg)
                .add_modifier(Modifier::BOLD)
        };
        frame.render_widget(
            Paragraph::new(toast_display)
                .style(toast_style)
                .alignment(Alignment::Right),
            chunks[1],
        );
    } else {
        frame.render_widget(Paragraph::new(hints).style(bg), area);
    }
}

fn render_composer(frame: &mut Frame, state: &AppState, area: Rect, theme: &Theme) {
    let target_label = state
        .modal_target_pane()
        .map(|p| format!("{}:{} ({})", p.key.host, p.key.pane_id, p.agent))
        .unwrap_or_else(|| "none".to_string());

    let title = if state.composer_attachments.is_empty() {
        format!(" Send prompt to {target_label} - Enter send, Alt+Enter nl, Ctrl+V paste/img, Esc ")
    } else {
        format!(" Send prompt to {target_label} - Enter send, Ctrl+V img, Ctrl+X drop img, Esc ")
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let text_area = if !state.composer_attachments.is_empty() && inner.height >= 2 {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Min(1)])
            .split(inner);

        let mut spans = vec![Span::styled(
            " Images: ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )];
        for (idx, att) in state.composer_attachments.iter().enumerate() {
            if idx > 0 {
                spans.push(Span::raw(" "));
            }
            let dims = match (att.width, att.height) {
                (Some(w), Some(h)) => format!(" {w}x{h}"),
                _ => String::new(),
            };
            let chip = format!(
                "[{}: {}{} {}]",
                idx + 1,
                truncate_chars(&att.filename, 18),
                dims,
                att.format_size()
            );
            spans.push(Span::styled(
                chip,
                Style::default()
                    .bg(theme.selected_bg)
                    .fg(theme.text)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        spans.push(Span::styled(
            "  (Ctrl+X remove)",
            Style::default().fg(theme.muted),
        ));

        frame.render_widget(Paragraph::new(Line::from(spans)), rows[0]);
        rows[1]
    } else {
        inner
    };

    let wrapped = wrap_composer_lines(
        &state.composer_lines,
        text_area.width as usize,
        state.composer_row,
        state.composer_col,
    );

    let visible_rows = text_area.height.max(1) as usize;
    let row_scroll = if wrapped.cursor_visual_row >= visible_rows {
        wrapped.cursor_visual_row - visible_rows + 1
    } else {
        0
    };

    let lines: Vec<Line<'_>> = wrapped
        .visual_lines
        .iter()
        .skip(row_scroll)
        .take(visible_rows)
        .map(|line| Line::from(Span::styled(line.as_str(), Style::default().fg(theme.text))))
        .collect();

    frame.render_widget(Paragraph::new(lines), text_area);

    if text_area.width > 0 && text_area.height > 0 {
        let cursor_col = (wrapped.cursor_visual_col as u16).min(text_area.width.saturating_sub(1));
        let cursor_row = (wrapped.cursor_visual_row.saturating_sub(row_scroll) as u16)
            .min(text_area.height.saturating_sub(1));
        frame.set_cursor_position((text_area.x + cursor_col, text_area.y + cursor_row));
    }
}

fn render_quick_action_bar(
    frame: &mut Frame,
    state: &AppState,
    area: Rect,
    now: Instant,
    theme: &Theme,
) {
    let target = state
        .modal_target_pane()
        .map(|p| {
            format!(
                "{} / {}:{}.{} ({})  [{}]",
                p.key.host,
                p.raw.session_name,
                p.raw.window_index,
                p.raw.pane_index,
                p.agent,
                p.state
            )
        })
        .unwrap_or_else(|| "No pane selected".to_string());

    let mut block = Block::default()
        .title(Span::styled(
            format!(" Quick Action -> {target} "),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.modal_bg));

    if let Some((toast_msg, is_error)) = state.active_toast(now) {
        let color = if is_error { theme.err } else { theme.done };
        block = block.title_bottom(
            Line::from(Span::styled(
                format!(" {toast_msg} "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Right),
        );
    }

    let lines = vec![
        Line::from(vec![
            key_span(" [Arrows / Tab / Shift+Tab / Space / Backspace]", theme),
            Span::styled(
                " Navigate & toggle (stays open)   ",
                Style::default().fg(theme.text),
            ),
            key_span("[Enter]", theme),
            Span::styled(
                " Confirm",
                Style::default().fg(theme.done).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            key_span(" [y]", theme),
            Span::styled(" Yes   ", Style::default().fg(theme.text)),
            key_span("[n]", theme),
            Span::styled(" No   ", Style::default().fg(theme.text)),
            key_span("[1-9]", theme),
            Span::styled(" Choice   ", Style::default().fg(theme.text)),
            key_span("[e]", theme),
            Span::styled(" Send Esc   ", Style::default().fg(theme.text)),
            key_span("[c]", theme),
            Span::styled(" Ctrl+C   ", Style::default().fg(theme.err)),
            key_span("[Esc / q]", theme),
            Span::styled(" Close", Style::default().fg(theme.muted)),
        ]),
    ];

    let paragraph = Paragraph::new(lines).block(block);
    frame.render_widget(paragraph, area);
}

fn render_help_modal(frame: &mut Frame, area: Rect, theme: &Theme) {
    let popup = centered_rect(86, 30, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            " atm Keybindings & Detection Legend ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.modal_bg));

    let lines = vec![
        Line::from(Span::styled(
            "Navigation & Inspection",
            Style::default().fg(theme.work).add_modifier(Modifier::BOLD),
        )),
        help_row(
            "j / k / Up / Down",
            "Move selection (acknowledges DONE pane)",
            theme,
        ),
        help_row("Tab / n", "Jump to next pane needing attention", theme),
        help_row(
            "J / K / PgDn / PgUp",
            "Scroll live preview down / up",
            theme,
        ),
        help_row("G", "Snap live preview back to bottom", theme),
        help_row(
            "f / s / t / r",
            "Cycle filter / toggle sort / cycle theme / refresh",
            theme,
        ),
        Line::from(""),
        Line::from(Span::styled(
            "Mouse & Selection",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )),
        help_row(
            "Click / Wheel",
            "Select roster pane / scroll preview or roster",
            theme,
        ),
        help_row(
            "Drag split / [ ]",
            "Resize roster and preview split width",
            theme,
        ),
        help_row(
            "Drag preview",
            "Select & auto-copy text (y re-copy, Esc clear)",
            theme,
        ),
        help_row(
            "m",
            "Toggle mouse capture on/off (native terminal select)",
            theme,
        ),
        help_row(
            "Ctrl+V / Cmd+V",
            "Paste text or attach clipboard/file image (Ctrl+X drop)",
            theme,
        ),
        Line::from(""),
        Line::from(Span::styled(
            "Safe Pane Actions",
            Style::default().fg(theme.done).add_modifier(Modifier::BOLD),
        )),
        help_row(
            "a",
            "Quick Action (Arrows, Tab, Space, Enter, y/n/1-9, e, c)",
            theme,
        ),
        help_row(
            "i",
            "Open Prompt Composer (Enter/Ctrl+S, Alt+Enter newline)",
            theme,
        ),
        help_row("g", "Jump local tmux client to selected local pane", theme),
        help_row(
            "c",
            "Copy pane locator / attach command to clipboard",
            theme,
        ),
        help_row("? / q / Ctrl+C", "Toggle help / quit cleanly", theme),
        Line::from(""),
        Line::from(Span::styled(
            "Detection Tiers",
            Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
        )),
        help_row("OSC", "Native tmux OSC 7501 program state", theme),
        help_row(
            "HOOK",
            "Agent lifecycle hook via @atm_* tmux pane options",
            theme,
        ),
        help_row("OSC94", "tmux OSC 9;4 progress bar state", theme),
        help_row(
            "HEUR",
            "Screen heuristics with anti-flicker hysteresis",
            theme,
        ),
        Line::from(""),
        Line::from(Span::styled(
            "Ctrl+h / Ctrl+j / Ctrl+k / Ctrl+l are unbound for tmux/nvim navigation.",
            Style::default().fg(theme.muted),
        )),
    ];

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, popup);
}

fn help_row<'a>(keys: &'a str, desc: &'a str, theme: &Theme) -> Line<'a> {
    Line::from(vec![
        Span::styled(
            format!("  {:<20}", keys),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(desc, Style::default().fg(theme.text)),
    ])
}

fn key_span<'a>(label: &'a str, theme: &Theme) -> Span<'a> {
    Span::styled(
        label,
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )
}

fn centered_rect(max_width: u16, max_height: u16, area: Rect) -> Rect {
    let width = max_width.min(area.width.saturating_sub(2)).max(1);
    let height = max_height.min(area.height.saturating_sub(2)).max(1);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

/// Wraps ANSI-styled preview `Text` to `max_width` visual cells while preserving exact
/// span styles, expanding tabs to spaces, and recording soft-wrap continuations so text
/// selection rejoins wrapped lines cleanly.
pub fn wrap_styled_text(text: Text<'static>, max_width: usize) -> WrappedPreview {
    if max_width == 0 {
        let plain_lines: Vec<String> = text.lines.iter().map(plain_text_of_line).collect();
        let soft_wrapped = vec![false; text.lines.len()];
        return WrappedPreview {
            lines: text.lines,
            plain_lines,
            soft_wrapped,
        };
    }

    let mut out_lines: Vec<Line<'static>> = Vec::with_capacity(text.lines.len());
    let mut out_plain: Vec<String> = Vec::with_capacity(text.lines.len());
    let mut out_soft: Vec<bool> = Vec::with_capacity(text.lines.len());

    for logical_line in text.lines {
        let line_style = logical_line.style;
        let mut raw_cells: Vec<(char, Style, usize)> = Vec::new();
        let mut logical_col = 0usize;

        for span in logical_line.spans {
            let eff_style = line_style.patch(span.style);
            for ch in span.content.chars() {
                if ch == '\t' {
                    let spaces = 8 - (logical_col % 8);
                    for _ in 0..spaces {
                        raw_cells.push((' ', eff_style, 1));
                        logical_col += 1;
                    }
                    continue;
                }
                if ch.is_control()
                    || matches!(
                        ch,
                        '\u{00AD}'
                            | '\u{200B}'
                            | '\u{200C}'
                            | '\u{200D}'
                            | '\u{2060}'
                            | '\u{FE0E}'
                            | '\u{FE0F}'
                            | '\u{FEFF}'
                    )
                {
                    continue;
                }
                let w = UnicodeWidthChar::width(ch).unwrap_or(0);
                if w == 0 && raw_cells.is_empty() {
                    continue;
                }
                raw_cells.push((ch, eff_style, w));
                logical_col += w;
            }
        }

        // Trim trailing viewport-padding spaces (such as full-screen TUI
        // background fills from a wider remote tmux pane) so empty padding
        // never wraps onto extra blank/striped visual rows.
        while raw_cells.last().is_some_and(|c| c.0 == ' ') {
            raw_cells.pop();
        }

        if raw_cells.is_empty() {
            out_lines.push(Line::default().style(line_style));
            out_plain.push(String::new());
            out_soft.push(false);
            continue;
        }

        // Keep pure horizontal box-drawing dividers as a single line clamped to
        // `max_width` rather than wrapping a ragged stub onto a second row.
        if is_horizontal_rule_line(&raw_cells) {
            let mut clamped = Vec::with_capacity(raw_cells.len().min(max_width));
            let mut width = 0usize;
            for cell in raw_cells {
                if width + cell.2 > max_width {
                    break;
                }
                width += cell.2;
                clamped.push(cell);
            }
            let (vis_line, plain) = build_styled_line(&clamped);
            out_lines.push(vis_line);
            out_plain.push(plain);
            out_soft.push(false);
            continue;
        }

        let mut cells: Vec<(char, Style, usize)> = Vec::new();
        let mut cur_width = 0usize;
        let mut is_continuation = false;
        for (ch, eff_style, w) in raw_cells {
            push_styled_cell(
                ch,
                eff_style,
                w,
                max_width,
                &mut cells,
                &mut cur_width,
                &mut is_continuation,
                &mut out_lines,
                &mut out_plain,
                &mut out_soft,
            );
        }

        if !cells.is_empty() {
            let (vis_line, plain) = build_styled_line(&cells);
            out_lines.push(vis_line);
            out_plain.push(plain);
            out_soft.push(is_continuation);
        }
    }

    WrappedPreview {
        lines: out_lines,
        plain_lines: out_plain,
        soft_wrapped: out_soft,
    }
}

fn is_horizontal_rule_line(cells: &[(char, Style, usize)]) -> bool {
    let mut has_rule_char = false;
    for &(ch, _, _) in cells {
        if matches!(
            ch,
            '─' | '━' | '═' | '╌' | '╍' | '┄' | '┅' | '┈' | '┉' | '⎯'
        ) {
            has_rule_char = true;
        } else if ch != ' ' {
            return false;
        }
    }
    has_rule_char
}

#[allow(clippy::too_many_arguments)]
fn push_styled_cell(
    ch: char,
    style: Style,
    ch_width: usize,
    max_width: usize,
    cells: &mut Vec<(char, Style, usize)>,
    cur_width: &mut usize,
    is_continuation: &mut bool,
    out_lines: &mut Vec<Line<'static>>,
    out_plain: &mut Vec<String>,
    out_soft: &mut Vec<bool>,
) {
    if ch_width == 0 {
        cells.push((ch, style, 0));
        return;
    }

    if *cur_width + ch_width <= max_width || cells.is_empty() {
        cells.push((ch, style, ch_width));
        *cur_width += ch_width;
        return;
    }

    if let Some(split_idx) = find_word_wrap_split(cells, max_width, |c| c.0 == ' ', |c| c.2) {
        let remainder = cells.split_off(split_idx);
        let (vis_line, plain) = build_styled_line(cells);
        out_lines.push(vis_line);
        out_plain.push(plain);
        out_soft.push(*is_continuation);
        *is_continuation = true;

        *cells = remainder;
        *cur_width = cells.iter().map(|c| c.2).sum();

        if !cells.is_empty() && *cur_width + ch_width > max_width {
            let (vis_line, plain) = build_styled_line(cells);
            out_lines.push(vis_line);
            out_plain.push(plain);
            out_soft.push(*is_continuation);
            cells.clear();
            *cur_width = 0;
        }
    } else {
        let (vis_line, plain) = build_styled_line(cells);
        out_lines.push(vis_line);
        out_plain.push(plain);
        out_soft.push(*is_continuation);
        *is_continuation = true;
        cells.clear();
        *cur_width = 0;
    }

    cells.push((ch, style, ch_width));
    *cur_width += ch_width;
}

fn find_word_wrap_split<T, FSpace, FWidth>(
    items: &[T],
    max_width: usize,
    is_space: FSpace,
    width_of: FWidth,
) -> Option<usize>
where
    FSpace: Fn(&T) -> bool,
    FWidth: Fn(&T) -> usize,
{
    if items.last().is_some_and(&is_space) {
        return None;
    }

    let min_prefix = (max_width / 2).max(1);
    let mut prefix_width = 0usize;
    let mut best_split: Option<usize> = None;

    for (idx, item) in items.iter().enumerate() {
        prefix_width += width_of(item);
        if is_space(item) && idx + 1 < items.len() && prefix_width >= min_prefix {
            let mut split = idx + 1;
            while split < items.len() && width_of(&items[split]) == 0 {
                split += 1;
            }
            if split < items.len() {
                best_split = Some(split);
            }
        }
    }

    best_split
}

fn build_styled_line(cells: &[(char, Style, usize)]) -> (Line<'static>, String) {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut plain = String::with_capacity(cells.len());
    let mut buf = String::new();
    let mut active_style: Option<Style> = None;

    for &(ch, style, _) in cells {
        plain.push(ch);
        if let Some(prev_style) = active_style {
            if prev_style != style && !buf.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut buf), prev_style));
            }
        }
        active_style = Some(style);
        buf.push(ch);
    }

    if !buf.is_empty() {
        spans.push(Span::styled(buf, active_style.unwrap_or_default()));
    }

    (Line::from(spans), plain)
}

fn plain_text_of_line(line: &Line<'_>) -> String {
    let mut plain = String::new();
    for span in &line.spans {
        plain.push_str(&span.content);
    }
    plain
}

#[derive(Debug, Clone)]
struct ComposerGlyph {
    text: String,
    width: usize,
    char_idx: usize,
    is_space: bool,
}

/// Wraps logical composer lines at `max_width` display columns and maps the logical
/// `(cursor_row, cursor_col)` char position to `(cursor_visual_row, cursor_visual_col)`.
pub fn wrap_composer_lines(
    lines: &[String],
    max_width: usize,
    cursor_row: usize,
    cursor_col: usize,
) -> WrappedComposer {
    if lines.is_empty() {
        return WrappedComposer {
            visual_lines: vec![String::new()],
            cursor_visual_row: 0,
            cursor_visual_col: 0,
        };
    }

    let target_row = cursor_row.min(lines.len() - 1);

    if max_width == 0 {
        let visual_lines: Vec<String> = lines.iter().map(|l| l.replace('\t', "    ")).collect();
        let cursor_visual_col = lines[target_row]
            .chars()
            .take(cursor_col)
            .map(|ch| {
                if ch == '\t' {
                    4
                } else {
                    UnicodeWidthChar::width(ch).unwrap_or(0)
                }
            })
            .sum();
        return WrappedComposer {
            visual_lines,
            cursor_visual_row: target_row,
            cursor_visual_col,
        };
    }

    let tab_spaces = 4.min(max_width).max(1);
    let mut visual_lines = Vec::with_capacity(lines.len());
    let mut cursor_visual_row = 0usize;
    let mut cursor_visual_col = 0usize;

    for (row_idx, logical_line) in lines.iter().enumerate() {
        let mut segments: Vec<Vec<ComposerGlyph>> = Vec::new();
        let mut buf: Vec<ComposerGlyph> = Vec::new();
        let mut cur_width = 0usize;
        let mut char_count = 0usize;

        for (char_idx, ch) in logical_line.chars().enumerate() {
            char_count = char_idx + 1;
            let glyph = if ch == '\t' {
                ComposerGlyph {
                    text: " ".repeat(tab_spaces),
                    width: tab_spaces,
                    char_idx,
                    is_space: true,
                }
            } else {
                ComposerGlyph {
                    text: ch.to_string(),
                    width: UnicodeWidthChar::width(ch).unwrap_or(0),
                    char_idx,
                    is_space: ch == ' ',
                }
            };

            if glyph.width == 0 {
                buf.push(glyph);
                continue;
            }

            if cur_width + glyph.width <= max_width || buf.is_empty() {
                cur_width += glyph.width;
                buf.push(glyph);
                continue;
            }

            if let Some(split_idx) =
                find_word_wrap_split(&buf, max_width, |g| g.is_space, |g| g.width)
            {
                let remainder = buf.split_off(split_idx);
                segments.push(std::mem::take(&mut buf));
                buf = remainder;
                cur_width = buf.iter().map(|g| g.width).sum();
                if !buf.is_empty() && cur_width + glyph.width > max_width {
                    segments.push(std::mem::take(&mut buf));
                    cur_width = 0;
                }
            } else {
                segments.push(std::mem::take(&mut buf));
                cur_width = 0;
            }

            cur_width += glyph.width;
            buf.push(glyph);
        }

        if segments.is_empty() || !buf.is_empty() {
            segments.push(buf);
        }

        let base_visual_row = visual_lines.len();
        for seg in &segments {
            let mut rendered = String::new();
            for g in seg {
                rendered.push_str(&g.text);
            }
            visual_lines.push(rendered);
        }

        if row_idx == target_row {
            let clamped_col = cursor_col.min(char_count);
            for (seg_idx, seg) in segments.iter().enumerate() {
                let seg_end = seg.last().map(|g| g.char_idx + 1).unwrap_or(0);
                if clamped_col < seg_end {
                    cursor_visual_row = base_visual_row + seg_idx;
                    cursor_visual_col = seg
                        .iter()
                        .take_while(|g| g.char_idx < clamped_col)
                        .map(|g| g.width)
                        .sum();
                    break;
                }
                if seg_idx + 1 == segments.len() {
                    cursor_visual_row = base_visual_row + seg_idx;
                    cursor_visual_col = seg.iter().map(|g| g.width).sum();
                    break;
                }
            }
        }
    }

    WrappedComposer {
        visual_lines,
        cursor_visual_row,
        cursor_visual_col,
    }
}

/// Keeps valid CSI SGR color/style sequences (`\x1b[...m`) while stripping
/// OSC/DCS/APC/non-SGR escape sequences and raw C0/C1 control characters
/// (except `\n` and `\t`) so terminal cursor movement or stray escape payloads
/// can never bleed outside the preview viewport.
pub fn sanitize_preview_ansi(raw_ansi: &str) -> String {
    let bytes = raw_ansi.as_bytes();
    let mut out = String::with_capacity(raw_ansi.len());
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            if i + 1 >= bytes.len() {
                break;
            }
            match bytes[i + 1] {
                b'[' => {
                    // CSI sequence: parameters (0x30..=0x3f), intermediates (0x20..=0x2f), final (0x40..=0x7e).
                    let start = i;
                    let mut j = i + 2;
                    while j < bytes.len() && (0x20..=0x3f).contains(&bytes[j]) {
                        j += 1;
                    }
                    if j < bytes.len() && (0x40..=0x7e).contains(&bytes[j]) {
                        let final_byte = bytes[j];
                        let params = &raw_ansi[start + 2..j];
                        j += 1;
                        if final_byte == b'm' {
                            if params.bytes().all(|p| p.is_ascii_digit() || p == b';') {
                                out.push_str(&raw_ansi[start..j]);
                            } else if let Some(normalized) = normalize_colon_sgr(params) {
                                out.push_str("\x1b[");
                                out.push_str(&normalized);
                                out.push('m');
                            }
                        }
                    }
                    i = j;
                    continue;
                }
                b']' => {
                    // OSC sequence terminated by BEL (0x07) or ST (\x1b\\).
                    let mut j = i + 2;
                    while j < bytes.len() {
                        if bytes[j] == 0x07 {
                            j += 1;
                            break;
                        }
                        if bytes[j] == 0x1b && j + 1 < bytes.len() && bytes[j + 1] == b'\\' {
                            j += 2;
                            break;
                        }
                        j += 1;
                    }
                    i = j;
                    continue;
                }
                b'P' | b'_' | b'^' | b'X' => {
                    // DCS / APC / PM / SOS string terminated by ST (\x1b\\).
                    let mut j = i + 2;
                    while j < bytes.len() {
                        if bytes[j] == 0x1b && j + 1 < bytes.len() && bytes[j + 1] == b'\\' {
                            j += 2;
                            break;
                        }
                        j += 1;
                    }
                    i = j;
                    continue;
                }
                _ => {
                    // Skip 2-byte ESC sequence.
                    i += 2;
                    continue;
                }
            }
        }

        let Some(ch) = raw_ansi[i..].chars().next() else {
            break;
        };
        let len = ch.len_utf8();
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            out.push(ch);
        }
        i += len;
    }

    out
}

fn normalize_colon_sgr(params: &str) -> Option<String> {
    // Convert ITU T.416 colon-separated truecolor/256-color SGR subparameters
    // (e.g., `38:2::R:G:B`, `38:2:R:G:B`, `38:5:N`) into semicolon SGR that
    // `ansi-to-tui` parses cleanly; drop unsupported subparameters (e.g., `4:3`).
    let mut parts: Vec<String> = Vec::new();
    for token in params.split(';') {
        if !token.contains(':') {
            if token.bytes().all(|b| b.is_ascii_digit()) {
                parts.push(token.to_string());
            }
            continue;
        }
        let sub: Vec<&str> = token.split(':').collect();
        match sub.as_slice() {
            [code @ ("38" | "48"), "5", idx] if idx.bytes().all(|b| b.is_ascii_digit()) => {
                parts.push(format!("{code};5;{idx}"));
            }
            [code @ ("38" | "48"), "2", _, r, g, b] | [code @ ("38" | "48"), "2", r, g, b]
                if [r, g, b]
                    .iter()
                    .all(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit())) =>
            {
                parts.push(format!("{code};2;{r};{g};{b}"));
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(";"))
    }
}

fn parse_ansi_preview(raw_ansi: &str) -> Text<'static> {
    let cleaned = sanitize_preview_ansi(raw_ansi);
    match cleaned.into_text() {
        Ok(text) => text,
        Err(_) => {
            let lines: Vec<Line<'static>> = strip_ansi_lines(&cleaned)
                .into_iter()
                .map(Line::from)
                .collect();
            Text::from(lines)
        }
    }
}

fn apply_selection_highlight(
    text: &mut Text<'static>,
    start: TextPos,
    end: TextPos,
    sel_style: Style,
) {
    if text.lines.is_empty() || start.line >= text.lines.len() {
        return;
    }
    let last_line = end.line.min(text.lines.len() - 1);
    for (line_idx, line) in text
        .lines
        .iter_mut()
        .enumerate()
        .take(last_line + 1)
        .skip(start.line)
    {
        let (col_start, col_end_inclusive) = if start.line == end.line {
            (start.col, Some(end.col))
        } else if line_idx == start.line {
            (start.col, None)
        } else if line_idx == end.line {
            (0, Some(end.col))
        } else {
            (0, None)
        };
        highlight_line_columns(line, col_start, col_end_inclusive, sel_style);
    }
}

fn highlight_line_columns(
    line: &mut Line<'static>,
    col_start: usize,
    col_end_inclusive: Option<usize>,
    sel_style: Style,
) {
    let old_spans = std::mem::take(&mut line.spans);
    let mut new_spans: Vec<Span<'static>> = Vec::with_capacity(old_spans.len() + 2);
    let mut cur_col = 0usize;
    let mut last_selected = false;

    for span in old_spans {
        let orig_style = span.style;
        let mut buf = String::new();
        let mut buf_selected: Option<bool> = None;

        for ch in span.content.chars() {
            let width = UnicodeWidthChar::width(ch).unwrap_or(0);
            let is_selected = if width == 0 {
                last_selected
            } else {
                cur_col + width > col_start
                    && col_end_inclusive.map_or(true, |end_col| cur_col <= end_col)
            };

            if let Some(prev) = buf_selected {
                if prev != is_selected && !buf.is_empty() {
                    let style = if prev { sel_style } else { orig_style };
                    new_spans.push(Span::styled(std::mem::take(&mut buf), style));
                }
            }
            buf_selected = Some(is_selected);
            buf.push(ch);

            if width > 0 {
                last_selected = is_selected;
                cur_col += width;
            }
        }

        if !buf.is_empty() {
            let style = if buf_selected.unwrap_or(false) {
                sel_style
            } else {
                orig_style
            };
            new_spans.push(Span::styled(buf, style));
        }
    }

    line.spans = new_spans;
}

fn state_badge(state: &AgentState, theme: &Theme) -> (&'static str, Color) {
    match state {
        AgentState::Waiting { .. } => ("[WAIT]", theme.wait),
        AgentState::Error { .. } => ("[ERR ]", theme.err),
        AgentState::Done { .. } => ("[DONE]", theme.done),
        AgentState::Working { .. } => ("[WORK]", theme.work),
        AgentState::Idle => ("[IDLE]", theme.idle),
    }
}

fn source_badge(source: DetectionSource, theme: &Theme) -> (&'static str, Color) {
    match source {
        DetectionSource::Osc7501 => ("OSC", theme.done),
        DetectionSource::HookOption => ("HOOK", theme.work),
        DetectionSource::Osc94 => ("OSC94", theme.accent),
        DetectionSource::Heuristic => ("HEUR", theme.muted),
    }
}

fn path_basename(raw_path: &str) -> String {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return "-".to_string();
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| trimmed.to_string())
}

fn compact_path(raw_path: &str) -> String {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return "-".to_string();
    }
    if let Some(home) = dirs::home_dir().and_then(|h| h.to_str().map(ToString::to_string)) {
        if let Some(rest) = trimmed.strip_prefix(&home) {
            if rest.is_empty() {
                return "~".to_string();
            }
            if rest.starts_with('/') {
                return format!("~{rest}");
            }
        }
    }
    trimmed.to_string()
}

fn format_elapsed(since: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = now.signed_duration_since(since).num_seconds().max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    if max_chars <= 3 {
        return input.chars().take(max_chars).collect();
    }
    let mut out: String = input.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}
