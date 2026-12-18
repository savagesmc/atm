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

// Intentional high-contrast terminal palette.
const COLOR_WAIT: Color = Color::Rgb(245, 178, 66);
const COLOR_ERR: Color = Color::Rgb(235, 87, 87);
const COLOR_DONE: Color = Color::Rgb(78, 201, 134);
const COLOR_WORK: Color = Color::Rgb(86, 182, 242);
const COLOR_IDLE: Color = Color::Rgb(140, 150, 168);
const COLOR_MUTED: Color = Color::Rgb(118, 128, 146);
const COLOR_TEXT: Color = Color::Rgb(226, 232, 240);
const COLOR_ACCENT: Color = Color::Rgb(245, 178, 66);
const COLOR_BORDER: Color = Color::Rgb(68, 78, 96);
const COLOR_BORDER_FOCUS: Color = Color::Rgb(86, 182, 242);
const COLOR_SELECTED_BG: Color = Color::Rgb(34, 42, 56);
const COLOR_HEADER_BG: Color = Color::Rgb(20, 25, 34);
const COLOR_MODAL_BG: Color = Color::Rgb(22, 27, 37);
const COLOR_PREVIEW_SEL_BG: Color = Color::Rgb(58, 92, 148);
const COLOR_PREVIEW_SEL_FG: Color = Color::Rgb(248, 250, 252);

