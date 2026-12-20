use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::debug;

use crate::agents::{builtin_plugin_for, ImageDeliveryStyle};
use crate::config::Config;
use crate::detector::identify::identify_agent_from_processes;
use crate::model::{AgentKind, TrackedPane};
use crate::transport::probe_script::{generate_sentinel, shell_quote};
use crate::transport::HostTransport;

pub const MAX_IMAGE_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_COMPOSER_ATTACHMENTS: usize = 8;

const PASTE_ENTER_DELAY: Duration = Duration::from_millis(50);
const IMAGE_PASTE_DELAY: Duration = Duration::from_millis(300);
const IMAGE_PROMPT_ENTER_DELAY: Duration = Duration::from_millis(200);
const HERMES_IMAGE_CMD_ENTER_DELAY: Duration = Duration::from_millis(150);
const HERMES_IMAGE_POST_ENTER_DELAY: Duration = Duration::from_millis(200);
#[cfg(target_os = "windows")]
const CLIPBOARD_CMD_TIMEOUT: Duration = Duration::from_secs(8);
#[cfg(not(target_os = "windows"))]
const CLIPBOARD_CMD_TIMEOUT: Duration = Duration::from_secs(3);
const SUPPORTED_IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif"];

static BUFFER_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageAttachment {
    pub filename: String,
    pub extension: String,
    pub bytes: Vec<u8>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl ImageAttachment {
    pub fn format_size(&self) -> String {
        let len = self.bytes.len();
        if len < 1024 {
            format!("{len}B")
        } else if len < 1024 * 1024 {
            format!("{}KB", len.div_ceil(1024))
        } else {
            format!("{:.1}MB", (len as f64) / (1024.0 * 1024.0))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardContent {
    Image(ImageAttachment),
    Text(String),
    Empty,
}

#[derive(Debug, Error)]
pub enum ActionError {
    #[error("prompt is empty")]
    EmptyPrompt,
    #[error("invalid image attachment: {0}")]
    InvalidImage(String),
    #[error("invalid choice '{0}': expected 1..=9")]
    InvalidChoice(u8),
    #[error("pane '{pane_id}' was not found on host '{host}'")]
    PaneNotFound { host: String, pane_id: String },
    #[error(
        "pane '{pane_id}' on host '{host}' is no longer running an agent (current command: '{command}')"
    )]
    AgentExitedToShell {
        host: String,
        pane_id: String,
        command: String,
    },
    #[error(
        "session '{session_name}' on host '{host}' contains {non_agent_count} non-agent pane(s); use Kill Pane instead"
    )]
    SessionContainsNonAgentPanes {
        host: String,
        session_name: String,
        non_agent_count: usize,
    },
    #[error(
        "worktree '{path}' has {dirty_count} uncommitted change(s); confirm forced removal to delete it"
    )]
    WorktreeDirty { path: String, dirty_count: usize },
    #[error("worktree cleanup blocked: {0}")]
    WorktreeCleanupBlocked(String),
    #[error("cannot jump to local pane: $TMUX is not set (run atm inside local tmux)")]
    NotInsideTmux,
    #[error("clipboard unavailable: {0}")]
    ClipboardUnavailable(String),
    #[error("tmux action failed: {0}")]
    Transport(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickKey {
    Yes,
    No,
    Choice(u8),
    Up,
    Down,
    Left,
    Right,
    Tab,
    BackTab,
    Space,
    Backspace,
    Enter,
    Escape,
    Interrupt,
}

impl QuickKey {
    pub fn to_tmux_key(self) -> Result<String, ActionError> {
        match self {
            Self::Yes => Ok("y".to_string()),
            Self::No => Ok("n".to_string()),
            Self::Choice(d) if (1..=9).contains(&d) => Ok(d.to_string()),
            Self::Choice(d) => Err(ActionError::InvalidChoice(d)),
            Self::Up => Ok("Up".to_string()),
            Self::Down => Ok("Down".to_string()),
            Self::Left => Ok("Left".to_string()),
            Self::Right => Ok("Right".to_string()),
            Self::Tab => Ok("Tab".to_string()),
            Self::BackTab => Ok("BTab".to_string()),
            Self::Space => Ok("Space".to_string()),
            Self::Backspace => Ok("BSpace".to_string()),
            Self::Enter => Ok("Enter".to_string()),
            Self::Escape => Ok("Escape".to_string()),
            Self::Interrupt => Ok("C-c".to_string()),
        }
    }

    pub fn display_label(self) -> String {
        match self {
            Self::Yes => "y".to_string(),
            Self::No => "n".to_string(),
            Self::Choice(d) => d.to_string(),
            Self::Up => "Up".to_string(),
            Self::Down => "Down".to_string(),
            Self::Left => "Left".to_string(),
            Self::Right => "Right".to_string(),
            Self::Tab => "Tab".to_string(),
            Self::BackTab => "Shift+Tab".to_string(),
            Self::Space => "Space".to_string(),
            Self::Backspace => "Backspace".to_string(),
            Self::Enter => "Enter".to_string(),
            Self::Escape => "Escape".to_string(),
            Self::Interrupt => "Ctrl+C".to_string(),
        }
    }

    /// Navigation and toggle keys keep Quick Action open so the user can step
    /// through interactive TUI dialogs (such as arrow-key approval buttons or
    /// multi-select prompts) while watching the live preview update, then press
    /// `Enter` to confirm.
    pub fn keeps_modal_open(self) -> bool {
        matches!(
            self,
            Self::Up
                | Self::Down
                | Self::Left
                | Self::Right
                | Self::Tab
                | Self::BackTab
                | Self::Space
                | Self::Backspace
        )
    }
}

/// Sanitizes prompt text for safe bracketed paste into tmux.
///
/// Normalizes CRLF and bare CR line endings to LF and strips all C0/C1 control
/// characters except `\n` and `\t` so pasted content cannot prematurely
/// terminate bracketed paste (`\x1b[201~`, `\u{009b}201~`) or inject terminal
/// control sequences.
pub fn sanitize_prompt_for_paste(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    normalized
        .chars()
        .filter(|&ch| ch == '\n' || ch == '\t' || !ch.is_control())
        .collect()
}

/// Runs a fresh targeted probe on `pane_id` and confirms it still runs a known
/// coding agent before any keystrokes or prompts are delivered.
pub async fn verify_pane_is_agent(
    transport: &dyn HostTransport,
    pane_id: &str,
    config: &Config,
) -> Result<AgentKind, ActionError> {
    let probe = transport
        .probe(&[pane_id.to_string()], None)
        .await
        .map_err(|err| ActionError::Transport(err.to_string()))?;

    let Some(pane) = probe.panes.iter().find(|p| p.pane_id == pane_id) else {
        return Err(ActionError::PaneNotFound {
            host: transport.host_name().to_string(),
            pane_id: pane_id.to_string(),
        });
    };

    identify_agent_from_processes(pane, &config.custom_agents).ok_or_else(|| {
        ActionError::AgentExitedToShell {
            host: transport.host_name().to_string(),
            pane_id: pane_id.to_string(),
            command: pane.pane_current_command.clone(),
        }
    })
}

/// Sends a single quick-interact keystroke after verifying the pane still hosts
/// a coding agent.
pub async fn send_quick_key(
    transport: &dyn HostTransport,
    pane_id: &str,
    key: QuickKey,
    config: &Config,
) -> Result<AgentKind, ActionError> {
    let key_str = key.to_tmux_key()?;
    let agent = verify_pane_is_agent(transport, pane_id, config).await?;

    transport
        .exec_tmux(&["send-keys", "-t", pane_id, &key_str], None)
        .await
        .map_err(|err| ActionError::Transport(err.to_string()))?;

    Ok(agent)
}

/// Safely delivers a potentially multi-line prompt to an agent pane via a
/// unique named tmux buffer, bracketed paste (`-p`), auto-deletion (`-d`), and
/// a trailing `Enter`.
pub async fn send_prompt(
    transport: &dyn HostTransport,
    pane_id: &str,
    text: &str,
    config: &Config,
) -> Result<AgentKind, ActionError> {
    send_prompt_with_attachments(transport, pane_id, text, &[], config).await
}

/// Safely delivers a prompt with optional image attachments across all 6 coding agents.
///
/// Images are uploaded via `HostTransport::upload_file` to `/tmp/atm-uploads/...` so
/// local and remote SSH targets share the same delivery path.
pub async fn send_prompt_with_attachments(
    transport: &dyn HostTransport,
    pane_id: &str,
    text: &str,
    attachments: &[ImageAttachment],
    config: &Config,
) -> Result<AgentKind, ActionError> {
    let sanitized = sanitize_prompt_for_paste(text);
    if sanitized.trim().is_empty() && attachments.is_empty() {
        return Err(ActionError::EmptyPrompt);
    }

    let mut validated_exts = Vec::with_capacity(attachments.len());
    for att in attachments {
        if att.bytes.is_empty() {
            return Err(ActionError::InvalidImage(format!(
                "attachment '{}' is empty",
                att.filename
            )));
        }
        if att.bytes.len() > MAX_IMAGE_ATTACHMENT_BYTES {
            return Err(ActionError::InvalidImage(format!(
                "attachment '{}' exceeds {} MiB limit",
                att.filename,
                MAX_IMAGE_ATTACHMENT_BYTES / (1024 * 1024)
            )));
        }
        let ext = att.extension.trim().to_ascii_lowercase();
        if !SUPPORTED_IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            return Err(ActionError::InvalidImage(format!(
                "unsupported image extension '{}'",
                att.extension
            )));
        }
        validated_exts.push(ext);
    }

    let agent = verify_pane_is_agent(transport, pane_id, config).await?;

    if attachments.is_empty() {
        bracketed_paste_to_pane(transport, pane_id, sanitized.as_bytes()).await?;
        tokio::time::sleep(PASTE_ENTER_DELAY).await;
        transport
            .exec_tmux(&["send-keys", "-t", pane_id, "Enter"], None)
            .await
            .map_err(|err| ActionError::Transport(err.to_string()))?;
        return Ok(agent);
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let pid = std::process::id();

    let mut staged_paths = Vec::with_capacity(attachments.len());
    for (idx, (att, ext)) in attachments.iter().zip(validated_exts.iter()).enumerate() {
        let remote_path = format!("/tmp/atm-uploads/img-{ts}-{pid}-{idx}.{ext}");
        transport
            .upload_file(&remote_path, &att.bytes)
            .await
            .map_err(|err| ActionError::Transport(err.to_string()))?;
        staged_paths.push(remote_path);
    }

    let effective_text = if sanitized.trim().is_empty() {
        if staged_paths.len() > 1 {
            "See attached images.".to_string()
        } else {
            "See attached image.".to_string()
        }
    } else {
        sanitized
    };

    let delivery_style = builtin_plugin_for(&agent)
        .map(|p| p.image_delivery_style())
        .unwrap_or(ImageDeliveryStyle::InlinePaths);

    if delivery_style == ImageDeliveryStyle::MultiImageSlashCommand && staged_paths.len() > 1 {
        for path in &staged_paths {
            let cmd = format!("/image {path}");
            bracketed_paste_to_pane(transport, pane_id, cmd.as_bytes()).await?;
            tokio::time::sleep(HERMES_IMAGE_CMD_ENTER_DELAY).await;
            transport
                .exec_tmux(&["send-keys", "-t", pane_id, "Enter"], None)
                .await
                .map_err(|err| ActionError::Transport(err.to_string()))?;
            tokio::time::sleep(HERMES_IMAGE_POST_ENTER_DELAY).await;
        }
        bracketed_paste_to_pane(transport, pane_id, effective_text.as_bytes()).await?;
        tokio::time::sleep(HERMES_IMAGE_CMD_ENTER_DELAY).await;
        transport
            .exec_tmux(&["send-keys", "-t", pane_id, "Enter"], None)
            .await
            .map_err(|err| ActionError::Transport(err.to_string()))?;
    } else {
        for path in &staged_paths {
            bracketed_paste_to_pane(transport, pane_id, path.as_bytes()).await?;
            tokio::time::sleep(IMAGE_PASTE_DELAY).await;
        }
        let trailing_text = format!(" {effective_text}");
        bracketed_paste_to_pane(transport, pane_id, trailing_text.as_bytes()).await?;
        tokio::time::sleep(IMAGE_PROMPT_ENTER_DELAY).await;
        transport
            .exec_tmux(&["send-keys", "-t", pane_id, "Enter"], None)
            .await
            .map_err(|err| ActionError::Transport(err.to_string()))?;
    }

    Ok(agent)
}

async fn bracketed_paste_to_pane(
    transport: &dyn HostTransport,
    pane_id: &str,
    payload: &[u8],
) -> Result<(), ActionError> {
    let buf_name = unique_buffer_name();

    transport
        .exec_tmux(&["load-buffer", "-b", &buf_name, "-"], Some(payload))
        .await
        .map_err(|err| ActionError::Transport(err.to_string()))?;

    if let Err(err) = transport
        .exec_tmux(
            &["paste-buffer", "-p", "-d", "-b", &buf_name, "-t", pane_id],
            None,
        )
        .await
    {
        let _ = transport
            .exec_tmux(&["delete-buffer", "-b", &buf_name], None)
            .await;
        return Err(ActionError::Transport(err.to_string()));
    }

    Ok(())
}

const MAX_AGENT_NAME_CHARS: usize = 80;
const GRACEFUL_STOP_DELAY: Duration = Duration::from_millis(150);
const POST_KILL_WORKTREE_DELAY: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionLifecycleAction {
    GracefulStop,
    KillPane,
    KillSession,
}

impl SessionLifecycleAction {
    pub const ALL: [Self; 3] = [Self::GracefulStop, Self::KillPane, Self::KillSession];

    pub fn label(self) -> &'static str {
        match self {
            Self::GracefulStop => "Graceful Stop",
            Self::KillPane => "Kill Pane",
            Self::KillSession => "Kill Session",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::GracefulStop => "Send Ctrl+C / Ctrl+D to exit the agent without closing tmux",
            Self::KillPane => "Terminate only this tmux pane (tmux kill-pane)",
            Self::KillSession => "Terminate the entire tmux session (agents-only sessions)",
        }
    }

    pub fn allows_worktree_cleanup(self) -> bool {
        matches!(self, Self::KillPane | Self::KillSession)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorktreeInspection {
    pub is_linked_worktree: bool,
    pub worktree_path: Option<String>,
    pub main_repo_root: Option<String>,
    pub branch: Option<String>,
    pub is_dirty: bool,
    pub dirty_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRemovalRequest {
    pub inspection: WorktreeInspection,
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleOutcome {
    pub agent: AgentKind,
    pub action: SessionLifecycleAction,
    pub removed_worktree: Option<String>,
}

/// Inspects `pane_path` on `transport` to determine whether it belongs to a
/// linked (sibling) git worktree and whether uncommitted changes exist.
///
/// Always uses read-only `git --no-optional-locks` commands so local and SSH
/// hosts share identical non-destructive inspection.
pub async fn inspect_pane_worktree(
    transport: &dyn HostTransport,
    pane_path: &str,
) -> Result<WorktreeInspection, ActionError> {
    let trimmed = pane_path.trim();
    if trimmed.is_empty() {
        return Ok(WorktreeInspection::default());
    }

    let sentinel = generate_sentinel();
    let script = build_inspect_worktree_script(trimmed, &sentinel);
    let stdout = transport
        .exec_shell(&script)
        .await
        .map_err(|err| ActionError::Transport(err.to_string()))?;
    parse_inspect_worktree_output(&stdout, &sentinel)
}

fn build_inspect_worktree_script(pane_path: &str, sentinel: &str) -> String {
    let quoted_path = shell_quote(pane_path);
    format!(
        "printf '%s\\n' '{sentinel}_START'\n\
if cd {quoted_path} 2>/dev/null; then\n\
  TOP=$(git --no-optional-locks rev-parse --show-toplevel 2>/dev/null || true)\n\
  if [ -n \"$TOP\" ]; then\n\
    GIT_DIR_RAW=$(git --no-optional-locks rev-parse --git-dir 2>/dev/null || true)\n\
    COMMON_RAW=$(git --no-optional-locks rev-parse --git-common-dir 2>/dev/null || true)\n\
    GIT_DIR_ABS=$(cd \"$GIT_DIR_RAW\" 2>/dev/null && pwd -P || true)\n\
    COMMON_ABS=$(cd \"$COMMON_RAW\" 2>/dev/null && pwd -P || true)\n\
    TOP_ABS=$(cd \"$TOP\" 2>/dev/null && pwd -P || printf '%s' \"$TOP\")\n\
    MAIN_ROOT=$(cd \"$COMMON_ABS/..\" 2>/dev/null && pwd -P || true)\n\
    BRANCH=$(git --no-optional-locks rev-parse --abbrev-ref HEAD 2>/dev/null || true)\n\
    DIRTY=$(git --no-optional-locks status --porcelain 2>/dev/null | wc -l | tr -d '[:space:]')\n\
    if [ -n \"$GIT_DIR_ABS\" ] && [ -n \"$COMMON_ABS\" ] && [ \"$GIT_DIR_ABS\" != \"$COMMON_ABS\" ]; then\n\
      printf 'LINKED\\t1\\n'\n\
    else\n\
      printf 'LINKED\\t0\\n'\n\
    fi\n\
    printf 'WORKTREE\\t%s\\n' \"$TOP_ABS\"\n\
    printf 'MAIN_ROOT\\t%s\\n' \"$MAIN_ROOT\"\n\
    printf 'BRANCH\\t%s\\n' \"$BRANCH\"\n\
    printf 'DIRTY\\t%s\\n' \"${{DIRTY:-0}}\"\n\
  fi\n\
fi\n\
printf '%s\\n' '{sentinel}_END'\n"
    )
}

fn parse_inspect_worktree_output(
    stdout: &str,
    sentinel: &str,
) -> Result<WorktreeInspection, ActionError> {
    let start_marker = format!("{sentinel}_START");
    let end_marker = format!("{sentinel}_END");

    let mut in_block = false;
    let mut saw_end = false;
    let mut info = WorktreeInspection::default();

    for line in stdout.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed == start_marker {
            in_block = true;
            continue;
        }
        if trimmed == end_marker {
            saw_end = true;
            break;
        }
        if !in_block {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('\t') else {
            continue;
        };
        let val = val.trim();
        match key {
            "LINKED" => info.is_linked_worktree = val == "1",
            "WORKTREE" if !val.is_empty() => info.worktree_path = Some(val.to_string()),
            "MAIN_ROOT" if !val.is_empty() => info.main_repo_root = Some(val.to_string()),
            "BRANCH" if !val.is_empty() && val != "HEAD" => info.branch = Some(val.to_string()),
            "DIRTY" => {
                info.dirty_count = val.parse::<usize>().unwrap_or(0);
                info.is_dirty = info.dirty_count > 0;
            }
            _ => {}
        }
    }

    if !in_block || !saw_end {
        return Err(ActionError::Transport(
            "failed to parse worktree inspection output".to_string(),
        ));
    }

    Ok(info)
}

/// Safely removes a linked git worktree via `git worktree remove`.
///
/// Refuses to remove the main checkout and refuses to remove dirty worktrees
/// unless `force` is explicitly `true`.
pub async fn remove_linked_worktree(
    transport: &dyn HostTransport,
    inspection: &WorktreeInspection,
    force: bool,
) -> Result<String, ActionError> {
    if !inspection.is_linked_worktree {
        return Err(ActionError::WorktreeCleanupBlocked(
            "target directory is not a linked git worktree".to_string(),
        ));
    }
    let Some(wt_path) = inspection
        .worktree_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(ActionError::WorktreeCleanupBlocked(
            "missing linked worktree path".to_string(),
        ));
    };
    let Some(main_root) = inspection
        .main_repo_root
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(ActionError::WorktreeCleanupBlocked(
            "missing main repository root".to_string(),
        ));
    };
    if wt_path == main_root {
        return Err(ActionError::WorktreeCleanupBlocked(
            "refusing to remove main repository checkout".to_string(),
        ));
    }

    // Re-check live dirty state right before removal so late edits cannot be lost silently.
    let fresh = inspect_pane_worktree(transport, wt_path).await?;
    if !fresh.is_linked_worktree {
        return Err(ActionError::WorktreeCleanupBlocked(
            "directory is no longer a linked git worktree".to_string(),
        ));
    }
    if fresh.is_dirty && !force {
        return Err(ActionError::WorktreeDirty {
            path: wt_path.to_string(),
            dirty_count: fresh.dirty_count,
        });
    }

    let sentinel = generate_sentinel();
    let force_flag = if force { " --force" } else { "" };
    let script = format!(
        "printf '%s\\n' '{sentinel}_START'\n\
if git -C {main} worktree remove{force_flag} -- {wt} 2>&1; then\n\
  printf 'OK\\n'\n\
else\n\
  printf 'ERR\\n'\n\
fi\n\
printf '%s\\n' '{sentinel}_END'\n",
        main = shell_quote(main_root),
        wt = shell_quote(wt_path),
    );

    let stdout = transport
        .exec_shell(&script)
        .await
        .map_err(|err| ActionError::Transport(err.to_string()))?;

    let start_marker = format!("{sentinel}_START");
    let end_marker = format!("{sentinel}_END");
    let mut in_block = false;
    let mut lines = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed == start_marker {
            in_block = true;
            continue;
        }
        if trimmed == end_marker {
            break;
        }
        if in_block {
            lines.push(trimmed.to_string());
        }
    }

    if lines.last().map(String::as_str) == Some("OK") {
        Ok(wt_path.to_string())
    } else {
        let detail = lines
            .into_iter()
            .filter(|l| l != "ERR")
            .collect::<Vec<_>>()
            .join(" ")
            .trim()
            .to_string();
        Err(ActionError::Transport(if detail.is_empty() {
            format!("git worktree remove failed for '{wt_path}'")
        } else {
            detail
        }))
    }
}

/// Executes a session lifecycle action (`GracefulStop`, `KillPane`, or
/// `KillSession`) after verifying the target pane still runs a coding agent.
///
/// For `KillSession`, refuses if any other pane in the same tmux session is not
/// a verified coding agent.
pub async fn execute_session_lifecycle(
    transport: &dyn HostTransport,
    pane_id: &str,
    session_name: &str,
    action: SessionLifecycleAction,
    remove_worktree: Option<WorktreeRemovalRequest>,
    config: &Config,
) -> Result<LifecycleOutcome, ActionError> {
    let probe = transport
        .probe(&[pane_id.to_string()], None)
        .await
        .map_err(|err| ActionError::Transport(err.to_string()))?;

    let Some(pane) = probe.panes.iter().find(|p| p.pane_id == pane_id) else {
        return Err(ActionError::PaneNotFound {
            host: transport.host_name().to_string(),
            pane_id: pane_id.to_string(),
        });
    };

    let agent = identify_agent_from_processes(pane, &config.custom_agents).ok_or_else(|| {
        ActionError::AgentExitedToShell {
            host: transport.host_name().to_string(),
            pane_id: pane_id.to_string(),
            command: pane.pane_current_command.clone(),
        }
    })?;

    let effective_session = if pane.session_name.trim().is_empty() {
        session_name
    } else {
        pane.session_name.as_str()
    };

    if action == SessionLifecycleAction::KillSession {
        let non_agent_count = probe
            .panes
            .iter()
            .filter(|p| p.session_name == effective_session && p.pane_id != pane_id)
            .filter(|p| identify_agent_from_processes(p, &config.custom_agents).is_none())
            .count();
        if non_agent_count > 0 {
            return Err(ActionError::SessionContainsNonAgentPanes {
                host: transport.host_name().to_string(),
                session_name: effective_session.to_string(),
                non_agent_count,
            });
        }
    }

    match action {
        SessionLifecycleAction::GracefulStop => {
            transport
                .exec_tmux(&["send-keys", "-t", pane_id, "C-c"], None)
                .await
                .map_err(|err| ActionError::Transport(err.to_string()))?;
            tokio::time::sleep(GRACEFUL_STOP_DELAY).await;
            if verify_pane_is_agent(transport, pane_id, config)
                .await
                .is_ok()
            {
                let _ = transport
                    .exec_tmux(&["send-keys", "-t", pane_id, "C-d"], None)
                    .await;
            }
        }
        SessionLifecycleAction::KillPane => {
            transport
                .exec_tmux(&["kill-pane", "-t", pane_id], None)
                .await
                .map_err(|err| ActionError::Transport(err.to_string()))?;
        }
        SessionLifecycleAction::KillSession => {
            transport
                .exec_tmux(&["kill-session", "-t", effective_session], None)
                .await
                .map_err(|err| ActionError::Transport(err.to_string()))?;
        }
    }

    let mut removed_worktree = None;
    if action.allows_worktree_cleanup() {
        if let Some(req) = remove_worktree {
            tokio::time::sleep(POST_KILL_WORKTREE_DELAY).await;
            let removed = remove_linked_worktree(transport, &req.inspection, req.force).await?;
            removed_worktree = Some(removed);
        }
    }

    Ok(LifecycleOutcome {
        agent,
        action,
        removed_worktree,
    })
}

/// Sanitizes a user-supplied agent display / tmux window name by stripping control
/// characters, collapsing whitespace runs to single spaces, trimming, and capping length.
pub fn sanitize_agent_name(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(MAX_AGENT_NAME_CHARS));
    let mut last_was_space = true;
    for ch in raw.chars() {
        if ch == '\r' || ch == '\n' || ch == '\t' || ch == ' ' {
            if !last_was_space {
                cleaned.push(' ');
                last_was_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        cleaned.push(ch);
        last_was_space = false;
        if cleaned.chars().count() >= MAX_AGENT_NAME_CHARS {
            break;
        }
    }
    cleaned.trim_end().to_string()
}

/// Renames an agent pane by updating both `@atm_name` on the tmux pane and the
/// containing tmux window title (`rename-window`).
///
/// Passing an empty/whitespace name clears `@atm_name` and re-enables tmux
/// `automatic-rename` on the window.
pub async fn rename_agent_pane(
    transport: &dyn HostTransport,
    pane_id: &str,
    new_name: &str,
) -> Result<Option<String>, ActionError> {
    let sanitized = sanitize_agent_name(new_name);
    if sanitized.is_empty() {
        transport
            .exec_tmux(&["set-option", "-pu", "-t", pane_id, "@atm_name"], None)
            .await
            .map_err(|err| ActionError::Transport(err.to_string()))?;
        let _ = transport
            .exec_tmux(
                &["set-window-option", "-t", pane_id, "automatic-rename", "on"],
                None,
            )
            .await;
        Ok(None)
    } else {
        transport
            .exec_tmux(
                &["set-option", "-p", "-t", pane_id, "@atm_name", &sanitized],
                None,
            )
            .await
            .map_err(|err| ActionError::Transport(err.to_string()))?;
        transport
            .exec_tmux(&["rename-window", "-t", pane_id, &sanitized], None)
            .await
            .map_err(|err| ActionError::Transport(err.to_string()))?;
        Ok(Some(sanitized))
    }
}

/// Switches the active local tmux client to the target session, window, and pane.
///
/// Only runs when `$TMUX` is set and never runs `attach-session` or any layout-
/// mutating command.
pub async fn jump_to_local_pane(
    session_name: &str,
    window_index: u32,
    pane_id: &str,
) -> Result<(), ActionError> {
    let in_tmux = std::env::var("TMUX")
        .ok()
        .is_some_and(|val| !val.trim().is_empty());
    if !in_tmux {
        return Err(ActionError::NotInsideTmux);
    }

    // Switching client can return non-zero if already attached to the same session.
    if let Err(err) = run_local_tmux(&["switch-client", "-t", session_name]).await {
        debug!(session = %session_name, error = %err, "switch-client returned non-zero");
    }

    let window_target = format!("{session_name}:{window_index}");
    run_local_tmux(&["select-window", "-t", &window_target]).await?;
    run_local_tmux(&["select-pane", "-t", pane_id]).await?;

    Ok(())
}

/// Formats a pane locator and non-destructive navigation hint suitable for
/// copying to the clipboard.
pub fn format_pane_locator(pane: &TrackedPane, ssh_target: Option<&str>) -> String {
    let session = &pane.raw.session_name;
    let window = pane.raw.window_index;
    let pane_id = &pane.raw.pane_id;
    let session_window = format!("{session}:{window}");

    let quoted_session = shell_quote(session);
    let quoted_session_window = shell_quote(&session_window);
    let quoted_pane = shell_quote(pane_id);

    match ssh_target.map(str::trim).filter(|s| !s.is_empty()) {
        Some(target) => {
            let remote_cmd = format!(
                "tmux select-window -t {quoted_session_window} \\; select-pane -t {quoted_pane} \\; attach-session -t {quoted_session}"
            );
            format!(
                "ssh -t -- {} {}",
                shell_quote(target),
                shell_quote(&remote_cmd)
            )
        }
        None => format!(
            "tmux switch-client -t {quoted_session} \\; select-window -t {quoted_session_window} \\; select-pane -t {quoted_pane}"
        ),
    }
}

/// Copies `text` to the system clipboard using platform utilities
/// (`pbcopy`, `clip.exe`, `wl-copy`, `xclip`, or `xsel`).
pub async fn copy_to_clipboard(text: &str) -> Result<(), ActionError> {
    #[cfg(target_os = "macos")]
    {
        if pipe_to_command("pbcopy", &[], text.as_bytes())
            .await
            .is_ok()
        {
            return Ok(());
        }
    }

    #[cfg(target_os = "windows")]
    {
        if pipe_to_command("clip.exe", &[], text.as_bytes())
            .await
            .is_ok()
        {
            return Ok(());
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let candidates: &[(&str, &[&str])] = &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ];
        for (bin, args) in candidates {
            if pipe_to_command(bin, args, text.as_bytes()).await.is_ok() {
                return Ok(());
            }
        }
    }

    Err(ActionError::ClipboardUnavailable(
        "no clipboard utility succeeded (pbcopy/clip.exe/wl-copy/xclip/xsel)".to_string(),
    ))
}

/// Reads UTF-8 text from the system clipboard using platform utilities
/// (`pbpaste`, PowerShell `Get-Clipboard`, `wl-paste`, `xclip`, or `xsel`).
pub async fn read_from_clipboard() -> Result<String, ActionError> {
    #[cfg(target_os = "macos")]
    {
        if let Ok(text) = read_from_command("pbpaste", &[]).await {
            return Ok(text);
        }
    }

    #[cfg(target_os = "windows")]
    {
        let args = [
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; $t=Get-Clipboard -Raw -ErrorAction SilentlyContinue; if ($null -ne $t) { [Console]::Out.Write($t) }",
        ];
        if let Ok(text) = read_from_command("powershell.exe", &args).await {
            return Ok(text);
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let candidates: &[(&str, &[&str])] = &[
            ("wl-paste", &["--no-newline"]),
            ("xclip", &["-o", "-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--output"]),
        ];
        for (bin, args) in candidates {
            if let Ok(text) = read_from_command(bin, args).await {
                return Ok(text);
            }
        }
    }

    Err(ActionError::ClipboardUnavailable(
        "no clipboard reader succeeded (pbpaste/powershell/wl-paste/xclip/xsel)".to_string(),
    ))
}

/// Reads an image attachment or text from the system clipboard.
///
/// Checks image formats first so screenshots and copied images attach directly,
/// falling back to plain text clipboard reads when no image is present.
pub async fn read_clipboard_content() -> Result<ClipboardContent, ActionError> {
    #[cfg(target_os = "macos")]
    {
        if let Some(content) = read_macos_clipboard_image().await? {
            return Ok(content);
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(content) = read_windows_clipboard_content().await? {
            return Ok(content);
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(content) = read_linux_clipboard_image().await? {
            return Ok(content);
        }
    }

    let text = read_from_clipboard().await?;
    if text.is_empty() {
        Ok(ClipboardContent::Empty)
    } else {
        Ok(ClipboardContent::Text(text))
    }
}

/// Parses PNG IHDR width and height directly from raw PNG bytes.
pub fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[0..8] != PNG_SIGNATURE || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// Attempts to interpret a pasted or dropped string as a local image file path.
///
/// Handles bare paths, single/double-quoted paths, `file://` URLs with percent-encoding,
/// and POSIX backslash-escaped spaces. Returns `Ok(None)` for ordinary text or non-image paths.
pub fn try_load_image_from_pasted_path(
    pasted: &str,
) -> Result<Option<ImageAttachment>, ActionError> {
    let trimmed = pasted.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') {
        return Ok(None);
    }

    let (unquoted, was_quoted) = strip_matching_quotes(trimmed);
    if unquoted.is_empty() {
        return Ok(None);
    }

    let resolved_path = if unquoted.starts_with("file://") {
        let Some(decoded) = decode_file_url(unquoted) else {
            return Ok(None);
        };
        PathBuf::from(decoded)
    } else {
        let expanded = expand_tilde(unquoted);
        if expanded.is_file() {
            expanded
        } else if !was_quoted && unquoted.contains('\\') {
            let unescaped = unescape_posix_path(unquoted);
            expand_tilde(&unescaped)
        } else {
            expanded
        }
    };

    let Some(ext) = resolved_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
    else {
        return Ok(None);
    };
    if !SUPPORTED_IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        return Ok(None);
    }

    let Ok(meta) = fs::metadata(&resolved_path) else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }

    let len = meta.len();
    if len == 0 {
        return Err(ActionError::InvalidImage(format!(
            "image file '{}' is empty",
            resolved_path.display()
        )));
    }
    if len > MAX_IMAGE_ATTACHMENT_BYTES as u64 {
        return Err(ActionError::InvalidImage(format!(
            "image file '{}' exceeds {} MiB limit",
            resolved_path.display(),
            MAX_IMAGE_ATTACHMENT_BYTES / (1024 * 1024)
        )));
    }

    let bytes = fs::read(&resolved_path).map_err(|err| {
        ActionError::InvalidImage(format!(
            "failed to read '{}': {err}",
            resolved_path.display()
        ))
    })?;
    if bytes.is_empty() {
        return Err(ActionError::InvalidImage(format!(
            "image file '{}' is empty",
            resolved_path.display()
        )));
    }
    if bytes.len() > MAX_IMAGE_ATTACHMENT_BYTES {
        return Err(ActionError::InvalidImage(format!(
            "image file '{}' exceeds {} MiB limit",
            resolved_path.display(),
            MAX_IMAGE_ATTACHMENT_BYTES / (1024 * 1024)
        )));
    }

    let (width, height) = if ext == "png" {
        match parse_png_dimensions(&bytes) {
            Some((w, h)) => (Some(w), Some(h)),
            None => (None, None),
        }
    } else {
        (None, None)
    };

    let filename = resolved_path
        .file_name()
        .and_then(|s| s.to_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("image.{ext}"));

    Ok(Some(ImageAttachment {
        filename,
        extension: ext,
        bytes,
        width,
        height,
    }))
}

#[cfg(target_os = "macos")]
async fn read_macos_clipboard_image() -> Result<Option<ClipboardContent>, ActionError> {
    const JXA_SCRIPT: &str = r#"
ObjC.import('AppKit');
const pb = $.NSPasteboard.generalPasteboard;
if (!pb || pb.isNil()) {
  'NONE';
} else {
  const png = pb.dataForType('public.png');
  if (png && !png.isNil()) {
    'PNG:' + ObjC.unwrap(png.base64EncodedStringWithOptions(0));
  } else {
    const tiff = pb.dataForType('public.tiff');
    if (tiff && !tiff.isNil()) {
      const rep = $.NSBitmapImageRep.imageRepWithData(tiff);
      const converted = rep && !rep.isNil()
        ? rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $())
        : null;
      if (converted && !converted.isNil()) {
        'PNG:' + ObjC.unwrap(converted.base64EncodedStringWithOptions(0));
      } else {
        'NONE';
      }
    } else {
      const fileUrl = pb.stringForType('public.file-url');
      if (fileUrl && !fileUrl.isNil()) {
        const nsurl = $.NSURL.URLWithString(fileUrl);
        const resolved = nsurl && !nsurl.isNil() ? nsurl.filePathURL : null;
        const path = resolved && !resolved.isNil() ? resolved.path : null;
        if (path && !path.isNil()) {
          'FILE:' + ObjC.unwrap(path);
        } else {
          'FILE:' + ObjC.unwrap(fileUrl);
        }
      } else {
        'NONE';
      }
    }
  }
}
"#;

    let Ok(output) = read_from_command("osascript", &["-l", "JavaScript", "-e", JXA_SCRIPT]).await
    else {
        return Ok(None);
    };

    let trimmed = output.trim();
    if let Some(b64) = trimmed.strip_prefix("PNG:") {
        let bytes = base64_decode(b64)?;
        if bytes.is_empty() {
            return Ok(None);
        }
        if bytes.len() > MAX_IMAGE_ATTACHMENT_BYTES {
            return Err(ActionError::InvalidImage(format!(
                "clipboard image exceeds {} MiB limit",
                MAX_IMAGE_ATTACHMENT_BYTES / (1024 * 1024)
            )));
        }
        let (width, height) = match parse_png_dimensions(&bytes) {
            Some((w, h)) => (Some(w), Some(h)),
            None => (None, None),
        };
        return Ok(Some(ClipboardContent::Image(ImageAttachment {
            filename: "clipboard.png".to_string(),
            extension: "png".to_string(),
            bytes,
            width,
            height,
        })));
    }

    if let Some(path_str) = trimmed.strip_prefix("FILE:") {
        if let Some(img) = try_load_image_from_pasted_path(path_str)? {
            return Ok(Some(ClipboardContent::Image(img)));
        }
    }

    Ok(None)
}

#[cfg(target_os = "windows")]
async fn read_windows_clipboard_content() -> Result<Option<ClipboardContent>, ActionError> {
    // Use single quotes only on one line so Windows CreateProcessW quoting
    // cannot strip double quotes inside `powershell.exe -Command`.
    let script = concat!(
        "[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; ",
        "try { ",
        "Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop; ",
        "Add-Type -AssemblyName System.Drawing -ErrorAction Stop; ",
        "$img=[System.Windows.Forms.Clipboard]::GetImage(); ",
        "if ($null -ne $img) { ",
        "$ms=New-Object System.IO.MemoryStream; ",
        "$img.Save($ms,[System.Drawing.Imaging.ImageFormat]::Png); ",
        "[Console]::Out.Write('IMG:'+[Convert]::ToBase64String($ms.ToArray())); ",
        "exit 0 } ",
        "} catch {} ",
        "$txt=Get-Clipboard -Raw -ErrorAction SilentlyContinue; ",
        "if ($null -ne $txt -and $txt.Length -gt 0) { ",
        "[Console]::Out.Write('TXT:'+$txt) ",
        "} else { ",
        "[Console]::Out.Write('EMPTY:') ",
        "}"
    );

    let raw = read_from_command(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-STA", "-Command", script],
    )
    .await?;

    if let Some(b64) = raw.strip_prefix("IMG:") {
        let bytes = base64_decode(b64.trim())?;
        if bytes.is_empty() {
            return Ok(Some(ClipboardContent::Empty));
        }
        if bytes.len() > MAX_IMAGE_ATTACHMENT_BYTES {
            return Err(ActionError::InvalidImage(format!(
                "clipboard image exceeds {} MiB limit",
                MAX_IMAGE_ATTACHMENT_BYTES / (1024 * 1024)
            )));
        }
        let (width, height) = match parse_png_dimensions(&bytes) {
            Some((w, h)) => (Some(w), Some(h)),
            None => (None, None),
        };
        return Ok(Some(ClipboardContent::Image(ImageAttachment {
            filename: "clipboard.png".to_string(),
            extension: "png".to_string(),
            bytes,
            width,
            height,
        })));
    }

    if let Some(txt) = raw.strip_prefix("TXT:") {
        return Ok(Some(ClipboardContent::Text(txt.to_string())));
    }

    Ok(Some(ClipboardContent::Empty))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
async fn read_linux_clipboard_image() -> Result<Option<ClipboardContent>, ActionError> {
    let candidates: Vec<(&str, &[&str])> = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        vec![
            ("wl-paste", &["--type", "image/png"]),
            (
                "xclip",
                &["-selection", "clipboard", "-t", "image/png", "-o"],
            ),
        ]
    } else {
        vec![
            (
                "xclip",
                &["-selection", "clipboard", "-t", "image/png", "-o"],
            ),
            ("wl-paste", &["--type", "image/png"]),
        ]
    };

    for (bin, args) in candidates {
        if let Ok(bytes) = read_bytes_from_command(bin, args).await {
            if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
                if bytes.len() > MAX_IMAGE_ATTACHMENT_BYTES {
                    return Err(ActionError::InvalidImage(format!(
                        "clipboard image exceeds {} MiB limit",
                        MAX_IMAGE_ATTACHMENT_BYTES / (1024 * 1024)
                    )));
                }
                let (width, height) = match parse_png_dimensions(&bytes) {
                    Some((w, h)) => (Some(w), Some(h)),
                    None => (None, None),
                };
                return Ok(Some(ClipboardContent::Image(ImageAttachment {
                    filename: "clipboard.png".to_string(),
                    extension: "png".to_string(),
                    bytes,
                    width,
                    height,
                })));
            }
        }
    }

    Ok(None)
}

