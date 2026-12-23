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

use crate::actions::SessionLifecycleAction;
use crate::detector::parsers::strip_ansi_lines;
use crate::git_diff::conflicts_for_pane;
use crate::github::{pr_status_for_pane, CiCheckState, PanePrStatus};
use crate::model::{
    AgentKind, AgentState, DetectionSource, HostHealth, PaneKey, TokenUsage, TrackedPane,
    UnmanagedAgent, WaitKind,
};
use crate::supervisor::HostInfo;
use crate::ui::app::{
    AppState, DragState, FilterMode, FocusedPane, InputMode, PreviewSearchMatch, PreviewSelection,
    SearchTarget, SelectionMode, SessionMetaField, SoftWrapKind,
};
use crate::ui::diff_view;
use crate::ui::launch_modal::{GitChoice, LaunchStep};
use crate::ui::table;
use crate::ui::theme::{adapt_preview_colors, PreviewColorMode, Theme, ThemeName};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreviewCacheKey {
    pane_key: PaneKey,
    captured_len: usize,
    captured_hash: u64,
    pane_alternate_on: bool,
    history_len: usize,
    history_hash: u64,
    inner_width: usize,
    wrap_width: usize,
    theme_name: ThemeName,
    preview_colors: PreviewColorMode,
}

impl PreviewCacheKey {
    pub(crate) fn for_pane(
        pane: &TrackedPane,
        inner_width: usize,
        wrap_width: usize,
        theme_name: ThemeName,
        preview_colors: PreviewColorMode,
    ) -> Self {
        let captured = pane.raw.captured_ansi.as_deref().unwrap_or("");
        let history = if pane.raw.pane_alternate_on {
            pane.raw.history_text.as_deref().unwrap_or("")
        } else {
            ""
        };
        Self {
            pane_key: pane.key.clone(),
            captured_len: captured.len(),
            captured_hash: fnv1a_64(captured.as_bytes()),
            pane_alternate_on: pane.raw.pane_alternate_on,
            history_len: history.len(),
            history_hash: fnv1a_64(history.as_bytes()),
            inner_width,
            wrap_width,
            theme_name,
            preview_colors,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PreviewRenderCache {
    pub(crate) key: PreviewCacheKey,
    pub(crate) lines: Vec<Line<'static>>,
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn build_wrapped_preview(
    pane: &TrackedPane,
    inner_width: usize,
    wrap_width: usize,
    theme: &Theme,
    preview_colors: PreviewColorMode,
    placeholder: &'static str,
) -> WrappedPreview {
    let mut raw_text = match pane.raw.captured_ansi.as_deref() {
        Some(raw_ansi) if !raw_ansi.is_empty() => {
            let mut parsed = parse_ansi_preview(raw_ansi);
            adapt_preview_colors(&mut parsed, theme, preview_colors);
            parsed
        }
        _ => Text::from(Line::from(Span::styled(
            placeholder,
            Style::default().fg(theme.muted),
        ))),
    };

    if pane.raw.pane_alternate_on {
        if let Some(history) = pane.raw.history_text.as_deref() {
            if !history.trim().is_empty() {
                let mut combined = build_history_preview_lines(history, inner_width, theme);
                combined.extend(raw_text.lines);
                raw_text = Text::from(combined);
            }
        }
    }

    wrap_styled_text(raw_text, wrap_width)
}

fn slice_visible_lines(lines: &[Line<'static>], scroll_y: u16, height: u16) -> Text<'static> {
    let start = usize::from(scroll_y).min(lines.len());
    let end = start.saturating_add(usize::from(height)).min(lines.len());
    Text::from(lines[start..end].to_vec())
}

#[derive(Debug, Clone)]
pub struct WrappedPreview {
    pub lines: Vec<Line<'static>>,
    pub plain_lines: Vec<String>,
    pub soft_wrapped: Vec<bool>,
    pub soft_wrap_kinds: Vec<SoftWrapKind>,
    /// Number of synthetic hanging-indent columns prepended onto each visual line
    /// (0 for non-continuation lines). Used by `extract_selected_text` so copying
    /// across soft-wrapped lines never injects duplicate indentation spaces.
    pub synthetic_indents: Vec<usize>,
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

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(area);

    render_top_bar(frame, state, chunks[0], &theme);
    render_main_split(frame, state, chunks[1], now, &theme);
    render_bottom_bar(frame, state, chunks[2], now, &theme);

    if state.mode == InputMode::Help {
        render_help_modal(frame, area, &theme);
    } else if state.mode == InputMode::Launch {
        render_launch_modal(frame, state, area, &theme);
    } else if state.mode == InputMode::Rename {
        render_rename_modal(frame, state, area, &theme);
    } else if state.mode == InputMode::Lifecycle {
        render_lifecycle_modal(frame, state, area, &theme);
    } else if state.mode == InputMode::Handoff {
        render_handoff_modal(frame, state, area, &theme);
    } else if state.mode == InputMode::SessionMeta {
        render_session_meta_modal(frame, state, area, &theme);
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

    if let Some(tag) = state.available_update.as_deref() {
        let badge_text = format!(" update {tag} (atm update) ");
        let badge_w = (badge_text.width() as u16).min(rows[0].width / 2);
        let line1_chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(10), Constraint::Length(badge_w)])
            .split(rows[0]);
        frame.render_widget(
            Paragraph::new(Line::from(host_spans)).style(bg_style),
            line1_chunks[0],
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                badge_text,
                Style::default()
                    .fg(theme.done)
                    .bg(theme.header_bg)
                    .add_modifier(Modifier::BOLD),
            )))
            .alignment(Alignment::Right)
            .style(bg_style),
            line1_chunks[1],
        );
    } else {
        frame.render_widget(
            Paragraph::new(Line::from(host_spans)).style(bg_style),
            rows[0],
        );
    }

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
    if !state.preview_wrap {
        let wrap_badge = "[wrap:off]";
        let sep = " | ";
        right_width += wrap_badge.width() + sep.width();
        right_spans.push(Span::styled(
            wrap_badge,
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

fn render_main_split(
    frame: &mut Frame,
    state: &mut AppState,
    area: Rect,
    now: Instant,
    theme: &Theme,
) {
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
    state.layout.split_divider_x = split[1].x;

    render_roster(frame, state, split[0], theme);

    let full_work_area = split[1];
    let work_area = if state.is_pinned_split_active()
        && full_work_area.width >= 30
        && full_work_area.height >= 8
    {
        let direction = if full_work_area.width >= 96 {
            Direction::Horizontal
        } else {
            Direction::Vertical
        };
        let panes = Layout::default()
            .direction(direction)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(full_work_area);
        state.layout.pinned_preview_area = Some(panes[0]);
        render_pinned_preview(frame, state, panes[0], theme);
        panes[1]
    } else {
        state.layout.pinned_preview_area = None;
        state.layout.pinned_preview_inner = None;
        full_work_area
    };
    match state.mode {
        InputMode::Compose => {
            let inner_width = work_area.width.saturating_sub(2) as usize;
            let wrapped = wrap_composer_lines(
                &state.composer_lines,
                inner_width,
                state.composer_row,
                state.composer_col,
            );
            let text_rows = wrapped.visual_lines.len().clamp(3, 7) as u16;
            let attachment_rows = u16::from(!state.composer_attachments.is_empty());
            let desired_outer = text_rows + attachment_rows + 2;
            let max_composer_outer = work_area.height.saturating_sub(4).max(3);
            let composer_h = desired_outer.min(max_composer_outer);

            let right_split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(3), Constraint::Length(composer_h)])
                .split(work_area);

            state.layout.preview_area = right_split[0];
            state.layout.composer_area = Some(right_split[1]);

            render_preview(frame, state, right_split[0], theme);
            render_composer(frame, state, right_split[1], theme);
        }
        InputMode::QuickAction => {
            let desired_h = if work_area.width >= 96 { 4 } else { 5 };
            let qa_h = desired_h.min(work_area.height.saturating_sub(4).max(3));

            let right_split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(3), Constraint::Length(qa_h)])
                .split(work_area);

            state.layout.preview_area = right_split[0];
            state.layout.composer_area = Some(right_split[1]);

            render_preview(frame, state, right_split[0], theme);
            render_quick_action_bar(frame, state, right_split[1], now, theme);
        }
        _ => {
            state.layout.preview_area = work_area;
            state.layout.composer_area = None;
            render_preview(frame, state, work_area, theme);
        }
    }
}

fn render_roster(frame: &mut Frame, state: &mut AppState, area: Rect, theme: &Theme) {
    let visible = state.visible_panes();
    let total = state.snapshot.panes.len();
    let collapsed_groups = state.collapsed_group_counts();
    let is_filtered = state.filter != FilterMode::All
        || state.has_active_roster_search()
        || !collapsed_groups.is_empty();
    let title = if !is_filtered {
        format!(" Agents ({}) ", visible.len())
    } else {
        format!(" Agents ({}/{}) ", visible.len(), total)
    };

    let roster_search_editing =
        state.mode == InputMode::Search && state.search_target == SearchTarget::Roster;
    let border_color = if state.drag_state == DragState::ResizingSplit || roster_search_editing {
        theme.accent
    } else if state.mode == InputMode::Browse && state.focus == FocusedPane::Roster {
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

    let roster_inner_full = block.inner(area);
    frame.render_widget(block, area);

    let show_search_bar = (roster_search_editing || state.has_active_roster_search())
        && roster_inner_full.height >= 3;
    let (search_area, after_search) = if show_search_bar {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Min(2)])
            .split(roster_inner_full);
        (Some(chunks[0]), chunks[1])
    } else {
        (None, roster_inner_full)
    };

    let show_collapsed_bar = !collapsed_groups.is_empty() && after_search.height >= 3;
    let (after_collapsed, collapsed_area) = if show_collapsed_bar {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(2), Constraint::Length(1)])
            .split(after_search);
        (chunks[0], Some(chunks[1]))
    } else {
        (after_search, None)
    };

    let unmanaged_notice = state
        .warn_unmanaged_agents
        .then(|| format_unmanaged_notice(&state.snapshot.unmanaged_agents))
        .flatten();
    let show_notice = unmanaged_notice.is_some() && after_collapsed.height >= 4;

    let (roster_inner, notice_area) = if show_notice {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(2), Constraint::Length(2)])
            .split(after_collapsed);
        (chunks[0], Some(chunks[1]))
    } else {
        (after_collapsed, None)
    };

    if let Some(search_rect) = search_area {
        let suffix = if roster_search_editing {
            format!(" ({}/{})", visible.len(), total)
        } else {
            " [Esc clear]".to_string()
        };
        render_inline_search_bar(
            frame,
            search_rect,
            &state.roster_search_query,
            state.roster_search_cursor,
            roster_search_editing,
            &suffix,
            theme,
        );
    }

    if visible.is_empty() {
        let empty_text = if total > 0 {
            let hint = if state.has_active_roster_search() {
                "Press [Esc] to clear search or [f] to cycle filter."
            } else {
                "Press [f] to cycle filter."
            };
            Text::from(vec![
                Line::from(""),
                Line::from(Span::styled(
                    "No panes match the active filter.",
                    Style::default().fg(theme.wait),
                )),
                Line::from(""),
                Line::from(Span::styled(hint, Style::default().fg(theme.muted))),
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

        let paragraph = Paragraph::new(empty_text).wrap(Wrap { trim: false });
        frame.render_widget(paragraph, roster_inner);
        state.layout.roster_inner = roster_inner;
        state.layout.roster_scroll_offset = 0;
    } else {
        let now = Utc::now();
        let selected_idx = state.selected_index();
        let inner_width = roster_inner.width as usize;

        let items: Vec<ListItem<'_>> = visible
            .iter()
            .enumerate()
            .map(|(idx, pane)| {
                let is_fav = state.session_meta.is_favorite(pane);
                let is_pinned = state.pinned_pane_key.as_ref() == Some(&pane.key);
                let group = state.session_meta.group_for(pane);
                let conflict_count =
                    conflicts_for_pane(&state.snapshot.worktree_conflicts, &pane.key).len();
                let pr_status = pr_status_for_pane(&state.snapshot.pr_statuses, &pane.key);
                build_roster_item(
                    pane,
                    Some(idx) == selected_idx,
                    is_fav,
                    is_pinned,
                    group,
                    conflict_count,
                    pr_status,
                    inner_width,
                    now,
                    theme,
                )
            })
            .collect();

        let list = List::new(items).highlight_style(Style::default().bg(theme.selected_bg));

        let mut list_state = ListState::default();
        list_state.select(selected_idx);

        frame.render_stateful_widget(list, roster_inner, &mut list_state);
        state.layout.roster_inner = roster_inner;
        state.layout.roster_scroll_offset = list_state.offset();
    }

    if let Some(collapsed_rect) = collapsed_area {
        let summary = collapsed_groups
            .iter()
            .map(|(g, count)| format!("{g} ({count})"))
            .collect::<Vec<_>>()
            .join(", ");
        let text = format!(" ▸ Collapsed: {summary}  [Z expand]");
        let fitted = truncate_to_width(&text, collapsed_rect.width as usize);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                fitted,
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.header_bg)
                    .add_modifier(Modifier::BOLD),
            ))),
            collapsed_rect,
        );
    }

    if let (Some(notice_rect), Some(notice_text)) = (notice_area, unmanaged_notice) {
        let width = notice_rect.width as usize;
        let divider = "─".repeat(width);
        let text_budget = width.saturating_sub(3); // " ! "
        let fitted = truncate_to_width(&notice_text, text_budget);
        let footer = Paragraph::new(vec![
            Line::from(Span::styled(divider, Style::default().fg(theme.border))),
            Line::from(vec![
                Span::styled(
                    " ! ",
                    Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
                ),
                Span::styled(fitted, Style::default().fg(theme.muted)),
            ]),
        ]);
        frame.render_widget(footer, notice_rect);
    }
}