pub fn draw(frame: &mut Frame, state: &mut AppState, now: Instant) {
    let area = frame.area();
    if area.width < 4 || area.height < 4 {
        return;
    }

    let bottom_height = if state.mode == InputMode::Compose {
        5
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

    render_top_bar(frame, state, chunks[0]);
    render_main_split(frame, state, chunks[1]);

    if state.mode == InputMode::Compose {
        render_composer(frame, state, chunks[2]);
    } else {
        render_bottom_bar(frame, state, chunks[2], now);
    }

    match state.mode {
        InputMode::QuickAction => render_quick_action_modal(frame, state, area),
        InputMode::Help => render_help_modal(frame, area),
        InputMode::Browse | InputMode::Compose => {}
    }
}

fn render_top_bar(frame: &mut Frame, state: &AppState, area: Rect) {
    let bg_style = Style::default().bg(COLOR_HEADER_BG).fg(COLOR_TEXT);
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
                .bg(COLOR_ACCENT)
                .fg(Color::Rgb(16, 20, 28))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", bg_style),
    ];

    if state.snapshot.hosts.is_empty() {
        host_spans.push(Span::styled(
            "connecting...",
            Style::default().fg(COLOR_MUTED).bg(COLOR_HEADER_BG),
        ));
    } else {
        for (idx, host) in state.snapshot.hosts.iter().enumerate() {
            if idx > 0 {
                host_spans.push(Span::styled("  ", bg_style));
            }
            host_spans.extend(host_pill_spans(host));
        }
    }

    frame.render_widget(
        Paragraph::new(Line::from(host_spans)).style(bg_style),
        rows[0],
    );

    // Line 2: Attention counts + filter/sort indicator.
    let counts = state.state_counts();
    let left_spans = vec![
        Span::styled(
            " WAIT: ",
            Style::default().fg(COLOR_WAIT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            counts.waiting.to_string(),
            Style::default().fg(if counts.waiting > 0 {
                COLOR_WAIT
            } else {
                COLOR_MUTED
            }),
        ),
        Span::styled(
            "  ERR: ",
            Style::default().fg(COLOR_ERR).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            counts.error.to_string(),
            Style::default().fg(if counts.error > 0 {
                COLOR_ERR
            } else {
                COLOR_MUTED
            }),
        ),
        Span::styled(
            "  DONE: ",
            Style::default().fg(COLOR_DONE).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            counts.done.to_string(),
            Style::default().fg(if counts.done > 0 {
                COLOR_DONE
            } else {
                COLOR_MUTED
            }),
        ),
        Span::styled("  WORK: ", Style::default().fg(COLOR_WORK)),
        Span::styled(
            counts.working.to_string(),
            Style::default().fg(if counts.working > 0 {
                COLOR_WORK
            } else {
                COLOR_MUTED
            }),
        ),
        Span::styled("  IDLE: ", Style::default().fg(COLOR_IDLE)),
        Span::styled(counts.idle.to_string(), Style::default().fg(COLOR_MUTED)),
    ];

    let filter_sort_text = format!(
        "filter: {} | sort: {} ",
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
                .fg(COLOR_WAIT)
                .bg(COLOR_HEADER_BG)
                .add_modifier(Modifier::BOLD),
        ));
        right_spans.push(Span::styled(
            sep,
            Style::default().fg(COLOR_MUTED).bg(COLOR_HEADER_BG),
        ));
    }
    right_spans.push(Span::styled(
        filter_sort_text,
        Style::default().fg(COLOR_MUTED).bg(COLOR_HEADER_BG),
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

fn host_pill_spans(host: &HostInfo) -> Vec<Span<'static>> {
    let bg = COLOR_HEADER_BG;
    let auto_suffix = if host.auto_detected { " [auto]" } else { "" };

    match &host.health {
        HostHealth::Connected => vec![
            Span::styled("● ", Style::default().fg(COLOR_DONE).bg(bg)),
            Span::styled(
                format!("{}{auto_suffix}", host.name),
                Style::default().fg(COLOR_TEXT).bg(bg),
            ),
            Span::styled(
                format!(" ({})", host.agent_count),
                Style::default().fg(COLOR_MUTED).bg(bg),
            ),
        ],
        HostHealth::Connecting => vec![
            Span::styled("◌ ", Style::default().fg(COLOR_WORK).bg(bg)),
            Span::styled(
                format!("{}{auto_suffix} [connecting]", host.name),
                Style::default().fg(COLOR_MUTED).bg(bg),
            ),
        ],
        HostHealth::Degraded(_) => vec![
            Span::styled("◆ ", Style::default().fg(COLOR_WAIT).bg(bg)),
            Span::styled(
                format!("{}{auto_suffix} [degraded]", host.name),
                Style::default().fg(COLOR_WAIT).bg(bg),
            ),
        ],
        HostHealth::Offline(_) => vec![
            Span::styled("✕ ", Style::default().fg(COLOR_ERR).bg(bg)),
            Span::styled(
                format!("{}{auto_suffix} [offline]", host.name),
                Style::default().fg(COLOR_ERR).bg(bg),
            ),
        ],
    }
}

fn render_main_split(frame: &mut Frame, state: &mut AppState, area: Rect) {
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

    render_roster(frame, state, split[0]);
    render_preview(frame, state, split[1]);
}

fn render_roster(frame: &mut Frame, state: &mut AppState, area: Rect) {
    let visible = state.visible_panes();
    let total = state.snapshot.panes.len();
    let title = if state.filter == FilterMode::All {
        format!(" Agents ({}) ", visible.len())
    } else {
        format!(" Agents ({}/{}) ", visible.len(), total)
    };

    let border_color = if state.drag_state == DragState::ResizingSplit {
        COLOR_ACCENT
    } else if state.mode == InputMode::Browse {
        COLOR_BORDER_FOCUS
    } else {
        COLOR_BORDER
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(COLOR_TEXT).add_modifier(Modifier::BOLD),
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
                    Style::default().fg(COLOR_WAIT),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "Press [f] to cycle filter.",
                    Style::default().fg(COLOR_MUTED),
                )),
            ])
        } else {
            Text::from(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "No coding agents detected in tmux.",
                    Style::default().fg(COLOR_TEXT).add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "Start an agent in any tmux pane:",
                    Style::default().fg(COLOR_MUTED),
                )),
                Line::from(Span::styled(
                    "  claude, codex, opencode, pi, hermes, agy",
                    Style::default().fg(COLOR_WORK),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    "Add remote hosts:",
                    Style::default().fg(COLOR_MUTED),
                )),
                Line::from(Span::styled(
                    "  atm --host <ssh-target>",
                    Style::default().fg(COLOR_DONE),
                )),
                Line::from(Span::styled(
                    "  atm init  (~/.config/atm/config.toml)",
                    Style::default().fg(COLOR_DONE),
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
        .map(|(idx, pane)| build_roster_item(pane, Some(idx) == selected_idx, now))
        .collect();

    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default().bg(COLOR_SELECTED_BG));

    let mut list_state = ListState::default();
    list_state.select(selected_idx);

    frame.render_stateful_widget(list, area, &mut list_state);
    state.layout.roster_inner = roster_inner;
    state.layout.roster_scroll_offset = list_state.offset();
}

