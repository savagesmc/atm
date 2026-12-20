pub mod agy;
pub mod aider;
pub mod amazonq;
pub mod claude;
pub mod codex;
pub mod custom;
pub mod gemini;
pub mod hermes;
pub mod opencode;
pub mod pi;

use crate::config::CustomAgentConfig;
use crate::detector::parsers::HeuristicAssessment;
use crate::detector::tokens::parse_footer_tokens_with_window;
use crate::model::{AgentKind, AgentMetadata, AgentState, RawPane, TokenUsage};

/// How attached image files are delivered to a specific agent's TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageDeliveryStyle {
    /// Paste each staged path directly into the composer, then append text and press Enter.
    InlinePaths,
    /// When attaching multiple images, send `/image <path>` + Enter per image before the prompt.
    MultiImageSlashCommand,
}

/// Launch metadata declared by an agent plugin so `atm` can detect whether the
/// agent is installed on a target host and spawn it in a new tmux pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentLaunchSpec {
    /// Candidate binary names checked via `command -v` on the target host.
    pub binaries: &'static [&'static str],
    /// Command executed interactively inside the newly created tmux pane.
    pub launch_command: &'static str,
    /// Human-friendly label shown in the New Agent picker.
    pub display_name: &'static str,
}

/// Optional read-only Python probe fragments owned by an agent plugin.
#[derive(Debug, Clone, Copy)]
pub struct AgentProbeSpec {
    /// Canonical lowercase agent identifier on the wire (e.g. `"claude"`, `"opencode"`).
    pub agent_id: &'static str,
    /// Optional read-only Python module defining `collect_metadata(panes, ps_map, env)`.
    pub metadata_py: Option<&'static str>,
    /// Optional read-only Python module defining `extract_history(pane, all_cmds, ses_id, env, max_lines, helpers)`.
    pub history_py: Option<&'static str>,
}

/// Pre-parsed, sanitized view of a single process command line.
///
/// Enforces shared anti-false-positive invariants once (ignoring `atm` probe scripts,
/// restricting package-identifier matching to runtime wrappers, and halting before inline
/// script flags like `python3 -c` / `node -e`) so every agent plugin stays declarative.
#[derive(Debug)]
pub struct CommandLineView<'a> {
    pub raw: &'a str,
    pub first_raw: &'a str,
    pub first_lower: String,
    pub argv0: String,
    pub is_wrapper: bool,
    pub is_python: bool,
    pub is_command_launcher: bool,
    /// Wrapper-scoped argument tokens (empty when `argv0` is not a runtime wrapper, and
    /// truncated before inline script flags such as `python3 -c` or `node -e`).
    pub wrapper_args: Vec<WrapperArg<'a>>,
}

#[derive(Debug)]
pub struct WrapperArg<'a> {
    pub raw: &'a str,
    pub lower: String,
    pub prev_raw: &'a str,
}

impl<'a> CommandLineView<'a> {
    pub fn parse(cmdline: &'a str) -> Option<Self> {
        if cmdline.contains("__ATM_BOUNDARY_") || cmdline.contains("__ATM_PROBE__") {
            return None;
        }

        let tokens: Vec<&'a str> = cmdline.split_whitespace().collect();
        let first_raw = *tokens.first()?;
        let first_lower = first_raw.to_ascii_lowercase();
        let argv0 = basename(first_raw).to_ascii_lowercase();
        let is_wrapper = is_runtime_wrapper(&argv0);
        let is_python = argv0 == "python" || argv0 == "python3" || argv0.starts_with("python3.");
        let is_js_runtime = matches!(argv0.as_str(), "node" | "nodejs" | "bun" | "deno");
        let is_command_launcher = matches!(
            argv0.as_str(),
            "env"
                | "npx"
                | "bunx"
                | "uvx"
                | "pipx"
                | "exec"
                | "nice"
                | "nohup"
                | "caffeinate"
                | "sudo"
        );

        let mut wrapper_args = Vec::new();
        if is_wrapper {
            for (idx, tok) in tokens.iter().enumerate().skip(1) {
                let lower = tok.to_ascii_lowercase();
                if (is_python && lower == "-c")
                    || (is_js_runtime
                        && matches!(lower.as_str(), "-e" | "--eval" | "-p" | "--print"))
                {
                    break;
                }
                wrapper_args.push(WrapperArg {
                    raw: tok,
                    lower,
                    prev_raw: tokens[idx - 1],
                });
            }
        }

        Some(Self {
            raw: cmdline,
            first_raw,
            first_lower,
            argv0,
            is_wrapper,
            is_python,
            is_command_launcher,
            wrapper_args,
        })
    }