pub fn format_unmanaged_notice(unmanaged: &[UnmanagedAgent]) -> Option<String> {
    if unmanaged.is_empty() {
        return None;
    }
    let items: Vec<String> = unmanaged
        .iter()
        .map(|u| format!("{} ({})", u.agent.as_str(), u.host))
        .collect();
    Some(format!(
        "{} outside tmux: {}",
        unmanaged.len(),
        items.join(", ")
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_roster_item<'a>(
    pane: &'a TrackedPane,
    selected: bool,
    is_favorite: bool,
    is_pinned: bool,
    group: Option<&str>,
    conflict_count: usize,
    pr_status: Option<&PanePrStatus>,
    inner_width: usize,
    now: DateTime<Utc>,
    theme: &Theme,
) -> ListItem<'a> {
    let (badge, badge_color) = state_badge(&pane.state, theme);
    let marker = if selected { "▸ " } else { "  " };
    let fav_prefix = if is_favorite { "* " } else { "" };
    let prefix_width = marker.width() + fav_prefix.width() + badge.width() + 1;
    let line1_budget = if inner_width == 0 {
        48
    } else {
        inner_width.saturating_sub(prefix_width)
    };

    let session_title = extract_roster_session_title(pane);
    let detail = format_state_detail(&pane.state, &pane.agent);
    let cwd_base = {
        let base = path_basename(&pane.raw.pane_current_path);
        if base.is_empty() || base == "/" || base == "." {
            pane.raw.session_name.clone()
        } else {
            base
        }
    };

    let mut line1_spans = vec![Span::styled(
        marker,
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )];
    if is_favorite {
        line1_spans.push(Span::styled(
            "* ",
            Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
        ));
    }
    line1_spans.push(Span::styled(
        badge,
        Style::default()
            .fg(badge_color)
            .add_modifier(Modifier::BOLD),
    ));
    line1_spans.push(Span::raw(" "));

    let is_alert = pane.state.is_waiting() || pane.state.is_error();
    match (session_title, detail) {
        (Some(title), Some(alert)) if is_alert && !alert.eq_ignore_ascii_case(&title) => {
            let sep_w = 3; // " · "
            if title.width() + sep_w + alert.width() <= line1_budget {
                line1_spans.push(Span::styled(
                    title,
                    Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                ));
                line1_spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
                line1_spans.push(Span::styled(
                    alert,
                    Style::default()
                        .fg(badge_color)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if line1_budget >= 20 {
                let alert_budget = (line1_budget / 2).max(12).min(alert.width());
                let title_budget = line1_budget.saturating_sub(sep_w + alert_budget);
                if title_budget >= 6 {
                    line1_spans.push(Span::styled(
                        truncate_to_width(&title, title_budget),
                        Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                    ));
                    line1_spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
                    line1_spans.push(Span::styled(
                        truncate_to_width(&alert, alert_budget),
                        Style::default()
                            .fg(badge_color)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else {
                    line1_spans.push(Span::styled(
                        truncate_to_width(&alert, line1_budget),
                        Style::default()
                            .fg(badge_color)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
            } else {
                line1_spans.push(Span::styled(
                    truncate_to_width(&alert, line1_budget),
                    Style::default()
                        .fg(badge_color)
                        .add_modifier(Modifier::BOLD),
                ));
            }
        }
        (Some(title), Some(summary))
            if pane.state.is_done() && !summary.eq_ignore_ascii_case(&title) =>
        {
            let sep_w = 3; // " · "
            if title.width() + sep_w + summary.width() <= line1_budget {
                line1_spans.push(Span::styled(
                    title,
                    Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                ));
                line1_spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
                line1_spans.push(Span::styled(summary, Style::default().fg(theme.done)));
            } else if line1_budget >= 20 {
                let title_budget = (line1_budget / 2).min(title.width()).max(8);
                let summary_budget = line1_budget.saturating_sub(sep_w + title_budget);
                line1_spans.push(Span::styled(
                    truncate_to_width(&title, title_budget),
                    Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                ));
                if summary_budget >= 6 {
                    line1_spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
                    line1_spans.push(Span::styled(
                        truncate_to_width(&summary, summary_budget),
                        Style::default().fg(theme.done),
                    ));
                }
            } else {
                line1_spans.push(Span::styled(
                    truncate_to_width(&title, line1_budget),
                    Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                ));
            }
        }
        (Some(title), _) => {
            line1_spans.push(Span::styled(
                truncate_to_width(&title, line1_budget),
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            ));
        }
        (None, Some(desc)) => {
            let desc_color = if is_alert { badge_color } else { theme.text };
            line1_spans.push(Span::styled(
                truncate_to_width(&desc, line1_budget),
                Style::default().fg(desc_color).add_modifier(Modifier::BOLD),
            ));
        }
        (None, None) => {
            line1_spans.push(Span::styled(
                truncate_to_width(&cwd_base, line1_budget),
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            ));
        }
    }

    let agent_name = pane.agent.as_str().to_string();
    let pin_tag = is_pinned.then(|| "[PIN]".to_string());
    let group_tag = group.map(|g| format!("[{g}]"));
    let conflict_tag = (conflict_count > 0).then(|| {
        if conflict_count == 1 {
            "[!1 conflict]".to_string()
        } else {
            format!("[!{conflict_count} conflicts]")
        }
    });
    let pr_badge = pr_status.map(|p| (p.badge.format_compact(), pr_ci_color(p.badge.ci, theme)));
    let loc = format!(
        "{} / {}:{}.{}",
        pane.key.host, pane.raw.session_name, pane.raw.window_index, pane.raw.pane_index
    );
    let elapsed = format_elapsed(pane.state_since, now);
    let token_badge = pane
        .tokens
        .as_ref()
        .and_then(TokenUsage::format_compact_badge);

    // Line 2: [PIN] [group] [!conflict] #PR ci agent · host / session:w.p · elapsed · ctx
    let pin_w = pin_tag.as_ref().map(|p| p.width() + 1).unwrap_or(0);
    let group_w = group_tag.as_ref().map(|g| g.width() + 1).unwrap_or(0);
    let conflict_w = conflict_tag.as_ref().map(|c| c.width() + 1).unwrap_or(0);
    let pr_w = pr_badge.as_ref().map(|(s, _)| s.width() + 1).unwrap_or(0);
    let fixed_w =
        4 + pin_w + group_w + conflict_w + pr_w + agent_name.width() + 3 + elapsed.width();
    let badge_w = token_badge.as_ref().map(|b| 3 + b.width()).unwrap_or(0);
    let include_badge =
        token_badge.is_some() && (inner_width == 0 || fixed_w + badge_w <= inner_width);
    let reserved_w = fixed_w + if include_badge { badge_w } else { 0 };
    let loc_budget = if inner_width == 0 {
        loc.width()
    } else {
        inner_width.saturating_sub(reserved_w + 3) // " · " before loc
    };

    let mut line2_spans = vec![Span::raw("    ")];
    if let Some(ptag) = pin_tag {
        line2_spans.push(Span::styled(
            ptag,
            Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
        ));
        line2_spans.push(Span::raw(" "));
    }
    if let Some(tag) = group_tag {
        line2_spans.push(Span::styled(
            tag,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
        line2_spans.push(Span::raw(" "));
    }
    if let Some(ctag) = conflict_tag {
        line2_spans.push(Span::styled(
            ctag,
            Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
        ));
        line2_spans.push(Span::raw(" "));
    }
    if let Some((pr_text, pr_color)) = pr_badge {
        line2_spans.push(Span::styled(
            pr_text,
            Style::default().fg(pr_color).add_modifier(Modifier::BOLD),
        ));
        line2_spans.push(Span::raw(" "));
    }
    line2_spans.push(Span::styled(agent_name, Style::default().fg(theme.muted)));
    if loc_budget >= 6 {
        line2_spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
        line2_spans.push(Span::styled(
            truncate_to_width(&loc, loc_budget),
            Style::default().fg(theme.muted),
        ));
    }
    line2_spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
    line2_spans.push(Span::styled(elapsed, Style::default().fg(theme.idle)));

    if include_badge {
        if let (Some(tokens), Some(badge_text)) = (pane.tokens.as_ref(), token_badge) {
            let badge_style = token_context_style(tokens, theme);
            line2_spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
            line2_spans.push(Span::styled(badge_text, badge_style));
        }
    }

    let item = ListItem::new(vec![Line::from(line1_spans), Line::from(line2_spans)]);
    if selected {
        item.style(Style::default().bg(theme.selected_bg))
    } else {
        item
    }
}

fn extract_roster_session_title(pane: &TrackedPane) -> Option<String> {
    if let Some(custom) = pane
        .raw
        .custom_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(custom.to_string());
    }

    if let Some(meta_title) = pane
        .raw
        .metadata_for(&pane.agent)
        .and_then(|m| m.title.as_deref())
        .and_then(clean_session_title)
    {
        return Some(meta_title);
    }

    clean_pane_title(&pane.raw.pane_title, &pane.key.host, &pane.agent)
}

fn clean_session_title(raw: &str) -> Option<String> {
    let mut s: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string();

    for prefix in [
        "Antigravity CLI · ",
        "Antigravity CLI - ",
        "Antigravity · ",
        "OpenCode | ",
        "OpenCode · ",
        "OC | ",
        "OC · ",
    ] {
        if s.len() > prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
            s = s[prefix.len()..].trim().to_string();
        }
    }

    // Strip leading status/spinner glyphs (e.g. Claude's `✳ ` or Braille spinners).
    let trimmed = s.trim_start_matches(|c: char| {
        matches!(
            c,
            '\u{2800}'
                ..='\u{28FF}'
                    | '✳'
                    | '●'
                    | '○'
                    | '▸'
                    | '▶'
                    | '⚡'
                    | '◆'
                    | '◇'
                    | '•'
                    | '·'
                    | ' '
        )
    });
    let final_str = trimmed.trim();
    if final_str.is_empty() {
        None
    } else {
        Some(final_str.to_string())
    }
}

fn clean_pane_title(raw: &str, host: &str, agent: &AgentKind) -> Option<String> {
    let cleaned = clean_session_title(raw)?;
    let lower = cleaned.to_ascii_lowercase();

    if lower == host.to_ascii_lowercase()
        || lower == agent.as_str().to_ascii_lowercase()
        || lower == "localhost"
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".home")
        || cleaned.starts_with('/')
        || cleaned.starts_with("~/")
    {
        return None;
    }

    // Skip standard shell window titles like `user@host:~/dir`.
    if let Some((left, right)) = cleaned.split_once('@') {
        if !left.contains(' ') && !left.is_empty() && right.contains(':') {
            return None;
        }
    }

    if matches!(
        lower.as_str(),
        "zsh"
            | "bash"
            | "sh"
            | "fish"
            | "tmux"
            | "ssh"
            | "node"
            | "python"
            | "python3"
            | "claude"
            | "claude code"
            | "codex"
            | "opencode"
            | "pi"
            | "hermes"
            | "agy"
            | "antigravity"
            | "antigravity cli"
            | "gemini"
            | "gemini cli"
            | "aider"
            | "amazon q"
            | "amazonq"
    ) {
        return None;
    }

    Some(cleaned)
}

fn render_pinned_preview(frame: &mut Frame, state: &mut AppState, area: Rect, theme: &Theme) {
    let Some(pane) = state.pinned_pane().cloned() else {
        state.layout.pinned_preview_inner = None;
        state.last_pinned_preview_max_scroll = 0;
        return;
    };

    let is_focused = state.focus == FocusedPane::PinnedPreview && state.mode == InputMode::Browse;
    let border_color = if is_focused {
        theme.border_focus
    } else {
        theme.wait
    };

    let state_desc = match format_state_detail(&pane.state, &pane.agent) {
        Some(detail) => format!("{} ({})", pane.state.label(), truncate_chars(&detail, 24)),
        None => pane.state.label().to_string(),
    };
    let pane_loc = format!(
        "{}:{}.{} ({})",
        pane.raw.session_name, pane.raw.window_index, pane.raw.pane_index, pane.raw.pane_id
    );
    let raw_title = format!(
        " [PIN] {} | {} | {} | {} ",
        pane.key.host, pane_loc, pane.agent, state_desc
    );
    let max_title_w = (area.width as usize).saturating_sub(4);
    let title = if raw_title.width() > max_title_w && max_title_w > 1 {
        format!("{} ", truncate_to_width(&raw_title, max_title_w - 1))
    } else {
        raw_title
    };

    let mut block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));
    if theme.preview_bg != Color::Reset {
        block = block.style(Style::default().bg(theme.preview_bg));
    }

    if state.pinned_preview_scroll.is_some() {
        block = block.title_bottom(
            Line::from(Span::styled(
                " [SCROLLED - P focus / G bottom] ",
                Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Right),
        );
    } else {
        block = block.title_bottom(
            Line::from(Span::styled(
                " [P focus split | p unpin] ",
                Style::default().fg(theme.muted),
            ))
            .alignment(Alignment::Right),
        );
    }

    let inner = block.inner(area);
    state.layout.pinned_preview_inner = Some(inner);

    let wrap_width = if state.preview_wrap {
        inner.width as usize
    } else {
        0
    };
    let cache_key = PreviewCacheKey::for_pane(
        &pane,
        inner.width as usize,
        wrap_width,
        state.theme_name,
        state.preview_colors,
    );
    let cache_hit = state
        .pinned_preview_cache
        .as_ref()
        .is_some_and(|cached| cached.key == cache_key);
    if !cache_hit {
        let wrapped = build_wrapped_preview(
            &pane,
            inner.width as usize,
            wrap_width,
            theme,
            state.preview_colors,
            "(waiting for pinned pane capture...)",
        );
        state.pinned_preview_cache = Some(PreviewRenderCache {
            key: cache_key,
            lines: wrapped.lines,
        });
    }

    let cached_lines = state
        .pinned_preview_cache
        .as_ref()
        .map(|c| c.lines.as_slice())
        .unwrap_or(&[]);
    let total_lines = cached_lines.len().min(u16::MAX as usize) as u16;
    let max_scroll = total_lines.saturating_sub(inner.height);
    state.last_pinned_preview_max_scroll = max_scroll;

    let scroll_y = match state.pinned_preview_scroll {
        Some(offset) => offset.min(max_scroll),
        None => max_scroll,
    };
    state.layout.pinned_preview_scroll_y = scroll_y;

    frame.render_widget(block, area);
    let visible_text = slice_visible_lines(cached_lines, scroll_y, inner.height);
    let mut paragraph = Paragraph::new(visible_text);
    if theme.preview_bg != Color::Reset {
        paragraph = paragraph.style(Style::default().bg(theme.preview_bg));
    }
    frame.render_widget(paragraph, inner);
}

fn render_preview(frame: &mut Frame, state: &mut AppState, area: Rect, theme: &Theme) {
    if state.diff_view.open {
        diff_view::render_diff_preview(frame, state, area, theme);
        return;
    }
    let selected = state.selected_pane().cloned();
    let preview_search_editing =
        state.mode == InputMode::Search && state.search_target == SearchTarget::Preview;
    let border_color = if state.drag_state == DragState::ResizingSplit
        || state.mode == InputMode::Visual
        || preview_search_editing
    {
        theme.accent
    } else if state.focus == FocusedPane::Preview
        && matches!(
            state.mode,
            InputMode::Browse | InputMode::Compose | InputMode::QuickAction
        )
    {
        theme.border_focus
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
        state.preview_soft_wrap_kinds.clear();
        state.preview_synthetic_indents.clear();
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

    let state_desc = match format_state_detail(&pane.state, &pane.agent) {
        Some(detail) => format!("{} ({})", pane.state.label(), truncate_chars(&detail, 36)),
        None => pane.state.label().to_string(),
    };
    let (tier_tag, tier_color) = source_badge(pane.source, theme);

    let pane_loc = format!(
        "{}:{}.{} ({})",
        pane.raw.session_name, pane.raw.window_index, pane.raw.pane_index, pane.raw.pane_id
    );
    let pr_suffix = pr_status_for_pane(&state.snapshot.pr_statuses, &pane.key)
        .map(|p| format!(" | {} ({})", p.branch, p.badge.format_compact()))
        .unwrap_or_default();
    let raw_title = match pane
        .raw
        .custom_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(custom) => format!(
            " {} | {} | {} | {} | {}{} | {} ",
            pane.key.host,
            custom,
            pane_loc,
            pane.agent,
            compact_path(&pane.raw.pane_current_path),
            pr_suffix,
            state_desc,
        ),
        None => format!(
            " {} | {} | {} | {}{} | {} ",
            pane.key.host,
            pane_loc,
            pane.agent,
            compact_path(&pane.raw.pane_current_path),
            pr_suffix,
            state_desc,
        ),
    };
    let source_width = tier_tag.width() + 4; // " [TAG] "
    let max_left_width = (area.width as usize).saturating_sub(2 + source_width);
    let title = if raw_title.width() > max_left_width && max_left_width > 1 {
        format!("{} ", truncate_to_width(&raw_title, max_left_width - 1))
    } else {
        raw_title
    };
    let source_title = Line::from(vec![
        Span::styled(
            " [",
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            tier_tag,
            Style::default().fg(tier_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "] ",
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::BOLD),
        ),
    ])
    .right_aligned();

    let mut block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ))
        .title(source_title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));
    if theme.preview_bg != Color::Reset {
        block = block.style(Style::default().bg(theme.preview_bg));
    }

    let visual_mode = state.visual_mode();
    let has_selection = state.preview_selection.is_some_and(|s| s.is_non_empty());
    let has_draft = state.mode != InputMode::Compose && state.has_draft_for_selected();
    let is_scrolled = state.preview_scroll.is_some();
    let sel_badge = match visual_mode {
        Some(mode) => format!(
            " [{} - arrows/hjkl move, y yank, Esc cancel] ",
            mode.badge()
        ),
        None => " [SELECTED - y to copy / Esc clear] ".to_string(),
    };
    let scroll_badge = if has_draft {
        " [DRAFT: i | SCROLLED: G] "
    } else {
        " [SCROLLED - press G / scroll down] "
    };

    if has_selection
        && is_scrolled
        && (area.width.saturating_sub(2) as usize) < sel_badge.len() + scroll_badge.len()
    {
        let short_sel = match visual_mode {
            Some(mode) => format!(" [{}: y/Esc ", mode.badge()),
            None => " [SELECTED: y/Esc ".to_string(),
        };
        block = block.title_bottom(
            Line::from(vec![
                Span::styled(
                    short_sel,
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
        } else if let Some(tokens) = pane.tokens.as_ref() {
            let draft_badge = " [DRAFT - i resume] ";
            let right_reserved = if is_scrolled {
                scroll_badge.len()
            } else if has_draft {
                draft_badge.len()
            } else {
                0
            };
            let avail_bottom =
                (area.width.saturating_sub(2) as usize).saturating_sub(right_reserved);
            if let Some(token_line) = build_preview_token_footer(tokens, avail_bottom, theme) {
                block = block.title_bottom(token_line.alignment(Alignment::Left));
            }
        }

        if is_scrolled {
            block = block.title_bottom(
                Line::from(Span::styled(
                    scroll_badge,
                    Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
                ))
                .alignment(Alignment::Right),
            );
        } else if has_draft {
            block = block.title_bottom(
                Line::from(Span::styled(
                    " [DRAFT - i resume] ",
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ))
                .alignment(Alignment::Right),
            );
        }
    }

    let inner_full = block.inner(area);
    let pane_conflicts: Vec<String> =
        conflicts_for_pane(&state.snapshot.worktree_conflicts, &pane.key)
            .into_iter()
            .map(|c| c.path.clone())
            .collect();
    let (conflict_bar_area, inner_after_conflict) =
        if !pane_conflicts.is_empty() && inner_full.height >= 4 {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(2)])
                .split(inner_full);
            (Some(chunks[0]), chunks[1])
        } else {
            (None, inner_full)
        };
    let pane_note = state.session_meta.note_for(&pane).map(ToString::to_string);
    let (note_bar_area, inner_after_note) =
        if pane_note.is_some() && inner_after_conflict.height >= 4 {
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(2)])
                .split(inner_after_conflict);
            (Some(chunks[0]), chunks[1])
        } else {
            (None, inner_after_conflict)
        };
    let show_preview_search_bar = preview_search_editing && inner_after_note.height >= 3;
    let (inner, search_bar_area) = if show_preview_search_bar {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(2), Constraint::Length(1)])
            .split(inner_after_note);
        (chunks[0], Some(chunks[1]))
    } else {
        (inner_after_note, None)
    };

    let wrap_width = if state.preview_wrap {
        inner.width as usize
    } else {
        0
    };
    let cache_key = PreviewCacheKey::for_pane(
        &pane,
        inner.width as usize,
        wrap_width,
        state.theme_name,
        state.preview_colors,
    );
    let cache_hit = state
        .preview_cache
        .as_ref()
        .is_some_and(|cached| cached.key == cache_key);
    if !cache_hit {
        let wrapped = build_wrapped_preview(
            &pane,
            inner.width as usize,
            wrap_width,
            theme,
            state.preview_colors,
            "(waiting for pane capture...)",
        );
        state.preview_plain_lines = wrapped.plain_lines;
        state.preview_soft_wrapped = wrapped.soft_wrapped;
        state.preview_soft_wrap_kinds = wrapped.soft_wrap_kinds;
        state.preview_synthetic_indents = wrapped.synthetic_indents;
        state.preview_cache = Some(PreviewRenderCache {
            key: cache_key,
            lines: wrapped.lines,
        });
    }

    let cached_len = state
        .preview_cache
        .as_ref()
        .map(|c| c.lines.len())
        .unwrap_or(0);
    let total_lines = cached_len.min(u16::MAX as usize) as u16;
    let max_scroll = total_lines.saturating_sub(inner.height);
    state.last_preview_max_scroll = max_scroll;
    state.layout.preview_inner = inner;

    let has_search = state.has_active_preview_search();
    if has_search {
        state.recompute_preview_search_matches(false);
    }

    let scroll_y = match state.preview_scroll {
        Some(offset) => offset.min(max_scroll),
        None => max_scroll,
    };

    state.layout.preview_scroll_y = scroll_y;

    let active_selection = state.preview_selection.filter(|sel| sel.is_non_empty());
    let (preview_text, render_scroll_y) = if has_search || active_selection.is_some() {
        let mut full_text = Text::from(
            state
                .preview_cache
                .as_ref()
                .map(|c| c.lines.clone())
                .unwrap_or_default(),
        );
        if has_search {
            let match_style = Style::default()
                .bg(theme.wait)
                .fg(theme.badge_fg)
                .add_modifier(Modifier::BOLD);
            let active_style = Style::default()
                .bg(theme.accent)
                .fg(theme.badge_fg)
                .add_modifier(Modifier::BOLD);
            apply_search_highlights(
                &mut full_text,
                &state.preview_search_matches,
                state.preview_search_index,
                match_style,
                active_style,
            );
        }
        if let Some(sel) = active_selection {
            let sel_style = Style::default()
                .bg(theme.preview_sel_bg)
                .fg(theme.preview_sel_fg);
            let cursor_style = Style::default()
                .bg(theme.accent)
                .fg(theme.badge_fg)
                .add_modifier(Modifier::BOLD);
            apply_selection_highlight(&mut full_text, sel, sel_style, cursor_style);
        }
        (full_text, scroll_y)
    } else {
        let cached_lines = state
            .preview_cache
            .as_ref()
            .map(|c| c.lines.as_slice())
            .unwrap_or(&[]);
        (slice_visible_lines(cached_lines, scroll_y, inner.height), 0)
    };

    if has_search && !preview_search_editing && !has_selection {
        let count_str = format_search_match_count(
            state.preview_search_matches.len(),
            state.preview_search_index,
        );
        let badge = format!(
            " [/{} {} - n/N, Esc] ",
            truncate_chars(&state.preview_search_query, 24),
            count_str
        );
        block = block.title_bottom(
            Line::from(Span::styled(
                badge,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Left),
        );
    }

    frame.render_widget(block, area);
    if let Some(conflict_rect) = conflict_bar_area {
        let first = pane_conflicts.first().map(String::as_str).unwrap_or("");
        let extra = pane_conflicts.len().saturating_sub(1);
        let msg = if extra > 0 {
            format!(
                " ! Worktree conflict: {first} (+{extra} more) also modified in another worktree"
            )
        } else {
            format!(" ! Worktree conflict: {first} also modified in another worktree")
        };
        let fitted = truncate_to_width(&msg, conflict_rect.width as usize);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                fitted,
                Style::default()
                    .fg(theme.err)
                    .bg(theme.header_bg)
                    .add_modifier(Modifier::BOLD),
            )))
            .style(Style::default().bg(theme.header_bg)),
            conflict_rect,
        );
    }
    if let (Some(note_rect), Some(note_text)) = (note_bar_area, pane_note) {
        let prefix = " Note: ";
        let budget = (note_rect.width as usize).saturating_sub(prefix.width());
        let fitted = truncate_to_width(&note_text, budget);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    prefix,
                    Style::default()
                        .fg(theme.accent)
                        .bg(theme.header_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(fitted, Style::default().fg(theme.text).bg(theme.header_bg)),
            ]))
            .style(Style::default().bg(theme.header_bg)),
            note_rect,
        );
    }
    let mut paragraph = Paragraph::new(preview_text).scroll((render_scroll_y, 0));
    if theme.preview_bg != Color::Reset {
        paragraph = paragraph.style(Style::default().bg(theme.preview_bg));
    }
    frame.render_widget(paragraph, inner);

    if let Some(search_rect) = search_bar_area {
        let suffix = if state.has_active_preview_search() {
            format!(
                " [{}]",
                format_search_match_count(
                    state.preview_search_matches.len(),
                    state.preview_search_index
                )
            )
        } else {
            String::new()
        };
        render_inline_search_bar(
            frame,
            search_rect,
            &state.preview_search_query,
            state.preview_search_cursor,
            true,
            &suffix,
            theme,
        );
    }
}

