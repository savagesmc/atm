use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::git_diff::{
    compute_inline_diff_ranges, DiffFile, DiffLayout, DiffLine, DiffLineKind, DiffScope,
    FileStatus, GitDiffReport,
};
use crate::model::PaneKey;
use crate::ui::app::{AppState, DragState, FocusedPane, InputMode, SearchTarget, SoftWrapKind};
use crate::ui::render::{
    apply_search_highlights, apply_selection_highlight, format_search_match_count,
    render_inline_search_bar,
};
use crate::ui::theme::Theme;

const MIN_SIDE_BY_SIDE_WIDTH: u16 = 76;
const MAX_SUMMARY_FILE_ROWS: usize = 5;

#[derive(Debug, Clone, Default)]
pub struct DiffViewState {
    pub open: bool,
    pub scope: DiffScope,
    pub layout: DiffLayout,
    pub show_file_summary: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub generation: u64,
    pub target_pane: Option<PaneKey>,
    pub report: Option<GitDiffReport>,
    pub file_line_offsets: Vec<usize>,
    pub hunk_line_offsets: Vec<usize>,
    pub summary_area: Option<Rect>,
    pub summary_scroll_offset: usize,
}

impl DiffViewState {
    pub fn new() -> Self {
        Self {
            show_file_summary: true,
            ..Self::default()
        }
    }

    pub fn begin_fetch(&mut self, pane_key: PaneKey) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.target_pane = Some(pane_key);
        self.loading = true;
        self.error = None;
        self.generation
    }

    pub fn apply_result(
        &mut self,
        generation: u64,
        pane_key: &PaneKey,
        result: Result<GitDiffReport, String>,
    ) -> bool {
        if generation != self.generation || self.target_pane.as_ref() != Some(pane_key) {
            return false;
        }
        self.loading = false;
        match result {
            Ok(report) => {
                self.report = Some(report);
                self.error = None;
            }
            Err(err) => {
                self.error = Some(err);
            }
        }
        true
    }

    pub fn active_file_index(&self, scroll_y: usize) -> usize {
        if self.file_line_offsets.is_empty() {
            return 0;
        }
        let mut active = 0usize;
        for (idx, &offset) in self.file_line_offsets.iter().enumerate() {
            if offset <= scroll_y {
                active = idx;
            } else {
                break;
            }
        }
        active
    }
}