    pub fn has_binary(&self, names: &[&str]) -> bool {
        names.iter().any(|&name| self.argv0 == name)
    }

    pub fn has_wrapped_package(&self, needles: &[&str]) -> bool {
        if !self.is_wrapper {
            return false;
        }
        self.wrapper_args
            .iter()
            .any(|arg| needles.iter().any(|&n| arg.lower.contains(n)))
    }

    pub fn has_wrapped_target(&self, segments: &[&str], exact_launch_names: &[&str]) -> bool {
        if !self.is_wrapper {
            return false;
        }
        for arg in &self.wrapper_args {
            if arg.lower.starts_with('-') {
                continue;
            }
            if segments
                .iter()
                .any(|&seg| ends_with_path_segment(&arg.lower, seg))
            {
                return true;
            }
            let prev_is_python_module = self.is_python && arg.prev_raw == "-m";
            if (self.is_command_launcher || prev_is_python_module)
                && exact_launch_names.iter().any(|&name| arg.lower == name)
            {
                return true;
            }
        }
        false
    }
}

/// Extensible plugin contract implemented by every coding agent supported by `atm`.
///
/// Built-in agents live as one module per agent under `src/agents/` and override only the
/// hooks where their behavior differs from the shared defaults.
pub trait AgentPlugin: Send + Sync {
    /// Canonical `AgentKind` variant for this plugin.
    fn kind(&self) -> AgentKind;

    /// Match a single parsed process command line (pane command or descendant process).
    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool;

    /// Optional pane-level fallback identification when no direct command matched
    /// (for example, Claude's semver binary corroborated by title or child processes).
    fn match_pane_fallback(&self, _pane: &RawPane) -> bool {
        false
    }

    /// Evaluate terminal-capture heuristics for this agent.
    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment;

    /// Trailing non-empty line count scanned when extracting footer token usage.
    fn footer_token_scan_lines(&self) -> usize {
        6
    }

    /// Extract live token metrics from captured terminal text.
    fn parse_footer_tokens(&self, plain_lines: &[String]) -> Option<TokenUsage> {
        parse_footer_tokens_with_window(plain_lines, self.footer_token_scan_lines())
    }

    /// Optional state assessment derived from read-only on-disk `AgentMetadata`.
    fn parse_metadata_state(&self, _meta: &AgentMetadata) -> Option<(AgentState, String)> {
        None
    }

    /// Delivery strategy for pasted/attached images.
    fn image_delivery_style(&self) -> ImageDeliveryStyle {
        ImageDeliveryStyle::InlinePaths
    }

    /// Optional read-only Python probe specs for on-disk metadata and alt-screen history.
    fn probe_spec(&self) -> Option<AgentProbeSpec> {
        None
    }

    /// Optional launch metadata for discovering and starting this agent on a host.
    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        None
    }

    /// Whether this agent's installed lifecycle hooks emit waiting/permission events.
    /// When `false` (for example `agy`, which hooks only `PreInvocation` and `Stop`),
    /// a confident heuristic `Waiting` prompt overrides an active `working` hook.
    fn hooks_emit_waiting(&self) -> bool {
        true
    }
}

static CLAUDE_PLUGIN: claude::ClaudePlugin = claude::ClaudePlugin;
static CODEX_PLUGIN: codex::CodexPlugin = codex::CodexPlugin;
static OPENCODE_PLUGIN: opencode::OpenCodePlugin = opencode::OpenCodePlugin;
static PI_PLUGIN: pi::PiPlugin = pi::PiPlugin;
static HERMES_PLUGIN: hermes::HermesPlugin = hermes::HermesPlugin;
static AGY_PLUGIN: agy::AgyPlugin = agy::AgyPlugin;
static GEMINI_PLUGIN: gemini::GeminiPlugin = gemini::GeminiPlugin;
static AIDER_PLUGIN: aider::AiderPlugin = aider::AiderPlugin;
static AMAZONQ_PLUGIN: amazonq::AmazonQPlugin = amazonq::AmazonQPlugin;