fn render_bottom_bar(frame: &mut Frame, state: &AppState, area: Rect, now: Instant, theme: &Theme) {
    let bg = Style::default().bg(theme.header_bg).fg(theme.muted);
    let (badge_label, badge_bg, hints) = match state.mode {
        InputMode::Compose => (
            " INSERT ",
            theme.accent,
            " Enter send  Alt+Enter newline  Ctrl+V paste/img  Esc navigate (keeps draft)  Ctrl+C discard",
        ),
        InputMode::Rename => (
            " RENAME ",
            theme.accent,
            " Enter save (empty resets to auto)  Ctrl+U clear  Ctrl+W del word  Esc cancel",
        ),
        InputMode::Lifecycle => (
            " CLOSE ",
            theme.err,
            " j/k/1-3 choose action  Space/w toggle worktree  f force dirty  Enter confirm  Esc cancel",
        ),
        InputMode::Handoff => (
            " HANDOFF ",
            theme.accent,
            " j/k choose agent  p/Space toggle prompt  w/Tab placement  Enter launch  Esc cancel",
        ),
        InputMode::SessionMeta => (
            " META ",
            theme.accent,
            " Tab switch Group/Note  Enter save (empty clears)  Ctrl+U clear  Esc cancel",
        ),
        InputMode::Search => match state.search_target {
            SearchTarget::Roster => (
                " SEARCH ",
                theme.accent,
                " Filter agents (~term searches scrollback)  Enter lock  Ctrl+U clear  Esc cancel",
            ),
            SearchTarget::Preview => (
                " SEARCH ",
                theme.accent,
                " Search scrollback  Enter lock (n/N jump)  Ctrl+U clear  Esc cancel",
            ),
        },
        InputMode::QuickAction => (
            " ACTION ",
            theme.accent,
            " Arrows/Tab/Space navigate  y/n/1-9/Enter confirm  e Esc  c Ctrl+C  Esc close",
        ),
        InputMode::Visual => {
            let mode = state.visual_mode().unwrap_or(SelectionMode::Char);
            let label = match mode {
                SelectionMode::Char => " VISUAL ",
                SelectionMode::Line => " V-LINE ",
                SelectionMode::Block => " V-BLOCK ",
            };
            (
                label,
                theme.accent,
                " hjkl/Arrows select  w/b word  0/$ line  Ctrl+u/d/b/f page  v/V/Ctrl+V mode  y yank  Esc cancel",
            )
        }
        InputMode::Browse if state.diff_view.open => (
            " DIFF ",
            theme.accent,
            " D live  b scope  S split  F files  (/) file  {/} hunk  j/k scroll  v select  r refresh  h agents  ? help",
        ),
        InputMode::Browse if state.focus == FocusedPane::PinnedPreview => (
            " PINNED ",
            theme.wait,
            " P active preview  p unpin  h agents  j/k scroll  Ctrl+b/f page  gg/G top/bot  ? help",
        ),
        InputMode::Browse if state.focus == FocusedPane::Preview => (
            " NORMAL ",
            theme.border_focus,
            " h agents  j/k scroll  / search (n/N)  Ctrl+b/f page  gg/G top/bot  D diff  i insert  v select  ? help",
        ),
        _ => (
            " AGENTS ",
            theme.muted,
            " h/l pane  j/k nav  / search  Tab next  N new  a act  i insert  f filter  s sort  t theme  ? help  q quit",
        ),
    };

    let left_line = Line::from(vec![
        Span::styled(
            badge_label,
            Style::default()
                .bg(badge_bg)
                .fg(theme.badge_fg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(hints, bg),
    ]);

    if let Some((toast_msg, is_error)) = state.active_toast(now) {
        let toast_display = format!(" {toast_msg} ");
        let toast_width = (toast_display.width() as u16).min(area.width);
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(0), Constraint::Length(toast_width)])
            .split(area);

        frame.render_widget(Paragraph::new(left_line).style(bg), chunks[0]);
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
        frame.render_widget(Paragraph::new(left_line).style(bg), area);
    }
}

fn render_composer(frame: &mut Frame, state: &AppState, area: Rect, theme: &Theme) {
    let target_label = state
        .modal_target_pane()
        .map(|p| format!("{}:{} ({})", p.key.host, p.key.pane_id, p.agent))
        .unwrap_or_else(|| "none".to_string());

    let full_title = if state.composer_attachments.is_empty() {
        format!(
            " Send prompt to {target_label} - Enter send, Alt+Enter nl, Ctrl+V paste/img, Esc nav "
        )
    } else {
        format!(
            " Send prompt to {target_label} - Enter send, Ctrl+V img, Ctrl+X drop img, Esc nav "
        )
    };
    let max_title_width = area.width.saturating_sub(2) as usize;
    let title = if full_title.width() <= max_title_width {
        full_title
    } else {
        let compact = format!(" Send prompt to {target_label} - Enter/Esc ");
        if compact.width() <= max_title_width {
            compact
        } else if max_title_width > 1 {
            format!("{} ", truncate_to_width(&compact, max_title_width - 1))
        } else {
            compact
        }
    };

    let mut block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent));

    if !state.composer_attachments.is_empty() {
        block = block.title_bottom(
            Line::from(Span::styled(
                " Ctrl+X drop img ",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Right),
        );
    }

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

    let lines = if area.width >= 96 {
        vec![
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
        ]
    } else {
        vec![
            Line::from(vec![
                key_span(" [Arrows/Tab/Space/BS]", theme),
                Span::styled(
                    " Navigate & toggle (stays open)",
                    Style::default().fg(theme.text),
                ),
            ]),
            Line::from(vec![
                key_span(" [Enter]", theme),
                Span::styled(
                    " Confirm  ",
                    Style::default().fg(theme.done).add_modifier(Modifier::BOLD),
                ),
                key_span("[y]", theme),
                Span::styled(" Yes ", Style::default().fg(theme.text)),
                key_span("[n]", theme),
                Span::styled(" No ", Style::default().fg(theme.text)),
                key_span("[1-9]", theme),
                Span::styled(" Pick ", Style::default().fg(theme.text)),
                key_span("[e]", theme),
                Span::styled(" Esc ", Style::default().fg(theme.text)),
                key_span("[c]", theme),
                Span::styled(" ^C ", Style::default().fg(theme.err)),
                key_span("[Esc/q]", theme),
                Span::styled(" Close", Style::default().fg(theme.muted)),
            ]),
        ]
    };

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, area);
}

fn render_help_modal(frame: &mut Frame, area: Rect, theme: &Theme) {
    let popup = centered_rect(86, 34, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            " atm Keybindings & Detection Legend ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(
            Line::from(Span::styled(
                " Ctrl+h / Ctrl+j / Ctrl+k / Ctrl+l remain unbound for tmux/nvim navigation ",
                Style::default().fg(theme.muted),
            ))
            .alignment(Alignment::Center),
        )
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.modal_bg));

    let lines = vec![
        Line::from(Span::styled(
            "Navigation & Inspection",
            Style::default().fg(theme.work).add_modifier(Modifier::BOLD),
        )),
        help_row(
            "h / l / Enter",
            "Switch focus between Agents pane and Working pane",
            theme,
        ),
        help_row(
            "j / k / Up / Down",
            "Select agent (Agents) or scroll history (Working pane)",
            theme,
        ),
        help_row("Tab / n", "Jump to next pane needing attention", theme),
        help_row(
            "PgDn/Up Ctrl+f/b/d/u",
            "Page / half-page scroll (gg / G top / bottom)",
            theme,
        ),
        help_row(
            "D / b / S / F",
            "Toggle Git Diff / scope (working/branch) / split / files",
            theme,
        ),
        help_row(
            "p / P",
            "Pin or unpin pane for split preview / toggle split focus",
            theme,
        ),
        help_row(
            "f / s / t / w / r",
            "Filter / sort / theme / toggle wrap / refresh",
            theme,
        ),
        help_row(
            "/  (n / N in preview)",
            "Filter agents (~term for scrollback) or search history",
            theme,
        ),
        Line::from(""),
        Line::from(Span::styled(
            "Mouse & Visual Selection",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )),
        help_row(
            "v / V / Ctrl+V + y",
            "Visual char / line / block select in Working pane & yank",
            theme,
        ),
        help_row(
            "Click / Wheel / Drag",
            "Focus pane / scroll / drag-copy text / resize split ([ ])",
            theme,
        ),
        help_row(
            "m / Ctrl+V / Cmd+V",
            "Toggle mouse capture / paste text or image (Ctrl+X drop)",
            theme,
        ),
        Line::from(""),
        Line::from(Span::styled(
            "Safe Pane Actions",
            Style::default().fg(theme.done).add_modifier(Modifier::BOLD),
        )),
        help_row(
            "N / +",
            "Launch a new agent locally or over SSH (with git worktree/branch)",
            theme,
        ),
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
        help_row(
            ", / R",
            "Rename agent (@atm_name + tmux window; empty resets)",
            theme,
        ),
        help_row(
            "* / M / z / Z",
            "Favorite / edit group & note / collapse group / expand all",
            theme,
        ),
        help_row(
            "x / X",
            "Stop or kill agent session (optional linked worktree cleanup)",
            theme,
        ),
        help_row(
            "H",
            "Hand off task to another installed agent in the same workspace",
            theme,
        ),
        help_row(
            "g / c",
            "Jump to local tmux pane / copy pane locator",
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
    ];

    let paragraph = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, popup);
}

