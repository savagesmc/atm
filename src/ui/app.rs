use std::time::{Duration, Instant};

use ratatui::layout::Rect;
use unicode_width::UnicodeWidthChar;

use crate::actions::{ImageAttachment, MAX_COMPOSER_ATTACHMENTS};
use crate::model::{HostHealth, PaneKey, TrackedPane};
use crate::supervisor::DashboardSnapshot;
use crate::ui::launch_modal::LaunchModalState;
use crate::ui::theme::{PreviewColorMode, ThemeName};

const TOAST_INFO_DURATION: Duration = Duration::from_secs(4);
const TOAST_ERROR_DURATION: Duration = Duration::from_secs(6);
pub const DEFAULT_SPLIT_PERCENT: u16 = 38;
pub const MIN_SPLIT_PERCENT: u16 = 15;
pub const MAX_SPLIT_PERCENT: u16 = 75;
const EDGE_AUTOSCROLL_LINES: u16 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputMode {
    #[default]
    Browse,
    QuickAction,
    Compose,
    Launch,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortMode {
    #[default]
    Urgency,
    HostAndSession,
}

impl SortMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Urgency => "Urgency",
            Self::HostAndSession => "Host/Session",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FilterMode {
    #[default]
    All,
    NeedsAttention,
    Host(String),
}

impl FilterMode {
    pub fn label(&self) -> String {
        match self {
            Self::All => "All".to_string(),
            Self::NeedsAttention => "Attention".to_string(),
            Self::Host(host) => format!("Host:{host}"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StateCounts {
    pub waiting: usize,
    pub error: usize,
    pub done: usize,
    pub working: usize,
    pub idle: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UiLayoutGeometry {
    pub main_area: Rect,
    pub roster_area: Rect,
    pub roster_inner: Rect,
    pub roster_scroll_offset: usize,
    pub preview_area: Rect,
    pub preview_inner: Rect,
    pub preview_scroll_y: u16,
    pub split_divider_x: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewSelection {
    pub anchor: TextPos,
    pub cursor: TextPos,
    pub active: bool,
}

impl PreviewSelection {
    pub fn normalized_range(&self) -> (TextPos, TextPos) {
        if self.anchor <= self.cursor {
            (self.anchor, self.cursor)
        } else {
            (self.cursor, self.anchor)
        }
    }

    pub fn is_non_empty(&self) -> bool {
        self.anchor != self.cursor
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DragState {
    #[default]
    None,
    ResizingSplit,
    SelectingPreview,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SoftWrapKind {
    #[default]
    Hard,
    JoinDirect,
    JoinSpace,
}

impl SoftWrapKind {
    pub fn is_soft(self) -> bool {
        self != Self::Hard
    }
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub snapshot: DashboardSnapshot,
    pub selected_key: Option<PaneKey>,
    pub pending_select_key: Option<PaneKey>,
    pub modal_target: Option<PaneKey>,
    pub launch_modal: Option<LaunchModalState>,
    pub mode: InputMode,
    pub sort: SortMode,
    pub filter: FilterMode,
    pub theme_name: ThemeName,
    pub preview_colors: PreviewColorMode,
    pub preview_wrap: bool,
    pub warn_unmanaged_agents: bool,
    pub preview_scroll: Option<u16>,
    pub last_preview_max_scroll: u16,
    pub composer_lines: Vec<String>,
    pub composer_row: usize,
    pub composer_col: usize,
    pub composer_attachments: Vec<ImageAttachment>,
    pub status_toast: Option<(String, Instant, bool)>,
    pub split_percent: u16,
    pub mouse_capture_enabled: bool,
    pub drag_state: DragState,
    pub preview_selection: Option<PreviewSelection>,
    pub layout: UiLayoutGeometry,
    pub preview_plain_lines: Vec<String>,
    pub preview_soft_wrapped: Vec<bool>,
    pub preview_soft_wrap_kinds: Vec<SoftWrapKind>,
    pub preview_synthetic_indents: Vec<usize>,
    pub last_synced_pane_size: Option<(PaneKey, u16, u16)>,
    pub resize_sync_not_before: Option<Instant>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        Self {
            snapshot: DashboardSnapshot::default(),
            selected_key: None,
            pending_select_key: None,
            modal_target: None,
            launch_modal: None,
            mode: InputMode::Browse,
            sort: SortMode::Urgency,
            filter: FilterMode::All,
            theme_name: ThemeName::default(),
            preview_colors: PreviewColorMode::default(),
            preview_wrap: true,
            warn_unmanaged_agents: true,
            preview_scroll: None,
            last_preview_max_scroll: 0,
            composer_lines: vec![String::new()],
            composer_row: 0,
            composer_col: 0,
            composer_attachments: Vec::new(),
            status_toast: None,
            split_percent: DEFAULT_SPLIT_PERCENT,
            mouse_capture_enabled: true,
            drag_state: DragState::None,
            preview_selection: None,
            layout: UiLayoutGeometry::default(),
            preview_plain_lines: Vec::new(),
            preview_soft_wrapped: Vec::new(),
            preview_soft_wrap_kinds: Vec::new(),
            preview_synthetic_indents: Vec::new(),
            last_synced_pane_size: None,
            resize_sync_not_before: None,
        }
    }

    pub fn update_snapshot(&mut self, snapshot: DashboardSnapshot) {
        self.snapshot = snapshot;
        self.reconcile_selection();
        self.reconcile_modal_target();
    }

    pub fn visible_panes(&self) -> Vec<&TrackedPane> {
        let mut panes: Vec<&TrackedPane> = self
            .snapshot
            .panes
            .iter()
            .filter(|pane| match &self.filter {
                FilterMode::All => true,
                FilterMode::NeedsAttention => pane_needs_attention(pane),
                FilterMode::Host(host) => pane.key.host == *host,
            })
            .collect();

        match self.sort {
            SortMode::Urgency => {
                panes.sort_by(|a, b| {
                    a.state
                        .urgency_rank()
                        .cmp(&b.state.urgency_rank())
                        .then_with(|| a.key.host.cmp(&b.key.host))
                        .then_with(|| a.raw.session_name.cmp(&b.raw.session_name))
                        .then_with(|| a.raw.window_index.cmp(&b.raw.window_index))
                        .then_with(|| a.raw.pane_index.cmp(&b.raw.pane_index))
                        .then_with(|| a.key.pane_id.cmp(&b.key.pane_id))
                });
            }
            SortMode::HostAndSession => {
                panes.sort_by(|a, b| {
                    let a_local = a.key.host == "local";
                    let b_local = b.key.host == "local";
                    b_local
                        .cmp(&a_local)
                        .then_with(|| a.key.host.cmp(&b.key.host))
                        .then_with(|| a.raw.session_name.cmp(&b.raw.session_name))
                        .then_with(|| a.raw.window_index.cmp(&b.raw.window_index))
                        .then_with(|| a.raw.pane_index.cmp(&b.raw.pane_index))
                        .then_with(|| a.key.pane_id.cmp(&b.key.pane_id))
                });
            }
        }

        panes
    }

    pub fn selected_pane(&self) -> Option<&TrackedPane> {
        let key = self.selected_key.as_ref()?;
        self.visible_panes().into_iter().find(|p| &p.key == key)
    }

    pub fn modal_target_pane(&self) -> Option<&TrackedPane> {
        let key = self.modal_target.as_ref()?;
        self.snapshot.panes.iter().find(|p| &p.key == key)
    }

    pub fn selected_index(&self) -> Option<usize> {
        let key = self.selected_key.as_ref()?;
        self.visible_panes().iter().position(|p| &p.key == key)
    }

    pub fn select_next(&mut self) -> Option<PaneKey> {
        let keys: Vec<PaneKey> = self
            .visible_panes()
            .into_iter()
            .map(|p| p.key.clone())
            .collect();
        if keys.is_empty() {
            self.selected_key = None;
            return None;
        }

        let next_idx = match self
            .selected_key
            .as_ref()
            .and_then(|sel| keys.iter().position(|k| k == sel))
        {
            Some(idx) => (idx + 1) % keys.len(),
            None => 0,
        };

        let next_key = keys[next_idx].clone();
        self.set_selected(next_key.clone());
        Some(next_key)
    }

    pub fn select_prev(&mut self) -> Option<PaneKey> {
        let keys: Vec<PaneKey> = self
            .visible_panes()
            .into_iter()
            .map(|p| p.key.clone())
            .collect();
        if keys.is_empty() {
            self.selected_key = None;
            return None;
        }

        let prev_idx = match self
            .selected_key
            .as_ref()
            .and_then(|sel| keys.iter().position(|k| k == sel))
        {
            Some(0) | None => keys.len() - 1,
            Some(idx) => idx - 1,
        };

        let prev_key = keys[prev_idx].clone();
        self.set_selected(prev_key.clone());
        Some(prev_key)
    }

    pub fn select_next_attention(&mut self) -> Option<PaneKey> {
        let items: Vec<(PaneKey, bool)> = self
            .visible_panes()
            .into_iter()
            .map(|p| (p.key.clone(), pane_needs_attention(p)))
            .collect();
        if items.is_empty() {
            return None;
        }

        let start = self
            .selected_key
            .as_ref()
            .and_then(|sel| items.iter().position(|(k, _)| k == sel))
            .map(|idx| (idx + 1) % items.len())
            .unwrap_or(0);

        for offset in 0..items.len() {
            let idx = (start + offset) % items.len();
            if items[idx].1 {
                let target = items[idx].0.clone();
                self.set_selected(target.clone());
                return Some(target);
            }
        }

        None
    }

    pub fn unacked_done_key(&self, key: &PaneKey) -> Option<PaneKey> {
        self.snapshot
            .panes
            .iter()
            .find(|p| &p.key == key && p.unacked_done && p.state.is_done())
            .map(|p| p.key.clone())
    }

    pub fn cycle_filter(&mut self) {
        let hosts = self.available_host_names();
        self.filter = match &self.filter {
            FilterMode::All => FilterMode::NeedsAttention,
            FilterMode::NeedsAttention => hosts
                .first()
                .cloned()
                .map(FilterMode::Host)
                .unwrap_or(FilterMode::All),
            FilterMode::Host(current) => match hosts.iter().position(|h| h == current) {
                Some(idx) if idx + 1 < hosts.len() => FilterMode::Host(hosts[idx + 1].clone()),
                _ => FilterMode::All,
            },
        };
        self.reconcile_selection();
    }

    pub fn toggle_sort(&mut self) {
        self.sort = match self.sort {
            SortMode::Urgency => SortMode::HostAndSession,
            SortMode::HostAndSession => SortMode::Urgency,
        };
    }

    pub fn cycle_theme(&mut self) -> ThemeName {
        self.theme_name = self.theme_name.next();
        self.theme_name
    }

    pub fn toggle_preview_wrap(&mut self) -> bool {
        self.preview_wrap = !self.preview_wrap;
        self.clear_preview_selection();
        self.preview_wrap
    }

    pub fn scroll_preview_up(&mut self, lines: u16) {
        let current = self.preview_scroll.unwrap_or(self.last_preview_max_scroll);
        self.preview_scroll = Some(current.saturating_sub(lines));
    }

    pub fn scroll_preview_down(&mut self, lines: u16) {
        let Some(current) = self.preview_scroll else {
            return;
        };
        let next = current.saturating_add(lines);
        if next >= self.last_preview_max_scroll {
            self.preview_scroll = None;
        } else {
            self.preview_scroll = Some(next);
        }
    }

    pub fn snap_preview_bottom(&mut self) {
        self.preview_scroll = None;
    }

    pub fn set_split_percent(&mut self, percent: u16) {
        self.split_percent = percent.clamp(MIN_SPLIT_PERCENT, MAX_SPLIT_PERCENT);
    }

    pub fn adjust_split_percent(&mut self, delta: i16) {
        let next = (self.split_percent as i16 + delta)
            .clamp(MIN_SPLIT_PERCENT as i16, MAX_SPLIT_PERCENT as i16) as u16;
        self.split_percent = next;
    }

    pub fn resize_split_to_column(&mut self, col: u16) {
        let width = self.layout.main_area.width as u32;
        if width == 0 {
            return;
        }
        let rel = col.saturating_sub(self.layout.main_area.x) as u32;
        let percent = ((rel * 100 + width / 2) / width) as u16;
        self.set_split_percent(percent);
    }

    pub fn select_visible_index(&mut self, idx: usize) -> Option<PaneKey> {
        let key = self.visible_panes().get(idx).map(|p| p.key.clone())?;
        self.set_selected(key.clone());
        self.clear_preview_selection();
        Some(key)
    }

    pub fn clear_preview_selection(&mut self) {
        self.preview_selection = None;
    }

    pub fn is_on_split_divider(&self, col: u16, row: u16) -> bool {
        if self.layout.main_area.height == 0 || self.layout.main_area.width == 0 {
            return false;
        }
        let in_y = row >= self.layout.main_area.y && row < self.layout.main_area.bottom();
        let in_x = col >= self.layout.split_divider_x.saturating_sub(1)
            && col <= self.layout.split_divider_x.saturating_add(1);
        in_y && in_x
    }

    pub fn preview_pos_from_screen(&self, col: u16, row: u16) -> Option<TextPos> {
        let inner = self.layout.preview_inner;
        if inner.width == 0 || inner.height == 0 {
            return None;
        }
        let clamped_col = col.clamp(inner.x, inner.right().saturating_sub(1));
        let clamped_row = row.clamp(inner.y, inner.bottom().saturating_sub(1));
        let rel_col = (clamped_col - inner.x) as usize;
        let rel_row = (clamped_row - inner.y) as usize;
        Some(TextPos {
            line: self.layout.preview_scroll_y as usize + rel_row,
            col: rel_col,
        })
    }

    pub fn start_preview_selection(&mut self, col: u16, row: u16) -> bool {
        if !rect_contains(self.layout.preview_inner, col, row) {
            return false;
        }
        let Some(pos) = self.preview_pos_from_screen(col, row) else {
            return false;
        };
        self.preview_selection = Some(PreviewSelection {
            anchor: pos,
            cursor: pos,
            active: true,
        });
        true
    }

    pub fn update_preview_selection_drag(&mut self, col: u16, row: u16) {
        let inner = self.layout.preview_inner;
        if inner.width == 0 || inner.height == 0 || self.preview_selection.is_none() {
            return;
        }

        if row < inner.y {
            if self.preview_scroll.unwrap_or(self.last_preview_max_scroll) > 0 {
                self.scroll_preview_up(EDGE_AUTOSCROLL_LINES);
                self.layout.preview_scroll_y = self.effective_preview_scroll_y();
            }
            let rel_col = col
                .clamp(inner.x, inner.right().saturating_sub(1))
                .saturating_sub(inner.x) as usize;
            if let Some(sel) = &mut self.preview_selection {
                sel.cursor = TextPos {
                    line: self.layout.preview_scroll_y as usize,
                    col: rel_col,
                };
            }
            return;
        }

        if row >= inner.bottom() {
            if self.preview_scroll.is_some() {
                self.scroll_preview_down(EDGE_AUTOSCROLL_LINES);
                self.layout.preview_scroll_y = self.effective_preview_scroll_y();
            }
            let rel_col = col
                .clamp(inner.x, inner.right().saturating_sub(1))
                .saturating_sub(inner.x) as usize;
            let bottom_rel_row = inner.height.saturating_sub(1) as usize;
            if let Some(sel) = &mut self.preview_selection {
                sel.cursor = TextPos {
                    line: self.layout.preview_scroll_y as usize + bottom_rel_row,
                    col: rel_col,
                };
            }
            return;
        }

        if let Some(pos) = self.preview_pos_from_screen(col, row) {
            if let Some(sel) = &mut self.preview_selection {
                sel.cursor = pos;
            }
        }
    }

    pub fn finish_preview_selection(&mut self) -> Option<String> {
        let sel = self.preview_selection.as_mut()?;
        sel.active = false;
        if !sel.is_non_empty() {
            self.preview_selection = None;
            return None;
        }
        let (start, end) = sel.normalized_range();
        let extracted = extract_selected_text(
            &self.preview_plain_lines,
            &self.preview_soft_wrap_kinds,
            &self.preview_synthetic_indents,
            start,
            end,
        );
        if extracted.is_empty() {
            self.preview_selection = None;
            return None;
        }
        Some(extracted)
    }

    pub fn selected_preview_text(&self) -> Option<String> {
        let sel = self.preview_selection?;
        if !sel.is_non_empty() {
            return None;
        }
        let (start, end) = sel.normalized_range();
        let extracted = extract_selected_text(
            &self.preview_plain_lines,
            &self.preview_soft_wrap_kinds,
            &self.preview_synthetic_indents,
            start,
            end,
        );
        if extracted.is_empty() {
            None
        } else {
            Some(extracted)
        }
    }

    fn effective_preview_scroll_y(&self) -> u16 {
        match self.preview_scroll {
            Some(offset) => offset.min(self.last_preview_max_scroll),
            None => self.last_preview_max_scroll,
        }
    }

    pub fn enter_compose(&mut self) -> bool {
        let Some(key) = self.selected_pane().map(|p| p.key.clone()) else {
            return false;
        };
        self.modal_target = Some(key);
        self.composer_clear();
        self.mode = InputMode::Compose;
        true
    }

    pub fn enter_quick_action(&mut self) -> bool {
        let Some(key) = self.selected_pane().map(|p| p.key.clone()) else {
            return false;
        };
        self.modal_target = Some(key);
        self.mode = InputMode::QuickAction;
        true
    }

    pub fn enter_launch(&mut self) -> bool {
        let mut hosts: Vec<String> = self
            .snapshot
            .hosts
            .iter()
            .filter(|h| matches!(h.health, HostHealth::Connected | HostHealth::Degraded(_)))
            .map(|h| h.name.clone())
            .collect();
        if hosts.is_empty() {
            hosts = self.available_host_names();
        }
        if hosts.is_empty() {
            hosts.push("local".to_string());
        }
        let preferred = self
            .selected_pane()
            .map(|p| p.key.host.as_str())
            .or(Some("local"));
        self.launch_modal = Some(LaunchModalState::new(hosts, preferred));
        self.modal_target = None;
        self.mode = InputMode::Launch;
        true
    }

    pub fn known_dirs_for_host(&self, host: &str) -> Vec<String> {
        let mut dirs = Vec::new();
        for pane in &self.snapshot.panes {
            if pane.key.host == host {
                let p = pane.raw.pane_current_path.trim();
                if !p.is_empty() && !dirs.iter().any(|d| d == p) {
                    dirs.push(p.to_string());
                }
            }
        }
        dirs
    }

    pub fn cancel_modal(&mut self) {
        if self.mode == InputMode::Compose {
            self.composer_clear();
        }
        self.launch_modal = None;
        self.modal_target = None;
        self.mode = InputMode::Browse;
    }

    pub fn composer_clear(&mut self) {
        self.composer_lines.clear();
        self.composer_lines.push(String::new());
        self.composer_row = 0;
        self.composer_col = 0;
        self.composer_attachments.clear();
    }

    pub fn composer_add_attachment(&mut self, img: ImageAttachment) -> bool {
        if self.composer_attachments.len() >= MAX_COMPOSER_ATTACHMENTS {
            return false;
        }
        self.composer_attachments.push(img);
        true
    }

    pub fn composer_remove_last_attachment(&mut self) -> Option<ImageAttachment> {
        self.composer_attachments.pop()
    }

    pub fn composer_text(&self) -> String {
        self.composer_lines.join("\n")
    }

    pub fn composer_insert_char(&mut self, ch: char) {
        self.ensure_composer_invariant();
        let line = &mut self.composer_lines[self.composer_row];
        let byte_idx = char_to_byte_idx(line, self.composer_col);
        line.insert(byte_idx, ch);
        self.composer_col += 1;
    }

    pub fn composer_insert_str(&mut self, text: &str) {
        self.ensure_composer_invariant();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let sanitized: String = normalized
            .chars()
            .filter(|&ch| ch == '\n' || ch == '\t' || !ch.is_control())
            .collect();
        if sanitized.is_empty() {
            return;
        }

        let mut segments = sanitized.split('\n');
        let first = segments.next().unwrap_or("");
        let rest: Vec<&str> = segments.collect();

        let line = &mut self.composer_lines[self.composer_row];
        let byte_idx = char_to_byte_idx(line, self.composer_col);

        if rest.is_empty() {
            line.insert_str(byte_idx, first);
            self.composer_col += first.chars().count();
            return;
        }

        let tail = line.split_off(byte_idx);
        line.push_str(first);

        let last_idx = rest.len() - 1;
        for (i, seg) in rest.into_iter().enumerate() {
            self.composer_row += 1;
            if i == last_idx {
                let mut new_line = String::with_capacity(seg.len() + tail.len());
                new_line.push_str(seg);
                new_line.push_str(&tail);
                self.composer_col = seg.chars().count();
                self.composer_lines.insert(self.composer_row, new_line);
            } else {
                self.composer_lines
                    .insert(self.composer_row, seg.to_string());
            }
        }
    }

    pub fn composer_insert_newline(&mut self) {
        self.ensure_composer_invariant();
        let line = &mut self.composer_lines[self.composer_row];
        let byte_idx = char_to_byte_idx(line, self.composer_col);
        let tail = line.split_off(byte_idx);
        self.composer_row += 1;
        self.composer_lines.insert(self.composer_row, tail);
        self.composer_col = 0;
    }

    pub fn composer_backspace(&mut self) {
        self.ensure_composer_invariant();
        if self.composer_col > 0 {
            let line = &mut self.composer_lines[self.composer_row];
            let remove_char_idx = self.composer_col - 1;
            let byte_idx = char_to_byte_idx(line, remove_char_idx);
            line.remove(byte_idx);
            self.composer_col -= 1;
            return;
        }

        if self.composer_row > 0 {
            let current = self.composer_lines.remove(self.composer_row);
            self.composer_row -= 1;
            let prev = &mut self.composer_lines[self.composer_row];
            self.composer_col = prev.chars().count();
            prev.push_str(&current);
        }
    }

    pub fn composer_delete(&mut self) {
        self.ensure_composer_invariant();
        let line_len = self.composer_lines[self.composer_row].chars().count();
        if self.composer_col < line_len {
            let line = &mut self.composer_lines[self.composer_row];
            let byte_idx = char_to_byte_idx(line, self.composer_col);
            line.remove(byte_idx);
            return;
        }

        if self.composer_row + 1 < self.composer_lines.len() {
            let next = self.composer_lines.remove(self.composer_row + 1);
            self.composer_lines[self.composer_row].push_str(&next);
        }
    }

    pub fn composer_move_left(&mut self) {
        self.ensure_composer_invariant();
        if self.composer_col > 0 {
            self.composer_col -= 1;
        } else if self.composer_row > 0 {
            self.composer_row -= 1;
            self.composer_col = self.composer_lines[self.composer_row].chars().count();
        }
    }

    pub fn composer_move_right(&mut self) {
        self.ensure_composer_invariant();
        let line_len = self.composer_lines[self.composer_row].chars().count();
        if self.composer_col < line_len {
            self.composer_col += 1;
        } else if self.composer_row + 1 < self.composer_lines.len() {
            self.composer_row += 1;
            self.composer_col = 0;
        }
    }

    pub fn composer_move_up(&mut self) {
        self.ensure_composer_invariant();
        if self.composer_row > 0 {
            self.composer_row -= 1;
            let line_len = self.composer_lines[self.composer_row].chars().count();
            self.composer_col = self.composer_col.min(line_len);
        }
    }

    pub fn composer_move_down(&mut self) {
        self.ensure_composer_invariant();
        if self.composer_row + 1 < self.composer_lines.len() {
            self.composer_row += 1;
            let line_len = self.composer_lines[self.composer_row].chars().count();
            self.composer_col = self.composer_col.min(line_len);
        }
    }

    pub fn composer_move_home(&mut self) {
        self.composer_col = 0;
    }

    pub fn composer_move_end(&mut self) {
        self.ensure_composer_invariant();
        self.composer_col = self.composer_lines[self.composer_row].chars().count();
    }

    pub fn set_toast(&mut self, message: impl Into<String>, is_error: bool, now: Instant) {
        let ttl = if is_error {
            TOAST_ERROR_DURATION
        } else {
            TOAST_INFO_DURATION
        };
        self.status_toast = Some((message.into(), now + ttl, is_error));
    }

    pub fn clear_expired_toast(&mut self, now: Instant) {
        if let Some((_, expires_at, _)) = &self.status_toast {
            if now >= *expires_at {
                self.status_toast = None;
            }
        }
    }

    pub fn active_toast(&self, now: Instant) -> Option<(&str, bool)> {
        let (msg, expires_at, is_error) = self.status_toast.as_ref()?;
        if now < *expires_at {
            Some((msg.as_str(), *is_error))
        } else {
            None
        }
    }

    pub fn state_counts(&self) -> StateCounts {
        let mut counts = StateCounts::default();
        for pane in &self.snapshot.panes {
            if pane.state.is_waiting() {
                counts.waiting += 1;
            } else if pane.state.is_error() {
                counts.error += 1;
            } else if pane.state.is_done() {
                counts.done += 1;
            } else if pane.state.is_working() {
                counts.working += 1;
            } else {
                counts.idle += 1;
            }
        }
        counts
    }

    pub fn ssh_target_for(&self, host: &str) -> Option<&str> {
        self.snapshot
            .hosts
            .iter()
            .find(|h| h.name == host)
            .and_then(|h| h.ssh_target.as_deref())
    }

    fn set_selected(&mut self, key: PaneKey) {
        if self.selected_key.as_ref() != Some(&key) {
            self.selected_key = Some(key);
            self.preview_scroll = None;
            self.preview_selection = None;
        }
    }

    fn reconcile_selection(&mut self) {
        let visible_keys: Vec<PaneKey> = self
            .visible_panes()
            .into_iter()
            .map(|p| p.key.clone())
            .collect();

        if let Some(pending) = self.pending_select_key.clone() {
            if visible_keys.contains(&pending) {
                self.pending_select_key = None;
                self.set_selected(pending);
                return;
            }
        }

        if let Some(selected) = &self.selected_key {
            if visible_keys.contains(selected) {
                return;
            }
        }

        self.selected_key = visible_keys.into_iter().next();
        self.preview_scroll = None;
        self.preview_selection = None;
    }

    fn reconcile_modal_target(&mut self) {
        if !matches!(self.mode, InputMode::Compose | InputMode::QuickAction) {
            return;
        }
        let target_present = self
            .modal_target
            .as_ref()
            .is_some_and(|key| self.snapshot.panes.iter().any(|p| &p.key == key));
        if !target_present {
            self.cancel_modal();
            self.set_toast("Target pane closed; action cancelled", true, Instant::now());
        }
    }

    fn available_host_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.snapshot.hosts.iter().map(|h| h.name.clone()).collect();
        for pane in &self.snapshot.panes {
            if !names.contains(&pane.key.host) {
                names.push(pane.key.host.clone());
            }
        }
        names
    }

    fn ensure_composer_invariant(&mut self) {
        if self.composer_lines.is_empty() {
            self.composer_lines.push(String::new());
        }
        if self.composer_row >= self.composer_lines.len() {
            self.composer_row = self.composer_lines.len() - 1;
        }
        let line_len = self.composer_lines[self.composer_row].chars().count();
        if self.composer_col > line_len {
            self.composer_col = line_len;
        }
    }
}

pub fn pane_needs_attention(pane: &TrackedPane) -> bool {
    pane.state.is_waiting() || pane.state.is_error() || (pane.state.is_done() && pane.unacked_done)
}

pub fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    col >= rect.x && col < rect.right() && row >= rect.y && row < rect.bottom()
}

pub fn extract_selected_text(
    lines: &[String],
    soft_wrap_kinds: &[SoftWrapKind],
    synthetic_indents: &[usize],
    start: TextPos,
    end: TextPos,
) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let (start, end) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    if start.line >= lines.len() {
        return String::new();
    }

    let kind_at = |idx: usize| -> SoftWrapKind {
        soft_wrap_kinds
            .get(idx)
            .copied()
            .unwrap_or(SoftWrapKind::Hard)
    };

    if start.line == end.line {
        let (mut slice, line_width) =
            slice_line_by_visual_cols(&lines[start.line], start.col, Some(end.col));
        let next_is_soft = kind_at(start.line + 1).is_soft();
        if end.col >= line_width && !next_is_soft {
            slice = slice.trim_end().to_string();
        }
        return slice;
    }

    let last_line = end.line.min(lines.len() - 1);
    let mut out = String::new();

    for idx in start.line..=last_line {
        let cur_kind = kind_at(idx);
        let next_is_soft = idx < last_line && kind_at(idx + 1).is_soft();
        let skip_cols = if idx > start.line && cur_kind.is_soft() {
            synthetic_indents.get(idx).copied().unwrap_or(0)
        } else {
            0
        };

        let segment = if idx == start.line {
            let (slice, _) = slice_line_by_visual_cols(&lines[idx], start.col, None);
            if next_is_soft {
                slice
            } else {
                slice.trim_end().to_string()
            }
        } else if idx < last_line {
            let (slice, _) = slice_line_by_visual_cols(&lines[idx], skip_cols, None);
            if next_is_soft {
                slice
            } else {
                slice.trim_end().to_string()
            }
        } else if end.line >= lines.len() {
            let (slice, _) = slice_line_by_visual_cols(&lines[last_line], skip_cols, None);
            slice.trim_end().to_string()
        } else {
            let (mut last_slice, line_width) =
                slice_line_by_visual_cols(&lines[last_line], skip_cols, Some(end.col));
            let trailing_soft = kind_at(last_line + 1).is_soft();
            if end.col.saturating_add(1) >= line_width && !trailing_soft {
                last_slice = last_slice.trim_end().to_string();
            }
            last_slice
        };

        if idx > start.line {
            match cur_kind {
                SoftWrapKind::Hard => out.push('\n'),
                SoftWrapKind::JoinDirect => {}
                SoftWrapKind::JoinSpace => {
                    if idx < last_line || end.line >= lines.len() || end.col >= skip_cols {
                        out.push(' ');
                    }
                }
            }
        }
        out.push_str(&segment);
    }

    out
}

fn slice_line_by_visual_cols(
    line: &str,
    col_start: usize,
    col_end_inclusive: Option<usize>,
) -> (String, usize) {
    let mut out = String::new();
    let mut cur_col = 0usize;
    let mut last_included = false;

    for ch in line.chars() {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width == 0 {
            if last_included {
                out.push(ch);
            }
            continue;
        }
        let included = cur_col + width > col_start
            && col_end_inclusive.is_none_or(|end_col| cur_col <= end_col);
        if included {
            out.push(ch);
        }
        last_included = included;
        cur_col += width;
    }

    (out, cur_col)
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len())
}
