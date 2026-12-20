use std::sync::OnceLock;

use regex::Regex;

use crate::agents::{AgentLaunchSpec, AgentPlugin, CommandLineView};
use crate::detector::parsers::aider::AiderParser;
use crate::detector::parsers::{AgentParser, HeuristicAssessment};
use crate::detector::tokens::parse_footer_tokens_with_window;
use crate::model::{AgentKind, RawPane, TokenUsage};

pub struct AiderPlugin;

fn aider_tokens_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)tokens:\s*([0-9]+(?:\.[0-9]+)?[kKmM]?)\s+sent,\s*([0-9]+(?:\.[0-9]+)?[kKmM]?)\s+received")
            .expect("aider tokens regex")
    })
}

fn parse_compact_count(raw: &str) -> Option<u64> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if let Some(num) = trimmed.strip_suffix('k') {
        let v: f64 = num.parse().ok()?;
        Some((v * 1_000.0).round() as u64)
    } else if let Some(num) = trimmed.strip_suffix('m') {
        let v: f64 = num.parse().ok()?;
        Some((v * 1_000_000.0).round() as u64)
    } else {
        trimmed.parse::<u64>().ok()
    }
}

impl AgentPlugin for AiderPlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::Aider
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        cmd.has_binary(&["aider", "aider-chat"])
            || cmd.has_wrapped_package(&["aider_chat", "aider-chat", "aider/main.py"])
            || cmd.has_wrapped_target(
                &["aider", "aider-chat"],
                &["aider", "aider-chat", "aider_chat"],
            )
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        AiderParser.parse(pane, plain_lines)
    }

    fn parse_footer_tokens(&self, plain_lines: &[String]) -> Option<TokenUsage> {
        for line in plain_lines.iter().rev().take(12) {
            if let Some(caps) = aider_tokens_re().captures(line) {
                let sent = caps.get(1).and_then(|m| parse_compact_count(m.as_str()));
                let recv = caps.get(2).and_then(|m| parse_compact_count(m.as_str()));
                if sent.is_some() || recv.is_some() {
                    return Some(TokenUsage {
                        input_tokens: sent,
                        output_tokens: recv,
                        ..TokenUsage::default()
                    });
                }
            }
        }
        parse_footer_tokens_with_window(plain_lines, self.footer_token_scan_lines())
    }

    fn launch_spec(&self) -> Option<AgentLaunchSpec> {
        Some(AgentLaunchSpec {
            binaries: &["aider"],
            launch_command: "aider",
            display_name: "Aider",
        })
    }
}
