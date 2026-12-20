use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use crate::model::PaneKey;
use crate::ui::app::{rect_contains, AppState, DragState, FocusedPane, InputMode};

const MOUSE_PREVIEW_SCROLL_STEP: u16 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MouseAction {
    None,
    Redraw,
    AcknowledgeAndRedraw(PaneKey),
    CopyText(String),
    PasteFromClipboard,
}

/// Pure mouse event dispatcher updating `AppState` geometry/selection state and
/// returning any side-effecting action for the UI event loop.
pub fn map_mouse_event(app: &mut AppState, mouse: MouseEvent) -> MouseAction {
    match app.mode {
        InputMode::Help => map_help_mouse(app, mouse),
        InputMode::Launch
        | InputMode::Rename
        | InputMode::Lifecycle
        | InputMode::Handoff
        | InputMode::SessionMeta => MouseAction::None,
        InputMode::Search => map_browse_mouse(app, mouse),
        InputMode::QuickAction => map_quick_action_mouse(app, mouse),
        InputMode::Compose => map_compose_mouse(app, mouse),
        InputMode::Visual => map_browse_mouse(app, mouse),
        InputMode::Browse => map_browse_mouse(app, mouse),
    }
}

fn map_help_mouse(app: &mut AppState, mouse: MouseEvent) -> MouseAction {
    if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
        app.cancel_modal();
        return MouseAction::Redraw;
    }
    MouseAction::None
}

fn map_quick_action_mouse(app: &mut AppState, mouse: MouseEvent) -> MouseAction {
    let (col, row) = (mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Up(MouseButton::Left) if app.drag_state != DragState::None => {
            app.drag_state = DragState::None;
            MouseAction::Redraw
        }
        MouseEventKind::ScrollUp if rect_contains(app.layout.preview_area, col, row) => {
            app.scroll_preview_up(MOUSE_PREVIEW_SCROLL_STEP);
            MouseAction::Redraw
        }
        MouseEventKind::ScrollDown if rect_contains(app.layout.preview_area, col, row) => {
            app.scroll_preview_down(MOUSE_PREVIEW_SCROLL_STEP);
            MouseAction::Redraw
        }
        _ => MouseAction::None,
    }
}

fn map_compose_mouse(app: &mut AppState, mouse: MouseEvent) -> MouseAction {
    let (col, row) = (mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Right) | MouseEventKind::Down(MouseButton::Middle) => {
            MouseAction::PasteFromClipboard
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if app.is_on_split_divider(col, row) {
                app.drag_state = DragState::ResizingSplit;
                return MouseAction::Redraw;
            }
            MouseAction::None
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if app.drag_state == DragState::ResizingSplit {
                app.resize_split_to_column(col);
                return MouseAction::Redraw;
            }
            MouseAction::None
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if app.drag_state == DragState::ResizingSplit {
                app.drag_state = DragState::None;
                return MouseAction::Redraw;
            }
            MouseAction::None
        }
        MouseEventKind::ScrollUp if rect_contains(app.layout.preview_area, col, row) => {
            app.scroll_preview_up(MOUSE_PREVIEW_SCROLL_STEP);
            MouseAction::Redraw
        }
        MouseEventKind::ScrollDown if rect_contains(app.layout.preview_area, col, row) => {
            app.scroll_preview_down(MOUSE_PREVIEW_SCROLL_STEP);
            MouseAction::Redraw
        }
        _ => MouseAction::None,
    }
}

fn map_browse_mouse(app: &mut AppState, mouse: MouseEvent) -> MouseAction {
    let (col, row) = (mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => handle_browse_left_down(app, col, row),
        MouseEventKind::Drag(MouseButton::Left) => handle_browse_left_drag(app, col, row),
        MouseEventKind::Up(MouseButton::Left) => handle_browse_left_up(app),
        MouseEventKind::Down(MouseButton::Right) => {
            if let Some(pinned_area) = app.layout.pinned_preview_area {
                if rect_contains(pinned_area, col, row) {
                    app.focus = FocusedPane::PinnedPreview;
                    app.pending_g_chord = false;
                    app.clear_preview_selection();
                    return MouseAction::Redraw;
                }
            }

            if rect_contains(app.layout.preview_inner, col, row) {
                if let Some(text) = app.selected_preview_text() {
                    return MouseAction::CopyText(text);
                }
            }
            MouseAction::None
        }
        MouseEventKind::ScrollUp => handle_browse_scroll(app, col, row, true),
        MouseEventKind::ScrollDown => handle_browse_scroll(app, col, row, false),
        _ => MouseAction::None,
    }
}