fn render_rename_modal(frame: &mut Frame, state: &AppState, area: Rect, theme: &Theme) {
    let popup = centered_rect(72, 7, area);
    frame.render_widget(Clear, popup);

    let target = state
        .modal_target_pane()
        .map(|p| {
            format!(
                "{} / {}:{}.{} ({})",
                p.key.host, p.raw.session_name, p.raw.window_index, p.raw.pane_index, p.agent
            )
        })
        .unwrap_or_else(|| "none".to_string());

    let title_budget = popup.width.saturating_sub(2) as usize;
    let raw_title = format!(" Rename Agent -> {target} ");
    let title = if raw_title.width() > title_budget && title_budget > 1 {
        format!("{} ", truncate_to_width(&raw_title, title_budget - 1))
    } else {
        raw_title
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.modal_bg));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.width < 4 || inner.height < 3 {
        return;
    }

    let prompt_prefix = " > ";
    let avail = (inner.width as usize).saturating_sub(prompt_prefix.width() + 1);
    let chars: Vec<char> = state.rename_input.chars().collect();
    let cursor_idx = state.rename_cursor.min(chars.len());

    let mut start_idx = 0usize;
    let prefix_width: usize = chars[..cursor_idx]
        .iter()
        .map(|&c| UnicodeWidthChar::width(c).unwrap_or(0))
        .sum();
    if prefix_width > avail {
        let mut skipped = 0usize;
        while start_idx < cursor_idx && prefix_width.saturating_sub(skipped) > avail {
            skipped += UnicodeWidthChar::width(chars[start_idx]).unwrap_or(0);
            start_idx += 1;
        }
    }

    let mut visible = String::new();
    let mut used_w = 0usize;
    let mut cursor_x_offset = 0usize;
    for (idx, &ch) in chars.iter().enumerate().skip(start_idx) {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used_w + w > avail + 1 {
            break;
        }
        if idx < cursor_idx {
            cursor_x_offset += w;
        }
        visible.push(ch);
        used_w += w;
    }

    let mut rows = vec![
        Line::from(Span::styled(
            " Sets @atm_name and renames tmux window (leave empty to reset):",
            Style::default().fg(theme.muted),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                prompt_prefix,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                visible,
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            ),
        ]),
    ];
    if inner.height >= 5 {
        rows.push(Line::from(""));
        rows.push(Line::from(vec![
            key_span(" [Enter]", theme),
            Span::styled(" Save   ", Style::default().fg(theme.done)),
            key_span("[Ctrl+U]", theme),
            Span::styled(" Clear   ", Style::default().fg(theme.text)),
            key_span("[Ctrl+W]", theme),
            Span::styled(" Del word   ", Style::default().fg(theme.text)),
            key_span("[Esc]", theme),
            Span::styled(" Cancel", Style::default().fg(theme.muted)),
        ]));
    }

    frame.render_widget(Paragraph::new(rows), inner);

    let cursor_x = (inner.x + prompt_prefix.width() as u16 + cursor_x_offset as u16)
        .min(inner.right().saturating_sub(1));
    let cursor_y = inner.y + 2;
    if cursor_y < inner.bottom() {
        frame.set_cursor_position((cursor_x, cursor_y));
    }
}

fn render_handoff_modal(frame: &mut Frame, state: &AppState, area: Rect, theme: &Theme) {
    let Some(pane) = state.modal_target_pane() else {
        return;
    };
    let Some(modal) = state.handoff_modal.as_ref() else {
        return;
    };

    let popup = centered_rect(82, 22, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .title(Span::styled(
            format!(
                " Cross-Agent Handoff ({} on {}) ",
                pane.agent, pane.key.host
            ),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(
            Line::from(Span::styled(
                " j/k select agent  p/Space prompt  w/Tab placement  Enter hand off  Esc cancel ",
                Style::default().fg(theme.muted),
            ))
            .alignment(Alignment::Center),
        )
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.modal_bg));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width < 10 || inner.height < 6 {
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(" Workspace: ", Style::default().fg(theme.muted)),
        Span::styled(
            truncate_to_width(
                &compact_path(&pane.raw.pane_current_path),
                inner.width.saturating_sub(14) as usize,
            ),
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
    ]));

    if modal.inspecting {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(
                " Inspecting installed agents and git status on {}...",
                pane.key.host
            ),
            Style::default().fg(theme.muted),
        )));
    } else if modal.launching {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            " Launching replacement agent in workspace...",
            Style::default().fg(theme.work).add_modifier(Modifier::BOLD),
        )));
    } else {
        let branch_label = modal.git_branch.as_deref().unwrap_or("not a git checkout");
        let dirty_label = if modal.dirty_files.is_empty() {
            "clean".to_string()
        } else {
            format!("{} modified file(s)", modal.dirty_files.len())
        };
        lines.push(Line::from(vec![
            Span::styled(" Git state: ", Style::default().fg(theme.muted)),
            Span::styled(
                format!("{branch_label} ({dirty_label})"),
                Style::default().fg(theme.done),
            ),
        ]));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            " Choose replacement agent:",
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        )));

        if modal.candidates.is_empty() {
            lines.push(Line::from(Span::styled(
                "   (No installed agents detected on this host)",
                Style::default().fg(theme.err),
            )));
        } else {
            for (idx, agent) in modal.candidates.iter().take(7).enumerate() {
                let selected = idx == modal.selected_idx;
                let marker = if selected { " ▸ " } else { "   " };
                let style = if selected {
                    Style::default()
                        .bg(theme.selected_bg)
                        .fg(theme.text)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.text)
                };
                lines.push(Line::from(Span::styled(
                    format!("{marker}{}  ({})", agent.display_name, agent.launch_command),
                    style,
                )));
            }
        }

        lines.push(Line::from(""));
        let prompt_box = if modal.include_prompt { "[x]" } else { "[ ]" };
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {prompt_box} "),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "Stage handoff summary prompt in composer ({} recent lines)",
                    modal.recent_context.len()
                ),
                Style::default().fg(theme.text),
            ),
        ]));
        lines.push(Line::from(vec![
            Span::styled(" Placement [w]: ", Style::default().fg(theme.muted)),
            Span::styled(
                modal.placement.label(),
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            ),
        ]));
    }

    if let Some(err) = modal.error.as_deref() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(" Error: {err}"),
            Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
        )));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_lifecycle_modal(frame: &mut Frame, state: &AppState, area: Rect, theme: &Theme) {
    let Some(modal) = state.lifecycle_modal.as_ref() else {
        return;
    };

    let popup = centered_rect(82, 18, area);
    frame.render_widget(Clear, popup);

    let target_desc = state
        .modal_target_pane()
        .map(|p| {
            format!(
                "{} / {}:{}.{} ({}) [{}]",
                p.key.host,
                p.raw.session_name,
                p.raw.window_index,
                p.raw.pane_index,
                p.agent,
                p.state
            )
        })
        .unwrap_or_else(|| "none".to_string());
    let target_dir = state
        .modal_target_pane()
        .map(|p| compact_path(&p.raw.pane_current_path))
        .unwrap_or_default();

    let block = Block::default()
        .title(Span::styled(
            " Session Lifecycle — Confirm Action ",
            Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.err))
        .style(Style::default().bg(theme.modal_bg));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.width < 10 || inner.height < 6 {
        return;
    }

    let mut lines = vec![
        Line::from(vec![
            Span::styled(" Target: ", Style::default().fg(theme.muted)),
            Span::styled(
                truncate_to_width(&target_desc, inner.width.saturating_sub(10) as usize),
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled(" Dir:    ", Style::default().fg(theme.muted)),
            Span::styled(
                truncate_to_width(&target_dir, inner.width.saturating_sub(10) as usize),
                Style::default().fg(theme.muted),
            ),
        ]),
        Line::from(""),
    ];

    for (idx, action) in SessionLifecycleAction::ALL.iter().enumerate() {
        let selected = *action == modal.action;
        let marker = if selected { "▸ " } else { "  " };
        let num = idx + 1;
        let label_color = if selected {
            if *action == SessionLifecycleAction::GracefulStop {
                theme.accent
            } else {
                theme.err
            }
        } else {
            theme.text
        };
        let row_bg = if selected {
            theme.selected_bg
        } else {
            theme.modal_bg
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {marker}[{num}] "),
                Style::default()
                    .fg(theme.accent)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:<15}", action.label()),
                Style::default()
                    .fg(label_color)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                action.description(),
                Style::default().fg(theme.muted).bg(row_bg),
            ),
        ]));
    }

    if modal.action == SessionLifecycleAction::KillSession && modal.other_panes_in_session > 0 {
        lines.push(Line::from(Span::styled(
            format!(
                " ! Session has {} other tracked pane(s); non-agent panes will block Kill Session.",
                modal.other_panes_in_session
            ),
            Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
        )));
    }

    lines.push(Line::from(""));

    if modal.inspecting_worktree {
        lines.push(Line::from(Span::styled(
            " Inspecting git worktree status...",
            Style::default().fg(theme.muted),
        )));
    } else if let Some(err) = modal.worktree_error.as_deref() {
        lines.push(Line::from(Span::styled(
            format!(" Worktree check unavailable: {err}"),
            Style::default().fg(theme.muted),
        )));
    } else if let Some(wt) = modal.worktree_info.as_ref() {
        if wt.is_linked_worktree {
            let wt_path = wt.worktree_path.as_deref().unwrap_or("");
            let branch = wt.branch.as_deref().unwrap_or("detached");
            let can_toggle = modal.action.allows_worktree_cleanup();
            let checkbox = if modal.remove_worktree { "[x]" } else { "[ ]" };
            let wt_style = if can_toggle {
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted)
            };
            lines.push(Line::from(vec![
                Span::styled(format!(" {checkbox} "), wt_style),
                Span::styled(
                    format!(
                        "Remove linked git worktree ({branch}): {}",
                        compact_path(wt_path)
                    ),
                    wt_style,
                ),
            ]));
            if !can_toggle {
                lines.push(Line::from(Span::styled(
                    "     (Select Kill Pane or Kill Session to enable worktree removal)",
                    Style::default().fg(theme.muted),
                )));
            } else if wt.is_dirty {
                let force_box = if modal.force_dirty_worktree {
                    "[x]"
                } else {
                    "[ ]"
                };
                lines.push(Line::from(Span::styled(
                    format!(
                        " ! Worktree has {} uncommitted change(s). {force_box} Press [f] to force-remove dirty worktree.",
                        wt.dirty_count
                    ),
                    Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
                )));
            }
        } else {
            lines.push(Line::from(Span::styled(
                " Worktree cleanup: not a linked worktree (main checkout is never removed).",
                Style::default().fg(theme.muted),
            )));
        }
    }

    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        key_span(" [j/k / 1-3]", theme),
        Span::styled(" Select   ", Style::default().fg(theme.text)),
        key_span("[Space/w]", theme),
        Span::styled(" Worktree   ", Style::default().fg(theme.text)),
        key_span("[Enter]", theme),
        Span::styled(
            " Confirm   ",
            Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
        ),
        key_span("[Esc/q]", theme),
        Span::styled(" Cancel", Style::default().fg(theme.muted)),
    ]));

    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(paragraph, inner);
}

