use crate::agents::{AgentLaunchSpec, AgentPlugin, CommandLineView};
use crate::detector::parsers::gemini::GeminiParser;
use crate::detector::parsers::{AgentParser, HeuristicAssessment};
use crate::model::{AgentKind, RawPane};

pub struct GeminiPlugin;

impl AgentPlugin for GeminiPlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::Gemini
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        cmd.has_binary(&["gemini", "gemini-cli"])
            || cmd.has_wrapped_package(&["@google/gemini-cli", "gemini-cli"])
            || cmd.has_wrapped_target(&["gemini", "gemini-cli"], &["gemini", "gemini-cli"])
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        GeminiParser.parse(pane, plain_lines)
    }

    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        Some(AgentLaunchSpec {
            binaries: &["gemini"],
            launch_command: "gemini",
            display_name: "Gemini CLI",
        })
    }
}
