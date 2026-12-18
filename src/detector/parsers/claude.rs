use crate::detector::parsers::{
    find_matching_line, has_prompt_line, has_spinner_char, last_n, tail_non_empty, truncate_detail,
    AgentParser, HeuristicAssessment,
};
use crate::model::{AgentState, RawPane, WaitKind};

pub struct ClaudeParser;

const PERMISSION_NEEDLES: &[&str] = &[
    "do you want to proceed?",
    "allow once",
    "allow for this session",
    "yes, allow",
    "allow tool",
    "allow bash",
    "allow edit",
    "allow write",
    "[y/n]",
    "(y/n)",
];

const AUTH_NEEDLES: &[&str] = &[
    "sign in to claude",
    "anthropic_api_key",
    "login required",
    "authenticate with",
    "oauth login",
];

const QUESTION_NEEDLES: &[&str] = &[
    "enter your choice",
    "select an option",
    "choose an option",
    "waiting for your answer",
];

const ERROR_NEEDLES: &[&str] = &[
    "api error",
    "rate limit",
    "overloaded_error",
    "authentication failed",
    "connection error",
];

const WORKING_NEEDLES: &[&str] = &[
    "esc to interrupt",
    "ctrl+c to interrupt",
    "(thinking)",
    "thinking...",
    "running...",
    "compacting conversation",
    "compacting...",
];

impl AgentParser for ClaudeParser {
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
                "claude permission prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, AUTH_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Auth,
                    detail: Some(truncate_detail(line, 80)),
                },
                "claude authentication prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, QUESTION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Question,
                    detail: Some(truncate_detail(line, 80)),
                },
                "claude interactive question prompt detected",
            );
        }

        if has_spinner_char(&pane.pane_title) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(&pane.pane_title, 80)),
                },
                "claude spinner detected in pane title",
            );
        }

        if let Some(line) = status_tail.iter().rev().find(|l| has_spinner_char(l)) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "claude spinner detected in pane status",
            );
        }

        if let Some(line) = find_matching_line(status_tail, WORKING_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "claude active execution status detected",
            );
        }

        if let Some(line) = find_matching_line(status_tail, ERROR_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Error {
                    detail: Some(truncate_detail(line, 80)),
                },
                "claude error message detected",
            );
        }

        if has_prompt_line(status_tail, &["❯", ">"]).is_some()
            || find_matching_line(status_tail, &["? for shortcuts", "try \""]).is_some()
        {
            return HeuristicAssessment::confident(
                AgentState::Idle,
                "claude idle composer prompt detected",
            );
        }

        HeuristicAssessment::fallback(AgentState::Idle, "no active claude signals")
    }
}
