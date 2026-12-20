use std::sync::OnceLock;

use regex::Regex;

const MAX_SUMMARY_CHARS: usize = 72;
const TAIL_SCAN_LINES: usize = 40;

fn diff_stat_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(\d+)\s+files?\s+changed(?:,\s+(\d+)\s+insertions?\(\+\))?(?:,\s+(\d+)\s+deletions?\(-\))?",
        )
        .expect("diff stat regex")
    })
}

fn edited_files_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:edited|modified|updated|changed|created)\s+(\d+)\s+files?\b")
            .expect("edited files regex")
    })
}

fn cargo_test_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)test result:\s*(?:ok|FAILED)\.\s*(\d+)\s+passed;\s*(\d+)\s+failed")
            .expect("cargo test regex")
    })
}

fn pytest_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:(\d+)\s+failed,\s*)?(\d+)\s+passed(?:,\s*(\d+)\s+failed)?(?:\s*,\s*\d+\s+(?:skipped|warnings?|errors?))*\s+in\s+\d",
        )
        .expect("pytest regex")
    })
}

fn jest_tests_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*Tests:?\s+(?:(\d+)\s+failed,\s*)?(\d+)\s+passed(?:,\s*(\d+)\s+failed)?",
        )
        .expect("jest tests regex")
    })
}

/// Returns `true` when `detail` is empty or a generic completion label that
/// benefits from a richer summary extracted from pane output.
pub fn is_generic_done_detail(detail: Option<&str>) -> bool {
    let Some(raw) = detail else {
        return true;
    };
    let lower = raw.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "" | "done"
            | "task completed"
            | "completed"
            | "complete"
            | "finished"
            | "turn complete"
            | "turn completed"
            | "stop"
            | "stopped"
            | "idle"
            | "ready"
            | "response complete"
    )
}

/// Extracts a concise one-line outcome summary from the tail of captured plain
/// pane lines when an agent settles to `DONE`.
///
/// Prioritizes structured diff statistics and test summaries (Rust `cargo test`,
/// pytest, Jest/Vitest), combining them when both appear, and falls back to the
/// final meaningful non-chrome response line.
pub fn extract_done_outcome_summary(plain_lines: &[String]) -> Option<String> {
    if plain_lines.is_empty() {
        return None;
    }

    let start = plain_lines.len().saturating_sub(TAIL_SCAN_LINES);
    let tail = &plain_lines[start..];

    let mut file_summary: Option<String> = None;
    let mut test_summary: Option<String> = None;

    for line in tail.iter().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if test_summary.is_none() {
            test_summary = extract_test_summary(trimmed);
        }
        if file_summary.is_none() {
            file_summary = extract_file_summary(trimmed);
        }
        if file_summary.is_some() && test_summary.is_some() {
            break;
        }
    }

    match (file_summary, test_summary) {
        (Some(files), Some(tests)) => Some(cap_summary(&format!("{files}, {tests}"))),
        (Some(files), None) => Some(cap_summary(&files)),
        (None, Some(tests)) => Some(cap_summary(&tests)),
        (None, None) => extract_final_response_line(tail),
    }
}

fn extract_file_summary(line: &str) -> Option<String> {
    if let Some(caps) = diff_stat_re().captures(line) {
        let files = caps.get(1)?.as_str();
        let noun = if files == "1" { "file" } else { "files" };
        let ins = caps.get(2).map(|m| m.as_str());
        let del = caps.get(3).map(|m| m.as_str());
        return match (ins, del) {
            (Some(a), Some(d)) => Some(format!("{files} {noun} (+{a}/-{d})")),
            (Some(a), None) => Some(format!("{files} {noun} (+{a})")),
            (None, Some(d)) => Some(format!("{files} {noun} (-{d})")),
            (None, None) => Some(format!("{files} {noun} changed")),
        };
    }

    if let Some(caps) = edited_files_re().captures(line) {
        let files = caps.get(1)?.as_str();
        let noun = if files == "1" { "file" } else { "files" };
        return Some(format!("{files} {noun} changed"));
    }

    None
}

fn extract_test_summary(line: &str) -> Option<String> {
    if let Some(caps) = cargo_test_re().captures(line) {
        let passed: usize = caps.get(1)?.as_str().parse().ok()?;
        let failed: usize = caps.get(2)?.as_str().parse().ok()?;
        return Some(format_pass_fail(passed, failed));
    }

    if let Some(caps) = pytest_re().captures(line) {
        let passed: usize = caps.get(2)?.as_str().parse().ok()?;
        let failed: usize = caps
            .get(1)
            .or_else(|| caps.get(3))
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0);
        return Some(format_pass_fail(passed, failed));
    }

    if let Some(caps) = jest_tests_re().captures(line) {
        let passed: usize = caps.get(2)?.as_str().parse().ok()?;
        let failed: usize = caps
            .get(1)
            .or_else(|| caps.get(3))
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(0);
        return Some(format_pass_fail(passed, failed));
    }

    None
}

fn format_pass_fail(passed: usize, failed: usize) -> String {
    if failed > 0 {
        format!("{passed} passed, {failed} failed")
    } else {
        format!("{passed} passed")
    }
}

fn extract_final_response_line(tail: &[String]) -> Option<String> {
    for raw in tail.iter().rev() {
        let cleaned = clean_candidate_line(raw);
        if cleaned.is_empty() || is_chrome_or_prompt_line(&cleaned) {
            continue;
        }
        // Require at least a few alphanumeric characters to skip bare symbols/numbers.
        let alnum_count = cleaned.chars().filter(|c| c.is_alphanumeric()).count();
        if alnum_count < 4 {
            continue;
        }
        return Some(cap_summary(&cleaned));
    }
    None
}

fn clean_candidate_line(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches(|c: char| {
            matches!(
                c,
                '•' | '·'
                    | '▸'
                    | '▶'
                    | '●'
                    | '○'
                    | '✓'
                    | '✔'
                    | '✳'
                    | '✻'
                    | '✽'
                    | '-'
                    | '*'
                    | '>'
            )
        })
        .trim();
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_chrome_or_prompt_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();

    // Pure box-drawing or rule separators.
    if line.chars().all(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '-' | '_'
                    | '='
                    | '~'
                    | '─'
                    | '━'
                    | '═'
                    | '│'
                    | '┃'
                    | '┌'
                    | '┐'
                    | '└'
                    | '┘'
                    | '┼'
            )
    }) {
        return true;
    }

    // Bare agent / shell prompts.
    if matches!(
        lower.as_str(),
        "❯" | "›" | ">" | "$" | "%" | "#" | "pi>" | "hermes>" | "done" | "done." | "ready"
    ) || line.starts_with("❯ ")
        || line.starts_with("› ")
    {
        return true;
    }

    // Status bars, shortcut hints, and token footers.
    for noise in [
        "? for shortcuts",
        "esc to interrupt",
        "esc to abort",
        "esc interrupt",
        "shift+tab",
        "ctrl+c",
        "ask anything",
        "ask codex",
        "type your message",
        "send a message",
        "bypass permissions",
        "accept edits",
    ] {
        if lower.contains(noise) {
            return true;
        }
    }

    if (lower.contains("ctx ") || lower.contains("tokens")) && lower.contains('%') {
        return true;
    }

    false
}

fn cap_summary(s: &str) -> String {
    let count = s.chars().count();
    if count <= MAX_SUMMARY_CHARS {
        return s.to_string();
    }
    let mut out: String = s.chars().take(MAX_SUMMARY_CHARS - 1).collect();
    while out.ends_with(char::is_whitespace) {
        out.pop();
    }
    out.push('…');
    out
}