pub(crate) fn render_diff_preview(
    frame: &mut Frame,
    state: &mut AppState,
    area: Rect,
    theme: &Theme,
) {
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
        state.diff_view.summary_area = None;
        state.diff_view.file_line_offsets.clear();
        state.diff_view.hunk_line_offsets.clear();
        let block = Block::default()
            .title(" Git Diff ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color));
        state.layout.preview_inner = block.inner(area);
        state.layout.preview_scroll_y = 0;
        state.last_preview_max_scroll = 0;
        frame.render_widget(
            Paragraph::new("Select an agent pane to inspect its git diff.")
                .style(Style::default().fg(theme.muted))
                .block(block)
                .alignment(Alignment::Center),
            area,
        );
        return;
    };

    let report_branch = state
        .diff_view
        .report
        .as_ref()
        .and_then(|r| r.branch.as_deref())
        .unwrap_or("...");
    let scope_desc = match state.diff_view.scope {
        DiffScope::WorkingTree => "Working".to_string(),
        DiffScope::BranchVsBase => match state
            .diff_view
            .report
            .as_ref()
            .and_then(|r| r.base_ref.as_deref())
        {
            Some(base) => format!("Branch vs {base}"),
            None => "Branch".to_string(),
        },
    };
    let effective_layout = if state.diff_view.layout == DiffLayout::SideBySide
        && area.width.saturating_sub(2) >= MIN_SIDE_BY_SIDE_WIDTH
    {
        DiffLayout::SideBySide
    } else {
        DiffLayout::Unified
    };

    let raw_title = format!(
        " {} | {} | Git Diff ({} · {} · {}) ",
        pane.key.host,
        pane.raw.session_name,
        report_branch,
        scope_desc,
        effective_layout.label(),
    );
    let badge_text = if state.diff_view.loading {
        " [DIFF ...] "
    } else {
        " [DIFF] "
    };
    let max_left = (area.width as usize).saturating_sub(2 + badge_text.len());
    let title = if raw_title.width() > max_left && max_left > 1 {
        format!("{} ", truncate_right(&raw_title, max_left - 1))
    } else {
        raw_title
    };

    let mut block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ))
        .title(
            Line::from(Span::styled(
                badge_text,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        )
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color));
    if theme.preview_bg != Color::Reset {
        block = block.style(Style::default().bg(theme.preview_bg));
    }

    if let Some(report) = state.diff_view.report.as_ref() {
        if report.is_git_repo {
            let mut left_spans = vec![
                Span::styled(
                    format!(" {} file(s) ", report.files.len()),
                    Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("+{}", report.total_additions),
                    Style::default()
                        .fg(theme.diff_add_fg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
                Span::styled(
                    format!("-{} ", report.total_deletions),
                    Style::default()
                        .fg(theme.diff_del_fg)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if report.truncated {
                left_spans.push(Span::styled(
                    "[truncated] ",
                    Style::default().fg(theme.wait).add_modifier(Modifier::BOLD),
                ));
            }
            block = block.title_bottom(Line::from(left_spans).alignment(Alignment::Left));
        }
    }

    if let Some(mode) = state.visual_mode() {
        block = block.title_bottom(
            Line::from(Span::styled(
                format!(" [{} - y yank, Esc cancel] ", mode.badge()),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ))
            .alignment(Alignment::Right),
        );
    } else if state.preview_scroll.is_some() {
        block = block.title_bottom(
            Line::from(Span::styled(
                " [D live | b scope | S split | F files] ",
                Style::default().fg(theme.muted),
            ))
            .alignment(Alignment::Right),
        );
    }

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        state.diff_view.summary_area = None;
        state.layout.preview_inner = inner;
        return;
    }

    // Handle loading, error, non-git, or empty diff states cleanly.
    if let Some(err) = state.diff_view.error.clone() {
        render_empty_diff_message(
            frame,
            state,
            inner,
            theme,
            format!("Git diff failed: {err}"),
            "Press [r] to retry or [D] to return to live terminal output.",
            theme.err,
        );
        return;
    }

    let Some(report) = state.diff_view.report.clone() else {
        let msg = if state.diff_view.loading {
            format!("Loading git diff for {}...", pane.raw.pane_current_path)
        } else {
            "Press [r] to load git diff.".to_string()
        };
        render_empty_diff_message(
            frame,
            state,
            inner,
            theme,
            msg,
            "Read-only git inspection over local/SSH transport.",
            theme.muted,
        );
        return;
    };

    if !report.is_git_repo {
        render_empty_diff_message(
            frame,
            state,
            inner,
            theme,
            format!("Not a git repository: {}", pane.raw.pane_current_path),
            "Press [D] or [Esc] to return to live terminal output.",
            theme.muted,
        );
        return;
    }

    if report.files.is_empty() {
        let branch_name = report.branch.as_deref().unwrap_or("HEAD");
        let headline = match report.scope {
            DiffScope::WorkingTree => format!("Clean working tree on {branch_name}."),
            DiffScope::BranchVsBase => match report.base_ref.as_deref() {
                Some(base) => format!("No changes between {base} and {branch_name}."),
                None => format!("No base branch diff available on {branch_name}."),
            },
        };
        let sub = match report.scope {
            DiffScope::WorkingTree => {
                "Press [b] to compare branch against base, [r] to refresh, or [D] for live view."
            }
            DiffScope::BranchVsBase => {
                "Press [b] to switch to Working Tree diff, [r] to refresh, or [D] for live view."
            }
        };
        render_empty_diff_message(frame, state, inner, theme, headline, sub, theme.done);
        return;
    }

    // Optional collapsible Changed-Files summary strip at top of Working pane.
    let summary_rows = if state.diff_view.show_file_summary && inner.height >= 10 {
        let visible_files = report.files.len().min(MAX_SUMMARY_FILE_ROWS);
        (visible_files + 2) as u16 // 1 header + N file rows + 1 divider rule
    } else {
        0
    };

    let (summary_rect, diff_rect, search_bar_area) = {
        let (main_inner, search_bar_area) = if preview_search_editing && inner.height >= 3 {
            let split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(2), Constraint::Length(1)])
                .split(inner);
            (split[0], Some(split[1]))
        } else {
            (inner, None)
        };

        if summary_rows > 0 && summary_rows + 4 <= main_inner.height {
            let split = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(summary_rows), Constraint::Min(4)])
                .split(main_inner);
            (Some(split[0]), split[1], search_bar_area)
        } else {
            (None, main_inner, search_bar_area)
        }
    };

    let rendered = match effective_layout {
        DiffLayout::Unified => build_unified_diff_lines(&report, diff_rect.width as usize, theme),
        DiffLayout::SideBySide => {
            build_side_by_side_diff_lines(&report, diff_rect.width as usize, theme)
        }
    };

    state.diff_view.file_line_offsets = rendered.file_offsets;
    state.diff_view.hunk_line_offsets = rendered.hunk_offsets;
    state.preview_plain_lines = rendered.plain_lines;
    state.preview_soft_wrapped = rendered.soft_wrapped;
    state.preview_soft_wrap_kinds = rendered.soft_wrap_kinds;
    state.preview_synthetic_indents = rendered.synthetic_indents;

    let mut diff_text = Text::from(rendered.lines);
    let total_lines = diff_text.lines.len().min(u16::MAX as usize) as u16;
    let max_scroll = total_lines.saturating_sub(diff_rect.height);
    state.last_preview_max_scroll = max_scroll;
    state.layout.preview_inner = diff_rect;

    if state.has_active_preview_search() {
        state.recompute_preview_search_matches(false);
        let match_style = Style::default()
            .bg(theme.wait)
            .fg(theme.badge_fg)
            .add_modifier(Modifier::BOLD);
        let active_style = Style::default()
            .bg(theme.accent)
            .fg(theme.badge_fg)
            .add_modifier(Modifier::BOLD);
        apply_search_highlights(
            &mut diff_text,
            &state.preview_search_matches,
            state.preview_search_index,
            match_style,
            active_style,
        );
    }

    // Default diff scroll starts at top (line 0), unlike live terminal preview which follows bottom.
    let scroll_y = match state.preview_scroll {
        Some(offset) => offset.min(max_scroll),
        None => 0,
    };
    state.layout.preview_scroll_y = scroll_y;

    if let Some(sel) = state.preview_selection {
        if sel.is_non_empty() {
            let sel_style = Style::default()
                .bg(theme.preview_sel_bg)
                .fg(theme.preview_sel_fg);
            let cursor_style = Style::default()
                .bg(theme.accent)
                .fg(theme.badge_fg)
                .add_modifier(Modifier::BOLD);
            apply_selection_highlight(&mut diff_text, sel, sel_style, cursor_style);
        }
    }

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

    if let Some(s_rect) = summary_rect {
        let active_idx = state.diff_view.active_file_index(scroll_y as usize);
        let visible_cap = MAX_SUMMARY_FILE_ROWS;
        let mut s_offset = state.diff_view.summary_scroll_offset;
        if active_idx < s_offset {
            s_offset = active_idx;
        } else if active_idx >= s_offset + visible_cap {
            s_offset = active_idx + 1 - visible_cap;
        }
        state.diff_view.summary_scroll_offset = s_offset;
        state.diff_view.summary_area = Some(s_rect);
        render_file_summary_strip(frame, &report, active_idx, s_offset, s_rect, theme);
    } else {
        state.diff_view.summary_area = None;
    }

    let mut paragraph = Paragraph::new(diff_text).scroll((scroll_y, 0));
    if theme.preview_bg != Color::Reset {
        paragraph = paragraph.style(Style::default().bg(theme.preview_bg));
    }
    frame.render_widget(paragraph, diff_rect);
}

