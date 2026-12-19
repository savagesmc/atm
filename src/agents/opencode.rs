use crate::agents::{AgentLaunchSpec, AgentPlugin, AgentProbeSpec, CommandLineView};
use crate::detector::parsers::opencode::OpenCodeParser;
use crate::detector::parsers::{AgentParser, HeuristicAssessment};
use crate::model::{AgentKind, RawPane};

pub struct OpenCodePlugin;

impl AgentPlugin for OpenCodePlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::OpenCode
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        cmd.has_binary(&["opencode"])
            || cmd.has_wrapped_package(&["@opencode", "opencode-ai"])
            || cmd.has_wrapped_target(&["opencode"], &["opencode"])
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        OpenCodeParser.parse(pane, plain_lines)
    }

    fn probe_spec(&self) -> Option<AgentProbeSpec> {
        Some(AgentProbeSpec {
            agent_id: "opencode",
            metadata_py: Some(include_str!("probes/opencode_meta.py")),
            history_py: Some(include_str!("probes/opencode_history.py")),
        })
    }

    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        Some(AgentLaunchSpec {
            binaries: &["opencode"],
            launch_command: "opencode",
            display_name: "OpenCode",
        })
    }
}