fn render_session_meta_modal(frame: &mut Frame, state: &AppState, area: Rect, theme: &Theme) {
    let Some(modal) = state.session_meta_modal.as_ref() else {
        return;
    };

    let popup = centered_rect(76, 11, area);
    frame.render_widget(Clear, popup);

    let target = state
        .modal_target_pane()
        .map(|p| {
            format!(
                "{} / {}:{}.{} ({})",
                p.key.host, p.raw.session_name, p.raw.window_index, p.raw.pane_index, p.agent
            )
        })
        .unwrap_or_else(|| "none".to_string());
    let title_budget = popup.width.saturating_sub(2) as usize;
    let raw_title = format!(" Session Group & Note -> {target} ");
    let title = if raw_title.width() > title_budget && title_budget > 1 {
        format!("{} ", truncate_to_width(&raw_title, title_budget - 1))
    } else {
        raw_title
    };

    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.modal_bg));

    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.width < 12 || inner.height < 6 {
        return;
    }

    let label_w = 10usize;
    let field_budget = (inner.width as usize).saturating_sub(label_w + 1);

    let group_active = modal.field == SessionMetaField::Group;
    let note_active = modal.field == SessionMetaField::Note;

    let (group_vis, group_cursor_x) =
        slice_input_for_cursor(&modal.group_input, modal.group_cursor, field_budget);
    let (note_vis, note_cursor_x) =
        slice_input_for_cursor(&modal.note_input, modal.note_cursor, field_budget);

    let group_marker = if group_active {
        "▸ Group: "
    } else {
        "  Group: "
    };
    let note_marker = if note_active {
        "▸ Note:  "
    } else {
        "  Note:  "
    };

    let group_bg = if group_active {
        theme.selected_bg
    } else {
        theme.modal_bg
    };
    let note_bg = if note_active {
        theme.selected_bg
    } else {
        theme.modal_bg
    };

    let rows = vec![
        Line::from(Span::styled(
            " Stored locally under ~/.local/state/atm/session_meta.json (empty clears):",
            Style::default().fg(theme.muted),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                group_marker,
                Style::default()
                    .fg(if group_active {
                        theme.accent
                    } else {
                        theme.muted
                    })
                    .bg(group_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                group_vis,
                Style::default()
                    .fg(theme.text)
                    .bg(group_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                note_marker,
                Style::default()
                    .fg(if note_active {
                        theme.accent
                    } else {
                        theme.muted
                    })
                    .bg(note_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                note_vis,
                Style::default()
                    .fg(theme.text)
                    .bg(note_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            key_span(" [Tab]", theme),
            Span::styled(" Switch field   ", Style::default().fg(theme.text)),
            key_span("[Enter]", theme),
            Span::styled(" Save   ", Style::default().fg(theme.done)),
            key_span("[Ctrl+U]", theme),
            Span::styled(" Clear   ", Style::default().fg(theme.text)),
            key_span("[Esc]", theme),
            Span::styled(" Cancel", Style::default().fg(theme.muted)),
        ]),
    ];

    frame.render_widget(Paragraph::new(rows), inner);

    let (cursor_row, cursor_x_offset) = if group_active {
        (2u16, group_cursor_x)
    } else {
        (4u16, note_cursor_x)
    };
    let cursor_x = (inner.x + group_marker.width() as u16 + cursor_x_offset as u16)
        .min(inner.right().saturating_sub(1));
    let cursor_y = inner.y + cursor_row;
    if cursor_y < inner.bottom() {
        frame.set_cursor_position((cursor_x, cursor_y));
    }
}

fn slice_input_for_cursor(input: &str, cursor: usize, avail: usize) -> (String, usize) {
    let chars: Vec<char> = input.chars().collect();
    let cursor_idx = cursor.min(chars.len());
    let mut start_idx = 0usize;
    let prefix_width: usize = chars[..cursor_idx]
        .iter()
        .map(|&c| UnicodeWidthChar::width(c).unwrap_or(0))
        .sum();
    if prefix_width > avail {
        let mut skipped = 0usize;
        while start_idx < cursor_idx && prefix_width.saturating_sub(skipped) > avail {
            skipped += UnicodeWidthChar::width(chars[start_idx]).unwrap_or(0);
            start_idx += 1;
        }
    }

    let mut visible = String::new();
    let mut used_w = 0usize;
    let mut cursor_x_offset = 0usize;
    for (idx, &ch) in chars.iter().enumerate().skip(start_idx) {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used_w + w > avail + 1 {
            break;
        }
        if idx < cursor_idx {
            cursor_x_offset += w;
        }
        visible.push(ch);
        used_w += w;
    }
    (visible, cursor_x_offset)
}

fn render_launch_modal(frame: &mut Frame, state: &AppState, area: Rect, theme: &Theme) {
    let Some(modal) = &state.launch_modal else {
        return;
    };

    let popup = centered_rect(86, 24, area);
    frame.render_widget(Clear, popup);

    let step_idx = match modal.step {
        LaunchStep::Host | LaunchStep::InspectingHost => 1,
        LaunchStep::Agent => 2,
        LaunchStep::Directory | LaunchStep::InspectingDir | LaunchStep::SessionMode => 3,
        LaunchStep::GitOptions | LaunchStep::BranchName => 4,
        LaunchStep::TmuxTarget | LaunchStep::Launching => 5,
    };

    let mut block = Block::default()
        .title(Span::styled(
            format!(" Launch New Agent ({step_idx}/5) "),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.modal_bg));

    let footer_hint = if modal.is_text_step() {
        " Enter confirm  Tab pick/cycle  Ctrl+W/U edit  Shift+Tab/Ctrl+B back  Esc cancel "
    } else {
        " j/k/Arrows select  Enter confirm  Backspace/Ctrl+B back  Esc cancel "
    };
    block = block.title_bottom(
        Line::from(Span::styled(footer_hint, Style::default().fg(theme.muted)))
            .alignment(Alignment::Center),
    );

    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.width < 4 || inner.height < 4 {
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();

    // Compact breadcrumb showing prior selections.
    let mut crumbs: Vec<Span<'static>> = Vec::new();
    let step_labels = ["1.Host", "2.Agent", "3.Dir", "4.Git", "5.Tmux"];
    for (i, label) in step_labels.iter().enumerate() {
        if i > 0 {
            crumbs.push(Span::styled(" › ", Style::default().fg(theme.muted)));
        }
        let st = match (i + 1).cmp(&step_idx) {
            std::cmp::Ordering::Equal => Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            std::cmp::Ordering::Less => Style::default().fg(theme.done),
            std::cmp::Ordering::Greater => Style::default().fg(theme.muted),
        };
        crumbs.push(Span::styled((*label).to_string(), st));
    }
    lines.push(Line::from(crumbs));
    lines.push(Line::from(""));

    let mut cursor_pos: Option<(u16, u16)> = None;

    match modal.step {
        LaunchStep::Host => {
            lines.push(Line::from(Span::styled(
                "Select target host:",
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            for (idx, host) in modal.hosts.iter().enumerate() {
                let selected = idx == modal.host_idx;
                let marker = if selected { "▸ " } else { "  " };
                let style = if selected {
                    Style::default()
                        .bg(theme.selected_bg)
                        .fg(theme.text)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.text)
                };
                lines.push(Line::from(Span::styled(format!("{marker}{host}"), style)));
            }
        }
        LaunchStep::InspectingHost => {
            let host = modal.selected_host().unwrap_or("host");
            lines.push(Line::from(Span::styled(
                format!("Inspecting '{host}' for installed coding agents and tmux sessions..."),
                Style::default().fg(theme.work).add_modifier(Modifier::BOLD),
            )));
        }
        LaunchStep::Agent => {
            let host = modal.selected_host().unwrap_or("host");
            lines.push(Line::from(Span::styled(
                format!("Select coding agent installed on '{host}':"),
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            if let Some(info) = &modal.host_info {
                if info.installed_agents.is_empty() {
                    lines.push(Line::from(Span::styled(
                        format!(
                            "No supported coding agents found on '{host}'. Press Backspace to pick another host."
                        ),
                        Style::default().fg(theme.wait),
                    )));
                } else {
                    for (idx, agent) in info.installed_agents.iter().enumerate() {
                        let selected = idx == modal.agent_idx;
                        let marker = if selected { "▸ " } else { "  " };
                        let style = if selected {
                            Style::default()
                                .bg(theme.selected_bg)
                                .fg(theme.text)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(theme.text)
                        };
                        lines.push(Line::from(Span::styled(
                            format!("{marker}{}  ({})", agent.display_name, agent.binary),
                            style,
                        )));
                    }
                }
            }
        }
        LaunchStep::Directory => {
            let host = modal.selected_host().unwrap_or("host");
            let agent = modal
                .selected_agent()
                .map(|a| a.display_name.as_str())
                .unwrap_or("agent");
            lines.push(Line::from(Span::styled(
                format!("Working directory on '{host}' for {agent}:"),
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));
            let input_row = lines.len() as u16;
            let prompt_prefix = "Path: ";
            let input_budget = (inner.width as usize).saturating_sub(prompt_prefix.width());
            let (visible_path, cursor_offset) =
                fit_single_line_input(&modal.dir_input, input_budget);
            lines.push(Line::from(vec![
                Span::styled(
                    prompt_prefix,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(visible_path, Style::default().fg(theme.text)),
            ]));
            let col = (prompt_prefix.width() + cursor_offset)
                .min(inner.width.saturating_sub(1) as usize) as u16;
            cursor_pos = Some((inner.x + col, inner.y + input_row));

            lines.push(Line::from(""));
            let candidates = modal.dir_candidates();
            let loading_suffix = if modal.is_dir_listing_loading() {
                "  [loading subfolders...]"
            } else {
                ""
            };
            let list_header = if modal.dir_input.trim().is_empty() {
                format!(
                    "Matches ({}) - type to filter, '/' for subfolders, Tab to drill in:{loading_suffix}",
                    candidates.len()
                )
            } else {
                format!(
                    "Matches ({}) - Up/Down select, Tab drill in, Enter confirm:{loading_suffix}",
                    candidates.len()
                )
            };
            lines.push(Line::from(Span::styled(
                list_header,
                Style::default().fg(theme.muted),
            )));

            if candidates.is_empty() {
                let empty_msg = if modal.is_dir_listing_loading() {
                    "  Loading directory contents..."
                } else {
                    "  (no matching folders; press Enter to inspect typed path directly)"
                };
                lines.push(Line::from(Span::styled(
                    empty_msg,
                    Style::default().fg(theme.muted),
                )));
            } else {
                let max_show = inner.height.saturating_sub(lines.len() as u16 + 3) as usize;
                let max_show = max_show.max(1);
                let scroll = modal
                    .dir_suggestion_idx
                    .map(|idx| idx.saturating_sub(max_show.saturating_sub(1)))
                    .unwrap_or(0);
                for (idx, cand) in candidates.iter().enumerate().skip(scroll).take(max_show) {
                    let selected = modal.dir_suggestion_idx == Some(idx);
                    let marker = if selected { "▸ " } else { "  " };
                    let style = if selected {
                        Style::default()
                            .bg(theme.selected_bg)
                            .fg(theme.text)
                            .add_modifier(Modifier::BOLD)
                    } else if cand.is_current_dir {
                        Style::default().fg(theme.done)
                    } else {
                        Style::default().fg(theme.text)
                    };
                    lines.push(Line::from(Span::styled(
                        format!("{marker}{}", cand.display),
                        style,
                    )));
                }
            }
        }
        LaunchStep::InspectingDir => {
            lines.push(Line::from(Span::styled(
                format!("Checking directory and git state: {}...", modal.dir_input),
                Style::default().fg(theme.work).add_modifier(Modifier::BOLD),
            )));
        }
        LaunchStep::SessionMode => {
            let can_fork = modal.selected_agent_supports_fork();
            let mode_badge = if modal.session_idx == 0 {
                "NEW"
            } else if modal.fork_selected_session && can_fork {
                "FORK"
            } else {
                "RESUME"
            };
            lines.push(Line::from(vec![
                Span::styled(
                    "Start new conversation or resume a recent session ",
                    Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("[{mode_badge}]"),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            if can_fork {
                lines.push(Line::from(Span::styled(
                    "Press [f] or [Tab] on a recent session to toggle Resume vs Fork.",
                    Style::default().fg(theme.muted),
                )));
            }
            lines.push(Line::from(""));

            let new_sel = modal.session_idx == 0;
            let new_marker = if new_sel { "▸ " } else { "  " };
            let new_style = if new_sel {
                Style::default()
                    .bg(theme.selected_bg)
                    .fg(theme.done)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text)
            };
            lines.push(Line::from(Span::styled(
                format!("{new_marker}Start new blank conversation"),
                new_style,
            )));

            if let Some(info) = &modal.dir_info {
                let max_show = inner.height.saturating_sub(lines.len() as u16 + 3) as usize;
                let max_show = max_show.max(1);
                let action_word = if modal.fork_selected_session && can_fork {
                    "Fork"
                } else {
                    "Resume"
                };
                for (i, ses) in info.recent_sessions.iter().take(max_show).enumerate() {
                    let row_idx = i + 1;
                    let selected = modal.session_idx == row_idx;
                    let marker = if selected { "▸ " } else { "  " };
                    let short_id: String = ses.session_id.chars().take(12).collect();
                    let label = format!("{marker}{action_word}: {} ({short_id})", ses.title);
                    let fitted = truncate_to_width(&label, inner.width as usize);
                    let style = if selected {
                        Style::default()
                            .bg(theme.selected_bg)
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.text)
                    };
                    lines.push(Line::from(Span::styled(fitted, style)));
                }
            }
        }
        LaunchStep::GitOptions => {
            if let Some(info) = &modal.dir_info {
                let branch = info.current_branch.as_deref().unwrap_or("detached HEAD");
                let dirty_tag = if info.is_dirty { " [dirty]" } else { "" };
                lines.push(Line::from(vec![
                    Span::styled("Git repo: ", Style::default().fg(theme.muted)),
                    Span::styled(
                        info.repo_root
                            .as_deref()
                            .unwrap_or(&info.abs_path)
                            .to_string(),
                        Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                    ),
                ]));
                let branch_style = if info.is_protected_branch {
                    Style::default().fg(theme.wait).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.done).add_modifier(Modifier::BOLD)
                };
                lines.push(Line::from(vec![
                    Span::styled("Current branch: ", Style::default().fg(theme.muted)),
                    Span::styled(format!("{branch}{dirty_tag}"), branch_style),
                ]));
                if info.is_protected_branch {
                    lines.push(Line::from(Span::styled(
                        format!(
                            "Warning: '{branch}' is a protected branch. Creating a worktree or feature branch is recommended."
                        ),
                        Style::default().fg(theme.wait),
                    )));
                }
                if info.is_dirty {
                    lines.push(Line::from(Span::styled(
                        "Note: uncommitted changes detected; a sibling worktree starts clean from HEAD.",
                        Style::default().fg(theme.muted),
                    )));
                }
                lines.push(Line::from(""));
                for (idx, opt) in modal.git_options.iter().enumerate() {
                    let selected = idx == modal.git_idx;
                    let marker = if selected { "▸ " } else { "  " };
                    let style = if selected {
                        Style::default()
                            .bg(theme.selected_bg)
                            .fg(theme.text)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.text)
                    };
                    lines.push(Line::from(Span::styled(
                        format!("{marker}{}", opt.label(info)),
                        style,
                    )));
                }
            }
        }
        LaunchStep::BranchName => {
            let mode_label = match modal.selected_git_choice() {
                Some(GitChoice::CreateWorktree) => "New branch name for git worktree:",
                _ => "New branch name:",
            };
            lines.push(Line::from(Span::styled(
                mode_label,
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(Span::styled(
                "Press Tab to cycle prefix (feat/ -> fix/ -> chore/ -> refactor/)",
                Style::default().fg(theme.muted),
            )));
            lines.push(Line::from(""));
            let input_row = lines.len() as u16;
            let prefix = "Branch: ";
            let input_budget = (inner.width as usize).saturating_sub(prefix.width());
            let (visible_branch, cursor_offset) =
                fit_single_line_input(&modal.branch_input, input_budget);
            lines.push(Line::from(vec![
                Span::styled(
                    prefix,
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(visible_branch, Style::default().fg(theme.text)),
            ]));
            let col =
                (prefix.width() + cursor_offset).min(inner.width.saturating_sub(1) as usize) as u16;
            cursor_pos = Some((inner.x + col, inner.y + input_row));

            if let Some(wt_preview) = modal.preview_worktree_path() {
                lines.push(Line::from(""));
                lines.push(Line::from(vec![
                    Span::styled("Sibling worktree: ", Style::default().fg(theme.muted)),
                    Span::styled(wt_preview, Style::default().fg(theme.done)),
                ]));
            }

            if modal.github_issues_loading {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Loading open GitHub issues via gh...",
                    Style::default().fg(theme.muted),
                )));
            } else if !modal.github_issues.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Open GitHub issues (Up/Down to populate branch):",
                    Style::default().fg(theme.muted),
                )));
                let max_rows = (inner.height as usize)
                    .saturating_sub(lines.len() + 2)
                    .clamp(1, 8);
                let sel = modal.selected_issue_idx.unwrap_or(0);
                let start = if sel >= max_rows {
                    sel + 1 - max_rows
                } else {
                    0
                };
                for (offset, issue) in modal
                    .github_issues
                    .iter()
                    .skip(start)
                    .take(max_rows)
                    .enumerate()
                {
                    let idx = start + offset;
                    let selected = modal.selected_issue_idx == Some(idx);
                    let marker = if selected { "▸ " } else { "  " };
                    let label_suffix = if issue.labels.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", issue.labels.join(", "))
                    };
                    let row_text =
                        format!("{marker}#{} {}{label_suffix}", issue.number, issue.title);
                    let fitted = truncate_to_width(&row_text, inner.width as usize);
                    let style = if selected {
                        Style::default()
                            .bg(theme.selected_bg)
                            .fg(theme.text)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(theme.text)
                    };
                    lines.push(Line::from(Span::styled(fitted, style)));
                }
            }
        }
        LaunchStep::TmuxTarget => {
            let host = modal.selected_host().unwrap_or("host");
            let agent = modal
                .selected_agent()
                .map(|a| a.display_name.as_str())
                .unwrap_or("agent");
            let dir = modal
                .dir_info
                .as_ref()
                .map(|d| d.abs_path.as_str())
                .unwrap_or(&modal.dir_input);
            lines.push(Line::from(Span::styled(
                "Confirm tmux placement & launch:",
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(vec![
                Span::styled("  Host / Agent: ", Style::default().fg(theme.muted)),
                Span::styled(format!("{host} / {agent}"), Style::default().fg(theme.text)),
            ]));
            let git_summary = match modal.selected_git_choice() {
                Some(GitChoice::CreateWorktree) => {
                    let wt = modal.preview_worktree_path().unwrap_or_default();
                    format!("worktree {} -> {wt}", modal.branch_input)
                }
                Some(GitChoice::CreateBranch) => {
                    format!("new branch {} in {dir}", modal.branch_input)
                }
                _ => dir.to_string(),
            };
            let target_budget = (inner.width as usize).saturating_sub("  Target:       ".width());
            lines.push(Line::from(vec![
                Span::styled("  Target:       ", Style::default().fg(theme.muted)),
                Span::styled(
                    truncate_to_width(&git_summary, target_budget),
                    Style::default().fg(theme.done),
                ),
            ]));
            lines.push(Line::from(""));
            for (idx, opt) in modal.tmux_options.iter().enumerate() {
                let selected = idx == modal.tmux_idx;
                let marker = if selected { "▸ " } else { "  " };
                let style = if selected {
                    Style::default()
                        .bg(theme.selected_bg)
                        .fg(theme.text)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.text)
                };
                match opt {
                    crate::ui::launch_modal::TmuxChoice::NewSession { session_name }
                        if selected =>
                    {
                        let row_y = lines.len() as u16;
                        let label_prefix = format!("{marker}Create new tmux session: ");
                        let budget = (inner.width as usize).saturating_sub(label_prefix.width());
                        let (visible_name, cursor_offset) =
                            fit_single_line_input(session_name, budget);
                        lines.push(Line::from(vec![
                            Span::styled(label_prefix.clone(), style),
                            Span::styled(visible_name, style.fg(theme.accent)),
                        ]));
                        let col = (label_prefix.width() + cursor_offset)
                            .min(inner.width.saturating_sub(1) as usize)
                            as u16;
                        cursor_pos = Some((inner.x + col, inner.y + row_y));
                    }
                    _ => {
                        lines.push(Line::from(Span::styled(
                            format!("{marker}{}", opt.label()),
                            style,
                        )));
                    }
                }
            }
            if matches!(
                modal.selected_tmux_choice(),
                Some(crate::ui::launch_modal::TmuxChoice::NewSession { .. })
            ) {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Type to rename the new tmux session (Ctrl+W/Ctrl+U edit), Up/Down to switch.",
                    Style::default().fg(theme.muted),
                )));
            }
        }
        LaunchStep::Launching => {
            let host = modal.selected_host().unwrap_or("host");
            let agent = modal
                .selected_agent()
                .map(|a| a.display_name.as_str())
                .unwrap_or("agent");
            lines.push(Line::from(Span::styled(
                format!("Launching {agent} on '{host}'..."),
                Style::default().fg(theme.work).add_modifier(Modifier::BOLD),
            )));
        }
    }

    if let Some(err) = &modal.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("Error: {err}"),
            Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
        )));
    }

    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(paragraph, inner);

    if let Some((cx, cy)) = cursor_pos {
        if cy < inner.y + inner.height {
            frame.set_cursor_position((cx, cy));
        }
    }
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

pub fn fit_single_line_input(value: &str, max_width: usize) -> (String, usize) {
    if max_width == 0 {
        return (String::new(), 0);
    }
    let budget = max_width.saturating_sub(1);
    let total_w = value.width();
    if total_w <= budget {
        return (value.to_string(), total_w);
    }
    if budget == 0 {
        return (String::new(), 0);
    }
    if budget == 1 {
        return ("…".to_string(), 1);
    }
    let tail_budget = budget - 1;
    let mut rev_chars = Vec::new();
    let mut used = 0usize;
    for ch in value.chars().rev() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > tail_budget {
            break;
        }
        rev_chars.push(ch);
        used += cw;
    }
    rev_chars.reverse();
    let mut out = String::with_capacity(used + 3);
    out.push('…');
    for ch in rev_chars {
        out.push(ch);
    }
    let w = out.width();
    (out, w)
}