/// Encodes `text` as an OSC 52 clipboard escape sequence for terminal fallback.
pub fn osc52_clipboard_sequence(text: &str) -> String {
    let encoded = base64_encode(text.as_bytes());
    format!("\x1b]52;c;{encoded}\x07")
}

fn unique_buffer_name() -> String {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = BUFFER_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("atm_{pid}_{nanos}_{seq}")
}

fn strip_matching_quotes(input: &str) -> (&str, bool) {
    let bytes = input.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
            || (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"'))
    {
        (&input[1..input.len() - 1], true)
    } else {
        (input, false)
    }
}

fn decode_file_url(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("file://localhost")
        .or_else(|| url.strip_prefix("file://"))?;
    let is_windows_drive =
        rest.len() >= 2 && rest.as_bytes()[0].is_ascii_alphabetic() && rest.as_bytes()[1] == b':';
    if !rest.starts_with('/') && !is_windows_drive {
        return None;
    }

    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).ok()?;
    #[cfg(windows)]
    {
        let db = decoded.as_bytes();
        if db.len() >= 3 && db[0] == b'/' && db[1].is_ascii_alphabetic() && db[2] == b':' {
            return Some(decoded[1..].to_string());
        }
    }
    Some(decoded)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn unescape_posix_path(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn expand_tilde(input: &str) -> PathBuf {
    if let Some(rest) = input.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    Path::new(input).to_path_buf()
}

async fn run_local_tmux(args: &[&str]) -> Result<(), ActionError> {
    let output = Command::new("tmux")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|err| ActionError::Transport(format!("failed to run tmux {:?}: {err}", args)))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(ActionError::Transport(format!(
            "tmux {:?} exited with {}: {}",
            args,
            output.status,
            stderr.trim()
        )));
    }

    Ok(())
}

