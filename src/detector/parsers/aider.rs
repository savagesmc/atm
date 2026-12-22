use crate::detector::parsers::{
    find_matching_line, has_prompt_line, has_spinner_char, last_n, tail_non_empty, truncate_detail,
    AgentParser, HeuristicAssessment,
};
use crate::model::{AgentState, RawPane, WaitKind};

pub struct AiderParser;

const PERMISSION_NEEDLES: &[&str] = &[
    "run shell command?",
    "(y)es/(n)o",
    "to the chat?",
    "create new file?",
    "apply edit?",
    "allow url",
    "[y/n]",
    "(y/n)",
];

const AUTH_NEEDLES: &[&str] = &[
    "openai_api_key",
    "anthropic_api_key",
    "set api key",
    "missing api key",
];

const QUESTION_NEEDLES: &[&str] = &["select an option", "choose an option"];

const ERROR_NEEDLES: &[&str] = &[
    "litellm.",
    "ratelimiterror",
    "authenticationerror",
    "apierror",
    "traceback (most recent call last)",
];

const WORKING_NEEDLES: &[&str] = &[
    "ctrl-c to interrupt",
    "ctrl+c to interrupt",
    "waiting for ",
    "applying edit",
    "thinking...",
    "committing",
];

impl AgentParser for AiderParser {
    fn parse(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        let tail = tail_non_empty(plain_lines, 18);
        let dialog_tail = last_n(&tail, 8);
        let status_tail = last_n(&tail, 5);

        if let Some(line) = find_matching_line(dialog_tail, PERMISSION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Permission,
                    detail: Some(truncate_detail(line, 80)),
                },
                "aider confirmation prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, AUTH_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Auth,
                    detail: Some(truncate_detail(line, 80)),
                },
                "aider authentication prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, QUESTION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Question,
                    detail: Some(truncate_detail(line, 80)),
                },
                "aider question prompt detected",
            );
        }

        if has_spinner_char(&pane.pane_title) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(&pane.pane_title, 80)),
                },
                "aider spinner detected in pane title",
            );
        }

        if let Some(line) = status_tail.iter().rev().find(|l| has_spinner_char(l)) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "aider spinner detected in pane status",
            );
        }

        if let Some(line) = find_matching_line(status_tail, WORKING_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "aider active execution status detected",
            );
        }

        if let Some(line) = find_matching_line(status_tail, ERROR_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Error {
                    detail: Some(truncate_detail(line, 80)),
                },
                "aider error message detected",
            );
        }

        if has_prompt_line(status_tail, &[">", "code>", "ask>", "architect>", "help>"]).is_some() {
            return HeuristicAssessment::confident(AgentState::Idle, "aider prompt detected");
        }

        HeuristicAssessment::fallback(AgentState::Idle, "no active aider pattern matched")
    }
}
