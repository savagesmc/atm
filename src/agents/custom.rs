use regex::Regex;

use crate::agents::{AgentPlugin, CommandLineView};
use crate::config::CustomAgentConfig;
use crate::detector::parsers::{
    find_matching_line, has_spinner_char, tail_non_empty, truncate_detail, HeuristicAssessment,
};
use crate::model::{AgentKind, AgentState, RawPane, WaitKind};

pub struct CustomAgentPlugin {
    name: String,
    config: Option<CustomAgentConfig>,
}

impl CustomAgentPlugin {
    pub fn new(name: String, config: Option<CustomAgentConfig>) -> Self {
        Self { name, config }
    }
}

impl AgentPlugin for CustomAgentPlugin {
    fn kind(&self) -> AgentKind {
        AgentKind::Custom(self.name.clone())
    }

    fn match_command(&self, cmd: &CommandLineView<'_>) -> bool {
        let Some(cfg) = &self.config else {
            return false;
        };
        cfg.process_patterns
            .iter()
            .filter_map(|p| Regex::new(p).ok())
            .any(|re| re.is_match(cmd.raw))
    }

    fn parse_state(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        let tail = tail_non_empty(plain_lines, 16);

        if let Some(cfg) = &self.config {
            for pattern in &cfg.waiting_patterns {
                if let Ok(re) = Regex::new(pattern) {
                    if let Some(line) = tail.iter().rev().find(|l| re.is_match(l)) {
                        return HeuristicAssessment::confident(
                            AgentState::Waiting {
                                kind: WaitKind::Input,
                                detail: Some(truncate_detail(line, 80)),
                            },
                            format!("matched custom waiting pattern '{pattern}'"),
                        );
                    }
                }
            }

            for pattern in &cfg.working_patterns {
                if let Ok(re) = Regex::new(pattern) {
                    if let Some(line) = tail.iter().rev().find(|l| re.is_match(l)) {
                        return HeuristicAssessment::confident(
                            AgentState::Working {
                                detail: Some(truncate_detail(line, 80)),
                            },
                            format!("matched custom working pattern '{pattern}'"),
                        );
                    }
                }
            }
        }

        if has_spinner_char(&pane.pane_title) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(&pane.pane_title, 80)),
                },
                "spinner detected in pane title",
            );
        }

        if let Some(line) = tail.iter().rev().find(|l| has_spinner_char(l)) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "spinner detected in pane tail",
            );
        }

        if let Some(line) = find_matching_line(&tail, &["error:", "fatal:", "traceback"]) {
            return HeuristicAssessment::confident(
                AgentState::Error {
                    detail: Some(truncate_detail(line, 80)),
                },
                "error indicator detected in pane tail",
            );
        }

        HeuristicAssessment::fallback(AgentState::Idle, "no active heuristic signals")
    }
}