fn handle_browse_left_down(app: &mut AppState, col: u16, row: u16) -> MouseAction {
    if app.is_on_split_divider(col, row) {
        app.drag_state = DragState::ResizingSplit;
        return MouseAction::Redraw;
    }

    if rect_contains(app.layout.roster_inner, col, row) {
        app.focus_roster();
        let rel_row = (row - app.layout.roster_inner.y) as usize;
        let idx = app.layout.roster_scroll_offset + (rel_row / 2);
        if let Some(key) = app.select_visible_index(idx) {
            if let Some(ack_key) = app.unacked_done_key(&key) {
                return MouseAction::AcknowledgeAndRedraw(ack_key);
            }
            return MouseAction::Redraw;
        }
        app.clear_preview_selection();
        return MouseAction::Redraw;
    }

    if rect_contains(app.layout.roster_area, col, row) {
        app.focus_roster();
        app.clear_preview_selection();
        return MouseAction::Redraw;
    }

    if let Some(summary) = app.diff_view.summary_area {
        if rect_contains(summary, col, row) {
            app.focus_preview();
            let rel_row = row.saturating_sub(summary.y) as usize;
            // Row 0 is the "Changed Files" header; file rows start at rel_row >= 1.
            if rel_row >= 1 {
                let file_idx = app.diff_view.summary_scroll_offset + (rel_row - 1);
                app.diff_jump_to_file_index(file_idx);
            }
            return MouseAction::Redraw;
        }
    }

    if let Some(pinned_area) = app.layout.pinned_preview_area {
        if rect_contains(pinned_area, col, row) {
            app.focus = FocusedPane::PinnedPreview;
            app.pending_g_chord = false;
            app.clear_preview_selection();
            return MouseAction::Redraw;
        }
    }

    if rect_contains(app.layout.preview_inner, col, row) {
        app.focus_preview();
        if app.mode == InputMode::Visual {
            app.exit_visual();
        }
        if app.start_preview_selection(col, row) {
            app.drag_state = DragState::SelectingPreview;
        }
        return MouseAction::Redraw;
    }

    if rect_contains(app.layout.preview_area, col, row) {
        app.focus_preview();
        return MouseAction::Redraw;
    }

    app.clear_preview_selection();
    MouseAction::Redraw
}

fn handle_browse_left_drag(app: &mut AppState, col: u16, row: u16) -> MouseAction {
    match app.drag_state {
        DragState::ResizingSplit => {
            app.resize_split_to_column(col);
            MouseAction::Redraw
        }
        DragState::SelectingPreview => {
            app.update_preview_selection_drag(col, row);
            MouseAction::Redraw
        }
        DragState::None => MouseAction::None,
    }
}

fn handle_browse_left_up(app: &mut AppState) -> MouseAction {
    match app.drag_state {
        DragState::ResizingSplit => {
            app.drag_state = DragState::None;
            MouseAction::Redraw
        }
        DragState::SelectingPreview => {
            app.drag_state = DragState::None;
            if let Some(text) = app.finish_preview_selection() {
                MouseAction::CopyText(text)
            } else {
                MouseAction::Redraw
            }
        }
        DragState::None => MouseAction::None,
    }
}

fn handle_browse_scroll(app: &mut AppState, col: u16, row: u16, up: bool) -> MouseAction {
    if let Some(pinned_area) = app.layout.pinned_preview_area {
        if rect_contains(pinned_area, col, row) {
            if up {
                app.scroll_pinned_preview_up(MOUSE_PREVIEW_SCROLL_STEP);
            } else {
                app.scroll_pinned_preview_down(MOUSE_PREVIEW_SCROLL_STEP);
            }
            return MouseAction::Redraw;
        }
    }

    if rect_contains(app.layout.preview_area, col, row) {
        if up {
            app.scroll_preview_up(MOUSE_PREVIEW_SCROLL_STEP);
        } else {
            app.scroll_preview_down(MOUSE_PREVIEW_SCROLL_STEP);
        }
        return MouseAction::Redraw;
    }

    if rect_contains(app.layout.roster_area, col, row) {
        let selected = if up {
            app.select_prev()
        } else {
            app.select_next()
        };
        if let Some(key) = selected {
            if let Some(ack_key) = app.unacked_done_key(&key) {
                return MouseAction::AcknowledgeAndRedraw(ack_key);
            }
            return MouseAction::Redraw;
        }
    }

    MouseAction::None
}