fn build_roster_item(pane: &TrackedPane, selected: bool, now: DateTime<Utc>) -> ListItem<'_> {
    let (badge, badge_color) = state_badge(&pane.state);
    let marker = if selected { "▸ " } else { "  " };
    let loc = format!(
        "{} / {}:{}.{}",
        pane.key.host, pane.raw.session_name, pane.raw.window_index, pane.raw.pane_index
    );

    let line1 = Line::from(vec![
        Span::styled(
            marker,
            Style::default()
                .fg(COLOR_ACCENT)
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
            Style::default().fg(COLOR_TEXT).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(loc, Style::default().fg(COLOR_TEXT)),
    ]);

    let cwd_base = path_basename(&pane.raw.pane_current_path);
    let elapsed = format_elapsed(pane.state_since, now);
    let (tier_tag, tier_color) = source_badge(pane.source);
    let detail = pane.state.detail().unwrap_or("");

    let mut line2_spans = vec![
        Span::raw("    "),
        Span::styled(cwd_base, Style::default().fg(COLOR_MUTED)),
        Span::styled("  ", Style::default().fg(COLOR_MUTED)),
        Span::styled(elapsed, Style::default().fg(COLOR_IDLE)),
        Span::styled("  ", Style::default().fg(COLOR_MUTED)),
        Span::styled(tier_tag, Style::default().fg(tier_color)),
    ];

    if !detail.is_empty() {
        line2_spans.push(Span::styled("  ", Style::default().fg(COLOR_MUTED)));
        line2_spans.push(Span::styled(
            truncate_chars(detail, 28),
            Style::default().fg(badge_color),
        ));
    }

    let item = ListItem::new(vec![line1, Line::from(line2_spans)]);
    if selected {
        item.style(Style::default().bg(COLOR_SELECTED_BG))
    } else {
        item
    }
}

fn render_preview(frame: &mut Frame, state: &mut AppState, area: Rect) {
    let selected = state.selected_pane().cloned();
    let border_color = if state.drag_state == DragState::ResizingSplit {
        COLOR_ACCENT
    } else {
        COLOR_BORDER
    };

    let Some(pane) = selected else {
        let block = Block::default()
            .title(" Preview ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color));
        state.last_preview_max_scroll = 0;
        state.layout.preview_inner = block.inner(area);
        state.layout.preview_scroll_y = 0;
        state.preview_plain_lines.clear();
        let empty = Paragraph::new(Line::from(Span::styled(
            "Select an agent pane to view live terminal output.",
            Style::default().fg(COLOR_MUTED),
        )))
        .block(block)
        .alignment(Alignment::Center);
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
            Style::default().fg(COLOR_TEXT).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));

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
                        .fg(COLOR_ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "| SCROLLED: G] ",
                    Style::default().fg(COLOR_WAIT).add_modifier(Modifier::BOLD),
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
                        .fg(COLOR_ACCENT)
                        .add_modifier(Modifier::BOLD),
                ))
                .alignment(Alignment::Left),
            );
        }

        if is_scrolled {
            block = block.title_bottom(
                Line::from(Span::styled(
                    scroll_badge,
                    Style::default().fg(COLOR_WAIT).add_modifier(Modifier::BOLD),
                ))
                .alignment(Alignment::Right),
            );
        }
    }

    let inner = block.inner(area);
    let mut preview_text = match pane.raw.captured_ansi.as_deref() {
        Some(raw_ansi) if !raw_ansi.is_empty() => parse_ansi_preview(raw_ansi),
        _ => Text::from(Line::from(Span::styled(
            "(waiting for pane capture...)",
            Style::default().fg(COLOR_MUTED),
        ))),
    };

    state.preview_plain_lines = preview_text
        .lines
        .iter()
        .map(|line| {
            let mut plain = String::new();
            for span in &line.spans {
                plain.push_str(&span.content);
            }
            plain
        })
        .collect();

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
                .bg(COLOR_PREVIEW_SEL_BG)
                .fg(COLOR_PREVIEW_SEL_FG);
            apply_selection_highlight(&mut preview_text, start, end, sel_style);
        }
    }

    let paragraph = Paragraph::new(preview_text)
        .block(block)
        .scroll((scroll_y, 0));
    frame.render_widget(paragraph, area);
}

