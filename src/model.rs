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
    Gemini,
    Aider,
    AmazonQ,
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
            Self::Gemini => "gemini",
            Self::Aider => "aider",
            Self::AmazonQ => "amazonq",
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
            Self::Gemini => "gem",
            Self::Aider => "aid",
            Self::AmazonQ => "q",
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
            "gemini" | "gemini-cli" | "gemini_cli" => Some(Self::Gemini),
            "aider" | "aider-chat" | "aider_chat" => Some(Self::Aider),
            "amazonq" | "amazon-q" | "amazon_q" | "q" | "q-cli" | "qchat" => Some(Self::AmazonQ),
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_used: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
}

impl TokenUsage {
    pub fn is_empty(&self) -> bool {
        self.context_used.is_none()
            && self.context_limit.is_none()
            && self.context_percent.is_none()
            && self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cache_read_tokens.is_none()
    }

    pub fn effective_context_percent(&self) -> Option<u8> {
        if let Some(pct) = self.context_percent {
            return Some(pct.min(100));
        }
        match (self.context_used, self.context_limit) {
            (Some(used), Some(limit)) if limit > 0 => {
                let pct = ((used as f64 / limit as f64) * 100.0).round();
                Some(pct.clamp(0.0, 100.0) as u8)
            }
            _ => None,
        }
    }

    /// Parses the `@atm_tokens` tmux pane option wire format, e.g.:
    /// `ctx=126000/1100000 pct=12 in=48200 out=9100 cache=347000000`.
    pub fn parse_wire(raw: &str) -> Option<Self> {
        let mut usage = Self::default();
        for token in raw.split_whitespace() {
            let Some((key, val)) = token.split_once('=') else {
                continue;
            };
            let val = val.trim();
            if val.is_empty() {
                continue;
            }
            match key.to_ascii_lowercase().as_str() {
                "ctx" | "context" => {
                    if let Some((used_s, limit_s)) = val.split_once('/') {
                        if let Some(used) = parse_human_token_count(used_s) {
                            usage.context_used = Some(used);
                        }
                        if let Some(limit) = parse_human_token_count(limit_s) {
                            usage.context_limit = Some(limit);
                        }
                    } else if let Some(used) = parse_human_token_count(val) {
                        usage.context_used = Some(used);
                    }
                }
                "max" | "limit" | "ctx_max" | "ctx_limit" => {
                    if let Some(limit) = parse_human_token_count(val) {
                        usage.context_limit = Some(limit);
                    }
                }
                "pct" | "ctx_pct" => {
                    let cleaned = val.trim_end_matches('%');
                    if let Ok(pct) = cleaned.parse::<f64>() {
                        if pct.is_finite() && (0.0..=100.0).contains(&pct) {
                            usage.context_percent = Some(pct.round() as u8);
                        }
                    }
                }
                "in" | "input" => {
                    if let Some(v) = parse_human_token_count(val) {
                        usage.input_tokens = Some(v);
                    }
                }
                "out" | "output" => {
                    if let Some(v) = parse_human_token_count(val) {
                        usage.output_tokens = Some(v);
                    }
                }
                "cache" | "cache_read" => {
                    if let Some(v) = parse_human_token_count(val) {
                        usage.cache_read_tokens = Some(v);
                    }
                }
                _ => {}
            }
        }
        (!usage.is_empty()).then_some(usage)
    }

    /// Fills any missing fields from a lower-priority source (e.g. footer heuristics).
    pub fn merge_fallback(&self, fallback: &Self) -> Self {
        Self {
            context_used: self.context_used.or(fallback.context_used),
            context_limit: self.context_limit.or(fallback.context_limit),
            context_percent: self.context_percent.or(fallback.context_percent),
            input_tokens: self.input_tokens.or(fallback.input_tokens),
            output_tokens: self.output_tokens.or(fallback.output_tokens),
            cache_read_tokens: self.cache_read_tokens.or(fallback.cache_read_tokens),
        }
    }

    /// Compact badge for the Agents roster line 2 (e.g. `ctx 45%`, `ctx 58.5k`, or `in 12k`).
    pub fn format_compact_badge(&self) -> Option<String> {
        if let Some(pct) = self.effective_context_percent() {
            return Some(format!("ctx {pct}%"));
        }
        if let Some(used) = self.context_used {
            return Some(format!("ctx {}", format_compact_token_count(used)));
        }
        match (self.input_tokens, self.output_tokens) {
            (Some(i), Some(o)) => Some(format!(
                "in {} out {}",
                format_compact_token_count(i),
                format_compact_token_count(o)
            )),
            (Some(i), None) => Some(format!("in {}", format_compact_token_count(i))),
            (None, Some(o)) => Some(format!("out {}", format_compact_token_count(o))),
            (None, None) => None,
        }
    }

