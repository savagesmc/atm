use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::actions::{QuickKey, SessionLifecycleAction};
use crate::ui::app::{FocusedPane, InputMode, SelectionMode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiCommand {
    None,
    Quit,
    FocusRoster,
    FocusPreview,
    SelectNext,
    SelectPrev,
    SelectNextAttention,
    ScrollPreviewUp(u16),
    ScrollPreviewDown(u16),
    ScrollPreviewPageUp,
    ScrollPreviewPageDown,
    ScrollPreviewHalfPageUp,
    ScrollPreviewHalfPageDown,
    SnapPreviewTop,
    SnapPreviewBottom,
    PreviewChordG,
    PreviewEscape,
    ToggleDiffView,
    ToggleDiffScope,
    ToggleDiffLayout,
    ToggleDiffFileSummary,
    DiffNextFile,
    DiffPrevFile,
    DiffNextHunk,
    DiffPrevHunk,
    EnterCompose,
    ExitCompose,
    EnterRename,
    RenameChar(char),
    RenameBackspace,
    RenameDelete,
    RenameLeft,
    RenameRight,
    RenameHome,
    RenameEnd,
    RenameClear,
    RenameDeleteWord,
    RenameSubmit,
    EnterLifecycle,
    LifecycleNext,
    LifecyclePrev,
    LifecycleSelect(SessionLifecycleAction),
    LifecycleToggleWorktree,
    LifecycleToggleForceDirty,
    LifecycleConfirm,
    EnterHandoff,
    HandoffNext,
    HandoffPrev,
    HandoffTogglePrompt,
    HandoffTogglePlacement,
    HandoffConfirm,
    ToggleFavorite,
    TogglePinPane,
    TogglePinnedFocus,
    EnterSessionMeta,
    ToggleGroupCollapse,
    ExpandAllGroups,
    SessionMetaSwitchField,
    SessionMetaChar(char),
    SessionMetaBackspace,
    SessionMetaDelete,
    SessionMetaLeft,
    SessionMetaRight,
    SessionMetaHome,
    SessionMetaEnd,
    SessionMetaClear,
    SessionMetaDeleteWord,
    SessionMetaSubmit,
    EnterSearch,
    SearchChar(char),
    SearchBackspace,
    SearchDelete,
    SearchLeft,
    SearchRight,
    SearchHome,
    SearchEnd,
    SearchClear,
    SearchDeleteWord,
    SearchLock,
    SearchCancel,
    PreviewSearchNext,
    PreviewSearchPrev,
    EnterQuickAction,
    EnterLaunch,
    CancelModal,
    ToggleHelp,
    CycleFilter,
    ToggleSort,
    CycleTheme,
    TogglePreviewWrap,
    ForceRefresh,
    JumpLocal,
    CopyLocator,
    ResizeSplitLeft,
    ResizeSplitRight,
    ToggleMouseCapture,
    CopyPreviewSelection,
    ClearPreviewSelection,
    EnterVisual(SelectionMode),
    ToggleVisualMode(SelectionMode),
    ExitVisual,
    VisualMoveLeft,
    VisualMoveRight,
    VisualMoveUp,
    VisualMoveDown,
    VisualLineStart,
    VisualLineEnd,
    VisualWordNext,
    VisualWordPrev,
    VisualPageUp,
    VisualPageDown,
    VisualHalfPageUp,
    VisualHalfPageDown,
    VisualChordG,
    VisualBottom,
    VisualYank,
    SendQuickKey(QuickKey),
    ComposeChar(char),
    ComposeNewline,
    ComposeBackspace,
    ComposeDelete,
    ComposeLeft,
    ComposeRight,
    ComposeUp,
    ComposeDown,
    ComposeHome,
    ComposeEnd,
    ComposePasteClipboard,
    ComposeRemoveLastAttachment,
    ComposeSubmit,
    LaunchUp,
    LaunchDown,
    LaunchTab,
    LaunchBack,
    LaunchBackspace,
    LaunchDeleteWord,
    LaunchClearInput,
    LaunchChar(char),
    LaunchConfirm,
}

const PREVIEW_LINE_STEP: u16 = 3;

/// Pure key event mapper defaulting to Agents (Roster) pane focus.
///
/// Explicitly never binds `Ctrl+h`, `Ctrl+j`, `Ctrl+k`, or `Ctrl+l` so tmux and
/// Neovim pane navigation keys pass through undisturbed.
pub fn map_key_event(mode: InputMode, key: KeyEvent) -> UiCommand {
    map_key_event_for_context(mode, FocusedPane::Roster, key)
}

/// Pure key event mapper aware of the active pane focus and mode.
///
/// Explicitly never binds `Ctrl+h`, `Ctrl+j`, `Ctrl+k`, or `Ctrl+l` in any mode
/// or focus state.
pub fn map_key_event_for_context(mode: InputMode, focus: FocusedPane, key: KeyEvent) -> UiCommand {
    if key.kind == KeyEventKind::Release {
        return UiCommand::None;
    }

    if is_reserved_pane_nav_key(&key) {
        return UiCommand::None;
    }

    match mode {
        InputMode::Browse => map_browse_key(focus, key),
        InputMode::Visual => map_visual_key(key),
        InputMode::QuickAction => map_quick_action_key(key),
        InputMode::Compose => map_compose_key(key),
        InputMode::Rename => map_rename_key(key),
        InputMode::Lifecycle => map_lifecycle_key(key),
        InputMode::Handoff => map_handoff_key(key),
        InputMode::SessionMeta => map_session_meta_key(key),
        InputMode::Search => map_search_key(key),
        InputMode::Launch => map_launch_key(key),
        InputMode::Help => map_help_key(key),
    }
}

fn is_reserved_pane_nav_key(key: &KeyEvent) -> bool {
    if !key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    matches!(
        key.code,
        KeyCode::Char(c) if matches!(c.to_ascii_lowercase(), 'h' | 'j' | 'k' | 'l')
    )
}

fn map_browse_key(focus: FocusedPane, key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::Quit,
            KeyCode::Char('b') | KeyCode::Char('B') => UiCommand::ScrollPreviewPageUp,
            KeyCode::Char('f') | KeyCode::Char('F') => UiCommand::ScrollPreviewPageDown,
            KeyCode::Char('u') | KeyCode::Char('U') => UiCommand::ScrollPreviewHalfPageUp,
            KeyCode::Char('d') | KeyCode::Char('D') => UiCommand::ScrollPreviewHalfPageDown,
            KeyCode::Char('v') | KeyCode::Char('V') if focus == FocusedPane::Preview => {
                UiCommand::EnterVisual(SelectionMode::Block)
            }
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Char('q') => UiCommand::Quit,
        KeyCode::Char('h') | KeyCode::Left => UiCommand::FocusRoster,
        KeyCode::Char('l') | KeyCode::Right => UiCommand::FocusPreview,
        KeyCode::Char('j') | KeyCode::Down => match focus {
            FocusedPane::Roster => UiCommand::SelectNext,
            FocusedPane::Preview | FocusedPane::PinnedPreview => UiCommand::ScrollPreviewDown(1),
        },
        KeyCode::Char('k') | KeyCode::Up => match focus {
            FocusedPane::Roster => UiCommand::SelectPrev,
            FocusedPane::Preview | FocusedPane::PinnedPreview => UiCommand::ScrollPreviewUp(1),
        },
        KeyCode::Enter if focus == FocusedPane::Roster => UiCommand::FocusPreview,
        KeyCode::Tab => UiCommand::SelectNextAttention,
        KeyCode::Char('n') => match focus {
            FocusedPane::Roster => UiCommand::SelectNextAttention,
            FocusedPane::Preview | FocusedPane::PinnedPreview => UiCommand::PreviewSearchNext,
        },
        KeyCode::Char('/') => UiCommand::EnterSearch,
        KeyCode::Char('J') => UiCommand::ScrollPreviewDown(PREVIEW_LINE_STEP),
        KeyCode::PageDown => UiCommand::ScrollPreviewPageDown,
        KeyCode::Char('K') => UiCommand::ScrollPreviewUp(PREVIEW_LINE_STEP),
        KeyCode::PageUp => UiCommand::ScrollPreviewPageUp,
        KeyCode::Home => UiCommand::SnapPreviewTop,
        KeyCode::Char('G') | KeyCode::End => UiCommand::SnapPreviewBottom,
        KeyCode::Char('i') => UiCommand::EnterCompose,
        KeyCode::Char(',') | KeyCode::Char('R') => UiCommand::EnterRename,
        KeyCode::Char('x') | KeyCode::Char('X') => UiCommand::EnterLifecycle,
        KeyCode::Char('H') => UiCommand::EnterHandoff,
        KeyCode::Char('p') => UiCommand::TogglePinPane,
        KeyCode::Char('P') => UiCommand::TogglePinnedFocus,
        KeyCode::Char('*') => UiCommand::ToggleFavorite,
        KeyCode::Char('M') => UiCommand::EnterSessionMeta,
        KeyCode::Char('z') => UiCommand::ToggleGroupCollapse,
        KeyCode::Char('Z') => UiCommand::ExpandAllGroups,
        KeyCode::Char('D') => UiCommand::ToggleDiffView,
        KeyCode::Char('b') => UiCommand::ToggleDiffScope,
        KeyCode::Char('S') => UiCommand::ToggleDiffLayout,
        KeyCode::Char('F') => UiCommand::ToggleDiffFileSummary,
        KeyCode::Char(')') => UiCommand::DiffNextFile,
        KeyCode::Char('(') => UiCommand::DiffPrevFile,
        KeyCode::Char('}') => UiCommand::DiffNextHunk,
        KeyCode::Char('{') => UiCommand::DiffPrevHunk,
        KeyCode::Char('a') => UiCommand::EnterQuickAction,
        KeyCode::Char('N') => match focus {
            FocusedPane::Roster => UiCommand::EnterLaunch,
            FocusedPane::Preview | FocusedPane::PinnedPreview => UiCommand::PreviewSearchPrev,
        },
        KeyCode::Char('+') => UiCommand::EnterLaunch,
        KeyCode::Char('f') => UiCommand::CycleFilter,
        KeyCode::Char('s') => UiCommand::ToggleSort,
        KeyCode::Char('t') => UiCommand::CycleTheme,
        KeyCode::Char('w') => UiCommand::TogglePreviewWrap,
        KeyCode::Char('r') => UiCommand::ForceRefresh,
        KeyCode::Char('g') => match focus {
            FocusedPane::Roster => UiCommand::JumpLocal,
            FocusedPane::Preview | FocusedPane::PinnedPreview => UiCommand::PreviewChordG,
        },
        KeyCode::Char('v') if focus == FocusedPane::Preview => {
            UiCommand::EnterVisual(SelectionMode::Char)
        }
        KeyCode::Char('V') if focus == FocusedPane::Preview => {
            UiCommand::EnterVisual(SelectionMode::Line)
        }
        KeyCode::Char('c') => UiCommand::CopyLocator,
        KeyCode::Char('[') => UiCommand::ResizeSplitLeft,
        KeyCode::Char(']') => UiCommand::ResizeSplitRight,
        KeyCode::Char('m') => UiCommand::ToggleMouseCapture,
        KeyCode::Char('y') => UiCommand::CopyPreviewSelection,
        KeyCode::Esc => match focus {
            FocusedPane::Roster => UiCommand::ClearPreviewSelection,
            FocusedPane::Preview | FocusedPane::PinnedPreview => UiCommand::PreviewEscape,
        },
        KeyCode::Char('?') => UiCommand::ToggleHelp,
        _ => UiCommand::None,
    }
}

