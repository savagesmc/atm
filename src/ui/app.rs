use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ratatui::layout::Rect;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::actions::{
    ImageAttachment, SessionLifecycleAction, WorktreeInspection, WorktreeRemovalRequest,
    MAX_COMPOSER_ATTACHMENTS,
};
use crate::git_diff::{DiffLayout, DiffScope};
use crate::handoff::{
    build_handoff_launch_request, build_handoff_prompt, extract_recent_pane_context,
    select_handoff_candidates, HandoffContext, HandoffInspection, HandoffPlacement,
};
use crate::launch::{InstalledAgent, LaunchRequest};
use crate::model::{HostHealth, PaneKey, TrackedPane};
use crate::state::{SessionMeta, SessionMetaStore};
use crate::supervisor::{DashboardSnapshot, HostInfo};
use crate::ui::diff_view::DiffViewState;
use crate::ui::launch_modal::LaunchModalState;
use crate::ui::render::{elapsed_display_bucket, PreviewRenderCache};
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
    Visual,
    QuickAction,
    Compose,
    Rename,
    Lifecycle,
    Handoff,
    SessionMeta,
    Search,
    Launch,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionMetaField {
    #[default]
    Group,
    Note,
}

#[derive(Debug, Clone, Default)]
pub struct SessionMetaModalState {
    pub field: SessionMetaField,
    pub group_input: String,
    pub group_cursor: usize,
    pub note_input: String,
    pub note_cursor: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleConfirmGuard {
    NoTarget,
    NeedsDirtyWorktreeForce(usize),
    Ready(Option<WorktreeRemovalRequest>),
}

#[derive(Debug, Clone)]
pub struct HandoffModalState {
    pub generation: u64,
    pub inspecting: bool,
    pub launching: bool,
    pub error: Option<String>,
    pub candidates: Vec<InstalledAgent>,
    pub selected_idx: usize,
    pub existing_sessions: Vec<String>,
    pub git_branch: Option<String>,
    pub dirty_files: Vec<String>,
    pub recent_context: Vec<String>,
    pub include_prompt: bool,
    pub placement: HandoffPlacement,
}

impl HandoffModalState {
    fn new(generation: u64, recent_context: Vec<String>) -> Self {
        Self {
            generation,
            inspecting: true,
            launching: false,
            error: None,
            candidates: Vec::new(),
            selected_idx: 0,
            existing_sessions: Vec::new(),
            git_branch: None,
            dirty_files: Vec::new(),
            recent_context,
            include_prompt: true,
            placement: HandoffPlacement::NewWindowInSession,
        }
    }

