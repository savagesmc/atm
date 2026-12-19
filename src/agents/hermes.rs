use crate::agents::{
    AgentLaunchSpec, AgentPlugin, AgentProbeSpec, CommandLineView, ImageDeliveryStyle,
};
use crate::detector::parsers::hermes::HermesParser;
use crate::detector::parsers::{AgentParser, HeuristicAssessment};
use crate::model::{AgentKind, RawPane};

pub struct HermesPlugin;

impl AgentPlugin for HermesPlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::Hermes
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        if cmd.has_binary(&["hermes", "hermes-agent", "hermes_cli"]) {
            return true;
        }
        // Hermes invokes its bundled Python via `~/.hermes/tools/python-.../bin/python3 -I -c ...`.
        if cmd.is_python && cmd.first_lower.contains("/.hermes/") {
            return true;
        }
        cmd.has_wrapped_package(&["hermes_cli", "hermes-agent"])
            || cmd.has_wrapped_target(
                &["hermes", "hermes_cli", "hermes-agent"],
                &["hermes", "hermes-agent", "hermes_cli"],
            )
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        HermesParser.parse(pane, plain_lines)
    }

    fn image_delivery_style(&self) -> ImageDeliveryStyle {
        ImageDeliveryStyle::MultiImageSlashCommand
    }

    fn probe_spec(&self) -> Option<AgentProbeSpec> {
        Some(AgentProbeSpec {
            agent_id: "hermes",
            metadata_py: Some(include_str!("probes/hermes_meta.py")),
            history_py: None,
        })
    }

    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        Some(AgentLaunchSpec {
            binaries: &["hermes"],
            launch_command: "hermes",
            display_name: "Hermes",
        })
    }
}