fn map_visual_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::ExitVisual,
            KeyCode::Char('v') | KeyCode::Char('V') => {
                UiCommand::ToggleVisualMode(SelectionMode::Block)
            }
            KeyCode::Char('b') | KeyCode::Char('B') => UiCommand::VisualPageUp,
            KeyCode::Char('f') | KeyCode::Char('F') => UiCommand::VisualPageDown,
            KeyCode::Char('u') | KeyCode::Char('U') => UiCommand::VisualHalfPageUp,
            KeyCode::Char('d') | KeyCode::Char('D') => UiCommand::VisualHalfPageDown,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => UiCommand::ExitVisual,
        KeyCode::Char('h') | KeyCode::Left => UiCommand::VisualMoveLeft,
        KeyCode::Char('l') | KeyCode::Right => UiCommand::VisualMoveRight,
        KeyCode::Char('j') | KeyCode::Down => UiCommand::VisualMoveDown,
        KeyCode::Char('k') | KeyCode::Up => UiCommand::VisualMoveUp,
        KeyCode::Char('0') | KeyCode::Home => UiCommand::VisualLineStart,
        KeyCode::Char('$') | KeyCode::End => UiCommand::VisualLineEnd,
        KeyCode::Char('w') => UiCommand::VisualWordNext,
        KeyCode::Char('b') => UiCommand::VisualWordPrev,
        KeyCode::PageUp => UiCommand::VisualPageUp,
        KeyCode::PageDown => UiCommand::VisualPageDown,
        KeyCode::Char('g') => UiCommand::VisualChordG,
        KeyCode::Char('G') => UiCommand::VisualBottom,
        KeyCode::Char('v') => UiCommand::ToggleVisualMode(SelectionMode::Char),
        KeyCode::Char('V') => UiCommand::ToggleVisualMode(SelectionMode::Line),
        KeyCode::Char('y') | KeyCode::Enter => UiCommand::VisualYank,
        _ => UiCommand::None,
    }
}

