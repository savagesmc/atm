use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::ui::theme::{PreviewColorMode, ThemeName};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NotifyBackend {
    #[default]
    Auto,
    Osascript,
    Osc9,
    Bell,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NotifyUrgency {
    Low,
    #[default]
    Normal,
    Critical,
}

impl NotifyUrgency {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationConfig {
    pub enabled: bool,
    pub backend: NotifyBackend,
    pub on_done: bool,
    pub on_waiting: bool,
    pub on_error: bool,
    pub cooldown_secs: u64,
    pub click_to_focus: bool,
    pub terminal_app: Option<String>,
    pub done_urgency: NotifyUrgency,
    pub waiting_urgency: NotifyUrgency,
    pub error_urgency: NotifyUrgency,
    pub done_sound: Option<String>,
    pub waiting_sound: Option<String>,
    pub error_sound: Option<String>,
    pub done_cooldown_secs: Option<u64>,
    pub waiting_cooldown_secs: Option<u64>,
    pub error_cooldown_secs: Option<u64>,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: NotifyBackend::Auto,
            on_done: true,
            on_waiting: true,
            on_error: true,
            cooldown_secs: 15,
            click_to_focus: true,
            terminal_app: None,
            done_urgency: NotifyUrgency::Low,
            waiting_urgency: NotifyUrgency::Normal,
            error_urgency: NotifyUrgency::Critical,
            done_sound: None,
            waiting_sound: None,
            error_sound: None,
            done_cooldown_secs: None,
            waiting_cooldown_secs: None,
            error_cooldown_secs: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostConfig {
    pub name: String,
    pub ssh_target: String,
    #[serde(default)]
    pub tmux_bin: Option<String>,
    #[serde(default)]
    pub tmux_socket: Option<String>,
    #[serde(default)]
    pub poll_interval_ms: Option<u64>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomAgentConfig {
    pub name: String,
    #[serde(default)]
    pub process_patterns: Vec<String>,
    #[serde(default)]
    pub waiting_patterns: Vec<String>,
    #[serde(default)]
    pub working_patterns: Vec<String>,
    #[serde(default)]
    pub launch_command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub poll_interval_ms: u64,
    pub remote_poll_interval_ms: u64,
    pub working_hysteresis_ms: u64,
    pub hook_stale_secs: u64,
    #[serde(default = "default_preview_scrollback_lines")]
    pub preview_scrollback_lines: u32,
    pub theme: ThemeName,
    pub preview_colors: PreviewColorMode,
    pub auto_detect_ssh: bool,
    pub ssh_ignore_hosts: Vec<String>,
    #[serde(default = "default_true")]
    pub warn_unmanaged_agents: bool,
    #[serde(default = "default_true")]
    pub check_for_updates: bool,
    pub notifications: NotificationConfig,
    pub hosts: Vec<HostConfig>,
    pub custom_agents: Vec<CustomAgentConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            poll_interval_ms: 1000,
            remote_poll_interval_ms: 1500,
            working_hysteresis_ms: 2500,
            hook_stale_secs: 900,
            preview_scrollback_lines: default_preview_scrollback_lines(),
            theme: ThemeName::default(),
            preview_colors: PreviewColorMode::default(),
            auto_detect_ssh: true,
            ssh_ignore_hosts: vec!["github.com".to_string(), "gitlab.com".to_string()],
            warn_unmanaged_agents: true,
            check_for_updates: true,
            notifications: NotificationConfig::default(),
            hosts: Vec::new(),
            custom_agents: Vec::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_preview_scrollback_lines() -> u32 {
    2000
}

pub fn config_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("atm").join("config.toml");
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join("atm")
        .join("config.toml")
}

pub fn log_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("atm").join("atm.log");
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache")
        .join("atm")
        .join("atm.log")
}

pub fn session_meta_path() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_STATE_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("atm").join("session_meta.json");
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local")
        .join("state")
        .join("atm")
        .join("session_meta.json")
}

pub fn load_config(path: Option<&Path>) -> Result<Config> {
    match path {
        Some(explicit_path) => {
            let content = fs::read_to_string(explicit_path).with_context(|| {
                format!("failed to read config file at {}", explicit_path.display())
            })?;
            parse_config(&content, explicit_path)
        }
        None => {
            let default_path = config_path();
            if !default_path.exists() {
                return Ok(Config::default());
            }
            let content = fs::read_to_string(&default_path).with_context(|| {
                format!("failed to read config file at {}", default_path.display())
            })?;
            parse_config(&content, &default_path)
        }
    }
}

fn parse_config(content: &str, source_path: &Path) -> Result<Config> {
    toml::from_str::<Config>(content)
        .with_context(|| format!("failed to parse TOML config at {}", source_path.display()))
}

pub fn default_config_toml() -> &'static str {
    r#"# Agentic Tmux Manager (atm) configuration
# Location: ~/.config/atm/config.toml

# Local polling interval in milliseconds.
poll_interval_ms = 1000

# Default remote SSH host polling interval in milliseconds.
remote_poll_interval_ms = 1500

# Delay in milliseconds before a heuristic Working -> Idle transition settles to Done.
working_hysteresis_ms = 2500

# Age in seconds after which @atm_state hook options are treated as stale.
hook_stale_secs = 900

# Scrollback lines captured for the currently selected pane (0 = full pane history).
preview_scrollback_lines = 2000

# UI color theme: "terminal", "midnight", "tokyo-night", "catppuccin-mocha",
# "gruvbox-dark", "nord", or "rose-pine".
theme = "terminal"

# Preview ANSI color mode: "adapt", "theme", or "passthrough".
preview_colors = "adapt"

# Automatically discover SSH hosts from active local ssh processes.
auto_detect_ssh = true

# SSH host aliases to ignore during automatic discovery.
ssh_ignore_hosts = ["github.com", "gitlab.com"]

# Show a footer notice when interactive coding agents are detected outside tmux.
warn_unmanaged_agents = true

# Periodically check GitHub Releases for newer versions (cached for 24h; set ATM_NO_UPDATE_CHECK=1 to disable).
check_for_updates = true

[notifications]
enabled = true
# Supported values: "auto", "osascript", "osc9", "bell", "none"
backend = "auto"
on_done = true
on_waiting = true
on_error = true
cooldown_secs = 15
click_to_focus = true
# terminal_app = "Ghostty"
done_urgency = "low"
waiting_urgency = "normal"
error_urgency = "critical"
# waiting_sound = "Ping"
# error_sound = "Basso"
# waiting_cooldown_secs = 5
# error_cooldown_secs = 5

# Example remote host configuration:
# [[hosts]]
# name = "devbox"
# ssh_target = "devbox"
# tmux_bin = "tmux"
# tmux_socket = ""
# poll_interval_ms = 1500
# enabled = true

# Example custom agent detector:
# [[custom_agents]]
# name = "my-agent"
# process_patterns = ["my-agent-cli"]
# waiting_patterns = ["Approve\\?", "\\[y/N\\]"]
# working_patterns = ["Thinking\\.\\.\\.", "Executing"]
# launch_command = "my-agent-cli"
"#
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_toml_parses_cleanly() {
        let parsed: Config = toml::from_str(default_config_toml()).expect("valid default TOML");
        assert_eq!(parsed, Config::default());
    }
}
