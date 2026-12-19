use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::actions::QuickKey;
use crate::ui::app::InputMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiCommand {
    None,
    Quit,
    SelectNext,
    SelectPrev,
    SelectNextAttention,
    ScrollPreviewUp(u16),
    ScrollPreviewDown(u16),
    SnapPreviewBottom,
    EnterCompose,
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
const PREVIEW_PAGE_STEP: u16 = 12;

/// Pure key event mapper.
///
/// Explicitly never binds `Ctrl+h`, `Ctrl+j`, `Ctrl+k`, or `Ctrl+l` so tmux and
/// Neovim pane navigation keys pass through undisturbed.
pub fn map_key_event(mode: InputMode, key: KeyEvent) -> UiCommand {
    if key.kind == KeyEventKind::Release {
        return UiCommand::None;
    }

    if is_reserved_pane_nav_key(&key) {
        return UiCommand::None;
    }

    match mode {
        InputMode::Browse => map_browse_key(key),
        InputMode::QuickAction => map_quick_action_key(key),
        InputMode::Compose => map_compose_key(key),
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

fn map_browse_key(key: KeyEvent) -> UiCommand {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') | KeyCode::Char('C') => UiCommand::Quit,
            _ => UiCommand::None,
        };
    }

    match key.code {
        KeyCode::Char('q') => UiCommand::Quit,
        KeyCode::Char('j') | KeyCode::Down => UiCommand::SelectNext,
        KeyCode::Char('k') | KeyCode::Up => UiCommand::SelectPrev,
        KeyCode::Tab | KeyCode::Char('n') => UiCommand::SelectNextAttention,
        KeyCode::Char('J') => UiCommand::ScrollPreviewDown(PREVIEW_LINE_STEP),
        KeyCode::PageDown => UiCommand::ScrollPreviewDown(PREVIEW_PAGE_STEP),
        KeyCode::Char('K') => UiCommand::ScrollPreviewUp(PREVIEW_LINE_STEP),
        KeyCode::PageUp => UiCommand::ScrollPreviewUp(PREVIEW_PAGE_STEP),
        KeyCode::Char('G') => UiCommand::SnapPreviewBottom,
        KeyCode::Char('i') => UiCommand::EnterCompose,
        KeyCode::Char('a') => UiCommand::EnterQuickAction,
        KeyCode::Char('N') | KeyCode::Char('+') => UiCommand::EnterLaunch,
        KeyCode::Char('f') => UiCommand::CycleFilter,
        KeyCode::Char('s') => UiCommand::ToggleSort,
        KeyCode::Char('t') => UiCommand::CycleTheme,
        KeyCode::Char('w') => UiCommand::TogglePreviewWrap,
        KeyCode::Char('r') => UiCommand::ForceRefresh,
        KeyCode::Char('g') => UiCommand::JumpLocal,
        KeyCode::Char('c') => UiCommand::CopyLocator,
        KeyCode::Char('[') => UiCommand::ResizeSplitLeft,
        KeyCode::Char(']') => UiCommand::ResizeSplitRight,
        KeyCode::Char('m') => UiCommand::ToggleMouseCapture,
        KeyCode::Char('y') => UiCommand::CopyPreviewSelection,
        KeyCode::Esc => UiCommand::ClearPreviewSelection,
        KeyCode::Char('?') => UiCommand::ToggleHelp,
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
        KeyCode::Esc => UiCommand::CancelModal,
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