fn map_quick_action_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::CancelModal,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => UiCommand::CancelModal,
        KeyCode::Up => UiCommand::SendQuickKey(QuickKey::Up),
        KeyCode::Down => UiCommand::SendQuickKey(QuickKey::Down),
        KeyCode::Left => UiCommand::SendQuickKey(QuickKey::Left),
        KeyCode::Right => UiCommand::SendQuickKey(QuickKey::Right),
        KeyCode::Tab => UiCommand::SendQuickKey(QuickKey::Tab),
        KeyCode::BackTab => UiCommand::SendQuickKey(QuickKey::BackTab),
        KeyCode::Char(' ') => UiCommand::SendQuickKey(QuickKey::Space),
        KeyCode::Backspace => UiCommand::SendQuickKey(QuickKey::Backspace),
        KeyCode::Char('y') => UiCommand::SendQuickKey(QuickKey::Yes),
        KeyCode::Char('n') => UiCommand::SendQuickKey(QuickKey::No),
        KeyCode::Char(d @ '1'..='9') => UiCommand::SendQuickKey(QuickKey::Choice((d as u8) - b'0')),
        KeyCode::Enter => UiCommand::SendQuickKey(QuickKey::Enter),
        KeyCode::Char('e') => UiCommand::SendQuickKey(QuickKey::Escape),
        KeyCode::Char('c') => UiCommand::SendQuickKey(QuickKey::Interrupt),
        _ => UiCommand::None,
    }
}

