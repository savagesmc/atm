use chrono::{DateTime, Utc};
use regex::Regex;

use crate::agents::{basename, builtin_plugins, match_builtin_command};
use crate::config::{Config, CustomAgentConfig};
use crate::model::{AgentKind, RawPane};

const INTERACTIVE_SHELLS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ash", "ksh", "tcsh", "csh", "nu", "nushell", "elvish",
    "pwsh", "xonsh",
];

pub fn is_bare_shell(pane: &RawPane) -> bool {
    if !pane.child_commands.is_empty() {
        return false;
    }

    let Some(first) = pane.pane_current_command.split_whitespace().next() else {
        return false;
    };
    let binary_lower = basename(first).to_ascii_lowercase();
    INTERACTIVE_SHELLS.contains(&binary_lower.as_str())
}

pub fn is_atm_pane(pane: &RawPane) -> bool {
    let Some(first) = pane.pane_current_command.split_whitespace().next() else {
        return false;
    };
    basename(first).eq_ignore_ascii_case("atm")
}

pub fn identify_agent_from_processes(
    pane: &RawPane,
    custom_agents: &[CustomAgentConfig],
) -> Option<AgentKind> {
    if is_atm_pane(pane) {
        return None;
    }

    if let Some(kind) = match_command_line(&pane.pane_current_command) {
        return Some(kind);
    }

    for child_cmd in &pane.child_commands {
        if let Some(kind) = match_command_line(child_cmd) {
            return Some(kind);
        }
    }

    for plugin in builtin_plugins() {
        if plugin.match_pane_fallback(pane) {
            return Some(plugin.kind());
        }
    }

    match_custom_agent(pane, custom_agents)
}

pub fn identify_agent(pane: &RawPane, custom_agents: &[CustomAgentConfig]) -> Option<AgentKind> {
    if is_bare_shell(pane) || is_atm_pane(pane) {
        return None;
    }

    if let Some(hook_agent) = pane.hook_agent.as_deref() {
        if let Some(kind) = AgentKind::from_hint(hook_agent) {
            return Some(kind);
        }
    }

    if let Some(program_name) = pane.pane_program_name.as_deref() {
        if let Some(kind) = AgentKind::from_hint(program_name) {
            return Some(kind);
        }
    }

    identify_agent_from_processes(pane, custom_agents)
}

pub fn identify_agent_at(pane: &RawPane, config: &Config, now: DateTime<Utc>) -> Option<AgentKind> {
    if is_bare_shell(pane) || is_atm_pane(pane) {
        return None;
    }

    let hook_is_fresh = pane
        .hook_ts
        .is_none_or(|ts| now.timestamp().saturating_sub(ts) <= config.hook_stale_secs as i64);
    if hook_is_fresh {
        if let Some(hook_agent) = pane.hook_agent.as_deref() {
            if let Some(kind) = AgentKind::from_hint(hook_agent) {
                return Some(kind);
            }
        }
    }

    if let Some(program_name) = pane.pane_program_name.as_deref() {
        if let Some(kind) = AgentKind::from_hint(program_name) {
            return Some(kind);
        }
    }

    identify_agent_from_processes(pane, &config.custom_agents)
}

pub(crate) fn match_command_line(cmdline: &str) -> Option<AgentKind> {
    match_builtin_command(cmdline)
}

fn match_custom_agent(pane: &RawPane, custom_agents: &[CustomAgentConfig]) -> Option<AgentKind> {
    for custom in custom_agents {
        for pattern in &custom.process_patterns {
            let Ok(re) = Regex::new(pattern) else {
                continue;
            };
            if re.is_match(&pane.pane_current_command)
                || pane.child_commands.iter().any(|cmd| re.is_match(cmd))
            {
                return Some(AgentKind::Custom(custom.name.clone()));
            }
        }
    }
    None
}