static BUILTIN_PLUGINS: &[&'static dyn AgentPlugin] = &[
    &CLAUDE_PLUGIN,
    &CODEX_PLUGIN,
    &OPENCODE_PLUGIN,
    &PI_PLUGIN,
    &HERMES_PLUGIN,
    &AGY_PLUGIN,
    &GEMINI_PLUGIN,
    &AIDER_PLUGIN,
    &AMAZONQ_PLUGIN,
];

/// Ordered registry of all built-in agent plugins.
pub fn builtin_plugins() -> &'static [&'static dyn AgentPlugin] {
    BUILTIN_PLUGINS
}

/// Return the static built-in plugin for a non-custom `AgentKind`.
pub fn builtin_plugin_for(agent: &AgentKind) -> Option<&'static dyn AgentPlugin> {
    match agent {
        AgentKind::Claude => Some(&CLAUDE_PLUGIN),
        AgentKind::Codex => Some(&CODEX_PLUGIN),
        AgentKind::OpenCode => Some(&OPENCODE_PLUGIN),
        AgentKind::Pi => Some(&PI_PLUGIN),
        AgentKind::Hermes => Some(&HERMES_PLUGIN),
        AgentKind::Agy => Some(&AGY_PLUGIN),
        AgentKind::Gemini => Some(&GEMINI_PLUGIN),
        AgentKind::Aider => Some(&AIDER_PLUGIN),
        AgentKind::AmazonQ => Some(&AMAZONQ_PLUGIN),
        AgentKind::Custom(_) => None,
    }
}

/// Resolve an `AgentPlugin` for any `AgentKind`, including user-defined `Custom` agents.
pub fn plugin_for(agent: &AgentKind, custom_agents: &[CustomAgentConfig]) -> Box<dyn AgentPlugin> {
    match agent {
        AgentKind::Claude => Box::new(claude::ClaudePlugin),
        AgentKind::Codex => Box::new(codex::CodexPlugin),
        AgentKind::OpenCode => Box::new(opencode::OpenCodePlugin),
        AgentKind::Pi => Box::new(pi::PiPlugin),
        AgentKind::Hermes => Box::new(hermes::HermesPlugin),
        AgentKind::Agy => Box::new(agy::AgyPlugin),
        AgentKind::Gemini => Box::new(gemini::GeminiPlugin),
        AgentKind::Aider => Box::new(aider::AiderPlugin),
        AgentKind::AmazonQ => Box::new(amazonq::AmazonQPlugin),
        AgentKind::Custom(name) => {
            let cfg = custom_agents.iter().find(|c| c.name == *name).cloned();
            Box::new(custom::CustomAgentPlugin::new(name.clone(), cfg))
        }
    }
}

/// Match a single command line across all registered built-in agent plugins.
pub fn match_builtin_command(cmdline: &str) -> Option<AgentKind> {
    let view = CommandLineView::parse(cmdline)?;
    for plugin in BUILTIN_PLUGINS {
        if plugin.match_command(&view) {
            return Some(plugin.kind());
        }
    }
    None
}

/// Collect all registered built-in agent probe specs (metadata + alt-screen history).
pub fn registered_probe_specs() -> Vec<AgentProbeSpec> {
    BUILTIN_PLUGINS
        .iter()
        .filter_map(|p| p.probe_spec())
        .collect()
}

/// Collect all registered built-in agent launch specs paired with their `AgentKind`.
pub fn registered_launch_specs() -> Vec<(AgentKind, AgentLaunchSpec)> {
    BUILTIN_PLUGINS
        .iter()
        .filter_map(|p| p.launch_spec().map(|spec| (p.kind(), spec)))
        .collect()
}

pub(crate) fn basename(token: &str) -> &str {
    let stripped = token.trim_start_matches('-');
    let base = stripped.rsplit(['/', '\\']).next().unwrap_or(stripped);
    base.trim_start_matches('-')
}

pub(crate) fn is_semver(value: &str) -> bool {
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

fn ends_with_path_segment(token_lower: &str, segment: &str) -> bool {
    let trimmed = token_lower.trim_end_matches(['"', '\'']);
    trimmed
        .strip_suffix(segment)
        .is_some_and(|prefix| prefix.ends_with('/') || prefix.ends_with('\\'))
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