fn centered_rect(max_width: u16, max_height: u16, area: Rect) -> Rect {
    let width = max_width.min(area.width.saturating_sub(2)).max(1);
    let height = max_height.min(area.height.saturating_sub(2)).max(1);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

pub(crate) struct PreparedLine {
    pub(crate) cells: Vec<(char, Style, usize)>,
    pub(crate) line_style: Style,
    pub(crate) plain: String,
    pub(crate) visual_width: usize,
    pub(crate) leading_spaces: usize,
    pub(crate) bullet_hanging_indent: Option<usize>,
    pub(crate) is_blank: bool,
    pub(crate) is_horizontal_rule: bool,
    pub(crate) has_vivid_bg: bool,
}

struct PreviewWrapBuffer<'a> {
    max_width: usize,
    hanging_indent: usize,
    indent_style: Style,
    cells: Vec<(char, Style, usize)>,
    cur_width: usize,
    row_kind: SoftWrapKind,
    row_synthetic_indent: usize,
    out_lines: &'a mut Vec<Line<'static>>,
    out_plain: &'a mut Vec<String>,
    out_soft: &'a mut Vec<bool>,
    out_kinds: &'a mut Vec<SoftWrapKind>,
    out_indents: &'a mut Vec<usize>,
}

impl PreviewWrapBuffer<'_> {
    fn flush_row(&mut self) {
        let (vis_line, plain) = build_styled_line(&self.cells);
        self.out_lines.push(vis_line);
        self.out_plain.push(plain);
        self.out_soft.push(self.row_kind.is_soft());
        self.out_kinds.push(self.row_kind);
        self.out_indents.push(self.row_synthetic_indent);
        self.cells.clear();
        self.cur_width = 0;
    }

    fn start_continuation(&mut self, kind: SoftWrapKind, remainder: Vec<(char, Style, usize)>) {
        self.row_kind = kind;
        self.row_synthetic_indent = self.hanging_indent;
        self.cells.clear();
        self.cells.reserve(self.hanging_indent + remainder.len());
        for _ in 0..self.hanging_indent {
            self.cells.push((' ', self.indent_style, 1));
        }
        let rem_width: usize = remainder.iter().map(|c| c.2).sum();
        self.cells.extend(remainder);
        self.cur_width = self.hanging_indent + rem_width;
    }

    fn push_cell(&mut self, ch: char, style: Style, ch_width: usize) {
        if ch_width == 0 {
            self.cells.push((ch, style, 0));
            return;
        }

        if self.cur_width + ch_width <= self.max_width || self.cells.is_empty() {
            self.cells.push((ch, style, ch_width));
            self.cur_width += ch_width;
            return;
        }

        // Exact-fit space at the right edge: flush the completed row, consume the
        // boundary space, and record `JoinSpace` so copy rejoins with a single space.
        if ch == ' ' {
            self.flush_row();
            self.start_continuation(SoftWrapKind::JoinSpace, Vec::new());
            return;
        }

        let available = self.max_width.saturating_sub(self.hanging_indent);
        let min_prefix = self.hanging_indent + (available / 3).max(1);
        if let Some(split_idx) =
            find_word_wrap_split(&self.cells, min_prefix, |c| c.0 == ' ', |c| c.2)
        {
            let remainder = self.cells.split_off(split_idx);
            self.flush_row();
            self.start_continuation(SoftWrapKind::JoinDirect, remainder);

            if self.cells.len() > self.row_synthetic_indent
                && self.cur_width + ch_width > self.max_width
            {
                self.flush_row();
                self.start_continuation(SoftWrapKind::JoinDirect, Vec::new());
            }
        } else {
            self.flush_row();
            self.start_continuation(SoftWrapKind::JoinDirect, Vec::new());
        }

        self.cells.push((ch, style, ch_width));
        self.cur_width += ch_width;
    }

    fn finish(mut self) {
        if self.cells.len() > self.row_synthetic_indent
            || (!self.row_kind.is_soft() && !self.cells.is_empty())
        {
            self.flush_row();
        }
    }
}

/// Wraps ANSI-styled preview `Text` to `max_width` visual cells while preserving exact
/// span styles, expanding tabs to spaces, reflowing wider hard-wrapped prose/bullets,
/// preserving hanging indentation, and recording soft-wrap metadata so text selection
/// rejoins wrapped lines cleanly.
pub fn wrap_styled_text(text: Text<'static>, max_width: usize) -> WrappedPreview {
    let prepared: Vec<PreparedLine> = text.lines.into_iter().map(prepare_line).collect();

    if max_width == 0 {
        let len = prepared.len();
        let mut out_lines = Vec::with_capacity(len);
        let mut out_plain = Vec::with_capacity(len);
        for line in prepared {
            if line.is_blank {
                out_lines.push(Line::default().style(line.line_style));
                out_plain.push(String::new());
            } else {
                let (vis_line, plain) = build_styled_line(&line.cells);
                out_lines.push(vis_line);
                out_plain.push(plain);
            }
        }
        return WrappedPreview {
            lines: out_lines,
            plain_lines: out_plain,
            soft_wrapped: vec![false; len],
            soft_wrap_kinds: vec![SoftWrapKind::Hard; len],
            synthetic_indents: vec![0; len],
        };
    }

    let mut table_matches: Vec<(usize, table::ReformattedTable)> = Vec::new();
    let mut scan_idx = 0usize;
    while scan_idx < prepared.len() {
        match table::scan_boxed_table(&prepared[scan_idx..], max_width) {
            table::TableScan::NotATable => {
                scan_idx += 1;
            }
            table::TableScan::FitsAsIs { consumed } => {
                scan_idx += consumed;
            }
            table::TableScan::Reformatted(reformatted) => {
                let consumed = reformatted.consumed;
                table_matches.push((scan_idx, reformatted));
                scan_idx += consumed;
            }
        }
    }

    let mut out = WrappedPreview {
        lines: Vec::with_capacity(prepared.len()),
        plain_lines: Vec::with_capacity(prepared.len()),
        soft_wrapped: Vec::with_capacity(prepared.len()),
        soft_wrap_kinds: Vec::with_capacity(prepared.len()),
        synthetic_indents: Vec::with_capacity(prepared.len()),
    };

    if table_matches.is_empty() {
        wrap_non_table_lines(prepared, max_width, &mut out);
        return out;
    }

    let mut iter = prepared.into_iter();
    let mut cursor = 0usize;
    for (start_idx, reformatted) in table_matches {
        if start_idx > cursor {
            let segment: Vec<PreparedLine> = iter.by_ref().take(start_idx - cursor).collect();
            wrap_non_table_lines(segment, max_width, &mut out);
        }

        for _ in 0..reformatted.consumed {
            let _ = iter.next();
        }
        for (vis_line, plain) in reformatted.rows {
            out.lines.push(vis_line);
            out.plain_lines.push(plain);
            out.soft_wrapped.push(false);
            out.soft_wrap_kinds.push(SoftWrapKind::Hard);
            out.synthetic_indents.push(0);
        }

        cursor = start_idx + reformatted.consumed;
    }

    let tail: Vec<PreparedLine> = iter.collect();
    if !tail.is_empty() {
        wrap_non_table_lines(tail, max_width, &mut out);
    }

    out
}

fn wrap_non_table_lines(prepared: Vec<PreparedLine>, max_width: usize, out: &mut WrappedPreview) {
    let reflowed = reflow_prepared_lines(prepared, max_width);

    for line in reflowed {
        if line.is_blank {
            out.lines.push(Line::default().style(line.line_style));
            out.plain_lines.push(String::new());
            out.soft_wrapped.push(false);
            out.soft_wrap_kinds.push(SoftWrapKind::Hard);
            out.synthetic_indents.push(0);
            continue;
        }

        // Keep pure and decorated/titled horizontal box-drawing dividers as a
        // single line sized to `max_width` by shrinking excess rule runs while
        // preserving embedded labels, working spinners, and box corners.
        if line.is_horizontal_rule {
            let compressed = compress_horizontal_rule_line(line.cells, max_width);
            let (vis_line, plain) = build_styled_line(&compressed);
            out.lines.push(vis_line);
            out.plain_lines.push(plain);
            out.soft_wrapped.push(false);
            out.soft_wrap_kinds.push(SoftWrapKind::Hard);
            out.synthetic_indents.push(0);
            continue;
        }

        let hanging_indent = if max_width >= 12 {
            let trimmed = line.plain.trim_start_matches(' ');
            let raw_indent = line.bullet_hanging_indent.unwrap_or_else(|| {
                if trimmed.starts_with("│ ") && !trimmed.ends_with('│') {
                    line.leading_spaces + 2
                } else {
                    line.leading_spaces
                }
            });
            let capped = raw_indent.min(max_width / 3);
            if capped < max_width.saturating_sub(4) {
                capped
            } else {
                0
            }
        } else {
            0
        };

        let indent_style = Style {
            bg: line
                .cells
                .first()
                .and_then(|c| c.1.bg)
                .or(line.line_style.bg),
            ..Style::default()
        };

        let mut buf = PreviewWrapBuffer {
            max_width,
            hanging_indent,
            indent_style,
            cells: Vec::new(),
            cur_width: 0,
            row_kind: SoftWrapKind::Hard,
            row_synthetic_indent: 0,
            out_lines: &mut out.lines,
            out_plain: &mut out.plain_lines,
            out_soft: &mut out.soft_wrapped,
            out_kinds: &mut out.soft_wrap_kinds,
            out_indents: &mut out.synthetic_indents,
        };

        for (ch, eff_style, w) in line.cells {
            buf.push_cell(ch, eff_style, w);
        }
        buf.finish();
    }
}

fn prepare_line(logical_line: Line<'static>) -> PreparedLine {
    let line_style = logical_line.style;
    let mut cells: Vec<(char, Style, usize)> = Vec::new();
    let mut logical_col = 0usize;

    for span in logical_line.spans {
        let eff_style = line_style.patch(span.style);
        for ch in span.content.chars() {
            if ch == '\t' {
                let spaces = 8 - (logical_col % 8);
                for _ in 0..spaces {
                    cells.push((' ', eff_style, 1));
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
            if w == 0 && cells.is_empty() {
                continue;
            }
            cells.push((ch, eff_style, w));
            logical_col += w;
        }
    }

    // Trim trailing viewport-padding spaces (such as full-screen TUI
    // background fills from a wider remote tmux pane) so empty padding
    // never wraps onto extra blank/striped visual rows.
    while cells.last().is_some_and(|c| c.0 == ' ') {
        cells.pop();
    }

    let is_blank = cells.is_empty();
    let mut plain = String::with_capacity(cells.len());
    let mut visual_width = 0usize;
    let mut has_vivid_bg = false;
    for &(ch, style, w) in &cells {
        plain.push(ch);
        visual_width += w;
        if style.bg.is_some_and(is_vivid_bg) {
            has_vivid_bg = true;
        }
    }

    let leading_spaces = cells.iter().take_while(|c| c.0 == ' ').count();
    let trimmed = plain.trim_start_matches(' ');
    let bullet_hanging_indent = if is_blank {
        None
    } else {
        detect_bullet_hanging_indent(leading_spaces, trimmed)
    };
    let is_horizontal_rule = !is_blank && is_horizontal_rule_line(&cells);

    PreparedLine {
        cells,
        line_style,
        plain,
        visual_width,
        leading_spaces,
        bullet_hanging_indent,
        is_blank,
        is_horizontal_rule,
        has_vivid_bg,
    }
}

fn detect_bullet_hanging_indent(leading_spaces: usize, trimmed: &str) -> Option<usize> {
    for marker in ["- ", "* ", "+ ", "• ", "◦ ", "▪ ", "– ", "❯ ", "> "] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            if !rest.is_empty() {
                return Some(leading_spaces + marker.width());
            }
        }
    }

    let bytes = trimmed.as_bytes();
    let digit_count = bytes
        .iter()
        .take(4)
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digit_count > 0 && digit_count + 2 < bytes.len() {
        let punct = bytes[digit_count];
        let space = bytes[digit_count + 1];
        if matches!(punct, b'.' | b')') && space == b' ' {
            return Some(leading_spaces + digit_count + 2);
        }
    }

    None
}