async fn pipe_to_command(bin: &str, args: &[&str], data: &[u8]) -> Result<(), ActionError> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| ActionError::ClipboardUnavailable(format!("{bin}: {err}")))?;

    let io_future = async {
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(data)
                .await
                .map_err(|err| ActionError::ClipboardUnavailable(format!("{bin} stdin: {err}")))?;
            let _ = stdin.shutdown().await;
        }

        let status = child
            .wait()
            .await
            .map_err(|err| ActionError::ClipboardUnavailable(format!("{bin} wait: {err}")))?;

        if !status.success() {
            return Err(ActionError::ClipboardUnavailable(format!(
                "{bin} exited with {status}"
            )));
        }

        Ok(())
    };

    tokio::time::timeout(CLIPBOARD_CMD_TIMEOUT, io_future)
        .await
        .map_err(|_| ActionError::ClipboardUnavailable(format!("{bin} timed out")))?
}

async fn read_from_command(bin: &str, args: &[&str]) -> Result<String, ActionError> {
    let bytes = read_bytes_from_command(bin, args).await?;
    String::from_utf8(bytes)
        .map_err(|err| ActionError::ClipboardUnavailable(format!("{bin} invalid utf-8: {err}")))
}

async fn read_bytes_from_command(bin: &str, args: &[&str]) -> Result<Vec<u8>, ActionError> {
    let child = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| ActionError::ClipboardUnavailable(format!("{bin}: {err}")))?;

    let output = tokio::time::timeout(CLIPBOARD_CMD_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| ActionError::ClipboardUnavailable(format!("{bin} timed out")))?
        .map_err(|err| ActionError::ClipboardUnavailable(format!("{bin} wait: {err}")))?;

    if !output.status.success() {
        return Err(ActionError::ClipboardUnavailable(format!(
            "{bin} exited with {}",
            output.status
        )));
    }

    Ok(output.stdout)
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);

    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }

    out
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn base64_decode(input: &str) -> Result<Vec<u8>, ActionError> {
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if !cleaned.len().is_multiple_of(4) {
        return Err(ActionError::InvalidImage(
            "clipboard base64 payload has invalid length".to_string(),
        ));
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for chunk in cleaned.as_chunks::<4>().0 {
        let v0 = b64_val(chunk[0])?;
        let v1 = b64_val(chunk[1])?;
        out.push((v0 << 2) | (v1 >> 4));

        if chunk[2] != b'=' {
            let v2 = b64_val(chunk[2])?;
            out.push(((v1 & 0x0F) << 4) | (v2 >> 2));
            if chunk[3] != b'=' {
                let v3 = b64_val(chunk[3])?;
                out.push(((v2 & 0x03) << 6) | v3);
            }
        } else if chunk[3] != b'=' {
            return Err(ActionError::InvalidImage(
                "clipboard base64 payload has malformed padding".to_string(),
            ));
        }
    }
    Ok(out)
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn b64_val(byte: u8) -> Result<u8, ActionError> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(ActionError::InvalidImage(format!(
            "invalid base64 byte: 0x{byte:02x}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_key_validates_choice_bounds() {
        assert_eq!(QuickKey::Choice(1).to_tmux_key().unwrap(), "1");
        assert_eq!(QuickKey::Choice(9).to_tmux_key().unwrap(), "9");
        assert!(QuickKey::Choice(0).to_tmux_key().is_err());
        assert!(QuickKey::Choice(10).to_tmux_key().is_err());
        assert_eq!(QuickKey::Interrupt.to_tmux_key().unwrap(), "C-c");
    }

    #[test]
    fn base64_encodes_osc52_payload() {
        assert_eq!(osc52_clipboard_sequence("hi"), "\x1b]52;c;aGk=\x07");
        assert_eq!(osc52_clipboard_sequence("abc"), "\x1b]52;c;YWJj\x07");
    }

    #[test]
    fn base64_decodes_valid_and_rejects_invalid_payloads() {
        assert_eq!(base64_decode("aGk=\n").unwrap(), b"hi");
        assert_eq!(base64_decode("YWJj").unwrap(), b"abc");
        assert_eq!(base64_decode("  ").unwrap(), b"");
        assert!(base64_decode("abc").is_err());
        assert!(base64_decode("ab=c").is_err());
        assert!(base64_decode("ab!d").is_err());
    }
}
