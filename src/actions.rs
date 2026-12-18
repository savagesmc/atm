use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::debug;

use crate::config::Config;
use crate::detector::identify::identify_agent_from_processes;
use crate::model::{AgentKind, TrackedPane};
use crate::transport::probe_script::shell_quote;
use crate::transport::HostTransport;

const PASTE_ENTER_DELAY: Duration = Duration::from_millis(50);
const CLIPBOARD_CMD_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Error)]
pub enum ActionError {
    #[error("prompt is empty")]
    EmptyPrompt,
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
            Self::Enter => "Enter".to_string(),
            Self::Escape => "Escape".to_string(),
            Self::Interrupt => "Ctrl+C".to_string(),
        }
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
    if text.trim().is_empty() {
        return Err(ActionError::EmptyPrompt);
    }

    let sanitized = sanitize_prompt_for_paste(text);
    if sanitized.trim().is_empty() {
        return Err(ActionError::EmptyPrompt);
    }

    let agent = verify_pane_is_agent(transport, pane_id, config).await?;
    let buf_name = unique_buffer_name();

    transport
        .exec_tmux(
            &["load-buffer", "-b", &buf_name, "-"],
            Some(sanitized.as_bytes()),
        )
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

    tokio::time::sleep(PASTE_ENTER_DELAY).await;

    transport
        .exec_tmux(&["send-keys", "-t", pane_id, "Enter"], None)
        .await
        .map_err(|err| ActionError::Transport(err.to_string()))?;

    Ok(agent)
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

/// Copies `text` to the system clipboard using platform utilities (`pbcopy`,
/// `wl-copy`, `xclip`, or `xsel`).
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

    #[cfg(not(target_os = "macos"))]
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
        "no clipboard utility succeeded (pbcopy/wl-copy/xclip/xsel)".to_string(),
    ))
}

/// Reads UTF-8 text from the system clipboard using platform utilities
/// (`pbpaste`, `wl-paste`, `xclip`, or `xsel`).
pub async fn read_from_clipboard() -> Result<String, ActionError> {
    #[cfg(target_os = "macos")]
    {
        if let Ok(text) = read_from_command("pbpaste", &[]).await {
            return Ok(text);
        }
    }

    #[cfg(not(target_os = "macos"))]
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
        "no clipboard reader succeeded (pbpaste/wl-paste/xclip/xsel)".to_string(),
    ))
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
    format!("atm_{pid}_{nanos}")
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

    String::from_utf8(output.stdout)
        .map_err(|err| ActionError::ClipboardUnavailable(format!("{bin} invalid utf-8: {err}")))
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
}
