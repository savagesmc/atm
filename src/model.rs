use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PaneKey {
    pub host: String,
    pub pane_id: String,
}

impl PaneKey {
    pub fn new(host: impl Into<String>, pane_id: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            pane_id: pane_id.into(),
        }
    }
}

impl fmt::Display for PaneKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.pane_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Claude,
    Codex,
    OpenCode,
    Pi,
    Hermes,
    Agy,
    Custom(String),
}

impl AgentKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
            Self::Hermes => "hermes",
            Self::Agy => "agy",
            Self::Custom(name) => name.as_str(),
        }
    }

    pub fn short_label(&self) -> &str {
        match self {
            Self::Claude => "cld",
            Self::Codex => "cdx",
            Self::OpenCode => "opc",
            Self::Pi => "pi",
            Self::Hermes => "hrm",
            Self::Agy => "agy",
            Self::Custom(name) => name.as_str(),
        }
    }

    pub fn from_hint(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "claude" | "claude-code" | "claude_code" => Some(Self::Claude),
            "codex" | "codex-cli" | "codex_cli" => Some(Self::Codex),
            "opencode" | "open-code" | "open_code" => Some(Self::OpenCode),
            "pi" | "pi-coding-agent" | "pi_coding_agent" => Some(Self::Pi),
            "hermes" | "hermes-agent" | "hermes_cli" => Some(Self::Hermes),
            "agy" | "antigravity" | "antigravity-cli" => Some(Self::Agy),
            _ => Some(Self::Custom(trimmed.to_string())),
        }
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WaitKind {
    Permission,
    Question,
    Auth,
    Input,
}

impl WaitKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Auth => "auth",
            Self::Input => "input",
        }
    }
}

impl fmt::Display for WaitKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum AgentState {
    Waiting {
        kind: WaitKind,
        detail: Option<String>,
    },
    Error {
        detail: Option<String>,
    },
    Done {
        detail: Option<String>,
    },
    Working {
        detail: Option<String>,
    },
    Idle,
}

impl AgentState {
    pub fn urgency_rank(&self) -> u8 {
        match self {
            Self::Waiting { .. } => 0,
            Self::Error { .. } => 1,
            Self::Done { .. } => 2,
            Self::Working { .. } => 3,
            Self::Idle => 4,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Waiting { .. } => "waiting",
            Self::Error { .. } => "error",
            Self::Done { .. } => "done",
            Self::Working { .. } => "working",
            Self::Idle => "idle",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Waiting { detail, .. }
            | Self::Error { detail }
            | Self::Done { detail }
            | Self::Working { detail } => detail.as_deref(),
            Self::Idle => None,
        }
    }

    pub fn is_waiting(&self) -> bool {
        matches!(self, Self::Waiting { .. })
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Self::Error { .. })
    }

    pub fn is_done(&self) -> bool {
        matches!(self, Self::Done { .. })
    }

    pub fn is_working(&self) -> bool {
        matches!(self, Self::Working { .. })
    }

    pub fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }
}

impl fmt::Display for AgentState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Waiting { kind, .. } => write!(f, "waiting({kind})"),
            _ => f.write_str(self.label()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectionSource {
    Osc7501,
    HookOption,
    Osc94,
    Heuristic,
}

impl DetectionSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Osc7501 => "osc7501",
            Self::HookOption => "hook",
            Self::Osc94 => "osc94",
            Self::Heuristic => "heuristic",
        }
    }
}

impl fmt::Display for DetectionSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "message", rename_all = "lowercase")]
pub enum HostHealth {
    Connected,
    Connecting,
    Degraded(String),
    Offline(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmuxVersion {
    pub major: u32,
    pub minor: u32,
    pub raw: String,
}

impl TmuxVersion {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }

        let bytes = trimmed.as_bytes();
        let mut idx = 0;
        while idx < bytes.len() {
            if bytes[idx].is_ascii_digit() {
                let major_start = idx;
                while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                    idx += 1;
                }
                if idx < bytes.len() && bytes[idx] == b'.' {
                    let dot_idx = idx;
                    idx += 1;
                    let minor_start = idx;
                    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                        idx += 1;
                    }
                    if idx > minor_start {
                        let major: u32 = trimmed[major_start..dot_idx].parse().ok()?;
                        let minor: u32 = trimmed[minor_start..idx].parse().ok()?;
                        return Some(Self {
                            major,
                            minor,
                            raw: trimmed.to_string(),
                        });
                    }
                }
            } else {
                idx += 1;
            }
        }
        None
    }

    pub fn supports_osc94(&self) -> bool {
        (self.major, self.minor) >= (3, 7)
    }

    pub fn supports_osc7501(&self) -> bool {
        (self.major, self.minor) >= (3, 9)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RawPane {
    pub session_name: String,
    pub session_attached: bool,
    pub window_index: u32,
    pub window_name: String,
    pub window_bell_flag: bool,
    pub pane_id: String,
    pub pane_index: u32,
    pub pane_pid: u32,
    pub pane_current_command: String,
    pub pane_title: String,
    pub pane_current_path: String,
    pub pane_program_state: Option<String>,
    pub pane_program_name: Option<String>,
    pub pane_program_message: Option<String>,
    pub pane_pb_state: Option<String>,
    pub pane_last_output_time: Option<i64>,
    pub hook_state: Option<String>,
    pub hook_agent: Option<String>,
    pub hook_ts: Option<i64>,
    pub hook_detail: Option<String>,
    pub child_commands: Vec<String>,
    pub captured_ansi: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProbeResult {
    pub host: String,
    pub tmux_version: Option<TmuxVersion>,
    pub panes: Vec<RawPane>,
    pub probed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectionResult {
    pub agent: AgentKind,
    pub state: AgentState,
    pub source: DetectionSource,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedPane {
    pub key: PaneKey,
    pub raw: RawPane,
    pub agent: AgentKind,
    pub state: AgentState,
    pub source: DetectionSource,
    pub reason: String,
    pub state_since: DateTime<Utc>,
    pub unacked_done: bool,
    pub last_seen: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_various_tmux_version_strings() {
        let v1 = TmuxVersion::parse("tmux 3.8a").expect("3.8a");
        assert_eq!((v1.major, v1.minor), (3, 8));
        assert!(v1.supports_osc94());
        assert!(!v1.supports_osc7501());

        let v2 = TmuxVersion::parse("tmux 3.2a").expect("3.2a");
        assert_eq!((v2.major, v2.minor), (3, 2));
        assert!(!v2.supports_osc94());
        assert!(!v2.supports_osc7501());

        let v3 = TmuxVersion::parse("tmux next-3.9").expect("next-3.9");
        assert_eq!((v3.major, v3.minor), (3, 9));
        assert!(v3.supports_osc94());
        assert!(v3.supports_osc7501());

        assert!(TmuxVersion::parse("tmux master").is_none());
        assert!(TmuxVersion::parse("").is_none());
    }
}
