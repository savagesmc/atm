use crate::agents::{is_semver, AgentLaunchSpec, AgentPlugin, AgentProbeSpec, CommandLineView};
use crate::detector::parsers::claude::ClaudeParser;
use crate::detector::parsers::{AgentParser, HeuristicAssessment};
use crate::model::{AgentKind, RawPane};

pub struct ClaudePlugin;

impl AgentPlugin for ClaudePlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::Claude
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        if cmd.has_binary(&["claude", "claude-code"]) {
            return true;
        }
        if is_semver(&cmd.argv0) && cmd.first_lower.contains("/claude/versions/") {
            return true;
        }
        cmd.has_wrapped_package(&["@anthropic-ai/claude-code"])
            || cmd.has_wrapped_target(&["claude"], &["claude", "claude-code"])
    }

    fn match_pane_fallback(&self, pane: &RawPane) -> bool {
        if !is_semver(pane.pane_current_command.trim()) {
            return false;
        }
        let title = pane.pane_title.trim();
        if title.contains('✳') || title.to_ascii_lowercase().contains("claude") {
            return true;
        }
        pane.child_commands
            .iter()
            .any(|cmd| cmd.to_ascii_lowercase().contains("claude"))
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        ClaudeParser.parse(pane, plain_lines)
    }

    fn probe_spec(&self) -> Option<AgentProbeSpec> {
        Some(AgentProbeSpec {
            agent_id: "claude",
            metadata_py: Some(include_str!("probes/claude_meta.py")),
            history_py: Some(include_str!("probes/claude_history.py")),
        })
    }

    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        Some(AgentLaunchSpec {
            binaries: &["claude"],
            launch_command: "claude",
            display_name: "Claude Code",
        })
    }
}
