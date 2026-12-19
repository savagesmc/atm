use crate::agents::{AgentLaunchSpec, AgentPlugin, AgentProbeSpec, CommandLineView};
use crate::detector::parsers::pi::PiParser;
use crate::detector::parsers::{AgentParser, HeuristicAssessment};
use crate::model::{AgentKind, RawPane};

pub struct PiPlugin;

impl AgentPlugin for PiPlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::Pi
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        cmd.has_binary(&["pi", "pi-coding-agent"])
            || cmd.has_wrapped_package(&["pi-coding-agent"])
            || cmd.has_wrapped_target(&["pi"], &["pi", "pi-coding-agent"])
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        PiParser.parse(pane, plain_lines)
    }

    fn footer_token_scan_lines(&self) -> usize {
        // Pi extensions and bottom widgets can render 10+ lines beneath the status bar.
        22
    }

    fn probe_spec(&self) -> Option<AgentProbeSpec> {
        Some(AgentProbeSpec {
            agent_id: "pi",
            metadata_py: None,
            history_py: Some(include_str!("probes/pi_history.py")),
        })
    }

    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        Some(AgentLaunchSpec {
            binaries: &["pi", "pi-coding-agent"],
            launch_command: "pi",
            display_name: "Pi",
        })
    }
}
