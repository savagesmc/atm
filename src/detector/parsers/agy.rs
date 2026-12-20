use crate::detector::parsers::{
    find_matching_line, has_prompt_line, has_spinner_char, last_n, tail_non_empty, truncate_detail,
    AgentParser, HeuristicAssessment,
};
use crate::model::{AgentState, RawPane, WaitKind};

pub struct AgyParser;

const PERMISSION_NEEDLES: &[&str] = &[
    "requesting permission for",
    "run this command?",
    "yes, run command",
    "yes, and always allow",
    "confirm action",
    "permission required",
    "allow once",
    "allow always",
    "approve action",
    "approve?",
    "proceed?",
    "[y/n]",
    "(y/n)",
];

const AUTH_NEEDLES: &[&str] = &["sign in", "authenticate", "token expired"];

const QUESTION_NEEDLES: &[&str] = &[
    "select an option",
    "choose an option",
    "waiting for input",
    "↑/↓ navigate",
];

const ERROR_NEEDLES: &[&str] = &["quota exceeded", "internal error"];

const WORKING_NEEDLES: &[&str] = &[
    "esc to cancel",
    "esc to interrupt",
    "ctrl+c to interrupt",
    "thinking...",
    "generating...",
    "searching...",
    "running...",
];

const FOOTER_CANCEL_NEEDLES: &[&str] =
    &["esc to cancel", "esc to interrupt", "ctrl+c to interrupt"];

fn is_idle_shortcuts_footer(footer_tail: &[&str]) -> bool {
    footer_tail
        .iter()
        .any(|line| line.to_ascii_lowercase().contains("? for shortcuts"))
}

fn find_running_task_line<'a>(lines: &[&'a str]) -> Option<&'a str> {
    for line in lines.iter().rev() {
        let trimmed = line.trim();
        let rest = trimmed
            .strip_prefix("● [")
            .or_else(|| trimmed.strip_prefix("○ ["));
        let Some(after_bracket) = rest else {
            continue;
        };
        let Some((ts, body)) = after_bracket.split_once("] ") else {
            continue;
        };
        let valid_ts =
            (4..=12).contains(&ts.len()) && ts.bytes().all(|b| b.is_ascii_digit() || b == b':');
        if valid_ts && body.trim_end().to_ascii_lowercase().ends_with(" running") {
            return Some(*line);
        }
    }
    None
}

fn find_active_tasks_footer<'a>(footer_tail: &[&'a str]) -> Option<&'a str> {
    for line in footer_tail.iter().rev() {
        let lower = line.to_ascii_lowercase();
        if !lower.contains("/tasks") {
            continue;
        }
        if let Some(pos) = lower.find(" task(s)") {
            let prefix = lower[..pos].trim_end();
            let num_str: String = prefix
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if let Ok(count) = num_str.parse::<u32>() {
                if count > 0 {
                    return Some(*line);
                }
            }
        }
    }
    None
}

fn find_agy_permission_detail(dialog_tail: &[&str]) -> Option<String> {
    for (idx, line) in dialog_tail.iter().enumerate().rev() {
        if line
            .to_ascii_lowercase()
            .contains("requesting permission for")
        {
            if let Some(next) = dialog_tail.get(idx + 1) {
                let next_trimmed = next.trim();
                let next_lower = next_trimmed.to_ascii_lowercase();
                if !next_trimmed.is_empty()
                    && !next_lower.starts_with("run this command")
                    && !next_lower.starts_with("> 1.")
                    && !next_lower.starts_with("1.")
                {
                    return Some(truncate_detail(next_trimmed, 80));
                }
            }
            return Some(truncate_detail(line, 80));
        }
    }

    find_matching_line(dialog_tail, PERMISSION_NEEDLES).map(|line| truncate_detail(line, 80))
}

impl AgentParser for AgyParser {
    fn parse(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
        let tail = tail_non_empty(plain_lines, 20);
        let task_bar_tail = last_n(&tail, 6);
        let status_tail = last_n(&tail, 5);
        let footer_tail = last_n(&tail, 3);
        let idle_footer = is_idle_shortcuts_footer(footer_tail);
        let dialog_tail = if idle_footer {
            last_n(&tail, 4)
        } else {
            last_n(&tail, 16)
        };

        if let Some(detail) = find_agy_permission_detail(dialog_tail) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Permission,
                    detail: Some(detail),
                },
                "agy permission prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, AUTH_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Auth,
                    detail: Some(truncate_detail(line, 80)),
                },
                "agy authentication prompt detected",
            );
        }

        if let Some(line) = find_matching_line(dialog_tail, QUESTION_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Waiting {
                    kind: WaitKind::Question,
                    detail: Some(truncate_detail(line, 80)),
                },
                "agy question prompt detected",
            );
        }

        if has_spinner_char(&pane.pane_title) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(&pane.pane_title, 80)),
                },
                "agy spinner detected in pane title",
            );
        }

        if let Some(footer_line) = find_matching_line(footer_tail, FOOTER_CANCEL_NEEDLES) {
            let detail_line = tail
                .iter()
                .rev()
                .find(|l| has_spinner_char(l))
                .copied()
                .unwrap_or(footer_line);
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(detail_line, 80)),
                },
                "agy active turn detected via footer cancel prompt",
            );
        }

        if let Some(task_line) = find_running_task_line(task_bar_tail) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(task_line, 80)),
                },
                "agy background task running",
            );
        }

        if let Some(tasks_footer) = find_active_tasks_footer(footer_tail) {
            return HeuristicAssessment::confident(
                AgentState::Working {
                    detail: Some(truncate_detail(tasks_footer, 80)),
                },
                "agy active background task count in footer",
            );
        }

        if !idle_footer {
            if let Some(line) = status_tail.iter().rev().find(|l| has_spinner_char(l)) {
                return HeuristicAssessment::confident(
                    AgentState::Working {
                        detail: Some(truncate_detail(line, 80)),
                    },
                    "agy spinner detected in pane status",
                );
            }

            if let Some(line) = find_matching_line(status_tail, WORKING_NEEDLES) {
                return HeuristicAssessment::confident(
                    AgentState::Working {
                        detail: Some(truncate_detail(line, 80)),
                    },
                    "agy active execution status detected",
                );
            }
        }

        if let Some(line) = find_matching_line(status_tail, ERROR_NEEDLES) {
            return HeuristicAssessment::confident(
                AgentState::Error {
                    detail: Some(truncate_detail(line, 80)),
                },
                "agy error message detected",
            );
        }

        if has_prompt_line(status_tail, &["agy>", "❯", ">"]).is_some()
            || find_matching_line(status_tail, &["ask anything", "? for shortcuts"]).is_some()
        {
            return HeuristicAssessment::confident(AgentState::Idle, "agy idle prompt detected");
        }

        HeuristicAssessment::fallback(AgentState::Idle, "no active agy signals")
    }
}
