use chrono::{DateTime, Utc};
use regex::Regex;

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

    if is_semver(pane.pane_current_command.trim()) && has_claude_semver_corroboration(pane) {
        return Some(AgentKind::Claude);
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
    if cmdline.contains("__ATM_BOUNDARY_") || cmdline.contains("__ATM_PROBE__") {
        return None;
    }

    let tokens: Vec<&str> = cmdline.split_whitespace().collect();
    let first = *tokens.first()?;
    let argv0 = basename(first).to_ascii_lowercase();

    if let Some(kind) = match_exact_binary(&argv0) {
        return Some(kind);
    }

    if is_semver(&argv0) && first.to_ascii_lowercase().contains("/claude/versions/") {
        return Some(AgentKind::Claude);
    }

    if !is_runtime_wrapper(&argv0) {
        return None;
    }

    let is_python = argv0 == "python" || argv0 == "python3" || argv0.starts_with("python3.");
    if is_python && first.to_ascii_lowercase().contains("/.hermes/") {
        return Some(AgentKind::Hermes);
    }
    let is_js_runtime = matches!(argv0.as_str(), "node" | "nodejs" | "bun" | "deno");

    for (idx, tok) in tokens.iter().enumerate().skip(1) {
        let lower = tok.to_ascii_lowercase();

        // Inline scripts (`python3 -c ...`, `node -e ...`) are not agent entrypoints and
        // often embed agent names in diagnostic or probe code.
        if (is_python && lower == "-c")
            || (is_js_runtime && matches!(lower.as_str(), "-e" | "--eval" | "-p" | "--print"))
        {
            break;
        }

        if let Some(kind) = match_package_identifier(&lower) {
            return Some(kind);
        }

        if lower.starts_with('-') {
            continue;
        }

        if let Some(kind) = match_wrapped_target(&argv0, &tokens, idx, &lower) {
            return Some(kind);
        }
    }

    None
}

fn match_exact_binary(binary_lower: &str) -> Option<AgentKind> {
    match binary_lower {
        "claude" | "claude-code" => Some(AgentKind::Claude),
        "codex" | "codex-cli" => Some(AgentKind::Codex),
        "opencode" => Some(AgentKind::OpenCode),
        "pi" | "pi-coding-agent" => Some(AgentKind::Pi),
        "hermes" | "hermes-agent" | "hermes_cli" => Some(AgentKind::Hermes),
        "agy" | "antigravity-cli" => Some(AgentKind::Agy),
        _ => None,
    }
}

fn match_package_identifier(token_lower: &str) -> Option<AgentKind> {
    if token_lower.contains("@anthropic-ai/claude-code") {
        return Some(AgentKind::Claude);
    }
    if token_lower.contains("@openai/codex") {
        return Some(AgentKind::Codex);
    }
    if token_lower.contains("@opencode") || token_lower.contains("opencode-ai") {
        return Some(AgentKind::OpenCode);
    }
    if token_lower.contains("pi-coding-agent") {
        return Some(AgentKind::Pi);
    }
    if token_lower.contains("hermes_cli") || token_lower.contains("hermes-agent") {
        return Some(AgentKind::Hermes);
    }
    if token_lower.contains("antigravity-cli") {
        return Some(AgentKind::Agy);
    }
    None
}

fn match_wrapped_target(
    wrapper_lower: &str,
    tokens: &[&str],
    idx: usize,
    token_lower: &str,
) -> Option<AgentKind> {
    if ends_with_path_segment(token_lower, "claude") {
        return Some(AgentKind::Claude);
    }
    if ends_with_path_segment(token_lower, "codex")
        || ends_with_path_segment(token_lower, "codex-cli")
    {
        return Some(AgentKind::Codex);
    }
    if ends_with_path_segment(token_lower, "opencode") {
        return Some(AgentKind::OpenCode);
    }
    if ends_with_path_segment(token_lower, "pi") {
        return Some(AgentKind::Pi);
    }
    if ends_with_path_segment(token_lower, "hermes")
        || ends_with_path_segment(token_lower, "hermes_cli")
        || ends_with_path_segment(token_lower, "hermes-agent")
    {
        return Some(AgentKind::Hermes);
    }
    if ends_with_path_segment(token_lower, "agy")
        || ends_with_path_segment(token_lower, "antigravity-cli")
    {
        return Some(AgentKind::Agy);
    }

    let is_command_launcher = matches!(
        wrapper_lower,
        "env" | "npx" | "bunx" | "uvx" | "pipx" | "exec" | "nice" | "nohup" | "caffeinate" | "sudo"
    );
    let prev_is_python_module_flag = idx > 0
        && tokens[idx - 1] == "-m"
        && (wrapper_lower == "python" || wrapper_lower.starts_with("python3"));

    if is_command_launcher || prev_is_python_module_flag {
        return match_exact_binary(token_lower);
    }

    None
}

fn is_runtime_wrapper(binary_lower: &str) -> bool {
    matches!(
        binary_lower,
        "node"
            | "nodejs"
            | "bun"
            | "deno"
            | "npx"
            | "bunx"
            | "pnpm"
            | "yarn"
            | "python"
            | "python3"
            | "uv"
            | "uvx"
            | "pipx"
            | "env"
            | "exec"
            | "nice"
            | "nohup"
            | "timeout"
            | "caffeinate"
            | "sudo"
    ) || binary_lower.starts_with("python3.")
}

fn basename(token: &str) -> &str {
    let stripped = token.trim_start_matches('-');
    let base = stripped.rsplit(['/', '\\']).next().unwrap_or(stripped);
    base.trim_start_matches('-')
}

fn ends_with_path_segment(token_lower: &str, segment: &str) -> bool {
    let trimmed = token_lower.trim_end_matches(['"', '\'']);
    trimmed
        .strip_suffix(segment)
        .is_some_and(|prefix| prefix.ends_with('/') || prefix.ends_with('\\'))
}

fn is_semver(value: &str) -> bool {
    let mut parts = value.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    !major.is_empty()
        && major.chars().all(|c| c.is_ascii_digit())
        && !minor.is_empty()
        && minor.chars().all(|c| c.is_ascii_digit())
        && !patch.is_empty()
        && patch
            .split('-')
            .next()
            .is_some_and(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn has_claude_semver_corroboration(pane: &RawPane) -> bool {
    let title = pane.pane_title.trim();
    if title.contains('✳') || title.to_ascii_lowercase().contains("claude") {
        return true;
    }

    pane.child_commands
        .iter()
        .any(|cmd| cmd.to_ascii_lowercase().contains("claude"))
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
