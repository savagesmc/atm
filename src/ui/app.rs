use std::time::{Duration, Instant};

use crate::model::{PaneKey, TrackedPane};
use crate::supervisor::DashboardSnapshot;

const TOAST_INFO_DURATION: Duration = Duration::from_secs(4);
const TOAST_ERROR_DURATION: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputMode {
    #[default]
    Browse,
    QuickAction,
    Compose,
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

#[derive(Debug, Clone)]
pub struct AppState {
    pub snapshot: DashboardSnapshot,
    pub selected_key: Option<PaneKey>,
    pub modal_target: Option<PaneKey>,
    pub mode: InputMode,
    pub sort: SortMode,
    pub filter: FilterMode,
    pub preview_scroll: Option<u16>,
    pub last_preview_max_scroll: u16,
    pub composer_lines: Vec<String>,
    pub composer_row: usize,
    pub composer_col: usize,
    pub status_toast: Option<(String, Instant, bool)>,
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
            modal_target: None,
            mode: InputMode::Browse,
            sort: SortMode::Urgency,
            filter: FilterMode::All,
            preview_scroll: None,
            last_preview_max_scroll: 0,
            composer_lines: vec![String::new()],
            composer_row: 0,
            composer_col: 0,
            status_toast: None,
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

    pub fn cancel_modal(&mut self) {
        if self.mode == InputMode::Compose {
            self.composer_clear();
        }
        self.modal_target = None;
        self.mode = InputMode::Browse;
    }

    pub fn composer_clear(&mut self) {
        self.composer_lines.clear();
        self.composer_lines.push(String::new());
        self.composer_row = 0;
        self.composer_col = 0;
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
        }
    }

    fn reconcile_selection(&mut self) {
        let visible_keys: Vec<PaneKey> = self
            .visible_panes()
            .into_iter()
            .map(|p| p.key.clone())
            .collect();

        if let Some(selected) = &self.selected_key {
            if visible_keys.contains(selected) {
                return;
            }
        }

        self.selected_key = visible_keys.into_iter().next();
        self.preview_scroll = None;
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

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len())
}
