use crate::detector::parsers::{
    find_matching_line, has_prompt_line, has_spinner_char, tail_non_empty, truncate_detail,
    AgentParser, HeuristicAssessment,
};
use crate::model::{AgentState, RawPane, WaitKind};

pub struct CodexParser;

const PERMISSION_NEEDLES: &[&str] = &[
    "run this command?",
    "allow command",
    "approve command",
    "approve?",
    "apply patch?",
    "yes, run",
    "press enter to confirm",
    "[y/n]",
    "(y/n)",
];

const AUTH_NEEDLES: &[&str] = &[
    "openai_api_key",
    "sign in with chatgpt",
    "device code",
    "codex login",
];

const QUESTION_NEEDLES: &[&str] = &["select an option", "choose an option", "enter your answer"];

const ERROR_NEEDLES: &[&str] = &[
    "openai api error",
    "rate_limit_exceeded",
    "stream disconnected",
    "error:",
];

const WORKING_NEEDLES: &[&str] = &[
    "esc to interrupt",
    "working",
    "thinking",
    "applying patch",
    "running command",
];

impl AgentParser for CodexParser {
    fn parse(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        let tail = tail_non_empty(plain_lines, 18);

        if let Some(line) = find_matching_line(&tail, PERMISSION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Permission,
                    detail: Some(truncate_detail(line, 80)),
                },
                "codex approval prompt detected",
            );
        }

        if let Some(line) = find_matching_line(&tail, AUTH_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Auth,
                    detail: Some(truncate_detail(line, 80)),
                },
                "codex authentication prompt detected",
            );
        }

        if let Some(line) = find_matching_line(&tail, QUESTION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Question,
                    detail: Some(truncate_detail(line, 80)),
                },
                "codex question prompt detected",
            );
        }

        if has_spinner_char(&pane.pane_title) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(&pane.pane_title, 80)),
                },
                "codex spinner detected in pane title",
            );
        }

        if let Some(line) = tail.iter().rev().take(10).find(|l| has_spinner_char(l)) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "codex spinner detected in pane tail",
            );
        }

        if let Some(line) = find_matching_line(&tail, WORKING_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(line, 80)),
                },
                "codex active execution status detected",
            );
        }

        if let Some(line) = find_matching_line(&tail, ERROR_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Error {
                    detail: Some(truncate_detail(line, 80)),
                },
                "codex error message detected",
            );
        }

        if has_prompt_line(&tail, &["›", ">", "❯"]).is_some()
            || find_matching_line(&tail, &["ask codex", "send a message"]).is_some()
        {
            return HeuristicAssessment::confident(
                AgentState::Idle,
                "codex idle composer prompt detected",
            );
        }

        HeuristicAssessment::fallback(AgentState::Idle, "no active codex signals")
    }
}