    /// Detailed breakdown for the Preview panel footer and CLI output.
    pub fn format_full_summary(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();

        let ctx_part = match (
            self.effective_context_percent(),
            self.context_used,
            self.context_limit,
        ) {
            (Some(pct), Some(used), Some(limit)) => Some(format!(
                "ctx {pct}% ({}/{})",
                format_compact_token_count(used),
                format_compact_token_count(limit)
            )),
            (Some(pct), Some(used), None) => {
                Some(format!("ctx {pct}% ({})", format_compact_token_count(used)))
            }
            (Some(pct), None, _) => Some(format!("ctx {pct}%")),
            (None, Some(used), Some(limit)) => Some(format!(
                "ctx {}/{}",
                format_compact_token_count(used),
                format_compact_token_count(limit)
            )),
            (None, Some(used), None) => Some(format!("ctx {}", format_compact_token_count(used))),
            (None, None, _) => None,
        };
        if let Some(ctx) = ctx_part {
            parts.push(ctx);
        }

        if let Some(input) = self.input_tokens {
            parts.push(format!("in {}", format_compact_token_count(input)));
        }
        if let Some(output) = self.output_tokens {
            parts.push(format!("out {}", format_compact_token_count(output)));
        }

        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" · "))
        }
    }
}

pub fn parse_human_token_count(raw: &str) -> Option<u64> {
    let trimmed = raw.trim().trim_start_matches('~').replace(',', "");
    if trimmed.is_empty() {
        return None;
    }
    let last = trimmed.chars().last()?;
    let (num_str, mult) = match last {
        'k' | 'K' => (&trimmed[..trimmed.len() - 1], 1_000.0_f64),
        'm' | 'M' => (&trimmed[..trimmed.len() - 1], 1_000_000.0_f64),
        'b' | 'B' => (&trimmed[..trimmed.len() - 1], 1_000_000_000.0_f64),
        _ => (trimmed.as_str(), 1.0_f64),
    };
    let val = num_str.parse::<f64>().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    Some((val * mult).round() as u64)
}

pub fn format_compact_token_count(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    if n < 999_500 {
        if n < 100_000 {
            let tenths = (n + 50) / 100;
            let whole = tenths / 10;
            let frac = tenths % 10;
            if frac == 0 {
                format!("{whole}k")
            } else {
                format!("{whole}.{frac}k")
            }
        } else {
            format!("{}k", (n + 500) / 1_000)
        }
    } else if n < 100_000_000 {
        let tenths = (n + 50_000) / 100_000;
        let whole = tenths / 10;
        let frac = tenths % 10;
        if frac == 0 {
            format!("{whole}M")
        } else {
            format!("{whole}.{frac}M")
        }
    } else {
        format!("{}M", (n + 500_000) / 1_000_000)
    }
}

/// Agent-agnostic on-disk metadata collected read-only by an agent's probe plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMetadata {
    /// Short agent identifier that produced this metadata (e.g. "opencode", "claude", "hermes").
    #[serde(default)]
    pub agent: String,
    /// Wire-encoded token usage string (e.g. `ctx=97400 in=3299261 out=136850 cache=124785801`).
    #[serde(default)]
    pub tokens: Option<String>,
    /// Active model identifier reported by the agent's session store.
    #[serde(default)]
    pub model: Option<String>,
    /// Active session identifier reported by the agent's session store.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Optional session status reported on disk (e.g. Claude `sessions/<pid>.json`).
    #[serde(default)]
    pub session_status: Option<String>,
    /// Optional session title reported on disk.
    #[serde(default)]
    pub title: Option<String>,
}

impl RawPane {
    /// Return on-disk metadata belonging specifically to `agent`, preventing cross-agent leakage
    /// when multiple agents share a working directory.
    pub fn metadata_for(&self, agent: &AgentKind) -> Option<&AgentMetadata> {
        let want = agent.as_str();
        self.agent_metadata
            .iter()
            .find(|meta| meta.agent.eq_ignore_ascii_case(want))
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
    #[serde(default)]
    pub pane_alternate_on: bool,
    #[serde(default)]
    pub pane_width: u16,
    #[serde(default)]
    pub pane_height: u16,
    #[serde(default)]
    pub atm_launched: bool,
    #[serde(default)]
    pub custom_name: Option<String>,
    pub pane_program_state: Option<String>,
    pub pane_program_name: Option<String>,
    pub pane_program_message: Option<String>,
    pub pane_pb_state: Option<String>,
    pub pane_last_output_time: Option<i64>,
    pub hook_state: Option<String>,
    pub hook_agent: Option<String>,
    pub hook_ts: Option<i64>,
    pub hook_detail: Option<String>,
    pub hook_tokens: Option<String>,
    #[serde(default)]
    pub agent_metadata: Vec<AgentMetadata>,
    pub child_commands: Vec<String>,
    pub captured_ansi: Option<String>,
    #[serde(default)]
    pub history_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnmanagedAgent {
    pub host: String,
    pub agent: AgentKind,
    pub pid: u32,
    pub tty: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProbeResult {
    pub host: String,
    pub tmux_version: Option<TmuxVersion>,
    pub panes: Vec<RawPane>,
    #[serde(default)]
    pub unmanaged_agents: Vec<UnmanagedAgent>,
    pub probed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectionResult {
    pub agent: AgentKind,
    pub state: AgentState,
    pub source: DetectionSource,
    pub reason: String,
    pub tokens: Option<TokenUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedPane {
    pub key: PaneKey,
    pub raw: RawPane,
    pub agent: AgentKind,
    pub state: AgentState,
    pub source: DetectionSource,
    pub reason: String,
    pub tokens: Option<TokenUsage>,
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