fn render_empty_diff_message(
    frame: &mut Frame,
    state: &mut AppState,
    inner: Rect,
    theme: &Theme,
    headline: String,
    subtitle: &str,
    headline_color: Color,
) {
    state.diff_view.summary_area = None;
    state.diff_view.file_line_offsets.clear();
    state.diff_view.hunk_line_offsets.clear();
    state.preview_plain_lines = vec![headline.clone(), subtitle.to_string()];
    state.preview_soft_wrapped = vec![false, false];
    state.preview_soft_wrap_kinds = vec![SoftWrapKind::Hard, SoftWrapKind::Hard];
    state.preview_synthetic_indents = vec![0, 0];
    state.last_preview_max_scroll = 0;
    state.layout.preview_inner = inner;
    state.layout.preview_scroll_y = 0;

    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            headline,
            Style::default()
                .fg(headline_color)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            subtitle.to_string(),
            Style::default().fg(theme.muted),
        )),
    ];
    let mut p = Paragraph::new(lines).alignment(Alignment::Center);
    if theme.preview_bg != Color::Reset {
        p = p.style(Style::default().bg(theme.preview_bg));
    }
    frame.render_widget(p, inner);
}

fn render_file_summary_strip(
    frame: &mut Frame,
    report: &GitDiffReport,
    active_idx: usize,
    scroll_offset: usize,
    area: Rect,
    theme: &Theme,
) {
    let width = area.width as usize;
    let mut lines = Vec::with_capacity(area.height as usize);

    let header_bg = if theme.surface_bg != Color::Reset {
        theme.surface_bg
    } else {
        theme.header_bg
    };
    let mut hdr_spans = vec![
        Span::styled(
            " Changed Files ",
            Style::default()
                .fg(theme.text)
                .bg(header_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("({}) ", report.files.len()),
            Style::default().fg(theme.muted).bg(header_bg),
        ),
        Span::styled(
            format!("+{}", report.total_additions),
            Style::default()
                .fg(theme.diff_add_fg)
                .bg(header_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(header_bg)),
        Span::styled(
            format!("-{}", report.total_deletions),
            Style::default()
                .fg(theme.diff_del_fg)
                .bg(header_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "  · click or (/) file  {/} hunk  [F] hide",
            Style::default().fg(theme.muted).bg(header_bg),
        ),
    ];
    let used_w: usize = hdr_spans.iter().map(|s| s.content.width()).sum();
    if used_w < width {
        hdr_spans.push(Span::styled(
            " ".repeat(width - used_w),
            Style::default().bg(header_bg),
        ));
    }
    lines.push(Line::from(hdr_spans));

    let max_changes = report
        .files
        .iter()
        .map(|f| f.additions + f.deletions)
        .max()
        .unwrap_or(1)
        .max(1);

    let file_rows = area.height.saturating_sub(2) as usize;
    for (rel_i, file) in report
        .files
        .iter()
        .enumerate()
        .skip(scroll_offset)
        .take(file_rows)
    {
        let is_active = rel_i == active_idx;
        let row_bg = if is_active && theme.selected_bg != Color::Reset {
            theme.selected_bg
        } else {
            theme.preview_bg
        };
        let status_color = file_status_color(file.status, theme);
        let pointer = if is_active { "▸ " } else { "  " };
        let stat_text = if file.is_binary {
            " binary".to_string()
        } else {
            format!(" +{} -{}", file.additions, file.deletions)
        };
        let bar_slots = 8usize;
        let (plus_bars, minus_bars) = if file.is_binary {
            (0, 0)
        } else {
            let total = file.additions + file.deletions;
            let scaled = (total * bar_slots).div_ceil(max_changes);
            let filled = scaled.clamp(usize::from(total > 0), bar_slots);
            let p = (file.additions * filled + total / 2)
                .checked_div(total)
                .unwrap_or(0);
            let m = filled.saturating_sub(p);
            (p, m)
        };

        // Prefix: "▸ [M] " = 6 cols; Suffix: stat_text + " " + 8 bar cols + 1 = stat + 10
        let path_budget = width.saturating_sub(6 + stat_text.width() + bar_slots + 2);
        let display_path = truncate_left(&file.path, path_budget);
        let pad_len = path_budget.saturating_sub(display_path.width());

        let mut spans = vec![
            Span::styled(
                pointer,
                Style::default()
                    .fg(theme.accent)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("[{}] ", file.status.badge()),
                Style::default()
                    .fg(status_color)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                display_path,
                Style::default()
                    .fg(theme.text)
                    .bg(row_bg)
                    .add_modifier(if is_active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::styled(" ".repeat(pad_len), Style::default().bg(row_bg)),
        ];

        if file.is_binary {
            spans.push(Span::styled(
                stat_text,
                Style::default().fg(theme.muted).bg(row_bg),
            ));
        } else {
            spans.push(Span::styled(
                format!(" +{}", file.additions),
                Style::default().fg(theme.diff_add_fg).bg(row_bg),
            ));
            spans.push(Span::styled(
                format!(" -{}", file.deletions),
                Style::default().fg(theme.diff_del_fg).bg(row_bg),
            ));
        }
        spans.push(Span::styled(" ", Style::default().bg(row_bg)));
        if plus_bars > 0 {
            spans.push(Span::styled(
                "+".repeat(plus_bars),
                Style::default()
                    .fg(theme.diff_add_fg)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if minus_bars > 0 {
            spans.push(Span::styled(
                "-".repeat(minus_bars),
                Style::default()
                    .fg(theme.diff_del_fg)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        let empty_bars = bar_slots.saturating_sub(plus_bars + minus_bars);
        if empty_bars > 0 {
            spans.push(Span::styled(
                "·".repeat(empty_bars),
                Style::default().fg(theme.muted).bg(row_bg),
            ));
        }
        let row_w: usize = spans.iter().map(|s| s.content.width()).sum();
        if row_w < width {
            spans.push(Span::styled(
                " ".repeat(width - row_w),
                Style::default().bg(row_bg),
            ));
        }
        lines.push(Line::from(spans));
    }

    lines.push(Line::from(Span::styled(
        "─".repeat(width),
        Style::default().fg(theme.border),
    )));

    let mut p = Paragraph::new(lines);
    if theme.preview_bg != Color::Reset {
        p = p.style(Style::default().bg(theme.preview_bg));
    }
    frame.render_widget(p, area);
}

struct RenderedDiff {
    lines: Vec<Line<'static>>,
    plain_lines: Vec<String>,
    soft_wrapped: Vec<bool>,
    soft_wrap_kinds: Vec<SoftWrapKind>,
    synthetic_indents: Vec<usize>,
    file_offsets: Vec<usize>,
    hunk_offsets: Vec<usize>,
}

impl RenderedDiff {
    fn new() -> Self {
        Self {
            lines: Vec::new(),
            plain_lines: Vec::new(),
            soft_wrapped: Vec::new(),
            soft_wrap_kinds: Vec::new(),
            synthetic_indents: Vec::new(),
            file_offsets: Vec::new(),
            hunk_offsets: Vec::new(),
        }
    }

    fn push_line(
        &mut self,
        line: Line<'static>,
        plain: String,
        soft_kind: SoftWrapKind,
        synthetic_indent: usize,
    ) {
        self.lines.push(line);
        self.plain_lines.push(plain);
        self.soft_wrapped.push(soft_kind.is_soft());
        self.soft_wrap_kinds.push(soft_kind);
        self.synthetic_indents.push(synthetic_indent);
    }
}

fn build_unified_diff_lines(report: &GitDiffReport, width: usize, theme: &Theme) -> RenderedDiff {
    let mut out = RenderedDiff::new();
    let width = width.max(20);

    for (file_idx, file) in report.files.iter().enumerate() {
        if file_idx > 0 {
            out.push_line(Line::from(""), String::new(), SoftWrapKind::Hard, 0);
        }
        out.file_offsets.push(out.lines.len());
        push_file_banner(&mut out, file, width, theme);

        if file.is_binary {
            let msg = "  (binary file changed — preview omitted)".to_string();
            out.push_line(
                Line::from(Span::styled(msg.clone(), Style::default().fg(theme.muted))),
                msg,
                SoftWrapKind::Hard,
                0,
            );
            continue;
        }

        let max_num = max_line_number_in_file(file);
        let num_w = digit_width(max_num).max(3);
        let gutter_width = num_w * 2 + 4; // "old new │ "

        for hunk in &file.hunks {
            out.hunk_offsets.push(out.lines.len());
            push_hunk_banner(&mut out, &hunk.header, width, theme);

            let inline_pairs = compute_hunk_inline_highlights(&hunk.lines);
            for (line_idx, diff_line) in hunk.lines.iter().enumerate() {
                let emphasis = inline_pairs.get(line_idx).map(Vec::as_slice).unwrap_or(&[]);
                push_unified_diff_line(
                    &mut out,
                    diff_line,
                    emphasis,
                    num_w,
                    gutter_width,
                    width,
                    theme,
                );
            }
        }
    }

    out
}

fn build_side_by_side_diff_lines(
    report: &GitDiffReport,
    width: usize,
    theme: &Theme,
) -> RenderedDiff {
    let mut out = RenderedDiff::new();
    let width = width.max(MIN_SIDE_BY_SIDE_WIDTH as usize);
    let half_w = (width.saturating_sub(3)) / 2; // left + " │ " + right

    for (file_idx, file) in report.files.iter().enumerate() {
        if file_idx > 0 {
            out.push_line(Line::from(""), String::new(), SoftWrapKind::Hard, 0);
        }
        out.file_offsets.push(out.lines.len());
        push_file_banner(&mut out, file, width, theme);

        if file.is_binary {
            let msg = "  (binary file changed — preview omitted)".to_string();
            out.push_line(
                Line::from(Span::styled(msg.clone(), Style::default().fg(theme.muted))),
                msg,
                SoftWrapKind::Hard,
                0,
            );
            continue;
        }

        let max_num = max_line_number_in_file(file);
        let num_w = digit_width(max_num).max(3);
        let code_w = half_w.saturating_sub(num_w + 3).max(8); // "nnn  " + sign + code

        for hunk in &file.hunks {
            out.hunk_offsets.push(out.lines.len());
            push_hunk_banner(&mut out, &hunk.header, width, theme);

            let mut idx = 0usize;
            while idx < hunk.lines.len() {
                match hunk.lines[idx].kind {
                    DiffLineKind::Context | DiffLineKind::Meta => {
                        let line = &hunk.lines[idx];
                        push_side_by_side_row(
                            &mut out,
                            Some((line, &[])),
                            Some((line, &[])),
                            num_w,
                            code_w,
                            half_w,
                            theme,
                        );
                        idx += 1;
                    }
                    DiffLineKind::Deletion => {
                        let del_start = idx;
                        while idx < hunk.lines.len()
                            && hunk.lines[idx].kind == DiffLineKind::Deletion
                        {
                            idx += 1;
                        }
                        let del_end = idx;
                        let add_start = idx;
                        while idx < hunk.lines.len()
                            && hunk.lines[idx].kind == DiffLineKind::Addition
                        {
                            idx += 1;
                        }
                        let add_end = idx;
                        let dels = &hunk.lines[del_start..del_end];
                        let adds = &hunk.lines[add_start..add_end];
                        let rows = dels.len().max(adds.len());
                        for r in 0..rows {
                            let left = dels.get(r);
                            let right = adds.get(r);
                            let (old_emp, new_emp) = match (left, right) {
                                (Some(l), Some(ri)) => compute_inline_diff_ranges(
                                    &expand_tabs(&l.text),
                                    &expand_tabs(&ri.text),
                                ),
                                _ => (Vec::new(), Vec::new()),
                            };
                            push_side_by_side_row(
                                &mut out,
                                left.map(|l| (l, old_emp.as_slice())),
                                right.map(|ri| (ri, new_emp.as_slice())),
                                num_w,
                                code_w,
                                half_w,
                                theme,
                            );
                        }
                    }
                    DiffLineKind::Addition => {
                        let line = &hunk.lines[idx];
                        push_side_by_side_row(
                            &mut out,
                            None,
                            Some((line, &[])),
                            num_w,
                            code_w,
                            half_w,
                            theme,
                        );
                        idx += 1;
                    }
                }
            }
        }
    }

    out
}

fn push_file_banner(out: &mut RenderedDiff, file: &DiffFile, width: usize, theme: &Theme) {
    let banner_bg = if theme.surface_bg != Color::Reset {
        theme.surface_bg
    } else {
        theme.header_bg
    };
    let status_color = file_status_color(file.status, theme);
    let path_label = match &file.old_path {
        Some(old) if file.status == FileStatus::Renamed => format!("{old} -> {}", file.path),
        _ => file.path.clone(),
    };
    let stats = if file.is_binary {
        " binary".to_string()
    } else {
        format!(" +{} -{}", file.additions, file.deletions)
    };
    let prefix = format!("━━ [{}] ", file.status.badge());
    let path_budget = width.saturating_sub(prefix.width() + stats.width() + 4);
    let display_path = truncate_left(&path_label, path_budget);
    let used = prefix.width() + display_path.width() + stats.width() + 1;
    let trail = "━".repeat(width.saturating_sub(used));

    let plain = format!("{prefix}{display_path}{stats} {trail}");
    let mut spans = vec![
        Span::styled("━━ ", Style::default().fg(theme.border).bg(banner_bg)),
        Span::styled(
            format!("[{}] ", file.status.badge()),
            Style::default()
                .fg(status_color)
                .bg(banner_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            display_path,
            Style::default()
                .fg(theme.text)
                .bg(banner_bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if file.is_binary {
        spans.push(Span::styled(
            stats,
            Style::default().fg(theme.muted).bg(banner_bg),
        ));
    } else {
        spans.push(Span::styled(
            format!(" +{}", file.additions),
            Style::default()
                .fg(theme.diff_add_fg)
                .bg(banner_bg)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" -{}", file.deletions),
            Style::default()
                .fg(theme.diff_del_fg)
                .bg(banner_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled(
        format!(" {trail}"),
        Style::default().fg(theme.border).bg(banner_bg),
    ));

    out.push_line(Line::from(spans), plain, SoftWrapKind::Hard, 0);
}

fn push_hunk_banner(out: &mut RenderedDiff, header: &str, width: usize, theme: &Theme) {
    let (coords, ctx) = if let Some(rest) = header.strip_prefix("@@ ") {
        if let Some(end) = rest.find(" @@") {
            (&header[..end + 6], rest[end + 3..].trim())
        } else {
            (header, "")
        }
    } else {
        (header, "")
    };

    let bg = theme.diff_hunk_bg;
    let mut spans = vec![Span::styled(
        format!(" {coords}"),
        Style::default()
            .fg(theme.diff_hunk_fg)
            .bg(bg)
            .add_modifier(Modifier::BOLD),
    )];
    let mut plain = format!(" {coords}");
    if !ctx.is_empty() {
        let rem = width.saturating_sub(plain.width() + 2);
        let trimmed_ctx = truncate_right(ctx, rem);
        plain.push(' ');
        plain.push_str(&trimmed_ctx);
        spans.push(Span::styled(
            format!(" {trimmed_ctx}"),
            Style::default().fg(theme.muted).bg(bg),
        ));
    }
    let cur_w = plain.width();
    if cur_w < width {
        spans.push(Span::styled(
            " ".repeat(width - cur_w),
            Style::default().bg(bg),
        ));
    }
    out.push_line(Line::from(spans), plain, SoftWrapKind::Hard, 0);
}

fn push_unified_diff_line(
    out: &mut RenderedDiff,
    diff_line: &DiffLine,
    emphasis_ranges: &[(usize, usize)],
    num_w: usize,
    gutter_width: usize,
    total_width: usize,
    theme: &Theme,
) {
    let (line_bg, emp_bg, fg, sign) = match diff_line.kind {
        DiffLineKind::Addition => (
            theme.diff_add_bg,
            theme.diff_add_emphasis_bg,
            theme.diff_add_fg,
            '+',
        ),
        DiffLineKind::Deletion => (
            theme.diff_del_bg,
            theme.diff_del_emphasis_bg,
            theme.diff_del_fg,
            '-',
        ),
        DiffLineKind::Context => (theme.preview_bg, theme.preview_bg, theme.text, ' '),
        DiffLineKind::Meta => (theme.preview_bg, theme.preview_bg, theme.muted, ' '),
    };

    let old_s = diff_line
        .old_line
        .map(|n| format!("{n:>num_w$}"))
        .unwrap_or_else(|| " ".repeat(num_w));
    let new_s = diff_line
        .new_line
        .map(|n| format!("{n:>num_w$}"))
        .unwrap_or_else(|| " ".repeat(num_w));
    let gutter_str = format!("{old_s} {new_s} │");
    let cont_gutter_str = format!("{} {} │", " ".repeat(num_w), " ".repeat(num_w));

    let expanded = expand_tabs(&diff_line.text);
    let content_budget = total_width.saturating_sub(gutter_width + 2).max(8);
    let segments = wrap_text_with_ranges(&expanded, emphasis_ranges, content_budget);

    for (seg_idx, seg) in segments.into_iter().enumerate() {
        let g = if seg_idx == 0 {
            &gutter_str
        } else {
            &cont_gutter_str
        };
        let sign_ch = if seg_idx == 0 { sign } else { ' ' };
        let mut spans = vec![
            Span::styled(
                g.clone(),
                Style::default().fg(theme.diff_gutter_fg).bg(line_bg),
            ),
            Span::styled(
                format!(" {sign_ch}"),
                Style::default()
                    .fg(fg)
                    .bg(line_bg)
                    .add_modifier(if sign_ch != ' ' {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
        ];

        for (chunk_text, emphasized) in seg.chunks {
            let style = if emphasized {
                Style::default()
                    .fg(fg)
                    .bg(emp_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(fg).bg(line_bg)
            };
            spans.push(Span::styled(chunk_text, style));
        }

        let plain = format!("{g} {sign_ch}{}", seg.plain);
        let cur_w = plain.width();
        if cur_w < total_width && line_bg != Color::Reset {
            spans.push(Span::styled(
                " ".repeat(total_width - cur_w),
                Style::default().bg(line_bg),
            ));
        }

        let soft_kind = if seg_idx == 0 {
            SoftWrapKind::Hard
        } else {
            SoftWrapKind::JoinDirect
        };
        let syn_indent = if seg_idx == 0 { 0 } else { gutter_width + 2 };
        out.push_line(Line::from(spans), plain, soft_kind, syn_indent);
    }
}

fn push_side_by_side_row(
    out: &mut RenderedDiff,
    left: Option<(&DiffLine, &[(usize, usize)])>,
    right: Option<(&DiffLine, &[(usize, usize)])>,
    num_w: usize,
    code_w: usize,
    half_w: usize,
    theme: &Theme,
) {
    let (left_spans, left_plain) = render_side_half(left, true, num_w, code_w, half_w, theme);
    let (right_spans, right_plain) = render_side_half(right, false, num_w, code_w, half_w, theme);

    let mut spans = left_spans;
    spans.push(Span::styled(
        " │ ",
        Style::default().fg(theme.border).bg(theme.preview_bg),
    ));
    spans.extend(right_spans);
    let plain = format!("{left_plain} │ {right_plain}");
    out.push_line(Line::from(spans), plain, SoftWrapKind::Hard, 0);
}

fn render_side_half(
    side: Option<(&DiffLine, &[(usize, usize)])>,
    is_left: bool,
    num_w: usize,
    code_w: usize,
    half_w: usize,
    theme: &Theme,
) -> (Vec<Span<'static>>, String) {
    let Some((line, emp)) = side else {
        let empty = " ".repeat(half_w);
        let bg = if theme.surface_bg != Color::Reset {
            theme.surface_bg
        } else {
            theme.preview_bg
        };
        return (
            vec![Span::styled(
                empty.clone(),
                Style::default().fg(theme.muted).bg(bg),
            )],
            empty,
        );
    };

    let (line_bg, emp_bg, fg, sign) = match line.kind {
        DiffLineKind::Addition => (
            theme.diff_add_bg,
            theme.diff_add_emphasis_bg,
            theme.diff_add_fg,
            '+',
        ),
        DiffLineKind::Deletion => (
            theme.diff_del_bg,
            theme.diff_del_emphasis_bg,
            theme.diff_del_fg,
            '-',
        ),
        DiffLineKind::Context => (theme.preview_bg, theme.preview_bg, theme.text, ' '),
        DiffLineKind::Meta => (theme.preview_bg, theme.preview_bg, theme.muted, ' '),
    };

    let num_opt = if is_left {
        line.old_line
    } else {
        line.new_line
    };
    let num_s = num_opt
        .map(|n| format!("{n:>num_w$}"))
        .unwrap_or_else(|| " ".repeat(num_w));
    let prefix = format!("{num_s} {sign} ");

    let expanded = expand_tabs(&line.text);
    let first_seg = wrap_text_with_ranges(&expanded, emp, code_w)
        .into_iter()
        .next()
        .unwrap_or_else(|| WrappedSegment {
            plain: String::new(),
            chunks: Vec::new(),
        });

    let mut spans = vec![
        Span::styled(
            format!("{num_s} "),
            Style::default().fg(theme.diff_gutter_fg).bg(line_bg),
        ),
        Span::styled(
            format!("{sign} "),
            Style::default()
                .fg(fg)
                .bg(line_bg)
                .add_modifier(if sign != ' ' {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
    ];
    for (chunk_text, emphasized) in first_seg.chunks {
        let style = if emphasized {
            Style::default()
                .fg(fg)
                .bg(emp_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(fg).bg(line_bg)
        };
        spans.push(Span::styled(chunk_text, style));
    }

    let mut plain = format!("{prefix}{}", first_seg.plain);
    let cur_w = plain.width();
    if cur_w < half_w {
        let pad = " ".repeat(half_w - cur_w);
        plain.push_str(&pad);
        spans.push(Span::styled(pad, Style::default().bg(line_bg)));
    }
    (spans, plain)
}

fn compute_hunk_inline_highlights(lines: &[DiffLine]) -> Vec<Vec<(usize, usize)>> {
    let mut result = vec![Vec::new(); lines.len()];
    let mut idx = 0usize;
    while idx < lines.len() {
        if lines[idx].kind == DiffLineKind::Deletion {
            let del_start = idx;
            while idx < lines.len() && lines[idx].kind == DiffLineKind::Deletion {
                idx += 1;
            }
            let del_end = idx;
            let add_start = idx;
            while idx < lines.len() && lines[idx].kind == DiffLineKind::Addition {
                idx += 1;
            }
            let add_end = idx;
            let pair_count = (del_end - del_start).min(add_end - add_start);
            for p in 0..pair_count {
                let old_s = expand_tabs(&lines[del_start + p].text);
                let new_s = expand_tabs(&lines[add_start + p].text);
                let (old_r, new_r) = compute_inline_diff_ranges(&old_s, &new_s);
                result[del_start + p] = old_r;
                result[add_start + p] = new_r;
            }
        } else {
            idx += 1;
        }
    }
    result
}

struct WrappedSegment {
    plain: String,
    chunks: Vec<(String, bool)>,
}

fn wrap_text_with_ranges(
    text: &str,
    ranges: &[(usize, usize)],
    max_width: usize,
) -> Vec<WrappedSegment> {
    if text.is_empty() {
        return vec![WrappedSegment {
            plain: String::new(),
            chunks: Vec::new(),
        }];
    }
    let max_width = max_width.max(4);
    let mut out = Vec::new();
    let mut seg_plain = String::new();
    let mut seg_chunks: Vec<(String, bool)> = Vec::new();
    let mut cur_buf = String::new();
    let mut cur_emp: Option<bool> = None;
    let mut cur_w = 0usize;

    let flush_buf = |chunks: &mut Vec<(String, bool)>, buf: &mut String, emp: &mut Option<bool>| {
        if !buf.is_empty() {
            chunks.push((std::mem::take(buf), emp.unwrap_or(false)));
        }
        *emp = None;
    };

    for (byte_idx, ch) in text.char_indices() {
        if ch.is_control() {
            continue;
        }
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if cur_w > 0 && cur_w + w > max_width {
            flush_buf(&mut seg_chunks, &mut cur_buf, &mut cur_emp);
            out.push(WrappedSegment {
                plain: std::mem::take(&mut seg_plain),
                chunks: std::mem::take(&mut seg_chunks),
            });
            cur_w = 0;
        }
        let is_emp = ranges
            .iter()
            .any(|&(start, end)| byte_idx >= start && byte_idx < end);
        if let Some(prev) = cur_emp {
            if prev != is_emp {
                flush_buf(&mut seg_chunks, &mut cur_buf, &mut cur_emp);
            }
        }
        cur_emp = Some(is_emp);
        cur_buf.push(ch);
        seg_plain.push(ch);
        cur_w += w;
    }

    flush_buf(&mut seg_chunks, &mut cur_buf, &mut cur_emp);
    out.push(WrappedSegment {
        plain: seg_plain,
        chunks: seg_chunks,
    });
    out
}

fn expand_tabs(s: &str) -> String {
    if !s.contains('\t') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    let mut col = 0usize;
    for ch in s.chars() {
        if ch == '\t' {
            let spaces = 4 - (col % 4);
            for _ in 0..spaces {
                out.push(' ');
            }
            col += spaces;
        } else {
            out.push(ch);
            col += UnicodeWidthChar::width(ch).unwrap_or(0);
        }
    }
    out
}

fn file_status_color(status: FileStatus, theme: &Theme) -> Color {
    match status {
        FileStatus::Modified => theme.wait,
        FileStatus::Added | FileStatus::Untracked => theme.diff_add_fg,
        FileStatus::Deleted => theme.diff_del_fg,
        FileStatus::Renamed => theme.work,
    }
}

fn max_line_number_in_file(file: &DiffFile) -> u32 {
    file.hunks
        .iter()
        .flat_map(|h| h.lines.iter())
        .flat_map(|l| [l.old_line, l.new_line])
        .flatten()
        .max()
        .unwrap_or(1)
}

fn digit_width(n: u32) -> usize {
    if n < 10 {
        1
    } else if n < 100 {
        2
    } else if n < 1_000 {
        3
    } else if n < 10_000 {
        4
    } else {
        5
    }
}

fn truncate_right(s: &str, max_width: usize) -> String {
    if s.width() <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let limit = max_width.saturating_sub(1);
    for ch in s.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > limit {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn truncate_left(s: &str, max_width: usize) -> String {
    if s.width() <= max_width {
        return s.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    let limit = max_width.saturating_sub(1);
    let mut rev: Vec<char> = Vec::new();
    let mut used = 0usize;
    for ch in s.chars().rev() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > limit {
            break;
        }
        rev.push(ch);
        used += w;
    }
    rev.reverse();
    let mut out = String::with_capacity(rev.len() + 3);
    out.push('…');
    for ch in rev {
        out.push(ch);
    }
    out
}
