use crate::agents::{AgentLaunchSpec, AgentPlugin, CommandLineView};
use crate::detector::parsers::agy::AgyParser;
use crate::detector::parsers::{AgentParser, HeuristicAssessment};
use crate::model::{AgentKind, RawPane};

pub struct AgyPlugin;

impl AgentPlugin for AgyPlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::Agy
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        cmd.has_binary(&["agy", "antigravity-cli"])
            || cmd.has_wrapped_package(&["antigravity-cli"])
            || cmd.has_wrapped_target(&["agy", "antigravity-cli"], &["agy", "antigravity-cli"])
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        AgyParser.parse(pane, plain_lines)
    }

    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        Some(AgentLaunchSpec {
            binaries: &["agy", "antigravity-cli"],
            launch_command: "agy",
            display_name: "Antigravity (agy)",
        })
    }

    fn hooks_emit_waiting(&self) -> bool {
        false
    }
}