fn map_compose_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('s') | KeyCode::Char('S') => UiCommand::ComposeSubmit,
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::CancelModal,
            KeyCode::Char('v') | KeyCode::Char('V') => UiCommand::ComposePasteClipboard,
            KeyCode::Char('x') | KeyCode::Char('X') => UiCommand::ComposeRemoveLastAttachment,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc => UiCommand::ExitCompose,
        KeyCode::Enter
            if key.modifiers.contains(KeyModifiers::ALT)
                || key.modifiers.contains(KeyModifiers::SHIFT) =>
        {
            UiCommand::ComposeNewline
        }
        KeyCode::Enter => UiCommand::ComposeSubmit,
        KeyCode::Backspace => UiCommand::ComposeBackspace,
        KeyCode::Delete => UiCommand::ComposeDelete,
        KeyCode::Left => UiCommand::ComposeLeft,
        KeyCode::Right => UiCommand::ComposeRight,
        KeyCode::Up => UiCommand::ComposeUp,
        KeyCode::Down => UiCommand::ComposeDown,
        KeyCode::Home => UiCommand::ComposeHome,
        KeyCode::End => UiCommand::ComposeEnd,
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::ALT) => {
            UiCommand::ComposeChar(ch)
        }
        _ => UiCommand::None,
    }
}

fn map_rename_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::CancelModal,
            KeyCode::Char('u') | KeyCode::Char('U') => UiCommand::RenameClear,
            KeyCode::Char('w') | KeyCode::Char('W') => UiCommand::RenameDeleteWord,
            KeyCode::Char('a') | KeyCode::Char('A') => UiCommand::RenameHome,
            KeyCode::Char('e') | KeyCode::Char('E') => UiCommand::RenameEnd,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc => UiCommand::CancelModal,
        KeyCode::Enter => UiCommand::RenameSubmit,
        KeyCode::Backspace => UiCommand::RenameBackspace,
        KeyCode::Delete => UiCommand::RenameDelete,
        KeyCode::Left => UiCommand::RenameLeft,
        KeyCode::Right => UiCommand::RenameRight,
        KeyCode::Home => UiCommand::RenameHome,
        KeyCode::End => UiCommand::RenameEnd,
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::ALT) => {
            UiCommand::RenameChar(ch)
        }
        _ => UiCommand::None,
    }
}

