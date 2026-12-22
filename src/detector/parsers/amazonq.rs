use crate::detector::parsers::{
    find_matching_line, has_prompt_line, has_spinner_char, last_n, tail_non_empty, truncate_detail,
    AgentParser, HeuristicAssessment,
};
use crate::model::{AgentState, RawPane, WaitKind};

pub struct AmazonQParser;

const PERMISSION_NEEDLES: &[&str] = &[
    "allow this action?",
    "[y/n/t]",
    "(y/n/t)",
    "trust this tool",
    "run command?",
    "[y/n]",
    "(y/n)",
];

const AUTH_NEEDLES: &[&str] = &[
    "q login",
    "aws builder id",
    "iam identity center",
    "not logged in",
    "authentication required",
];

const QUESTION_NEEDLES: &[&str] = &["select an option", "choose an option"];

const ERROR_NEEDLES: &[&str] = &[
    "amazon q error",
    "throttlingexception",
    "accessdeniedexception",
    "service error",
    "rate limit exceeded",
];

const WORKING_NEEDLES: &[&str] = &[
    "ctrl+c to cancel",
    "esc to cancel",
    "thinking...",
    "running tool",
    "executing...",
];

impl AgentParser for AmazonQParser {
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
                "amazon q permission prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, AUTH_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Auth,
                    detail: Some(truncate_detail(line, 80)),
                },
                "amazon q authentication prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, QUESTION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Question,
                    detail: Some(truncate_detail(line, 80)),
                },
                "amazon q question prompt detected",
            );
        }

        if has_spinner_char(&pane.pane_title) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(&pane.pane_title, 80)),
                },
                "amazon q spinner detected in pane title",
            );
        }

        if let Some(line) = status_tail.iter().rev().find(|l| has_spinner_char(l)) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "amazon q spinner detected in pane status",
            );
        }

        if let Some(line) = find_matching_line(status_tail, WORKING_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "amazon q active execution status detected",
            );
        }

        if let Some(line) = find_matching_line(status_tail, ERROR_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Error {
                    detail: Some(truncate_detail(line, 80)),
                },
                "amazon q error message detected",
            );
        }

        if has_prompt_line(status_tail, &[">", "❯", "›"]).is_some()
            || find_matching_line(status_tail, &["/help all commands"]).is_some()
        {
            return HeuristicAssessment::confident(AgentState::Idle, "amazon q prompt detected");
        }

        HeuristicAssessment::fallback(AgentState::Idle, "no active amazon q pattern matched")
    }
}