fn render_bottom_bar(frame: &mut Frame, state: &AppState, area: Rect, now: Instant) {
    let bg = Style::default().bg(COLOR_HEADER_BG).fg(COLOR_MUTED);
    let hints = " j/k nav  Tab next  a act  i prompt  [/] split  m mouse  c copy  f filter  s sort  ? help  q quit";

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
                .bg(COLOR_ERR)
                .fg(Color::Rgb(20, 20, 24))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .bg(COLOR_DONE)
                .fg(Color::Rgb(16, 22, 20))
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

fn render_composer(frame: &mut Frame, state: &AppState, area: Rect) {
    let target_label = state
        .modal_target_pane()
        .map(|p| format!("{}:{} ({})", p.key.host, p.key.pane_id, p.agent))
        .unwrap_or_else(|| "none".to_string());

    let title = format!(
        " Send prompt to {target_label} - Enter/Ctrl+S send, Alt+Enter newline, Esc cancel "
    );
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(COLOR_ACCENT)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLOR_ACCENT));

    let inner = block.inner(area);
    let visible_rows = inner.height.max(1) as usize;
    let row_scroll = if state.composer_row >= visible_rows {
        state.composer_row - visible_rows + 1
    } else {
        0
    };

    let current_line = state
        .composer_lines
        .get(state.composer_row)
        .map(String::as_str)
        .unwrap_or("");
    let prefix: String = current_line.chars().take(state.composer_col).collect();
    let prefix_width = prefix.width();
    let visible_cols = inner.width.max(1) as usize;
    let col_scroll = if prefix_width >= visible_cols {
        prefix_width - visible_cols + 1
    } else {
        0
    };
    let col_scroll_u16 = col_scroll.min(u16::MAX as usize) as u16;

    let lines: Vec<Line<'_>> = state
        .composer_lines
        .iter()
        .skip(row_scroll)
        .take(visible_rows)
        .map(|line| Line::from(Span::styled(line.as_str(), Style::default().fg(COLOR_TEXT))))
        .collect();

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .scroll((0, col_scroll_u16)),
        area,
    );

    if inner.width > 0 && inner.height > 0 {
        let cursor_col =
            (prefix_width.saturating_sub(col_scroll) as u16).min(inner.width.saturating_sub(1));
        let cursor_row = (state.composer_row.saturating_sub(row_scroll) as u16)
            .min(inner.height.saturating_sub(1));
        frame.set_cursor_position((inner.x + cursor_col, inner.y + cursor_row));
    }
}