fn map_lifecycle_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::CancelModal,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => UiCommand::CancelModal,
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => UiCommand::LifecycleNext,
        KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => UiCommand::LifecyclePrev,
        KeyCode::Char('1') => UiCommand::LifecycleSelect(SessionLifecycleAction::GracefulStop),
        KeyCode::Char('2') => UiCommand::LifecycleSelect(SessionLifecycleAction::KillPane),
        KeyCode::Char('3') => UiCommand::LifecycleSelect(SessionLifecycleAction::KillSession),
        KeyCode::Char(' ') | KeyCode::Char('w') => UiCommand::LifecycleToggleWorktree,
        KeyCode::Char('f') => UiCommand::LifecycleToggleForceDirty,
        KeyCode::Enter => UiCommand::LifecycleConfirm,
        _ => UiCommand::None,
    }
}

fn map_session_meta_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::CancelModal,
            KeyCode::Char('u') | KeyCode::Char('U') => UiCommand::SessionMetaClear,
            KeyCode::Char('w') | KeyCode::Char('W') => UiCommand::SessionMetaDeleteWord,
            KeyCode::Char('a') | KeyCode::Char('A') => UiCommand::SessionMetaHome,
            KeyCode::Char('e') | KeyCode::Char('E') => UiCommand::SessionMetaEnd,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc => UiCommand::CancelModal,
        KeyCode::Enter => UiCommand::SessionMetaSubmit,
        KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
            UiCommand::SessionMetaSwitchField
        }
        KeyCode::Backspace => UiCommand::SessionMetaBackspace,
        KeyCode::Delete => UiCommand::SessionMetaDelete,
        KeyCode::Left => UiCommand::SessionMetaLeft,
        KeyCode::Right => UiCommand::SessionMetaRight,
        KeyCode::Home => UiCommand::SessionMetaHome,
        KeyCode::End => UiCommand::SessionMetaEnd,
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::ALT) => {
            UiCommand::SessionMetaChar(ch)
        }
        _ => UiCommand::None,
    }
}

fn map_search_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::SearchCancel,
            KeyCode::Char('u') | KeyCode::Char('U') => UiCommand::SearchClear,
            KeyCode::Char('w') | KeyCode::Char('W') => UiCommand::SearchDeleteWord,
            KeyCode::Char('a') | KeyCode::Char('A') => UiCommand::SearchHome,
            KeyCode::Char('e') | KeyCode::Char('E') => UiCommand::SearchEnd,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc => UiCommand::SearchCancel,
        KeyCode::Enter => UiCommand::SearchLock,
        KeyCode::Backspace => UiCommand::SearchBackspace,
        KeyCode::Delete => UiCommand::SearchDelete,
        KeyCode::Left => UiCommand::SearchLeft,
        KeyCode::Right => UiCommand::SearchRight,
        KeyCode::Home => UiCommand::SearchHome,
        KeyCode::End => UiCommand::SearchEnd,
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::ALT) => {
            UiCommand::SearchChar(ch)
        }
        _ => UiCommand::None,
    }
}

fn map_launch_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::CancelModal,
            KeyCode::Char('b') | KeyCode::Char('B') => UiCommand::LaunchBack,
            KeyCode::Char('u') | KeyCode::Char('U') => UiCommand::LaunchClearInput,
            KeyCode::Char('w') | KeyCode::Char('W') => UiCommand::LaunchDeleteWord,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc => UiCommand::CancelModal,
        KeyCode::Enter => UiCommand::LaunchConfirm,
        KeyCode::Up => UiCommand::LaunchUp,
        KeyCode::Down => UiCommand::LaunchDown,
        KeyCode::Tab => UiCommand::LaunchTab,
        KeyCode::BackTab => UiCommand::LaunchBack,
        KeyCode::Backspace => UiCommand::LaunchBackspace,
        KeyCode::Char(ch) => UiCommand::LaunchChar(ch),
        _ => UiCommand::None,
    }
}

fn map_handoff_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::CancelModal,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => UiCommand::CancelModal,
        KeyCode::Down | KeyCode::Char('j') => UiCommand::HandoffNext,
        KeyCode::Up | KeyCode::Char('k') => UiCommand::HandoffPrev,
        KeyCode::Char('p') | KeyCode::Char('P') | KeyCode::Char(' ') => {
            UiCommand::HandoffTogglePrompt
        }
        KeyCode::Char('w') | KeyCode::Char('W') | KeyCode::Tab => UiCommand::HandoffTogglePlacement,
        KeyCode::Enter => UiCommand::HandoffConfirm,
        _ => UiCommand::None,
    }
}

fn map_help_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::Quit,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter => {
            UiCommand::CancelModal
        }
        _ => UiCommand::None,
    }
}
