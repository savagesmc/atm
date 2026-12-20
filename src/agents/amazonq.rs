use crate::agents::{AgentLaunchSpec, AgentPlugin, CommandLineView};
use crate::detector::parsers::amazonq::AmazonQParser;
use crate::detector::parsers::{AgentParser, HeuristicAssessment};
use crate::model::{AgentKind, RawPane};

pub struct AmazonQPlugin;

impl AgentPlugin for AmazonQPlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::AmazonQ
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        if cmd.has_binary(&["amazon-q", "qterm", "qchat", "kiro-cli"]) {
            return true;
        }
        if cmd.argv0 == "q" {
            let lower = cmd.raw.trim().to_ascii_lowercase();
            if lower == "q" || lower.starts_with("q chat") || lower.contains("/q chat") {
                return true;
            }
        }
        cmd.has_wrapped_package(&["amazon-q-developer", "aws-q"])
            || cmd.has_wrapped_target(&["amazon-q", "q-cli"], &["amazon-q", "qchat"])
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        AmazonQParser.parse(pane, plain_lines)
    }

    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        Some(AgentLaunchSpec {
            binaries: &["q", "amazon-q"],
            launch_command: "q chat",
            display_name: "Amazon Q",
        })
    }
}