fn reflow_prepared_lines(lines: Vec<PreparedLine>, max_width: usize) -> Vec<PreparedLine> {
    let mut out = Vec::with_capacity(lines.len());
    let mut slots: Vec<Option<PreparedLine>> = lines.into_iter().map(Some).collect();
    let len = slots.len();
    let mut i = 0usize;

    while i < len {
        let mut active = slots[i].take().expect("slot exists");
        let base_eligible = !active.is_blank
            && !active.is_horizontal_rule
            && active.leading_spaces <= 16
            && is_reflowable_prose_start(&active);

        if !base_eligible {
            out.push(active);
            i += 1;
            continue;
        }

        let (expected_indent, is_hanging_bullet) = match active.bullet_hanging_indent {
            Some(hanging) => match slots.get(i + 1).and_then(|s| s.as_ref()) {
                Some(next)
                    if next.leading_spaces == hanging && is_reflowable_continuation(next) =>
                {
                    (hanging, true)
                }
                Some(next)
                    if next.leading_spaces == active.leading_spaces
                        && is_reflowable_continuation(next)
                        && (!ends_with_sentence_punct(&active)
                            || active.visual_width > max_width
                            || active.visual_width + 1 + first_word_width(next) > max_width) =>
                {
                    (active.leading_spaces, false)
                }
                _ => (hanging, true),
            },
            None => (active.leading_spaces, false),
        };

        // Start reflowing only when this paragraph actually overflows `max_width`
        // (this line exceeds `max_width`, a continuation line overflows `max_width`,
        // or this line broke early before a long first word on the next line).
        let can_start = if active.visual_width > max_width {
            true
        } else if let Some(Some(next)) = slots.get(i + 1) {
            next.leading_spaces == expected_indent
                && is_reflowable_continuation(next)
                && (next.visual_width > max_width
                    || active.visual_width + 1 + first_word_width(next) > max_width
                    || (is_hanging_bullet
                        && slots[i + 1..]
                            .iter()
                            .take_while(|slot| {
                                slot.as_ref().is_some_and(|l| {
                                    l.leading_spaces == expected_indent
                                        && is_reflowable_continuation(l)
                                })
                            })
                            .any(|slot| slot.as_ref().is_some_and(|l| l.visual_width > max_width))))
        } else {
            false
        };

        if !can_start {
            out.push(active);
            i += 1;
            continue;
        }

        let mut source_wrap_width = active.visual_width;
        let mut j = i + 1;

        while j < len {
            let can_merge = match slots[j].as_ref() {
                Some(next) => {
                    next.leading_spaces == expected_indent && is_reflowable_continuation(next)
                }
                None => false,
            };
            if !can_merge {
                break;
            }

            let next = slots[j].take().expect("checked Some");
            let next_width = next.visual_width;
            let next_ends_with_colon = next.plain.trim_end().ends_with(':');
            let next_ends_sentence = ends_with_sentence_punct(&next);

            if active.cells.last().is_some_and(|c| c.0 != ' ') {
                let sep_style = active
                    .cells
                    .last()
                    .map(|c| c.1)
                    .unwrap_or(active.line_style);
                active.cells.push((' ', sep_style, 1));
                active.visual_width += 1;
            }

            for cell in next.cells.into_iter().skip(expected_indent) {
                active.visual_width += cell.2;
                active.cells.push(cell);
            }

            source_wrap_width = source_wrap_width.max(next_width);
            j += 1;

            if next_ends_with_colon {
                break;
            }

            // Decide whether `next` continues onto `slots[j]`:
            // - For hanging-indented bullet items (`leading_spaces == bullet_hanging_indent >
            //   base_indent`), every consecutive continuation line at that deeper indent belongs
            //   to the same bullet item (even across sentence boundaries or early wraps before
            //   long tokens).
            // - For flush-aligned bullets and plain prose, require either a line-fill threshold
            //   or a mid-sentence continuation cue so distinct paragraphs stay separated.
            let should_continue = match slots.get(j).and_then(|s| s.as_ref()) {
                Some(following)
                    if following.leading_spaces == expected_indent
                        && is_reflowable_continuation(following) =>
                {
                    if is_hanging_bullet {
                        true
                    } else {
                        let combined = next_width + 1 + first_word_width(following);
                        combined * 100 >= source_wrap_width * 65
                            || (!next_ends_sentence && starts_with_continuation_char(following))
                    }
                }
                _ => false,
            };

            if !should_continue {
                break;
            }
        }

        out.push(active);
        i = j;
    }

    out
}

fn first_word_width(line: &PreparedLine) -> usize {
    let trimmed = line.plain.trim_start_matches(' ');
    let first = trimmed.split_whitespace().next().unwrap_or("");
    first.width()
}

fn ends_with_sentence_punct(line: &PreparedLine) -> bool {
    matches!(
        line.plain.trim_end().chars().last(),
        Some('.' | '!' | '?' | ':' | ';')
    )
}

fn starts_with_continuation_char(line: &PreparedLine) -> bool {
    line.plain
        .trim_start_matches(' ')
        .chars()
        .next()
        .is_some_and(|c| {
            c.is_lowercase()
                || matches!(c, '`' | '(' | '[' | '"' | '\'' | '/' | '.' | '-' | '~')
                || c.is_ascii_digit()
        })
}

fn is_reflowable_prose_start(line: &PreparedLine) -> bool {
    is_reflowable_common(line) && !line.plain.trim_end().ends_with(':')
}

fn is_reflowable_continuation(line: &PreparedLine) -> bool {
    line.bullet_hanging_indent.is_none() && is_reflowable_common(line)
}

fn is_reflowable_common(line: &PreparedLine) -> bool {
    if line.is_blank || line.is_horizontal_rule || line.has_vivid_bg {
        return false;
    }
    if has_box_drawing_char(&line.plain) {
        return false;
    }

    let trimmed = line.plain.trim_start_matches(' ');
    if trimmed.is_empty() {
        return false;
    }

    // Pipe tables and multi-column layouts (e.g. side-by-side TUI sidebars)
    if trimmed.starts_with('|')
        || line.plain.matches('|').count() >= 2
        || has_wide_column_gap(trimmed)
    {
        return false;
    }

    // Diff headers, headings, code fences, comments, shell prompts
    if is_diff_header(trimmed)
        || is_markdown_heading(trimmed)
        || trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
        || trimmed.starts_with("$ ")
        || trimmed.starts_with("% ")
        || trimmed.starts_with("//")
        || trimmed.starts_with("/*")
    {
        return false;
    }

    if starts_with_tool_or_status_prefix(trimmed) {
        return false;
    }

    true
}

