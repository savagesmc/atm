use crate::detector::parsers::{
    find_matching_line, has_prompt_line, has_spinner_char, last_n, tail_non_empty, truncate_detail,
    AgentParser, HeuristicAssessment,
};
use crate::model::{AgentState, RawPane, WaitKind};

pub struct GeminiParser;

const PERMISSION_NEEDLES: &[&str] = &[
    "allow execution of",
    "do you want to proceed?",
    "yes, allow once",
    "yes, allow always",
    "confirm tool",
    "approve?",
    "[y/n]",
    "(y/n)",
];

const AUTH_NEEDLES: &[&str] = &[
    "gemini_api_key",
    "google_api_key",
    "login with google",
    "authenticate with google",
    "sign in with google",
];

const QUESTION_NEEDLES: &[&str] = &[
    "select an option",
    "choose an option",
    "enter your choice",
    "enter your answer",
];

const ERROR_NEEDLES: &[&str] = &[
    "gemini api error",
    "resource_exhausted",
    "quota exceeded",
    "429 too many requests",
    "api error:",
];

const WORKING_NEEDLES: &[&str] = &[
    "esc to cancel",
    "esc to interrupt",
    "ctrl+c to cancel",
    "thinking...",
    "responding...",
    "executing tool",
];

impl AgentParser for GeminiParser {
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
                "gemini tool confirmation prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, AUTH_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Auth,
                    detail: Some(truncate_detail(line, 80)),
                },
                "gemini authentication prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, QUESTION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Question,
                    detail: Some(truncate_detail(line, 80)),
                },
                "gemini question prompt detected",
            );
        }

        if has_spinner_char(&pane.pane_title) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(&pane.pane_title, 80)),
                },
                "gemini spinner detected in pane title",
            );
        }

        if let Some(line) = status_tail.iter().rev().find(|l| has_spinner_char(l)) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "gemini spinner detected in pane status",
            );
        }

        if let Some(line) = find_matching_line(status_tail, WORKING_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "gemini active turn indicator detected",
            );
        }

        if let Some(line) = find_matching_line(status_tail, ERROR_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Error {
                    detail: Some(truncate_detail(line, 80)),
                },
                "gemini error message detected",
            );
        }

        if has_prompt_line(status_tail, &["✦", ">", "❯", "›"]).is_some()
            || find_matching_line(status_tail, &["type your message", "@path/to/file"]).is_some()
        {
            return HeuristicAssessment::confident(
                AgentState::Idle,
                "gemini input prompt detected",
            );
        }

        HeuristicAssessment::fallback(AgentState::Idle, "no active gemini pattern matched")
    }
}
