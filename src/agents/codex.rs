use crate::agents::{AgentLaunchSpec, AgentPlugin, CommandLineView};
use crate::detector::parsers::codex::CodexParser;
use crate::detector::parsers::{AgentParser, HeuristicAssessment};
use crate::model::{AgentKind, RawPane};

pub struct CodexPlugin;

impl AgentPlugin for CodexPlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        cmd.has_binary(&["codex", "codex-cli"])
            || cmd.has_wrapped_package(&["@openai/codex"])
            || cmd.has_wrapped_target(&["codex", "codex-cli"], &["codex", "codex-cli"])
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        CodexParser.parse(pane, plain_lines)
    }

    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        Some(AgentLaunchSpec {
            binaries: &["codex"],
            launch_command: "codex",
            display_name: "Codex",
        })
    }
}