fn has_wide_column_gap(trimmed: &str) -> bool {
    let mut run = 0usize;
    for ch in trimmed.chars() {
        if ch == ' ' {
            run += 1;
            if run >= 6 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn is_vivid_bg(color: Color) -> bool {
    match color {
        Color::Reset | Color::Black | Color::DarkGray => false,
        Color::Indexed(n) => !matches!(n, 0 | 8 | 16 | 232..=242),
        Color::Rgb(r, g, b) => {
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let chroma = max - min;
            let is_dark_neutral = chroma <= 28 && max <= 88;
            let is_light_neutral = min >= 210 && chroma <= 24;
            !(is_dark_neutral || is_light_neutral)
        }
        _ => true,
    }
}

fn has_box_drawing_char(plain: &str) -> bool {
    plain.chars().any(|ch| {
        matches!(
            ch,
            '│' | '┌'
                | '┐'
                | '└'
                | '┘'
                | '├'
                | '┤'
                | '┬'
                | '┴'
                | '┼'
                | '─'
                | '━'
                | '═'
                | '┃'
                | '╔'
                | '╗'
                | '╚'
                | '╝'
                | '╭'
                | '╮'
                | '╰'
                | '╯'
                | '║'
                | '╠'
                | '╣'
                | '╦'
                | '╩'
                | '╬'
                | '▏'
                | '▕'
        )
    })
}

fn is_diff_header(trimmed: &str) -> bool {
    trimmed.starts_with("@@")
        || trimmed.starts_with("+++")
        || trimmed.starts_with("---")
        || trimmed.starts_with("diff --git")
}

fn is_markdown_heading(trimmed: &str) -> bool {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ')
}

fn starts_with_tool_or_status_prefix(trimmed: &str) -> bool {
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    if matches!(
        first,
        '↳' | '└'
            | '●'
            | '○'
            | '◆'
            | '◇'
            | '▸'
            | '▾'
            | '▶'
            | '✦'
            | '⚡'
            | 'Δ'
            | '✓'
            | '✔'
            | '✗'
            | '✘'
            | '⚠'
            | '\u{2800}'..='\u{28FF}'
    ) {
        return true;
    }
    trimmed.starts_with("ctrl+")
        || trimmed.starts_with("Ctrl+")
        || trimmed.starts_with("CTRL+")
        || trimmed.starts_with("esc ")
        || trimmed.starts_with("Esc ")
        || trimmed.starts_with("enter ")
}

fn is_horizontal_rule_char(ch: char) -> bool {
    matches!(
        ch,
        '─' | '━'
            | '═'
            | '╌'
            | '╍'
            | '┄'
            | '┅'
            | '┈'
            | '┉'
            | '⎯'
            | '▔'
            | '▁'
            | '▀'
            | '▄'
    )
}

fn is_horizontal_rule_line(cells: &[(char, Style, usize)]) -> bool {
    let mut rule_chars = 0usize;
    let mut non_space = 0usize;
    let mut cur_run = 0usize;
    let mut max_run = 0usize;

    for &(ch, _, _) in cells {
        if is_horizontal_rule_char(ch) {
            rule_chars += 1;
            non_space += 1;
            cur_run += 1;
            max_run = max_run.max(cur_run);
        } else {
            cur_run = 0;
            if ch != ' ' {
                non_space += 1;
            }
        }
    }

    if rule_chars == 0 {
        return false;
    }
    // Pure horizontal rule OR decorated/titled separator (e.g., `─── ⠋ Working ───────`,
    // `╭──────────╮`, `────────── esc to cancel`).
    rule_chars == non_space
        || (max_run >= 8 && rule_chars >= 12 && rule_chars * 100 >= non_space * 40)
}

fn compress_horizontal_rule_line(
    cells: Vec<(char, Style, usize)>,
    max_width: usize,
) -> Vec<(char, Style, usize)> {
    let total_width: usize = cells.iter().map(|c| c.2).sum();
    if total_width <= max_width {
        return cells;
    }

    let mut excess = total_width - max_width;

    // Collect contiguous horizontal-rule runs (start_idx, len) and trim excess
    // width from the longest runs first so labels, spinners, and corners remain intact.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut idx = 0usize;
    while idx < cells.len() {
        if is_horizontal_rule_char(cells[idx].0) && cells[idx].2 > 0 {
            let start = idx;
            while idx < cells.len() && is_horizontal_rule_char(cells[idx].0) && cells[idx].2 > 0 {
                idx += 1;
            }
            runs.push((start, idx - start));
        } else {
            idx += 1;
        }
    }

    // Sort longest runs first (tie-break right-to-left so trailing padding trims first).
    runs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));

    let mut drop_mask = vec![false; cells.len()];
    // Pass 1: trim while preserving at least 1 rule glyph in every run.
    for &(start, len) in &runs {
        if excess == 0 {
            break;
        }
        let removable = len.saturating_sub(1);
        for offset in (0..removable).rev() {
            if excess == 0 {
                break;
            }
            let pos = start + offset + 1;
            let w = cells[pos].2;
            drop_mask[pos] = true;
            excess = excess.saturating_sub(w);
        }
    }
    // Pass 2: if still wider than `max_width`, allow dropping remaining rule cells.
    if excess > 0 {
        for &(start, len) in &runs {
            if excess == 0 {
                break;
            }
            for offset in (0..len).rev() {
                if excess == 0 {
                    break;
                }
                let pos = start + offset;
                if !drop_mask[pos] {
                    let w = cells[pos].2;
                    drop_mask[pos] = true;
                    excess = excess.saturating_sub(w);
                }
            }
        }
    }

    // Build compressed line and hard-clamp if non-rule text itself exceeds `max_width`.
    let mut out = Vec::with_capacity(cells.len().min(max_width));
    let mut width = 0usize;
    for (pos, cell) in cells.into_iter().enumerate() {
        if drop_mask[pos] {
            continue;
        }
        if width + cell.2 > max_width {
            break;
        }
        width += cell.2;
        out.push(cell);
    }
    out
}

fn find_word_wrap_split<T, FSpace, FWidth>(
    items: &[T],
    min_prefix: usize,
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

    let mut prefix_width = 0usize;
    let mut seen_non_space = false;
    let mut best_split: Option<usize> = None;

    for (idx, item) in items.iter().enumerate() {
        prefix_width += width_of(item);
        if !is_space(item) {
            seen_non_space = true;
        } else if seen_non_space && idx + 1 < items.len() && prefix_width >= min_prefix {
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

pub(crate) fn build_styled_line(cells: &[(char, Style, usize)]) -> (Line<'static>, String) {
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

            // A space right at the right margin completes the current row
            // without yanking the preceding word onto the next row or leaving
            // a stray leading space at column 0 of the continuation row.
            if glyph.is_space {
                buf.push(ComposerGlyph {
                    text: String::new(),
                    width: 0,
                    char_idx: glyph.char_idx,
                    is_space: true,
                });
                segments.push(std::mem::take(&mut buf));
                cur_width = 0;
                continue;
            }

            if let Some(split_idx) = find_word_wrap_split(&buf, 1, |g| g.is_space, |g| g.width) {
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
                let seg_width: usize = seg.iter().map(|g| g.width).sum();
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
                    if seg_width >= max_width
                        || seg.last().is_some_and(|g| g.is_space && g.width == 0)
                    {
                        visual_lines.push(String::new());
                        cursor_visual_row = base_visual_row + segments.len();
                        cursor_visual_col = 0;
                    } else {
                        cursor_visual_row = base_visual_row + seg_idx;
                        cursor_visual_col = seg_width;
                    }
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

pub(crate) fn format_search_match_count(total: usize, current: Option<usize>) -> String {
    if total == 0 {
        "0/0".to_string()
    } else {
        format!("{}/{}", current.unwrap_or(0) + 1, total)
    }
}

pub(crate) fn render_inline_search_bar(
    frame: &mut Frame,
    area: Rect,
    query: &str,
    cursor: usize,
    editing: bool,
    suffix: &str,
    theme: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let bg = if editing {
        theme.selected_bg
    } else {
        theme.header_bg
    };
    let width = area.width as usize;
    let suffix_w = suffix.width();
    let prefix = "/";
    let query_budget = width.saturating_sub(prefix.width() + suffix_w);

    let chars: Vec<char> = query.chars().collect();
    let clamped_cursor = cursor.min(chars.len());
    let mut start_idx = 0usize;
    let mut prefix_w = 0usize;
    for &ch in &chars[..clamped_cursor] {
        prefix_w += UnicodeWidthChar::width(ch).unwrap_or(0);
    }
    while start_idx < clamped_cursor && prefix_w >= query_budget && query_budget > 0 {
        prefix_w = prefix_w.saturating_sub(UnicodeWidthChar::width(chars[start_idx]).unwrap_or(0));
        start_idx += 1;
    }

    let mut visible_query = String::new();
    let mut used_w = 0usize;
    for &ch in &chars[start_idx..] {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used_w + cw > query_budget {
            break;
        }
        visible_query.push(ch);
        used_w += cw;
    }

    let pad_w = width.saturating_sub(prefix.width() + used_w + suffix_w);
    let line = Line::from(vec![
        Span::styled(
            prefix,
            Style::default()
                .fg(theme.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(visible_query, Style::default().fg(theme.text).bg(bg)),
        Span::styled(" ".repeat(pad_w), Style::default().bg(bg)),
        Span::styled(suffix, Style::default().fg(theme.muted).bg(bg)),
    ]);

    frame.render_widget(Paragraph::new(line).style(Style::default().bg(bg)), area);

    if editing {
        let cursor_col = (prefix.width() + prefix_w).min(width.saturating_sub(1)) as u16;
        frame.set_cursor_position((area.x + cursor_col, area.y));
    }
}

pub(crate) fn apply_search_highlights(
    text: &mut Text<'static>,
    matches: &[PreviewSearchMatch],
    active_index: Option<usize>,
    match_style: Style,
    active_style: Style,
) {
    for (idx, m) in matches.iter().enumerate() {
        if m.line >= text.lines.len() {
            continue;
        }
        let style = if active_index == Some(idx) {
            active_style
        } else {
            match_style
        };
        highlight_line_columns(
            &mut text.lines[m.line],
            m.col_start,
            Some(m.col_end),
            style,
            false,
        );
    }
}

pub(crate) fn apply_selection_highlight(
    text: &mut Text<'static>,
    sel: PreviewSelection,
    sel_style: Style,
    cursor_style: Style,
) {
    if text.lines.is_empty() {
        return;
    }

    match sel.mode {
        SelectionMode::Char => {
            let (start, end) = sel.normalized_range();
            if start.line >= text.lines.len() {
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
                highlight_line_columns(line, col_start, col_end_inclusive, sel_style, false);
            }
        }
        SelectionMode::Line => {
            let start_line = sel.anchor.line.min(sel.cursor.line);
            if start_line >= text.lines.len() {
                return;
            }
            let last_line = sel
                .anchor
                .line
                .max(sel.cursor.line)
                .min(text.lines.len() - 1);
            for line in text.lines.iter_mut().take(last_line + 1).skip(start_line) {
                highlight_line_columns(line, 0, None, sel_style, true);
            }
        }
        SelectionMode::Block => {
            let start_line = sel.anchor.line.min(sel.cursor.line);
            if start_line >= text.lines.len() {
                return;
            }
            let last_line = sel
                .anchor
                .line
                .max(sel.cursor.line)
                .min(text.lines.len() - 1);
            let col_start = sel.anchor.col.min(sel.cursor.col);
            let col_end = sel.anchor.col.max(sel.cursor.col);
            for line in text.lines.iter_mut().take(last_line + 1).skip(start_line) {
                highlight_line_columns(line, col_start, Some(col_end), sel_style, true);
            }
        }
    }

    if sel.keyboard && sel.active && sel.cursor.line < text.lines.len() {
        highlight_line_columns(
            &mut text.lines[sel.cursor.line],
            sel.cursor.col,
            Some(sel.cursor.col),
            cursor_style,
            true,
        );
    }
}

fn highlight_line_columns(
    line: &mut Line<'static>,
    col_start: usize,
    col_end_inclusive: Option<usize>,
    sel_style: Style,
    pad_to_end: bool,
) {
    let old_spans = std::mem::take(&mut line.spans);
    let mut new_spans: Vec<Span<'static>> = Vec::with_capacity(old_spans.len() + 3);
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
                    && col_end_inclusive.is_none_or(|end_col| cur_col <= end_col)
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

    if pad_to_end {
        let target_end = match col_end_inclusive {
            Some(end_col) => end_col + 1,
            None => cur_col.max(col_start + 1),
        };
        if cur_col < target_end {
            if col_start > cur_col {
                new_spans.push(Span::raw(" ".repeat(col_start - cur_col)));
                cur_col = col_start;
            }
            if target_end > cur_col {
                new_spans.push(Span::styled(" ".repeat(target_end - cur_col), sel_style));
            }
        }
    }

    line.spans = new_spans;
}

fn pr_ci_color(ci: CiCheckState, theme: &Theme) -> Color {
    match ci {
        CiCheckState::Passing => theme.done,
        CiCheckState::Pending => theme.wait,
        CiCheckState::Failing => theme.err,
        CiCheckState::Unknown => theme.accent,
    }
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

fn token_context_style(tokens: &TokenUsage, theme: &Theme) -> Style {
    match tokens.effective_context_percent() {
        Some(pct) if pct >= 85 => Style::default().fg(theme.err).add_modifier(Modifier::BOLD),
        Some(pct) if pct >= 60 => Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
        _ => Style::default().fg(theme.accent),
    }
}

fn build_history_preview_lines(history: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.push(history_divider_line(
        "Earlier session history",
        width,
        Style::default().fg(theme.muted),
    ));
    lines.push(Line::from(""));

    let prompt_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let user_text_style = Style::default().fg(theme.text).add_modifier(Modifier::BOLD);
    let body_style = Style::default().fg(theme.text);
    let tool_style = Style::default().fg(theme.muted);

    for raw_line in history.lines() {
        if let Some(rest) = raw_line.strip_prefix("❯ ") {
            lines.push(Line::from(vec![
                Span::styled("❯ ".to_string(), prompt_style),
                Span::styled(rest.to_string(), user_text_style),
            ]));
        } else if raw_line.starts_with("  ● ") {
            lines.push(Line::from(Span::styled(raw_line.to_string(), tool_style)));
        } else {
            lines.push(Line::from(Span::styled(raw_line.to_string(), body_style)));
        }
    }

    lines.push(Line::from(""));
    lines.push(history_divider_line(
        "Live terminal viewport",
        width,
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    ));
    lines
}

fn history_divider_line(label: &str, width: usize, style: Style) -> Line<'static> {
    let prefix = format!("─── {label} ");
    let prefix_w = prefix.width();
    let target_w = width.max(prefix_w + 3);
    let fill = "─".repeat(target_w.saturating_sub(prefix_w));
    Line::from(Span::styled(format!("{prefix}{fill}"), style))
}

fn build_preview_token_footer(
    tokens: &TokenUsage,
    max_width: usize,
    theme: &Theme,
) -> Option<Line<'static>> {
    let summary = tokens.format_full_summary()?;
    if max_width < 8 {
        return None;
    }

    let inner_budget = max_width.saturating_sub(2); // leading + trailing space
    let fitted = truncate_to_width(&summary, inner_budget);
    let ctx_style = token_context_style(tokens, theme).add_modifier(Modifier::BOLD);
    let metric_style = Style::default().fg(theme.text).add_modifier(Modifier::BOLD);

    let mut spans = vec![Span::raw(" ")];
    let mut parts = fitted.split(" · ");
    if let Some(first) = parts.next() {
        let first_style = if first.starts_with("ctx ") {
            ctx_style
        } else {
            metric_style
        };
        spans.push(Span::styled(first.to_string(), first_style));
        for rest in parts {
            spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
            spans.push(Span::styled(rest.to_string(), metric_style));
        }
    }
    spans.push(Span::raw(" "));
    Some(Line::from(spans))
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

pub(crate) fn elapsed_display_bucket(since: DateTime<Utc>, at: DateTime<Utc>) -> (u8, i64) {
    let secs = at.signed_duration_since(since).num_seconds().max(0);
    if secs < 60 {
        (0, secs)
    } else if secs < 3600 {
        (1, secs / 60)
    } else if secs < 86_400 {
        (2, secs / 3600)
    } else {
        (3, secs / 86_400)
    }
}

fn format_elapsed(since: DateTime<Utc>, now: DateTime<Utc>) -> String {
    match elapsed_display_bucket(since, now) {
        (0, secs) => format!("{secs}s"),
        (1, mins) => format!("{mins}m"),
        (2, hours) => format!("{hours}h"),
        (_, days) => format!("{days}d"),
    }
}

pub fn format_state_detail(state: &AgentState, agent: &AgentKind) -> Option<String> {
    match state {
        AgentState::Idle => None,
        AgentState::Working { detail } => {
            let cleaned = clean_detail_text(detail.as_deref()?);
            if cleaned.is_empty() || is_redundant_working_detail(&cleaned, agent) {
                None
            } else {
                Some(cleaned)
            }
        }
        AgentState::Done { detail } => {
            let cleaned = clean_detail_text(detail.as_deref()?);
            if cleaned.is_empty() || is_redundant_done_detail(&cleaned) {
                None
            } else {
                Some(cleaned)
            }
        }
        AgentState::Waiting { kind, detail } => {
            let label = match kind {
                WaitKind::Permission => "needs permission",
                WaitKind::Question => "question",
                WaitKind::Auth => "needs auth",
                WaitKind::Input => "needs input",
            };
            let cleaned = detail
                .as_deref()
                .map(clean_detail_text)
                .map(|s| strip_waiting_prefix(&s))
                .unwrap_or_default();
            if cleaned.is_empty() || is_redundant_waiting_detail(&cleaned) {
                Some(label.to_string())
            } else {
                Some(format!("{label}: {cleaned}"))
            }
        }
        AgentState::Error { detail } => {
            let cleaned = clean_detail_text(detail.as_deref()?);
            if cleaned.is_empty() || is_redundant_error_detail(&cleaned) {
                None
            } else {
                Some(cleaned)
            }
        }
    }
}

fn clean_detail_text(raw: &str) -> String {
    let mut stripped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_detail_decoration_char(ch) {
            stripped.push(' ');
        } else {
            stripped.push(ch);
        }
    }

    let collapsed: String = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let without_hints = strip_interrupt_hints(&collapsed);
    let trimmed = without_hints
        .trim_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, '-' | '—' | '–' | '|' | ':' | '/')
        })
        .trim();

    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_detail_decoration_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{2800}'..='\u{28FF}'
            | '\u{2500}'..='\u{257F}'
            | '\u{2580}'..='\u{259F}'
            | '✳'
            | '✻'
            | '✽'
            | '✶'
            | '✢'
            | '•'
            | '·'
            | '▸'
            | '›'
            | '❯'
            | '▪'
            | '▫'
            | '●'
            | '○'
            | '■'
            | '□'
            | '⬝'
            | '◆'
            | '◇'
            | '☤'
            | '◎'
            | '◷'
            | '⏲'
            | '✓'
            | '⚠'
            | '↳'
            | '◐'
            | '◓'
            | '◑'
            | '◒'
            | '◴'
            | '◶'
            | '◵'
    )
}

fn strip_interrupt_hints(input: &str) -> String {
    const HINTS: &[&str] = &[
        "esc to interrupt",
        "ctrl+c to interrupt",
        "esc to abort",
        "esc interrupt",
    ];

    let mut current = input.to_string();

    // Remove parenthesized interrupt hints like "(esc to interrupt 12s)".
    loop {
        let lower = current.to_ascii_lowercase();
        let mut removed = false;
        let mut search_from = 0;
        while let Some(rel_open) = lower[search_from..].find('(') {
            let open = search_from + rel_open;
            let Some(rel_close) = lower[open..].find(')') else {
                break;
            };
            let close = open + rel_close;
            let inside = &lower[open + 1..close];
            if HINTS.iter().any(|hint| inside.contains(hint)) {
                current.replace_range(open..=close, " ");
                removed = true;
                break;
            }
            search_from = close + 1;
        }
        if !removed {
            break;
        }
    }

    for hint in HINTS {
        loop {
            let lower = current.to_ascii_lowercase();
            let Some(idx) = lower.find(hint) else {
                break;
            };
            current.replace_range(idx..idx + hint.len(), " ");
        }
    }

    current
}

fn normalize_key(text: &str) -> String {
    text.trim()
        .trim_end_matches(['.', '…', '!', '?'])
        .trim()
        .to_ascii_lowercase()
}

fn is_redundant_working_detail(cleaned: &str, agent: &AgentKind) -> bool {
    let key = normalize_key(cleaned);
    if key.is_empty() || key == agent.as_str() {
        return true;
    }
    matches!(
        key.as_str(),
        "working"
            | "thinking"
            | "running"
            | "generating"
            | "generating response"
            | "streaming"
            | "executing"
            | "busy"
            | "active"
            | "processing"
            | "loading"
            | "agent running"
            | "prompt submitted"
            | "invocation started"
            | "session busy"
            | "llm call"
            | "input received"
            | "progress active"
            | "progress indeterminate"
            | "claude code"
            | "codex cli"
            | "hermes agent"
            | "antigravity"
    )
}

fn is_redundant_done_detail(cleaned: &str) -> bool {
    let key = normalize_key(cleaned);
    matches!(
        key.as_str(),
        "" | "done"
            | "complete"
            | "completed"
            | "finished"
            | "turn complete"
            | "agent settled"
            | "session idle"
            | "hook complete"
    )
}

fn strip_waiting_prefix(cleaned: &str) -> String {
    let lower = cleaned.to_ascii_lowercase();
    for prefix in [
        "permission required:",
        "confirm action:",
        "confirm execution of ",
        "waiting for input:",
        "clarification:",
    ] {
        if lower.starts_with(prefix) {
            return cleaned[prefix.len()..].trim().to_string();
        }
    }
    cleaned.to_string()
}

fn is_redundant_waiting_detail(cleaned: &str) -> bool {
    let trimmed = cleaned.trim();
    let without_num = trimmed
        .split_once(". ")
        .filter(|(prefix, _)| !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit()))
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let key = normalize_key(without_num);
    matches!(
        key.as_str(),
        "" | "permission requested"
            | "approval requested"
            | "waiting for user input"
            | "human input requested"
            | "progress paused"
            | "do you want to proceed"
            | "allow once"
            | "allow once / allow always"
            | "allow for this session"
            | "yes, allow"
            | "proceed"
            | "approve"
            | "select an option"
            | "choose an option"
            | "enter your choice"
            | "enter your answer"
            | "enter answer"
            | "enter response"
            | "waiting for your answer"
            | "waiting for input"
            | "[y/n]"
            | "(y/n)"
    )
}

fn is_redundant_error_detail(cleaned: &str) -> bool {
    let key = normalize_key(cleaned);
    matches!(
        key.as_str(),
        "" | "error" | "failed" | "failure" | "progress error" | "session error"
    )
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

fn truncate_to_width(input: &str, max_width: usize) -> String {
    if input.width() <= max_width {
        return input.to_string();
    }
    if max_width <= 3 {
        let mut out = String::new();
        let mut w = 0;
        for ch in input.chars() {
            let cw = ch.width().unwrap_or(0);
            if w + cw > max_width {
                break;
            }
            out.push(ch);
            w += cw;
        }
        return out;
    }

    let limit = max_width - 3;
    let mut out = String::new();
    let mut w = 0;
    for ch in input.chars() {
        let cw = ch.width().unwrap_or(0);
        if w + cw > limit {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentKind, AgentState, DetectionSource, RawPane};

    fn sample_tracked_pane(ansi: &str, history: Option<&str>, alt_on: bool) -> TrackedPane {
        let now = Utc::now();
        TrackedPane {
            key: PaneKey::new("remote-a", "%1"),
            raw: RawPane {
                pane_id: "%1".to_string(),
                session_name: "work".to_string(),
                pane_alternate_on: alt_on,
                captured_ansi: Some(ansi.to_string()),
                history_text: history.map(ToString::to_string),
                ..RawPane::default()
            },
            agent: AgentKind::Claude,
            state: AgentState::Idle,
            source: DetectionSource::Heuristic,
            reason: "idle".to_string(),
            tokens: None,
            state_since: now,
            unacked_done: false,
            last_seen: now,
        }
    }

    #[test]
    fn preview_cache_key_hits_for_identical_inputs_and_invalidates_on_changes() {
        let p1 = sample_tracked_pane("line 1\nline 2", Some("hist"), true);
        let p1_clone = sample_tracked_pane("line 1\nline 2", Some("hist"), true);
        let k1 =
            PreviewCacheKey::for_pane(&p1, 80, 80, ThemeName::Terminal, PreviewColorMode::Adapt);
        let k1_same = PreviewCacheKey::for_pane(
            &p1_clone,
            80,
            80,
            ThemeName::Terminal,
            PreviewColorMode::Adapt,
        );
        assert_eq!(k1, k1_same);

        let p_changed_ansi = sample_tracked_pane("line 1\nline 3", Some("hist"), true);
        assert_ne!(
            k1,
            PreviewCacheKey::for_pane(
                &p_changed_ansi,
                80,
                80,
                ThemeName::Terminal,
                PreviewColorMode::Adapt
            )
        );
        assert_ne!(
            k1,
            PreviewCacheKey::for_pane(&p1, 100, 100, ThemeName::Terminal, PreviewColorMode::Adapt)
        );
        assert_ne!(
            k1,
            PreviewCacheKey::for_pane(&p1, 80, 0, ThemeName::Terminal, PreviewColorMode::Adapt)
        );
        assert_ne!(
            k1,
            PreviewCacheKey::for_pane(&p1, 80, 80, ThemeName::Midnight, PreviewColorMode::Adapt)
        );
        assert_ne!(
            k1,
            PreviewCacheKey::for_pane(
                &p1,
                80,
                80,
                ThemeName::Terminal,
                PreviewColorMode::Passthrough
            )
        );
    }

    #[test]
    fn slice_visible_lines_returns_only_viewport_window() {
        let lines: Vec<Line<'static>> = (0..100).map(|i| Line::from(format!("row-{i}"))).collect();
        let sliced = slice_visible_lines(&lines, 25, 10);
        assert_eq!(sliced.lines.len(), 10);
        assert_eq!(sliced.lines[0].to_string(), "row-25");
        assert_eq!(sliced.lines[9].to_string(), "row-34");

        let clamped = slice_visible_lines(&lines, 95, 10);
        assert_eq!(clamped.lines.len(), 5);
        assert_eq!(clamped.lines[0].to_string(), "row-95");
    }
}