fn render_quick_action_modal(frame: &mut Frame, state: &AppState, area: Rect) {
    let popup = centered_rect(64, 9, area);
    frame.render_widget(Clear, popup);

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

    let block = Block::default()
        .title(Span::styled(
            " Quick Action ",
            Style::default()
                .fg(COLOR_ACCENT)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLOR_ACCENT))
        .style(Style::default().bg(COLOR_MODAL_BG));

    let lines = vec![
        Line::from(vec![
            Span::styled("Target: ", Style::default().fg(COLOR_MUTED)),
            Span::styled(
                target,
                Style::default().fg(COLOR_TEXT).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            key_span("[y]"),
            Span::styled(" Yes    ", Style::default().fg(COLOR_TEXT)),
            key_span("[n]"),
            Span::styled(" No    ", Style::default().fg(COLOR_TEXT)),
            key_span("[1-9]"),
            Span::styled(" Choice", Style::default().fg(COLOR_TEXT)),
        ]),
        Line::from(vec![
            key_span("[Enter]"),
            Span::styled(" Return    ", Style::default().fg(COLOR_TEXT)),
            key_span("[e]"),
            Span::styled(" Esc    ", Style::default().fg(COLOR_TEXT)),
            key_span("[c]"),
            Span::styled(" Ctrl+C    ", Style::default().fg(COLOR_ERR)),
            key_span("[Esc]"),
            Span::styled(" Cancel", Style::default().fg(COLOR_MUTED)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Pre-flight check verifies the pane still runs an agent before sending.",
            Style::default().fg(COLOR_MUTED),
        )),
    ];

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, popup);
}

fn render_help_modal(frame: &mut Frame, area: Rect) {
    let popup = centered_rect(86, 30, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            " atm Keybindings & Detection Legend ",
            Style::default()
                .fg(COLOR_ACCENT)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(COLOR_ACCENT))
        .style(Style::default().bg(COLOR_MODAL_BG));

    let lines = vec![
        Line::from(Span::styled(
            "Navigation & Inspection",
            Style::default().fg(COLOR_WORK).add_modifier(Modifier::BOLD),
        )),
        help_row(
            "j / k / Up / Down",
            "Move selection (acknowledges DONE pane)",
        ),
        help_row("Tab / n", "Jump to next pane needing attention"),
        help_row("J / K / PgDn / PgUp", "Scroll live preview down / up"),
        help_row("G", "Snap live preview back to bottom"),
        help_row("f / s / r", "Cycle filter / toggle sort / force refresh"),
        Line::from(""),
        Line::from(Span::styled(
            "Mouse & Selection",
            Style::default()
                .fg(COLOR_ACCENT)
                .add_modifier(Modifier::BOLD),
        )),
        help_row(
            "Click / Wheel",
            "Select roster pane / scroll preview or roster",
        ),
        help_row("Drag split / [ ]", "Resize roster and preview split width"),
        help_row(
            "Drag preview",
            "Select & auto-copy text (y re-copy, Esc clear)",
        ),
        help_row("m", "Toggle mouse capture on/off (native terminal select)"),
        help_row("Cmd+V / Right-click", "Paste clipboard into composer"),
        Line::from(""),
        Line::from(Span::styled(
            "Safe Pane Actions",
            Style::default().fg(COLOR_DONE).add_modifier(Modifier::BOLD),
        )),
        help_row("a", "Open Quick Action (y, n, 1-9, Enter, Esc, Ctrl+C)"),
        help_row(
            "i",
            "Open Prompt Composer (Enter/Ctrl+S, Alt+Enter newline)",
        ),
        help_row("g", "Jump local tmux client to selected local pane"),
        help_row("c", "Copy pane locator / attach command to clipboard"),
        help_row("? / q / Ctrl+C", "Toggle help / quit cleanly"),
        Line::from(""),
        Line::from(Span::styled(
            "Detection Tiers",
            Style::default().fg(COLOR_WAIT).add_modifier(Modifier::BOLD),
        )),
        help_row("OSC", "Native tmux OSC 7501 program state"),
        help_row("HOOK", "Agent lifecycle hook via @atm_* tmux pane options"),
        help_row("OSC94", "tmux OSC 9;4 progress bar state"),
        help_row("HEUR", "Screen heuristics with anti-flicker hysteresis"),
        Line::from(""),
        Line::from(Span::styled(
            "Ctrl+h / Ctrl+j / Ctrl+k / Ctrl+l are unbound for tmux/nvim navigation.",
            Style::default().fg(COLOR_MUTED),
        )),
    ];

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, popup);
}

fn help_row<'a>(keys: &'a str, desc: &'a str) -> Line<'a> {
    Line::from(vec![
        Span::styled(
            format!("  {:<20}", keys),
            Style::default()
                .fg(COLOR_ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(desc, Style::default().fg(COLOR_TEXT)),
    ])
}

fn key_span(label: &str) -> Span<'_> {
    Span::styled(
        label,
        Style::default()
            .fg(COLOR_ACCENT)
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

fn parse_ansi_preview(raw_ansi: &str) -> Text<'static> {
    match raw_ansi.into_text() {
        Ok(text) => text,
        Err(_) => {
            let lines: Vec<Line<'static>> = strip_ansi_lines(raw_ansi)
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

fn state_badge(state: &AgentState) -> (&'static str, Color) {
    match state {
        AgentState::Waiting { .. } => ("[WAIT]", COLOR_WAIT),
        AgentState::Error { .. } => ("[ERR ]", COLOR_ERR),
        AgentState::Done { .. } => ("[DONE]", COLOR_DONE),
        AgentState::Working { .. } => ("[WORK]", COLOR_WORK),
        AgentState::Idle => ("[IDLE]", COLOR_IDLE),
    }
}

fn source_badge(source: DetectionSource) -> (&'static str, Color) {
    match source {
        DetectionSource::Osc7501 => ("OSC", COLOR_DONE),
        DetectionSource::HookOption => ("HOOK", COLOR_WORK),
        DetectionSource::Osc94 => ("OSC94", COLOR_ACCENT),
        DetectionSource::Heuristic => ("HEUR", COLOR_MUTED),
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