    pub fn selected_candidate(&self) -> Option<&InstalledAgent> {
        self.candidates.get(self.selected_idx)
    }
}

#[derive(Debug, Clone)]
pub struct LifecycleModalState {
    pub generation: u64,
    pub action: SessionLifecycleAction,
    pub inspecting_worktree: bool,
    pub worktree_info: Option<WorktreeInspection>,
    pub worktree_error: Option<String>,
    pub remove_worktree: bool,
    pub force_dirty_worktree: bool,
    pub other_panes_in_session: usize,
}

impl LifecycleModalState {
    fn new(generation: u64, other_panes_in_session: usize) -> Self {
        Self {
            generation,
            action: SessionLifecycleAction::GracefulStop,
            inspecting_worktree: true,
            worktree_info: None,
            worktree_error: None,
            remove_worktree: false,
            force_dirty_worktree: false,
            other_panes_in_session,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchTarget {
    #[default]
    Roster,
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewSearchMatch {
    pub line: usize,
    pub col_start: usize,
    pub col_end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusedPane {
    #[default]
    Roster,
    Preview,
    PinnedPreview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SelectionMode {
    #[default]
    Char,
    Line,
    Block,
}

impl SelectionMode {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Char => "VISUAL",
            Self::Line => "V-LINE",
            Self::Block => "V-BLOCK",
        }
    }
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
    pub pinned_preview_area: Option<Rect>,
    pub pinned_preview_inner: Option<Rect>,
    pub composer_area: Option<Rect>,
    pub preview_scroll_y: u16,
    pub pinned_preview_scroll_y: u16,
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
    pub mode: SelectionMode,
    pub active: bool,
    pub keyboard: bool,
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
        self.keyboard || self.anchor != self.cursor
    }
}

#[derive(Debug, Clone)]
struct ComposerDraft {
    lines: Vec<String>,
    row: usize,
    col: usize,
    attachments: Vec<ImageAttachment>,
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
    pub pinned_pane_key: Option<PaneKey>,
    pub pending_select_key: Option<PaneKey>,
    pub modal_target: Option<PaneKey>,
    pub launch_modal: Option<LaunchModalState>,
    pub lifecycle_modal: Option<LifecycleModalState>,
    lifecycle_generation: u64,
    pub handoff_modal: Option<HandoffModalState>,
    handoff_generation: u64,
    pub session_meta: SessionMetaStore,
    pub session_meta_modal: Option<SessionMetaModalState>,
    pub diff_view: DiffViewState,
    pub mode: InputMode,
    pub focus: FocusedPane,
    pub pending_g_chord: bool,
    pub sort: SortMode,
    pub filter: FilterMode,
    pub theme_name: ThemeName,
    pub preview_colors: PreviewColorMode,
    pub preview_wrap: bool,
    pub warn_unmanaged_agents: bool,
    pub available_update: Option<String>,
    pub preview_scroll: Option<u16>,
    pub last_preview_max_scroll: u16,
    pub pinned_preview_scroll: Option<u16>,
    pub last_pinned_preview_max_scroll: u16,
    pub composer_lines: Vec<String>,
    pub composer_row: usize,
    pub composer_col: usize,
    pub composer_attachments: Vec<ImageAttachment>,
    composer_drafts: HashMap<PaneKey, ComposerDraft>,
    pub rename_input: String,
    pub rename_cursor: usize,
    pub search_target: SearchTarget,
    pub roster_search_query: String,
    pub roster_search_cursor: usize,
    pub preview_search_query: String,
    pub preview_search_cursor: usize,
    pub preview_search_matches: Vec<PreviewSearchMatch>,
    pub preview_search_index: Option<usize>,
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
    pub(crate) preview_cache: Option<PreviewRenderCache>,
    pub(crate) pinned_preview_cache: Option<PreviewRenderCache>,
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
            pinned_pane_key: None,
            pending_select_key: None,
            modal_target: None,
            launch_modal: None,
            lifecycle_modal: None,
            lifecycle_generation: 0,
            handoff_modal: None,
            handoff_generation: 0,
            session_meta: SessionMetaStore::default(),
            session_meta_modal: None,
            diff_view: DiffViewState::new(),
            mode: InputMode::Browse,
            focus: FocusedPane::Roster,
            pending_g_chord: false,
            sort: SortMode::Urgency,
            filter: FilterMode::All,
            theme_name: ThemeName::default(),
            preview_colors: PreviewColorMode::default(),
            preview_wrap: true,
            warn_unmanaged_agents: true,
            available_update: None,
            preview_scroll: None,
            last_preview_max_scroll: 0,
            pinned_preview_scroll: None,
            last_pinned_preview_max_scroll: 0,
            composer_lines: vec![String::new()],
            composer_row: 0,
            composer_col: 0,
            composer_attachments: Vec::new(),
            composer_drafts: HashMap::new(),
            rename_input: String::new(),
            rename_cursor: 0,
            search_target: SearchTarget::Roster,
            roster_search_query: String::new(),
            roster_search_cursor: 0,
            preview_search_query: String::new(),
            preview_search_cursor: 0,
            preview_search_matches: Vec::new(),
            preview_search_index: None,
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
            preview_cache: None,
            pinned_preview_cache: None,
            last_synced_pane_size: None,
            resize_sync_not_before: None,
        }
    }

    pub fn update_snapshot(&mut self, snapshot: DashboardSnapshot) {
        let _ = self.apply_snapshot(snapshot);
    }

    /// Replaces the current dashboard snapshot and returns `true` only when
    /// visible host, pane, conflict, or PR state changed (ignoring poll timestamps).
    pub fn apply_snapshot(&mut self, snapshot: DashboardSnapshot) -> bool {
        let changed = snapshot_materially_changed(&self.snapshot, &snapshot);
        self.snapshot = snapshot;
        let pending = self.pending_select_key.as_ref();
        self.composer_drafts.retain(|key, _| {
            pending == Some(key) || self.snapshot.panes.iter().any(|p| &p.key == key)
        });
        let prev_selected = self.selected_key.clone();
        let prev_pinned = self.pinned_pane_key.clone();
        let prev_focus = self.focus;
        let prev_modal_target = self.modal_target.clone();
        self.reconcile_selection();
        if let Some(pinned) = &self.pinned_pane_key {
            if !self.snapshot.panes.iter().any(|p| &p.key == pinned) {
                self.pinned_pane_key = None;
                self.pinned_preview_scroll = None;
                self.last_pinned_preview_max_scroll = 0;
                self.pinned_preview_cache = None;
                if self.focus == FocusedPane::PinnedPreview {
                    self.focus = FocusedPane::Preview;
                }
            }
        }
        if !self.is_pinned_split_active() && self.focus == FocusedPane::PinnedPreview {
            self.focus = FocusedPane::Preview;
        }
        self.reconcile_modal_target();
        changed
            || self.selected_key != prev_selected
            || self.pinned_pane_key != prev_pinned
            || self.focus != prev_focus
            || self.modal_target != prev_modal_target
    }

    /// Returns `true` when the 1-second UI timer actually affects rendered output
    /// (expiring toast, pending resize sync, or a pane elapsed label crossing a unit boundary).
    pub fn needs_periodic_redraw(
        &self,
        now_utc: DateTime<Utc>,
        last_draw_utc: DateTime<Utc>,
    ) -> bool {
        if self.status_toast.is_some() || self.resize_sync_not_before.is_some() {
            return true;
        }
        self.snapshot.panes.iter().any(|pane| {
            elapsed_display_bucket(pane.state_since, now_utc)
                != elapsed_display_bucket(pane.state_since, last_draw_utc)
        })
    }

    pub fn visible_panes(&self) -> Vec<&TrackedPane> {
        let search_query = self.roster_search_query.trim();
        let mut panes: Vec<&TrackedPane> = self
            .snapshot
            .panes
            .iter()
            .filter(|pane| match &self.filter {
                FilterMode::All => true,
                FilterMode::NeedsAttention => pane_needs_attention(pane),
                FilterMode::Host(host) => pane.key.host == *host,
            })
            .filter(|pane| {
                if !search_query.is_empty() {
                    return true;
                }
                !self
                    .session_meta
                    .group_for(pane)
                    .is_some_and(|g| self.session_meta.is_group_collapsed(g))
            })
            .filter(|pane| {
                search_query.is_empty()
                    || pane_matches_roster_query(
                        pane,
                        search_query,
                        self.session_meta.get_for_pane(pane),
                    )
            })
            .collect();

        match self.sort {
            SortMode::Urgency => {
                panes.sort_by(|a, b| {
                    let a_urgent = a.state.is_waiting() || a.state.is_error();
                    let b_urgent = b.state.is_waiting() || b.state.is_error();
                    let a_fav = self.session_meta.is_favorite(a);
                    let b_fav = self.session_meta.is_favorite(b);
                    b_urgent
                        .cmp(&a_urgent)
                        .then_with(|| b_fav.cmp(&a_fav))
                        .then_with(|| a.state.urgency_rank().cmp(&b.state.urgency_rank()))
                        .then_with(|| a.key.host.cmp(&b.key.host))
                        .then_with(|| a.raw.session_name.cmp(&b.raw.session_name))
                        .then_with(|| a.raw.window_index.cmp(&b.raw.window_index))
                        .then_with(|| a.raw.pane_index.cmp(&b.raw.pane_index))
                        .then_with(|| a.key.pane_id.cmp(&b.key.pane_id))
                });
            }
            SortMode::HostAndSession => {
                panes.sort_by(|a, b| {
                    let a_fav = self.session_meta.is_favorite(a);
                    let b_fav = self.session_meta.is_favorite(b);
                    let a_local = a.key.host == "local";
                    let b_local = b.key.host == "local";
                    b_fav
                        .cmp(&a_fav)
                        .then_with(|| b_local.cmp(&a_local))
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

    pub fn collapsed_group_counts(&self) -> Vec<(String, usize)> {
        if !self.roster_search_query.trim().is_empty()
            || self.session_meta.collapsed_groups.is_empty()
        {
            return Vec::new();
        }
        let mut counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for pane in &self.snapshot.panes {
            let matches_filter = match &self.filter {
                FilterMode::All => true,
                FilterMode::NeedsAttention => pane_needs_attention(pane),
                FilterMode::Host(host) => pane.key.host == *host,
            };
            if !matches_filter {
                continue;
            }
            if let Some(group) = self.session_meta.group_for(pane) {
                if self.session_meta.is_group_collapsed(group) {
                    *counts.entry(group.to_string()).or_insert(0) += 1;
                }
            }
        }
        counts.into_iter().collect()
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

    pub fn pinned_pane(&self) -> Option<&TrackedPane> {
        let key = self.pinned_pane_key.as_ref()?;
        self.snapshot.panes.iter().find(|p| &p.key == key)
    }

    pub fn is_pinned_split_active(&self) -> bool {
        let Some(pinned) = self.pinned_pane_key.as_ref() else {
            return false;
        };
        self.selected_key.as_ref() != Some(pinned) && self.pinned_pane().is_some()
    }

    pub fn watched_pane_keys(&self) -> HashSet<PaneKey> {
        let mut keys = HashSet::new();
        if let Some(sel) = &self.selected_key {
            keys.insert(sel.clone());
        }
        if let Some(pin) = &self.pinned_pane_key {
            keys.insert(pin.clone());
        }
        keys
    }

    /// Pins the currently selected pane for side-by-side monitoring, or unpins it if
    /// it is already the pinned pane. Returns `true` when pinned, `false` when unpinned
    /// or no pane is selected.
    pub fn toggle_pin_selected(&mut self) -> bool {
        let Some(sel) = self.selected_key.clone() else {
            return false;
        };
        if self.pinned_pane_key.as_ref() == Some(&sel) {
            self.pinned_pane_key = None;
            self.pinned_preview_scroll = None;
            self.last_pinned_preview_max_scroll = 0;
            if self.focus == FocusedPane::PinnedPreview {
                self.focus = FocusedPane::Preview;
            }
            return false;
        }
        self.pinned_pane_key = Some(sel);
        self.pinned_preview_scroll = None;
        self.last_pinned_preview_max_scroll = 0;
        true
    }

    pub fn toggle_pinned_focus(&mut self) -> bool {
        if !self.is_pinned_split_active() {
            return false;
        }
        self.pending_g_chord = false;
        self.focus = if self.focus == FocusedPane::PinnedPreview {
            FocusedPane::Preview
        } else {
            FocusedPane::PinnedPreview
        };
        true
    }

    pub fn scroll_pinned_preview_up(&mut self, lines: u16) {
        let current = self
            .pinned_preview_scroll
            .unwrap_or(self.last_pinned_preview_max_scroll)
            .min(self.last_pinned_preview_max_scroll);
        self.pinned_preview_scroll = Some(current.saturating_sub(lines));
    }

    pub fn scroll_pinned_preview_down(&mut self, lines: u16) {
        let Some(current) = self.pinned_preview_scroll else {
            return;
        };
        let next = current.saturating_add(lines);
        if next >= self.last_pinned_preview_max_scroll {
            self.pinned_preview_scroll = None;
        } else {
            self.pinned_preview_scroll = Some(next);
        }
    }

    pub fn snap_pinned_preview_top(&mut self) {
        self.pinned_preview_scroll = Some(0);
    }

    pub fn snap_pinned_preview_bottom(&mut self) {
        self.pinned_preview_scroll = None;
    }

    pub fn scroll_active_preview_up(&mut self, lines: u16) {
        if self.focus == FocusedPane::PinnedPreview && self.is_pinned_split_active() {
            self.scroll_pinned_preview_up(lines);
        } else {
            self.scroll_preview_up(lines);
        }
    }

    pub fn scroll_active_preview_down(&mut self, lines: u16) {
        if self.focus == FocusedPane::PinnedPreview && self.is_pinned_split_active() {
            self.scroll_pinned_preview_down(lines);
        } else {
            self.scroll_preview_down(lines);
        }
    }

    pub fn snap_active_preview_top(&mut self) {
        if self.focus == FocusedPane::PinnedPreview && self.is_pinned_split_active() {
            self.snap_pinned_preview_top();
        } else {
            self.snap_preview_top();
        }
    }

    pub fn snap_active_preview_bottom(&mut self) {
        if self.focus == FocusedPane::PinnedPreview && self.is_pinned_split_active() {
            self.snap_pinned_preview_bottom();
        } else {
            self.snap_preview_bottom();
        }
    }

    pub fn scroll_preview_up(&mut self, lines: u16) {
        let current = self.effective_preview_scroll_y();
        self.preview_scroll = Some(current.saturating_sub(lines));
    }

    pub fn scroll_preview_down(&mut self, lines: u16) {
        if self.diff_view.open {
            let current = self.effective_preview_scroll_y();
            let next = current
                .saturating_add(lines)
                .min(self.last_preview_max_scroll);
            self.preview_scroll = Some(next);
            return;
        }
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

    pub fn focus_roster(&mut self) {
        self.focus = FocusedPane::Roster;
        self.pending_g_chord = false;
        if self.mode == InputMode::Visual {
            self.exit_visual();
        }
    }

    pub fn focus_preview(&mut self) {
        self.focus = FocusedPane::Preview;
        self.pending_g_chord = false;
    }

    pub fn preview_page_step(&self) -> u16 {
        let h = self.layout.preview_inner.height;
        if h >= 3 {
            h - 2
        } else if h > 0 {
            h
        } else {
            12
        }
    }

    pub fn preview_half_page_step(&self) -> u16 {
        let h = self.layout.preview_inner.height;
        if h >= 2 {
            h / 2
        } else if h > 0 {
            1
        } else {
            6
        }
    }

    pub fn snap_preview_top(&mut self) {
        self.preview_scroll = Some(0);
    }

    pub fn snap_preview_bottom(&mut self) {
        if self.diff_view.open {
            self.preview_scroll = Some(self.last_preview_max_scroll);
        } else {
            self.preview_scroll = None;
        }
    }

    pub fn toggle_diff_view(&mut self) -> bool {
        self.pending_g_chord = false;
        self.clear_preview_selection();
        if self.mode == InputMode::Visual {
            self.mode = InputMode::Browse;
        }
        if self.diff_view.open {
            self.close_diff_view();
            false
        } else {
            self.diff_view.open = true;
            self.focus = FocusedPane::Preview;
            self.preview_scroll = Some(0);
            true
        }
    }

    pub fn close_diff_view(&mut self) {
        self.diff_view.open = false;
        self.diff_view.summary_area = None;
        self.preview_scroll = None;
        self.clear_preview_selection();
    }

    pub fn toggle_diff_scope(&mut self) -> DiffScope {
        self.diff_view.scope = self.diff_view.scope.toggle();
        self.preview_scroll = Some(0);
        self.clear_preview_selection();
        self.diff_view.scope
    }

    pub fn toggle_diff_layout(&mut self) -> DiffLayout {
        self.diff_view.layout = self.diff_view.layout.toggle();
        self.preview_scroll = Some(0);
        self.clear_preview_selection();
        self.diff_view.layout
    }

    pub fn toggle_diff_file_summary(&mut self) -> bool {
        self.diff_view.show_file_summary = !self.diff_view.show_file_summary;
        self.diff_view.show_file_summary
    }

    pub fn diff_jump_to_file_index(&mut self, idx: usize) -> bool {
        if let Some(&offset) = self.diff_view.file_line_offsets.get(idx) {
            let clamped = (offset.min(u16::MAX as usize) as u16).min(self.last_preview_max_scroll);
            self.preview_scroll = Some(clamped);
            return true;
        }
        false
    }

    pub fn diff_jump_next_file(&mut self) -> bool {
        let cur = self.effective_preview_scroll_y() as usize;
        if let Some(&next) = self
            .diff_view
            .file_line_offsets
            .iter()
            .find(|&&offset| offset > cur)
        {
            let clamped = (next.min(u16::MAX as usize) as u16).min(self.last_preview_max_scroll);
            self.preview_scroll = Some(clamped);
            return true;
        }
        false
    }

    pub fn diff_jump_prev_file(&mut self) -> bool {
        let cur = self.effective_preview_scroll_y() as usize;
        if let Some(&prev) = self
            .diff_view
            .file_line_offsets
            .iter()
            .rev()
            .find(|&&offset| offset < cur)
        {
            let clamped = (prev.min(u16::MAX as usize) as u16).min(self.last_preview_max_scroll);
            self.preview_scroll = Some(clamped);
            return true;
        }
        false
    }

    pub fn diff_jump_next_hunk(&mut self) -> bool {
        let cur = self.effective_preview_scroll_y() as usize;
        if let Some(&next) = self
            .diff_view
            .hunk_line_offsets
            .iter()
            .find(|&&offset| offset > cur)
        {
            let clamped = (next.min(u16::MAX as usize) as u16).min(self.last_preview_max_scroll);
            self.preview_scroll = Some(clamped);
            return true;
        }
        false
    }

    pub fn diff_jump_prev_hunk(&mut self) -> bool {
        let cur = self.effective_preview_scroll_y() as usize;
        if let Some(&prev) = self
            .diff_view
            .hunk_line_offsets
            .iter()
            .rev()
            .find(|&&offset| offset < cur)
        {
            let clamped = (prev.min(u16::MAX as usize) as u16).min(self.last_preview_max_scroll);
            self.preview_scroll = Some(clamped);
            return true;
        }
        false
    }

    pub fn visual_mode(&self) -> Option<SelectionMode> {
        if self.mode != InputMode::Visual {
            return None;
        }
        self.preview_selection
            .filter(|s| s.keyboard && s.active)
            .map(|s| s.mode)
    }

    pub fn has_draft_for_selected(&self) -> bool {
        self.selected_key
            .as_ref()
            .is_some_and(|k| self.composer_drafts.contains_key(k))
    }

    pub fn has_draft_for(&self, key: &PaneKey) -> bool {
        self.composer_drafts.contains_key(key)
    }

    pub fn stage_composer_draft(&mut self, key: PaneKey, text: &str) {
        let mut lines: Vec<String> = text.lines().map(ToString::to_string).collect();
        if lines.is_empty() {
            return;
        }
        let row = lines.len() - 1;
        let col = lines[row].chars().count();
        if lines.iter().all(|l| l.trim().is_empty()) {
            lines.clear();
            return;
        }
        self.composer_drafts.insert(
            key,
            ComposerDraft {
                lines,
                row,
                col,
                attachments: Vec::new(),
            },
        );
    }

    pub fn enter_visual(&mut self, mode: SelectionMode) -> bool {
        if self.preview_plain_lines.is_empty() {
            return false;
        }
        self.pending_g_chord = false;
        let last_line = self.preview_plain_lines.len() - 1;
        let scroll_y = self.effective_preview_scroll_y();
        let vis_h = self.layout.preview_inner.height.max(1) as usize;
        let start_line = (scroll_y as usize + vis_h / 2).min(last_line);
        let start_col = first_non_space_visual_col(&self.preview_plain_lines[start_line]);
        let pos = TextPos {
            line: start_line,
            col: start_col,
        };
        // Freeze viewport scrolling while keyboard visual selection is active.
        self.preview_scroll = Some(scroll_y);
        self.preview_selection = Some(PreviewSelection {
            anchor: pos,
            cursor: pos,
            mode,
            active: true,
            keyboard: true,
        });
        self.focus = FocusedPane::Preview;
        self.mode = InputMode::Visual;
        true
    }

    pub fn toggle_visual_mode(&mut self, mode: SelectionMode) {
        self.pending_g_chord = false;
        if let Some(sel) = &mut self.preview_selection {
            if sel.keyboard && sel.active {
                if sel.mode == mode {
                    self.exit_visual();
                } else {
                    sel.mode = mode;
                }
                return;
            }
        }
        self.enter_visual(mode);
    }

    pub fn exit_visual(&mut self) {
        self.pending_g_chord = false;
        self.preview_selection = None;
        if self.mode == InputMode::Visual {
            self.mode = InputMode::Browse;
        }
    }

    pub fn visual_move_left(&mut self) {
        self.pending_g_chord = false;
        let Some(sel) = &mut self.preview_selection else {
            return;
        };
        let line_str = self
            .preview_plain_lines
            .get(sel.cursor.line)
            .map(String::as_str)
            .unwrap_or("");
        if sel.mode == SelectionMode::Block {
            sel.cursor.col = sel.cursor.col.saturating_sub(1);
        } else {
            let max_col = line_max_visual_col(line_str);
            let cur = sel.cursor.col.min(max_col);
            sel.cursor.col = prev_char_visual_col(line_str, cur);
        }
    }

    pub fn visual_move_right(&mut self) {
        self.pending_g_chord = false;
        let Some(sel) = &mut self.preview_selection else {
            return;
        };
        let line_str = self
            .preview_plain_lines
            .get(sel.cursor.line)
            .map(String::as_str)
            .unwrap_or("");
        if sel.mode == SelectionMode::Block {
            let max_col = self
                .layout
                .preview_inner
                .width
                .saturating_sub(1)
                .max(line_max_visual_col(line_str) as u16) as usize;
            sel.cursor.col = (sel.cursor.col + 1).min(max_col);
        } else {
            let max_col = line_max_visual_col(line_str);
            sel.cursor.col = next_char_visual_col(line_str, sel.cursor.col).min(max_col);
        }
    }

    pub fn visual_move_up(&mut self, lines: usize) {
        self.pending_g_chord = false;
        let Some(sel) = &mut self.preview_selection else {
            return;
        };
        sel.cursor.line = sel.cursor.line.saturating_sub(lines);
        if sel.mode != SelectionMode::Block {
            if let Some(line_str) = self.preview_plain_lines.get(sel.cursor.line) {
                sel.cursor.col = sel.cursor.col.min(line_max_visual_col(line_str));
            }
        }
        self.ensure_visual_cursor_visible();
    }

    pub fn visual_move_down(&mut self, lines: usize) {
        self.pending_g_chord = false;
        let last_line = self.preview_plain_lines.len().saturating_sub(1);
        let Some(sel) = &mut self.preview_selection else {
            return;
        };
        sel.cursor.line = sel.cursor.line.saturating_add(lines).min(last_line);
        if sel.mode != SelectionMode::Block {
            if let Some(line_str) = self.preview_plain_lines.get(sel.cursor.line) {
                sel.cursor.col = sel.cursor.col.min(line_max_visual_col(line_str));
            }
        }
        self.ensure_visual_cursor_visible();
    }

    pub fn visual_line_start(&mut self) {
        self.pending_g_chord = false;
        if let Some(sel) = &mut self.preview_selection {
            sel.cursor.col = 0;
        }
    }

    pub fn visual_line_end(&mut self) {
        self.pending_g_chord = false;
        let Some(sel) = &mut self.preview_selection else {
            return;
        };
        if let Some(line_str) = self.preview_plain_lines.get(sel.cursor.line) {
            sel.cursor.col = line_max_visual_col(line_str);
        }
    }

    pub fn visual_word_next(&mut self) {
        self.pending_g_chord = false;
        let Some(sel) = &mut self.preview_selection else {
            return;
        };
        if let Some(line_str) = self.preview_plain_lines.get(sel.cursor.line) {
            if let Some(next_col) = next_word_visual_col(line_str, sel.cursor.col) {
                sel.cursor.col = next_col;
                return;
            }
        }
        let last_line = self.preview_plain_lines.len().saturating_sub(1);
        if sel.cursor.line < last_line {
            sel.cursor.line += 1;
            sel.cursor.col = first_non_space_visual_col(&self.preview_plain_lines[sel.cursor.line]);
            self.ensure_visual_cursor_visible();
        }
    }

    pub fn visual_word_prev(&mut self) {
        self.pending_g_chord = false;
        let Some(sel) = &mut self.preview_selection else {
            return;
        };
        if let Some(line_str) = self.preview_plain_lines.get(sel.cursor.line) {
            if let Some(prev_col) = prev_word_visual_col(line_str, sel.cursor.col) {
                sel.cursor.col = prev_col;
                return;
            }
        }
        if sel.cursor.line > 0 {
            sel.cursor.line -= 1;
            sel.cursor.col = line_max_visual_col(&self.preview_plain_lines[sel.cursor.line]);
            self.ensure_visual_cursor_visible();
        }
    }

    pub fn visual_jump_top(&mut self) {
        self.pending_g_chord = false;
        let Some(sel) = &mut self.preview_selection else {
            return;
        };
        sel.cursor.line = 0;
        if sel.mode != SelectionMode::Block {
            if let Some(line_str) = self.preview_plain_lines.first() {
                sel.cursor.col = sel.cursor.col.min(line_max_visual_col(line_str));
            }
        }
        self.ensure_visual_cursor_visible();
    }

    pub fn visual_jump_bottom(&mut self) {
        self.pending_g_chord = false;
        let last_line = self.preview_plain_lines.len().saturating_sub(1);
        let Some(sel) = &mut self.preview_selection else {
            return;
        };
        sel.cursor.line = last_line;
        if sel.mode != SelectionMode::Block {
            if let Some(line_str) = self.preview_plain_lines.get(last_line) {
                sel.cursor.col = sel.cursor.col.min(line_max_visual_col(line_str));
            }
        }
        self.ensure_visual_cursor_visible();
    }

    fn ensure_visual_cursor_visible(&mut self) {
        let Some(sel) = self.preview_selection else {
            return;
        };
        let vis_h = self.layout.preview_inner.height.max(1) as usize;
        let cur_scroll = self.effective_preview_scroll_y() as usize;
        let target_scroll = if sel.cursor.line < cur_scroll {
            sel.cursor.line
        } else if sel.cursor.line >= cur_scroll + vis_h {
            sel.cursor.line + 1 - vis_h
        } else {
            cur_scroll
        };
        let clamped = (target_scroll as u16).min(self.last_preview_max_scroll);
        self.preview_scroll = Some(clamped);
        self.layout.preview_scroll_y = clamped;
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
            mode: SelectionMode::Char,
            active: true,
            keyboard: false,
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
        let sel_copy = *sel;
        let extracted = extract_selected_text_with_mode(
            &self.preview_plain_lines,
            &self.preview_soft_wrap_kinds,
            &self.preview_synthetic_indents,
            sel_copy.anchor,
            sel_copy.cursor,
            sel_copy.mode,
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
        let extracted = extract_selected_text_with_mode(
            &self.preview_plain_lines,
            &self.preview_soft_wrap_kinds,
            &self.preview_synthetic_indents,
            sel.anchor,
            sel.cursor,
            sel.mode,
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
            None if self.diff_view.open => 0,
            None => self.last_preview_max_scroll,
        }
    }

    pub fn enter_compose(&mut self) -> bool {
        let Some(key) = self.selected_pane().map(|p| p.key.clone()) else {
            return false;
        };
        self.pending_g_chord = false;
        self.preview_selection = None;
        self.focus = FocusedPane::Preview;
        if let Some(draft) = self.composer_drafts.remove(&key) {
            self.composer_lines = draft.lines;
            self.composer_row = draft.row;
            self.composer_col = draft.col;
            self.composer_attachments = draft.attachments;
            self.ensure_composer_invariant();
        } else {
            self.composer_clear();
        }
        self.modal_target = Some(key);
        self.mode = InputMode::Compose;
        true
    }

    /// Exits Compose mode back to Working-pane Navigate mode while preserving
    /// any non-empty draft or image attachments for the target pane.
    pub fn exit_compose_preserve_draft(&mut self) {
        if self.mode == InputMode::Compose {
            if let Some(key) = self.modal_target.take() {
                let has_text = self.composer_lines.iter().any(|l| !l.is_empty());
                if has_text || !self.composer_attachments.is_empty() {
                    self.composer_drafts.insert(
                        key,
                        ComposerDraft {
                            lines: self.composer_lines.clone(),
                            row: self.composer_row,
                            col: self.composer_col,
                            attachments: self.composer_attachments.clone(),
                        },
                    );
                }
            }
            self.composer_clear();
            self.focus = FocusedPane::Preview;
        }
        self.launch_modal = None;
        self.modal_target = None;
        self.mode = InputMode::Browse;
    }

    pub fn enter_quick_action(&mut self) -> bool {
        let Some(key) = self.selected_pane().map(|p| p.key.clone()) else {
            return false;
        };
        self.pending_g_chord = false;
        self.modal_target = Some(key);
        self.mode = InputMode::QuickAction;
        true
    }

    pub fn enter_rename(&mut self) -> bool {
        let Some(pane) = self.selected_pane().cloned() else {
            return false;
        };
        self.pending_g_chord = false;
        let initial = pane
            .raw
            .custom_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                let w = pane.raw.window_name.trim();
                (!w.is_empty()).then(|| w.to_string())
            })
            .unwrap_or_default();
        self.rename_cursor = initial.chars().count();
        self.rename_input = initial;
        self.modal_target = Some(pane.key);
        self.mode = InputMode::Rename;
        true
    }

    pub fn enter_handoff(&mut self) -> Option<u64> {
        let pane = self.selected_pane().cloned()?;
        self.pending_g_chord = false;
        self.handoff_generation = self.handoff_generation.wrapping_add(1);
        let gen = self.handoff_generation;
        let recent_context = extract_recent_pane_context(&pane, 10);
        self.handoff_modal = Some(HandoffModalState::new(gen, recent_context));
        self.modal_target = Some(pane.key);
        self.mode = InputMode::Handoff;
        Some(gen)
    }

    pub fn apply_handoff_inspection(
        &mut self,
        generation: u64,
        result: Result<HandoffInspection, String>,
    ) {
        let source_agent = self.modal_target_pane().map(|p| p.agent.clone());
        let Some(modal) = self.handoff_modal.as_mut() else {
            return;
        };
        if modal.generation != generation {
            return;
        }
        modal.inspecting = false;
        match result {
            Ok(info) => {
                let candidates = match source_agent {
                    Some(src) => select_handoff_candidates(&info.installed_agents, &src),
                    None => info.installed_agents,
                };
                modal.candidates = candidates;
                modal.selected_idx = 0;
                modal.existing_sessions = info.existing_sessions;
                modal.git_branch = info.git_branch;
                modal.dirty_files = info.dirty_files;
                modal.error = if modal.candidates.is_empty() {
                    Some("No installed coding agents detected on this host".to_string())
                } else {
                    None
                };
            }
            Err(err) => {
                modal.error = Some(err);
            }
        }
    }

    pub fn handoff_next(&mut self) {
        if let Some(modal) = self.handoff_modal.as_mut() {
            if !modal.candidates.is_empty() && !modal.launching {
                modal.selected_idx = (modal.selected_idx + 1) % modal.candidates.len();
                modal.error = None;
            }
        }
    }

    pub fn handoff_prev(&mut self) {
        if let Some(modal) = self.handoff_modal.as_mut() {
            if !modal.candidates.is_empty() && !modal.launching {
                modal.selected_idx = if modal.selected_idx == 0 {
                    modal.candidates.len() - 1
                } else {
                    modal.selected_idx - 1
                };
                modal.error = None;
            }
        }
    }

    pub fn handoff_toggle_prompt(&mut self) {
        if let Some(modal) = self.handoff_modal.as_mut() {
            if !modal.launching {
                modal.include_prompt = !modal.include_prompt;
            }
        }
    }

    pub fn handoff_toggle_placement(&mut self) {
        if let Some(modal) = self.handoff_modal.as_mut() {
            if !modal.launching {
                modal.placement = modal.placement.toggle();
            }
        }
    }

    pub fn build_handoff_submission(&self) -> Option<(LaunchRequest, Option<String>)> {
        let pane = self.modal_target_pane()?;
        let modal = self.handoff_modal.as_ref()?;
        if modal.inspecting || modal.launching {
            return None;
        }
        let target = modal.selected_candidate()?;
        let req = build_handoff_launch_request(
            &pane.key.host,
            target,
            &pane.raw.pane_current_path,
            &pane.raw.session_name,
            &modal.existing_sessions,
            modal.placement,
        );
        let prompt = modal.include_prompt.then(|| {
            build_handoff_prompt(&HandoffContext {
                source_agent: pane.agent.clone(),
                host: pane.key.host.clone(),
                working_dir: pane.raw.pane_current_path.clone(),
                session_name: pane.raw.session_name.clone(),
                git_branch: modal.git_branch.clone(),
                dirty_files: modal.dirty_files.clone(),
                recent_context: modal.recent_context.clone(),
            })
        });
        Some((req, prompt))
    }

    pub fn enter_lifecycle(&mut self) -> bool {
        let Some(pane) = self.selected_pane().cloned() else {
            return false;
        };
        self.pending_g_chord = false;
        self.lifecycle_generation = self.lifecycle_generation.wrapping_add(1);
        let other_panes = self
            .snapshot
            .panes
            .iter()
            .filter(|p| {
                p.key.host == pane.key.host
                    && p.raw.session_name == pane.raw.session_name
                    && p.key != pane.key
            })
            .count();
        self.lifecycle_modal = Some(LifecycleModalState::new(
            self.lifecycle_generation,
            other_panes,
        ));
        self.modal_target = Some(pane.key);
        self.mode = InputMode::Lifecycle;
        true
    }

    pub fn apply_lifecycle_worktree_info(
        &mut self,
        generation: u64,
        result: Result<WorktreeInspection, String>,
    ) {
        let Some(modal) = self.lifecycle_modal.as_mut() else {
            return;
        };
        if modal.generation != generation {
            return;
        }
        modal.inspecting_worktree = false;
        match result {
            Ok(info) => {
                modal.worktree_info = Some(info);
                modal.worktree_error = None;
            }
            Err(err) => {
                modal.worktree_info = None;
                modal.worktree_error = Some(err);
            }
        }
    }

    pub fn lifecycle_select_action(&mut self, action: SessionLifecycleAction) {
        if let Some(modal) = self.lifecycle_modal.as_mut() {
            modal.action = action;
            if !action.allows_worktree_cleanup() {
                modal.remove_worktree = false;
                modal.force_dirty_worktree = false;
            }
        }
    }

    pub fn lifecycle_next_action(&mut self) {
        if let Some(modal) = self.lifecycle_modal.as_mut() {
            let idx = SessionLifecycleAction::ALL
                .iter()
                .position(|&a| a == modal.action)
                .unwrap_or(0);
            let next = SessionLifecycleAction::ALL[(idx + 1) % SessionLifecycleAction::ALL.len()];
            self.lifecycle_select_action(next);
        }
    }

    pub fn lifecycle_prev_action(&mut self) {
        if let Some(modal) = self.lifecycle_modal.as_mut() {
            let idx = SessionLifecycleAction::ALL
                .iter()
                .position(|&a| a == modal.action)
                .unwrap_or(0);
            let prev = if idx == 0 {
                SessionLifecycleAction::ALL.len() - 1
            } else {
                idx - 1
            };
            self.lifecycle_select_action(SessionLifecycleAction::ALL[prev]);
        }
    }

    pub fn lifecycle_toggle_worktree(&mut self) {
        let Some(modal) = self.lifecycle_modal.as_mut() else {
            return;
        };
        if !modal.action.allows_worktree_cleanup() {
            return;
        }
        let is_linked = modal
            .worktree_info
            .as_ref()
            .is_some_and(|w| w.is_linked_worktree);
        if !is_linked {
            return;
        }
        modal.remove_worktree = !modal.remove_worktree;
        if !modal.remove_worktree {
            modal.force_dirty_worktree = false;
        }
    }

    pub fn lifecycle_toggle_force_dirty(&mut self) {
        let Some(modal) = self.lifecycle_modal.as_mut() else {
            return;
        };
        if !modal.action.allows_worktree_cleanup() || !modal.remove_worktree {
            return;
        }
        let is_dirty = modal
            .worktree_info
            .as_ref()
            .is_some_and(|w| w.is_linked_worktree && w.is_dirty);
        if is_dirty {
            modal.force_dirty_worktree = !modal.force_dirty_worktree;
        }
    }

    pub fn lifecycle_confirm_guard(&self) -> LifecycleConfirmGuard {
        if self.modal_target_pane().is_none() {
            return LifecycleConfirmGuard::NoTarget;
        }
        let Some(modal) = self.lifecycle_modal.as_ref() else {
            return LifecycleConfirmGuard::NoTarget;
        };
        if modal.action.allows_worktree_cleanup() && modal.remove_worktree {
            if let Some(info) = modal.worktree_info.as_ref() {
                if info.is_linked_worktree {
                    if info.is_dirty && !modal.force_dirty_worktree {
                        return LifecycleConfirmGuard::NeedsDirtyWorktreeForce(info.dirty_count);
                    }
                    return LifecycleConfirmGuard::Ready(Some(WorktreeRemovalRequest {
                        inspection: info.clone(),
                        force: info.is_dirty && modal.force_dirty_worktree,
                    }));
                }
            }
        }
        LifecycleConfirmGuard::Ready(None)
    }

    pub fn rename_insert_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let len = self.rename_input.chars().count();
        self.rename_cursor = self.rename_cursor.min(len);
        let byte_idx = char_to_byte_idx(&self.rename_input, self.rename_cursor);
        self.rename_input.insert(byte_idx, ch);
        self.rename_cursor += 1;
    }

    pub fn rename_insert_str(&mut self, text: &str) {
        for ch in text.chars() {
            if !ch.is_control() {
                self.rename_insert_char(ch);
            }
        }
    }

    pub fn rename_backspace(&mut self) {
        let len = self.rename_input.chars().count();
        self.rename_cursor = self.rename_cursor.min(len);
        if self.rename_cursor == 0 {
            return;
        }
        let remove_idx = self.rename_cursor - 1;
        let byte_idx = char_to_byte_idx(&self.rename_input, remove_idx);
        self.rename_input.remove(byte_idx);
        self.rename_cursor -= 1;
    }

    pub fn rename_delete(&mut self) {
        let len = self.rename_input.chars().count();
        if self.rename_cursor >= len {
            return;
        }
        let byte_idx = char_to_byte_idx(&self.rename_input, self.rename_cursor);
        self.rename_input.remove(byte_idx);
    }

    pub fn rename_move_left(&mut self) {
        self.rename_cursor = self.rename_cursor.saturating_sub(1);
    }

    pub fn rename_move_right(&mut self) {
        let len = self.rename_input.chars().count();
        self.rename_cursor = (self.rename_cursor + 1).min(len);
    }

    pub fn rename_move_home(&mut self) {
        self.rename_cursor = 0;
    }

    pub fn rename_move_end(&mut self) {
        self.rename_cursor = self.rename_input.chars().count();
    }

    pub fn rename_clear(&mut self) {
        self.rename_input.clear();
        self.rename_cursor = 0;
    }

    pub fn rename_delete_word(&mut self) {
        let len = self.rename_input.chars().count();
        self.rename_cursor = self.rename_cursor.min(len);
        if self.rename_cursor == 0 {
            return;
        }
        let chars: Vec<char> = self.rename_input.chars().collect();
        let mut new_pos = self.rename_cursor;
        while new_pos > 0 && chars[new_pos - 1].is_whitespace() {
            new_pos -= 1;
        }
        while new_pos > 0 && !chars[new_pos - 1].is_whitespace() {
            new_pos -= 1;
        }
        let start_byte = char_to_byte_idx(&self.rename_input, new_pos);
        let end_byte = char_to_byte_idx(&self.rename_input, self.rename_cursor);
        self.rename_input.replace_range(start_byte..end_byte, "");
        self.rename_cursor = new_pos;
    }

    pub fn apply_optimistic_rename(&mut self, key: &PaneKey, new_name: Option<String>) {
        if let Some(pane) = self.snapshot.panes.iter_mut().find(|p| &p.key == key) {
            pane.raw.custom_name = new_name.clone();
            if let Some(name) = new_name {
                pane.raw.window_name = name;
            }
        }
    }

    pub fn toggle_selected_favorite(&mut self) -> Option<bool> {
        let pane = self.selected_pane().cloned()?;
        let is_fav = self.session_meta.toggle_favorite(&pane);
        Some(is_fav)
    }

    pub fn toggle_selected_group_collapse(&mut self) -> Option<(String, bool)> {
        let pane = self.selected_pane().cloned()?;
        let group = self.session_meta.group_for(&pane)?.to_string();
        let collapsed = self.session_meta.toggle_group_collapsed(&group);
        self.reconcile_selection();
        Some((group, collapsed))
    }

    pub fn expand_all_groups(&mut self) -> usize {
        let count = self.session_meta.expand_all_groups();
        if count > 0 {
            self.reconcile_selection();
        }
        count
    }

    pub fn enter_session_meta(&mut self) -> bool {
        let Some(pane) = self.selected_pane().cloned() else {
            return false;
        };
        self.pending_g_chord = false;
        let group = self
            .session_meta
            .group_for(&pane)
            .unwrap_or_default()
            .to_string();
        let note = self
            .session_meta
            .note_for(&pane)
            .unwrap_or_default()
            .to_string();
        self.session_meta_modal = Some(SessionMetaModalState {
            field: SessionMetaField::Group,
            group_cursor: group.chars().count(),
            group_input: group,
            note_cursor: note.chars().count(),
            note_input: note,
        });
        self.modal_target = Some(pane.key);
        self.mode = InputMode::SessionMeta;
        true
    }

    pub fn session_meta_switch_field(&mut self) {
        if let Some(modal) = self.session_meta_modal.as_mut() {
            modal.field = match modal.field {
                SessionMetaField::Group => SessionMetaField::Note,
                SessionMetaField::Note => SessionMetaField::Group,
            };
        }
    }

    pub fn session_meta_insert_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let Some((input, cursor)) = self.active_session_meta_mut() else {
            return;
        };
        let len = input.chars().count();
        *cursor = (*cursor).min(len);
        let byte_idx = char_to_byte_idx(input, *cursor);
        input.insert(byte_idx, ch);
        *cursor += 1;
    }

    pub fn session_meta_insert_str(&mut self, text: &str) {
        for ch in text.chars() {
            if !ch.is_control() {
                self.session_meta_insert_char(ch);
            }
        }
    }

    pub fn session_meta_backspace(&mut self) {
        let Some((input, cursor)) = self.active_session_meta_mut() else {
            return;
        };
        let len = input.chars().count();
        *cursor = (*cursor).min(len);
        if *cursor == 0 {
            return;
        }
        let byte_idx = char_to_byte_idx(input, *cursor - 1);
        input.remove(byte_idx);
        *cursor -= 1;
    }

    pub fn session_meta_delete(&mut self) {
        let Some((input, cursor)) = self.active_session_meta_mut() else {
            return;
        };
        let len = input.chars().count();
        if *cursor >= len {
            return;
        }
        let byte_idx = char_to_byte_idx(input, *cursor);
        input.remove(byte_idx);
    }

    pub fn session_meta_move_left(&mut self) {
        if let Some((_, cursor)) = self.active_session_meta_mut() {
            *cursor = cursor.saturating_sub(1);
        }
    }

    pub fn session_meta_move_right(&mut self) {
        if let Some((input, cursor)) = self.active_session_meta_mut() {
            let len = input.chars().count();
            *cursor = (*cursor + 1).min(len);
        }
    }

    pub fn session_meta_move_home(&mut self) {
        if let Some((_, cursor)) = self.active_session_meta_mut() {
            *cursor = 0;
        }
    }

    pub fn session_meta_move_end(&mut self) {
        if let Some((input, cursor)) = self.active_session_meta_mut() {
            *cursor = input.chars().count();
        }
    }

    pub fn session_meta_clear_field(&mut self) {
        if let Some((input, cursor)) = self.active_session_meta_mut() {
            input.clear();
            *cursor = 0;
        }
    }

    pub fn session_meta_delete_word(&mut self) {
        let Some((input, cursor)) = self.active_session_meta_mut() else {
            return;
        };
        let len = input.chars().count();
        *cursor = (*cursor).min(len);
        if *cursor == 0 {
            return;
        }
        let chars: Vec<char> = input.chars().collect();
        let mut new_pos = *cursor;
        while new_pos > 0 && chars[new_pos - 1].is_whitespace() {
            new_pos -= 1;
        }
        while new_pos > 0 && !chars[new_pos - 1].is_whitespace() {
            new_pos -= 1;
        }
        let start_byte = char_to_byte_idx(input, new_pos);
        let end_byte = char_to_byte_idx(input, *cursor);
        input.replace_range(start_byte..end_byte, "");
        *cursor = new_pos;
    }

    pub fn commit_session_meta(&mut self) -> bool {
        let Some(pane) = self.modal_target_pane().cloned() else {
            self.cancel_modal();
            return false;
        };
        let Some(modal) = self.session_meta_modal.take() else {
            self.cancel_modal();
            return false;
        };
        self.session_meta.set_group(&pane, Some(modal.group_input));
        self.session_meta.set_note(&pane, Some(modal.note_input));
        self.modal_target = None;
        self.mode = InputMode::Browse;
        self.reconcile_selection();
        true
    }

    fn active_session_meta_mut(&mut self) -> Option<(&mut String, &mut usize)> {
        let modal = self.session_meta_modal.as_mut()?;
        Some(match modal.field {
            SessionMetaField::Group => (&mut modal.group_input, &mut modal.group_cursor),
            SessionMetaField::Note => (&mut modal.note_input, &mut modal.note_cursor),
        })
    }

    pub fn enter_search(&mut self) {
        self.pending_g_chord = false;
        self.search_target = match self.focus {
            FocusedPane::Roster => SearchTarget::Roster,
            FocusedPane::Preview | FocusedPane::PinnedPreview => SearchTarget::Preview,
        };
        match self.search_target {
            SearchTarget::Roster => {
                self.roster_search_cursor = self.roster_search_query.chars().count();
            }
            SearchTarget::Preview => {
                self.preview_search_cursor = self.preview_search_query.chars().count();
                self.recompute_preview_search_matches(true);
            }
        }
        self.mode = InputMode::Search;
    }

    pub fn active_search_input(&self) -> (&str, usize) {
        match self.search_target {
            SearchTarget::Roster => (&self.roster_search_query, self.roster_search_cursor),
            SearchTarget::Preview => (&self.preview_search_query, self.preview_search_cursor),
        }
    }

    pub fn has_active_roster_search(&self) -> bool {
        !self.roster_search_query.trim().is_empty()
    }

    pub fn has_active_preview_search(&self) -> bool {
        !self.preview_search_query.trim().is_empty()
    }

    pub fn lock_search(&mut self) {
        if self.mode != InputMode::Search {
            return;
        }
        match self.search_target {
            SearchTarget::Roster => {
                if self.roster_search_query.trim().is_empty() {
                    self.roster_search_query.clear();
                    self.roster_search_cursor = 0;
                    self.reconcile_selection();
                }
            }
            SearchTarget::Preview => {
                if self.preview_search_query.trim().is_empty() {
                    self.preview_search_query.clear();
                    self.preview_search_cursor = 0;
                    self.preview_search_matches.clear();
                    self.preview_search_index = None;
                }
            }
        }
        self.mode = InputMode::Browse;
    }

    pub fn clear_active_search(&mut self) {
        match self.search_target {
            SearchTarget::Roster => {
                self.clear_roster_search();
            }
            SearchTarget::Preview => {
                self.clear_preview_search();
            }
        }
        if self.mode == InputMode::Search {
            self.mode = InputMode::Browse;
        }
    }

    pub fn clear_roster_search(&mut self) -> bool {
        let had = !self.roster_search_query.is_empty();
        self.roster_search_query.clear();
        self.roster_search_cursor = 0;
        if had {
            self.reconcile_selection();
        }
        had
    }

    pub fn clear_preview_search(&mut self) -> bool {
        let had = !self.preview_search_query.is_empty() || !self.preview_search_matches.is_empty();
        self.preview_search_query.clear();
        self.preview_search_cursor = 0;
        self.preview_search_matches.clear();
        self.preview_search_index = None;
        had
    }

    pub fn search_insert_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let (input, cursor) = self.active_search_mut();
        let len = input.chars().count();
        *cursor = (*cursor).min(len);
        let byte_idx = char_to_byte_idx(input, *cursor);
        input.insert(byte_idx, ch);
        *cursor += 1;
        self.on_search_query_changed();
    }

    pub fn search_insert_str(&mut self, text: &str) {
        let mut changed = false;
        {
            let (input, cursor) = self.active_search_mut();
            let len = input.chars().count();
            *cursor = (*cursor).min(len);
            for ch in text.chars() {
                if ch.is_control() {
                    continue;
                }
                let byte_idx = char_to_byte_idx(input, *cursor);
                input.insert(byte_idx, ch);
                *cursor += 1;
                changed = true;
            }
        }
        if changed {
            self.on_search_query_changed();
        }
    }

    pub fn search_backspace(&mut self) {
        let changed = {
            let (input, cursor) = self.active_search_mut();
            let len = input.chars().count();
            *cursor = (*cursor).min(len);
            if *cursor == 0 {
                false
            } else {
                let remove_idx = *cursor - 1;
                let byte_idx = char_to_byte_idx(input, remove_idx);
                input.remove(byte_idx);
                *cursor -= 1;
                true
            }
        };
        if changed {
            self.on_search_query_changed();
        }
    }

    pub fn search_delete(&mut self) {
        let changed = {
            let (input, cursor) = self.active_search_mut();
            let len = input.chars().count();
            if *cursor >= len {
                false
            } else {
                let byte_idx = char_to_byte_idx(input, *cursor);
                input.remove(byte_idx);
                true
            }
        };
        if changed {
            self.on_search_query_changed();
        }
    }

    pub fn search_move_left(&mut self) {
        let (_, cursor) = self.active_search_mut();
        *cursor = cursor.saturating_sub(1);
    }

    pub fn search_move_right(&mut self) {
        let (input, cursor) = self.active_search_mut();
        let len = input.chars().count();
        *cursor = (*cursor + 1).min(len);
    }

    pub fn search_move_home(&mut self) {
        let (_, cursor) = self.active_search_mut();
        *cursor = 0;
    }

    pub fn search_move_end(&mut self) {
        let (input, cursor) = self.active_search_mut();
        *cursor = input.chars().count();
    }

    pub fn search_clear_input(&mut self) {
        let changed = {
            let (input, cursor) = self.active_search_mut();
            let had = !input.is_empty();
            input.clear();
            *cursor = 0;
            had
        };
        if changed {
            self.on_search_query_changed();
        }
    }

    pub fn search_delete_word(&mut self) {
        let changed = {
            let (input, cursor) = self.active_search_mut();
            let len = input.chars().count();
            *cursor = (*cursor).min(len);
            if *cursor == 0 {
                false
            } else {
                let chars: Vec<char> = input.chars().collect();
                let mut new_pos = *cursor;
                while new_pos > 0 && chars[new_pos - 1].is_whitespace() {
                    new_pos -= 1;
                }
                while new_pos > 0 && !chars[new_pos - 1].is_whitespace() {
                    new_pos -= 1;
                }
                let start_byte = char_to_byte_idx(input, new_pos);
                let end_byte = char_to_byte_idx(input, *cursor);
                input.replace_range(start_byte..end_byte, "");
                *cursor = new_pos;
                true
            }
        };
        if changed {
            self.on_search_query_changed();
        }
    }

    pub fn recompute_preview_search_matches(&mut self, jump_to_match: bool) {
        let query = self.preview_search_query.trim();
        if query.is_empty() {
            self.preview_search_matches.clear();
            self.preview_search_index = None;
            return;
        }

        let needle_lower: Vec<char> = query.to_lowercase().chars().collect();
        let prev_match = self
            .preview_search_index
            .and_then(|idx| self.preview_search_matches.get(idx).copied());

        let mut matches = Vec::new();
        for (line_idx, line) in self.preview_plain_lines.iter().enumerate() {
            matches.extend(find_line_search_matches(line_idx, line, &needle_lower));
        }

        self.preview_search_matches = matches;
        if self.preview_search_matches.is_empty() {
            self.preview_search_index = None;
            return;
        }

        if let Some(prev) = prev_match {
            if let Some(exact) = self.preview_search_matches.iter().position(|m| *m == prev) {
                self.preview_search_index = Some(exact);
                if jump_to_match {
                    self.scroll_preview_to_line(self.preview_search_matches[exact].line);
                }
                return;
            }
        }

        let cur_scroll = self.effective_preview_scroll_y() as usize;
        let selected_idx = self
            .preview_search_matches
            .iter()
            .position(|m| m.line >= cur_scroll)
            .unwrap_or(0);
        self.preview_search_index = Some(selected_idx);
        if jump_to_match {
            self.scroll_preview_to_line(self.preview_search_matches[selected_idx].line);
        }
    }

    pub fn preview_search_next(&mut self) -> Option<usize> {
        if self.preview_search_matches.is_empty() {
            self.recompute_preview_search_matches(false);
        }
        let len = self.preview_search_matches.len();
        if len == 0 {
            self.preview_search_index = None;
            return None;
        }
        let next = match self.preview_search_index {
            Some(idx) => (idx + 1) % len,
            None => 0,
        };
        self.preview_search_index = Some(next);
        self.scroll_preview_to_line(self.preview_search_matches[next].line);
        Some(next)
    }

    pub fn preview_search_prev(&mut self) -> Option<usize> {
        if self.preview_search_matches.is_empty() {
            self.recompute_preview_search_matches(false);
        }
        let len = self.preview_search_matches.len();
        if len == 0 {
            self.preview_search_index = None;
            return None;
        }
        let prev = match self.preview_search_index {
            Some(0) | None => len - 1,
            Some(idx) => idx - 1,
        };
        self.preview_search_index = Some(prev);
        self.scroll_preview_to_line(self.preview_search_matches[prev].line);
        Some(prev)
    }

    fn active_search_mut(&mut self) -> (&mut String, &mut usize) {
        match self.search_target {
            SearchTarget::Roster => (
                &mut self.roster_search_query,
                &mut self.roster_search_cursor,
            ),
            SearchTarget::Preview => (
                &mut self.preview_search_query,
                &mut self.preview_search_cursor,
            ),
        }
    }

    fn on_search_query_changed(&mut self) {
        match self.search_target {
            SearchTarget::Roster => {
                self.reconcile_selection();
            }
            SearchTarget::Preview => {
                self.recompute_preview_search_matches(true);
            }
        }
    }

    fn scroll_preview_to_line(&mut self, line: usize) {
        let vis_h = self.layout.preview_inner.height.max(1) as usize;
        let centered = line.saturating_sub(vis_h / 3);
        let clamped = (centered.min(u16::MAX as usize) as u16).min(self.last_preview_max_scroll);
        self.preview_scroll = Some(clamped);
        self.layout.preview_scroll_y = clamped;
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
            if let Some(key) = self.modal_target.as_ref() {
                self.composer_drafts.remove(key);
            }
            self.composer_clear();
        }
        if self.mode == InputMode::Visual {
            self.preview_selection = None;
        }
        if self.mode == InputMode::Rename {
            self.rename_clear();
        }
        self.pending_g_chord = false;
        self.launch_modal = None;
        self.lifecycle_modal = None;
        self.handoff_modal = None;
        self.session_meta_modal = None;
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
            self.preview_scroll = if self.diff_view.open { Some(0) } else { None };
            self.preview_selection = None;
            self.preview_search_matches.clear();
            self.preview_search_index = None;
            self.pending_g_chord = false;
            if self.mode == InputMode::Visual {
                self.mode = InputMode::Browse;
            }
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
        if !matches!(
            self.mode,
            InputMode::Compose
                | InputMode::QuickAction
                | InputMode::Rename
                | InputMode::Lifecycle
                | InputMode::Handoff
                | InputMode::SessionMeta
        ) {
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

fn pane_matches_roster_query(pane: &TrackedPane, query: &str, meta: Option<&SessionMeta>) -> bool {
    let mut meta_haystack = String::new();
    let push_field = |buf: &mut String, val: &str| {
        if !val.is_empty() {
            buf.push_str(val);
            buf.push('\n');
        }
    };

    if let Some(m) = meta {
        if let Some(group) = m.group.as_deref() {
            push_field(&mut meta_haystack, group);
        }
        if let Some(note) = m.note.as_deref() {
            push_field(&mut meta_haystack, note);
        }
    }

    if let Some(custom) = pane.raw.custom_name.as_deref() {
        push_field(&mut meta_haystack, custom);
    }
    if let Some(meta_title) = pane
        .raw
        .metadata_for(&pane.agent)
        .and_then(|m| m.title.as_deref())
    {
        push_field(&mut meta_haystack, meta_title);
    }
    push_field(&mut meta_haystack, &pane.raw.pane_title);
    push_field(&mut meta_haystack, &pane.raw.window_name);
    push_field(&mut meta_haystack, &pane.raw.pane_current_path);
    push_field(&mut meta_haystack, &pane.key.host);
    push_field(&mut meta_haystack, &pane.raw.session_name);
    push_field(&mut meta_haystack, &pane.key.pane_id);
    push_field(&mut meta_haystack, pane.agent.as_str());
    push_field(&mut meta_haystack, pane.state.label());
    if let Some(detail) = pane.state.detail() {
        push_field(&mut meta_haystack, detail);
    }

    let meta_lower = meta_haystack.to_lowercase();
    let mut scrollback_lower: Option<String> = None;

    for raw_term in query.split_whitespace() {
        if let Some(scroll_term) = raw_term.strip_prefix('~') {
            if scroll_term.is_empty() {
                continue;
            }
            let needle = scroll_term.to_lowercase();
            if meta_lower.contains(&needle) {
                continue;
            }
            let body = scrollback_lower.get_or_insert_with(|| {
                let mut combined = String::new();
                if let Some(ansi) = pane.raw.captured_ansi.as_deref() {
                    combined.push_str(&strip_ansi_escapes::strip_str(ansi));
                    combined.push('\n');
                }
                if let Some(hist) = pane.raw.history_text.as_deref() {
                    combined.push_str(&strip_ansi_escapes::strip_str(hist));
                }
                combined.to_lowercase()
            });
            if !body.contains(&needle) {
                return false;
            }
        } else {
            let needle = raw_term.to_lowercase();
            if !meta_lower.contains(&needle) {
                return false;
            }
        }
    }

    true
}

fn find_line_search_matches(
    line_idx: usize,
    line: &str,
    needle_lower: &[char],
) -> Vec<PreviewSearchMatch> {
    if needle_lower.is_empty() {
        return Vec::new();
    }
    let mut folded: Vec<(char, usize, usize)> = Vec::new();
    let mut col = 0usize;
    for ch in line.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        let c_start = col;
        let c_end = if w > 0 { col + w - 1 } else { col };
        col += w;
        for lc in ch.to_lowercase() {
            folded.push((lc, c_start, c_end));
        }
    }
    if folded.len() < needle_lower.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle_lower.len() <= folded.len() {
        let matched = needle_lower
            .iter()
            .enumerate()
            .all(|(j, &nc)| folded[i + j].0 == nc);
        if matched {
            out.push(PreviewSearchMatch {
                line: line_idx,
                col_start: folded[i].1,
                col_end: folded[i + needle_lower.len() - 1].2,
            });
            i += needle_lower.len();
        } else {
            i += 1;
        }
    }
    out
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
    extract_selected_text_with_mode(
        lines,
        soft_wrap_kinds,
        synthetic_indents,
        start,
        end,
        SelectionMode::Char,
    )
}

pub fn extract_selected_text_with_mode(
    lines: &[String],
    soft_wrap_kinds: &[SoftWrapKind],
    synthetic_indents: &[usize],
    anchor: TextPos,
    cursor: TextPos,
    mode: SelectionMode,
) -> String {
    if lines.is_empty() {
        return String::new();
    }

    match mode {
        SelectionMode::Block => {
            let start_line = anchor.line.min(cursor.line);
            let end_line = anchor.line.max(cursor.line).min(lines.len() - 1);
            if start_line >= lines.len() {
                return String::new();
            }
            let start_col = anchor.col.min(cursor.col);
            let end_col = anchor.col.max(cursor.col);
            let mut rows = Vec::with_capacity(end_line - start_line + 1);
            for line in &lines[start_line..=end_line] {
                let (slice, _) = slice_line_by_visual_cols(line, start_col, Some(end_col));
                rows.push(slice.trim_end().to_string());
            }
            return rows.join("\n");
        }
        SelectionMode::Line => {
            let start_line = anchor.line.min(cursor.line);
            let end_line = anchor.line.max(cursor.line).min(lines.len() - 1);
            if start_line >= lines.len() {
                return String::new();
            }
            let kind_at = |idx: usize| -> SoftWrapKind {
                soft_wrap_kinds
                    .get(idx)
                    .copied()
                    .unwrap_or(SoftWrapKind::Hard)
            };
            let mut out = String::new();
            for (idx, line) in lines.iter().enumerate().take(end_line + 1).skip(start_line) {
                let cur_kind = kind_at(idx);
                let next_is_soft = idx < end_line && kind_at(idx + 1).is_soft();
                let skip_cols = if idx > start_line && cur_kind.is_soft() {
                    synthetic_indents.get(idx).copied().unwrap_or(0)
                } else {
                    0
                };
                let (slice, _) = slice_line_by_visual_cols(line, skip_cols, None);
                let segment = if next_is_soft {
                    slice
                } else {
                    slice.trim_end().to_string()
                };
                if idx > start_line {
                    match cur_kind {
                        SoftWrapKind::Hard => out.push('\n'),
                        SoftWrapKind::JoinDirect => {}
                        SoftWrapKind::JoinSpace => out.push(' '),
                    }
                }
                out.push_str(&segment);
            }
            return out;
        }
        SelectionMode::Char => {}
    }

    let (start, end) = if anchor <= cursor {
        (anchor, cursor)
    } else {
        (cursor, anchor)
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

fn first_non_space_visual_col(line: &str) -> usize {
    let mut col = 0usize;
    for ch in line.chars() {
        if !ch.is_whitespace() {
            return col;
        }
        col += UnicodeWidthChar::width(ch).unwrap_or(0);
    }
    0
}

fn line_max_visual_col(line: &str) -> usize {
    let total = line.width();
    if total == 0 {
        return 0;
    }
    let last_w = line
        .chars()
        .rev()
        .find_map(|c| {
            let w = UnicodeWidthChar::width(c).unwrap_or(0);
            (w > 0).then_some(w)
        })
        .unwrap_or(1);
    total.saturating_sub(last_w)
}

fn prev_char_visual_col(line: &str, col: usize) -> usize {
    if col == 0 {
        return 0;
    }
    let mut cur = 0usize;
    let mut prev = 0usize;
    for ch in line.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w == 0 {
            continue;
        }
        if cur >= col {
            return prev;
        }
        prev = cur;
        cur += w;
    }
    prev
}

fn next_char_visual_col(line: &str, col: usize) -> usize {
    let mut cur = 0usize;
    for ch in line.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w == 0 {
            continue;
        }
        if cur > col {
            return cur;
        }
        cur += w;
    }
    line_max_visual_col(line)
}

fn next_word_visual_col(line: &str, col: usize) -> Option<usize> {
    let mut chars: Vec<(usize, char)> = Vec::new();
    let mut cur = 0usize;
    for ch in line.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w == 0 {
            continue;
        }
        chars.push((cur, ch));
        cur += w;
    }
    let idx = chars
        .iter()
        .position(|(c, _)| *c >= col)
        .unwrap_or(chars.len());
    if idx >= chars.len() {
        return None;
    }
    let mut i = idx;
    let on_ws = chars[i].1.is_whitespace();
    if !on_ws {
        let is_word = chars[i].1.is_alphanumeric() || chars[i].1 == '_';
        while i < chars.len()
            && !chars[i].1.is_whitespace()
            && (chars[i].1.is_alphanumeric() || chars[i].1 == '_') == is_word
        {
            i += 1;
        }
    }
    while i < chars.len() && chars[i].1.is_whitespace() {
        i += 1;
    }
    chars.get(i).map(|(c, _)| *c)
}

fn prev_word_visual_col(line: &str, col: usize) -> Option<usize> {
    let mut chars: Vec<(usize, char)> = Vec::new();
    let mut cur = 0usize;
    for ch in line.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w == 0 {
            continue;
        }
        chars.push((cur, ch));
        cur += w;
    }
    let idx = chars
        .iter()
        .rposition(|(c, _)| *c < col)
        .unwrap_or(usize::MAX);
    if idx == usize::MAX {
        return None;
    }
    let mut i = idx;
    while i > 0 && chars[i].1.is_whitespace() {
        i -= 1;
    }
    if chars[i].1.is_whitespace() {
        return None;
    }
    let is_word = chars[i].1.is_alphanumeric() || chars[i].1 == '_';
    while i > 0
        && !chars[i - 1].1.is_whitespace()
        && (chars[i - 1].1.is_alphanumeric() || chars[i - 1].1 == '_') == is_word
    {
        i -= 1;
    }
    Some(chars[i].0)
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len())
}

fn host_info_materially_eq(a: &HostInfo, b: &HostInfo) -> bool {
    a.name == b.name
        && a.ssh_target == b.ssh_target
        && a.is_local == b.is_local
        && a.auto_detected == b.auto_detected
        && a.health == b.health
        && a.tmux_version == b.tmux_version
        && a.agent_count == b.agent_count
}

fn tracked_pane_materially_eq(a: &TrackedPane, b: &TrackedPane) -> bool {
    a.key == b.key
        && a.raw == b.raw
        && a.agent == b.agent
        && a.state == b.state
        && a.source == b.source
        && a.reason == b.reason
        && a.tokens == b.tokens
        && a.state_since == b.state_since
        && a.unacked_done == b.unacked_done
}

pub(crate) fn snapshot_materially_changed(
    prev: &DashboardSnapshot,
    next: &DashboardSnapshot,
) -> bool {
    if prev.hosts.len() != next.hosts.len()
        || !prev
            .hosts
            .iter()
            .zip(&next.hosts)
            .all(|(a, b)| host_info_materially_eq(a, b))
    {
        return true;
    }
    if prev.panes.len() != next.panes.len()
        || !prev
            .panes
            .iter()
            .zip(&next.panes)
            .all(|(a, b)| tracked_pane_materially_eq(a, b))
    {
        return true;
    }
    prev.unmanaged_agents != next.unmanaged_agents
        || prev.worktree_conflicts != next.worktree_conflicts
        || prev.pr_statuses != next.pr_statuses
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentKind, AgentState, DetectionSource, RawPane};
    use chrono::Duration as ChronoDuration;

    fn sample_snapshot(now: DateTime<Utc>, captured: &str) -> DashboardSnapshot {
        DashboardSnapshot {
            hosts: vec![HostInfo {
                name: "remote-a".to_string(),
                ssh_target: Some("remote-a".to_string()),
                is_local: false,
                auto_detected: false,
                health: HostHealth::Connected,
                tmux_version: None,
                agent_count: 1,
                last_ok: Some(now),
            }],
            panes: vec![TrackedPane {
                key: PaneKey::new("remote-a", "%1"),
                raw: RawPane {
                    pane_id: "%1".to_string(),
                    session_name: "work".to_string(),
                    captured_ansi: Some(captured.to_string()),
                    ..RawPane::default()
                },
                agent: AgentKind::Claude,
                state: AgentState::Idle,
                source: DetectionSource::Heuristic,
                reason: "idle".to_string(),
                tokens: None,
                state_since: now - ChronoDuration::minutes(5),
                unacked_done: false,
                last_seen: now,
            }],
            unmanaged_agents: Vec::new(),
            worktree_conflicts: Vec::new(),
            pr_statuses: Vec::new(),
            updated_at: now,
        }
    }

    #[test]
    fn apply_snapshot_ignores_poll_timestamp_only_updates() {
        let t0 = Utc::now();
        let t1 = t0 + ChronoDuration::seconds(2);
        let mut app = AppState::new();

        assert!(app.apply_snapshot(sample_snapshot(t0, "hello world")));

        let mut same_content = sample_snapshot(t1, "hello world");
        same_content.panes[0].state_since = app.snapshot.panes[0].state_since;
        assert!(!app.apply_snapshot(same_content));

        let mut changed_content = sample_snapshot(t1, "hello world updated");
        changed_content.panes[0].state_since = app.snapshot.panes[0].state_since;
        assert!(app.apply_snapshot(changed_content));
    }

    #[test]
    fn needs_periodic_redraw_only_ticks_when_visible_clock_or_toast_changes() {
        let base = Utc::now();
        let mut app = AppState::new();
        let mut snap = sample_snapshot(base, "idle output");
        snap.panes[0].state_since = base - ChronoDuration::seconds(130);
        app.update_snapshot(snap);

        // At 130s -> 131s (both display "2m"), no periodic redraw is needed.
        assert!(!app.needs_periodic_redraw(base + ChronoDuration::seconds(1), base));

        // Crossing 180s ("2m" -> "3m") requires a redraw.
        assert!(app.needs_periodic_redraw(base + ChronoDuration::seconds(55), base));

        // Active status toast always triggers periodic redraws so it expires on time.
        app.set_toast("Saved", false, Instant::now());
        assert!(app.needs_periodic_redraw(base + ChronoDuration::seconds(1), base));
    }
}
