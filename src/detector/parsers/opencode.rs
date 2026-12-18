use crate::detector::parsers::{
    find_matching_line, has_prompt_line, has_spinner_char, last_n, tail_non_empty, truncate_detail,
    AgentParser, HeuristicAssessment,
};
use crate::model::{AgentState, RawPane, WaitKind};

pub struct OpenCodeParser;

const PERMISSION_NEEDLES: &[&str] = &[
    "permission required",
    "confirm tool",
    "allow always",
    "allow once",
    "approve tool",
    "[y/n]",
    "(y/n)",
];

const AUTH_NEEDLES: &[&str] = &["api key missing", "connect provider", "authenticate"];

const QUESTION_NEEDLES: &[&str] = &["waiting for input", "select an option", "enter answer"];

const ERROR_NEEDLES: &[&str] = &["provider error", "request failed", "rate limit"];

const WORKING_NEEDLES: &[&str] = &[
    "esc interrupt",
    "esc to interrupt",
    "generating...",
    "streaming...",
    "thinking...",
    "executing...",
];

impl AgentParser for OpenCodeParser {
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
                "opencode permission prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, AUTH_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Auth,
                    detail: Some(truncate_detail(line, 80)),
                },
                "opencode authentication prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, QUESTION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Question,
                    detail: Some(truncate_detail(line, 80)),
                },
                "opencode question prompt detected",
            );
        }

        if has_spinner_char(&pane.pane_title) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(&pane.pane_title, 80)),
                },
                "opencode spinner detected in pane title",
            );
        }

        if let Some(line) = status_tail.iter().rev().find(|l| has_spinner_char(l)) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "opencode spinner detected in pane status",
            );
        }

        if let Some(line) = find_matching_line(status_tail, WORKING_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "opencode active execution status detected",
            );
        }

        if let Some(line) = find_matching_line(status_tail, ERROR_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Error {
                    detail: Some(truncate_detail(line, 80)),
                },
                "opencode error message detected",
            );
        }

        if has_prompt_line(status_tail, &["❯", ">"]).is_some()
            || find_matching_line(
                status_tail,
                &["ask anything", "type a message", "ctrl+p commands"],
            )
            .is_some()
        {
            return HeuristicAssessment::confident(
                AgentState::Idle,
                "opencode idle prompt detected",
            );
        }

        HeuristicAssessment::fallback(AgentState::Idle, "no active opencode signals")
    }
}
