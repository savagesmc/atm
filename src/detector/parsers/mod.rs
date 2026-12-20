pub mod agy;
pub mod aider;
pub mod amazonq;
pub mod claude;
pub mod codex;
pub mod gemini;
pub mod hermes;
pub mod opencode;
pub mod pi;

use regex::Regex;

use crate::config::CustomAgentConfig;
use crate::model::{AgentKind, AgentState, RawPane, WaitKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeuristicAssessment {
    pub state: AgentState,
    pub reason: String,
    pub confident: bool,
}

impl HeuristicAssessment {
    pub fn confident(state: AgentState, reason: impl Into<String>) -> Self {
        Self {
            state,
            reason: reason.into(),
            confident: true,
        }
    }

    pub fn fallback(state: AgentState, reason: impl Into<String>) -> Self {
        Self {
            state,
            reason: reason.into(),
            confident: false,
        }
    }
}

pub trait AgentParser: Send + Sync {
    fn parse(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment;
}

pub fn parser_for_agent(
    agent: &AgentKind,
    custom_agents: &[CustomAgentConfig],
) -> Box<dyn AgentParser> {
    match agent {
        AgentKind::Claude => Box::new(claude::ClaudeParser),
        AgentKind::Codex => Box::new(codex::CodexParser),
        AgentKind::OpenCode => Box::new(opencode::OpenCodeParser),
        AgentKind::Pi => Box::new(pi::PiParser),
        AgentKind::Hermes => Box::new(hermes::HermesParser),
        AgentKind::Agy => Box::new(agy::AgyParser),
        AgentKind::Gemini => Box::new(gemini::GeminiParser),
        AgentKind::Aider => Box::new(aider::AiderParser),
        AgentKind::AmazonQ => Box::new(amazonq::AmazonQParser),
        AgentKind::Custom(name) => {
            let cfg = custom_agents.iter().find(|c| c.name == *name).cloned();
            Box::new(CustomAgentParser { config: cfg })
        }
    }
}

pub fn strip_ansi_lines(captured_ansi: &str) -> Vec<String> {
    let plain = strip_ansi_escapes::strip_str(captured_ansi);
    plain
        .lines()
        .map(|line| line.trim_end().to_string())
        .collect()
}

pub fn tail_non_empty(lines: &[String], max_lines: usize) -> Vec<&str> {
    let mut non_empty: Vec<&str> = lines
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if non_empty.len() > max_lines {
        non_empty.drain(..non_empty.len() - max_lines);
    }
    non_empty
}

pub fn has_spinner_char(text: &str) -> bool {
    text.chars().any(is_spinner_char)
}

fn is_spinner_char(ch: char) -> bool {
    // Only match non-blank Braille spinner glyphs; geometric circle quadrants/halves
    // (such as `◷` elapsed-time clocks or `◐` context icons) appear in idle status bars.
    matches!(ch, '\u{2801}'..='\u{28FF}')
}

pub fn find_matching_line<'a>(lines: &[&'a str], needles: &[&str]) -> Option<&'a str> {
    for line in lines.iter().rev() {
        let lower = line.to_ascii_lowercase();
        if needles
            .iter()
            .any(|needle| lower.contains(&needle.to_ascii_lowercase()))
        {
            return Some(*line);
        }
    }
    None
}

pub fn last_n<'a>(lines: &'a [&'a str], max_lines: usize) -> &'a [&'a str] {
    let start = lines.len().saturating_sub(max_lines);
    &lines[start..]
}

pub fn has_prompt_line(tail: &[&str], prompt_prefixes: &[&str]) -> Option<String> {
    for line in tail.iter().rev() {
        let trimmed = line.trim();
        for prefix in prompt_prefixes {
            if trimmed == *prefix || trimmed.starts_with(&format!("{prefix} ")) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub fn truncate_detail(line: &str, max_chars: usize) -> String {
    let trimmed = line.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

pub struct CustomAgentParser {
    config: Option<CustomAgentConfig>,
}

impl AgentParser for CustomAgentParser {
    fn parse(&self, pane: &RawPane, plain_lines: &[String]) -> HeuristicAssessment {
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
