use crate::detector::parsers::{
    find_matching_line, has_prompt_line, has_spinner_char, last_n, tail_non_empty, truncate_detail,
    AgentParser, HeuristicAssessment,
};
use crate::model::{AgentState, RawPane, WaitKind};

pub struct PiParser;

const PERMISSION_NEEDLES: &[&str] = &[
    "allow tool",
    "approve tool",
    "approve?",
    "confirm action",
    "allow once",
    "[y/n]",
    "(y/n)",
];

const AUTH_NEEDLES: &[&str] = &["api key", "authenticate", "login required"];

const QUESTION_NEEDLES: &[&str] = &["enter response", "choose an option", "select an option"];

const ERROR_NEEDLES: &[&str] = &["api error", "rate limit"];

const WORKING_NEEDLES: &[&str] = &[
    "esc to abort",
    "esc to interrupt",
    "running tool",
    "thinking...",
    "streaming...",
    "working...",
];

impl AgentParser for PiParser {
    fn parse(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        // Pi extensions/widgets (e.g. diagnostics panels and queued messages) can render
        // 10+ lines below the composer and active `── ⠋ Working ──` bar, so scan a deeper
        // tail than single-footer agents.
        let tail = tail_non_empty(plain_lines, 24);
        let dialog_tail = last_n(&tail, 18);
        let status_tail = last_n(&tail, 18);
        let error_tail = last_n(&tail, 8);

        if let Some(line) = find_matching_line(dialog_tail, PERMISSION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Permission,
                    detail: Some(truncate_detail(line, 80)),
                },
                "pi permission prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, AUTH_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Auth,
                    detail: Some(truncate_detail(line, 80)),
                },
                "pi authentication prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, QUESTION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Question,
                    detail: Some(truncate_detail(line, 80)),
                },
                "pi question prompt detected",
            );
        }

        if has_spinner_char(&pane.pane_title) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(&pane.pane_title, 80)),
                },
                "pi spinner detected in pane title",
            );
        }

        if let Some(line) = status_tail.iter().rev().find(|l| has_spinner_char(l)) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "pi spinner detected in pane status",
            );
        }

        if let Some(line) = find_matching_line(status_tail, WORKING_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "pi active execution status detected",
            );
        }

        if let Some(line) = find_matching_line(error_tail, ERROR_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Error {
                    detail: Some(truncate_detail(line, 80)),
                },
                "pi error message detected",
            );
        }

        if has_prompt_line(status_tail, &["pi>", "❯", ">"]).is_some() {
            return HeuristicAssessment::confident(AgentState::Idle, "pi idle prompt detected");
        }

        HeuristicAssessment::fallback(AgentState::Idle, "no active pi signals")
    }
}
