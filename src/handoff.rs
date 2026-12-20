use std::collections::BTreeSet;

use anyhow::Result;

use crate::config::CustomAgentConfig;
use crate::detector::parsers::strip_ansi_lines;
use crate::launch::{
    inspect_host_for_launch, sanitize_tmux_session_name, unique_session_name, GitLaunchAction,
    InstalledAgent, LaunchRequest, SessionStartMode, TmuxPlacement,
};
use crate::model::{AgentKind, TrackedPane};
use crate::transport::probe_script::{generate_sentinel, shell_quote};
use crate::transport::HostTransport;

const MAX_DIRTY_FILES_IN_PROMPT: usize = 15;
const MAX_CONTEXT_LINE_CHARS: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HandoffPlacement {
    #[default]
    NewWindowInSession,
    NewSession,
}

impl HandoffPlacement {
    pub fn toggle(self) -> Self {
        match self {
            Self::NewWindowInSession => Self::NewSession,
            Self::NewSession => Self::NewWindowInSession,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NewWindowInSession => "New window in current tmux session",
            Self::NewSession => "New detached tmux session",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffInspection {
    pub installed_agents: Vec<InstalledAgent>,
    pub existing_sessions: Vec<String>,
    pub git_branch: Option<String>,
    pub dirty_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffContext {
    pub source_agent: AgentKind,
    pub host: String,
    pub working_dir: String,
    pub session_name: String,
    pub git_branch: Option<String>,
    pub dirty_files: Vec<String>,
    pub recent_context: Vec<String>,
}

/// Builds a read-only POSIX shell script collecting the current git branch and dirty
/// file paths for `cwd` without creating git index locks.
pub fn build_handoff_git_context_script(cwd: &str, sentinel: &str) -> String {
    let q_cwd = shell_quote(cwd.trim());
    format!(
        "printf '%s\\n' '{sentinel}_START'\n\
if cd {q_cwd} 2>/dev/null && command -v git >/dev/null 2>&1; then\n\
  _br=$(git --no-optional-locks symbolic-ref --short HEAD 2>/dev/null || git --no-optional-locks rev-parse --short HEAD 2>/dev/null || true)\n\
  [ -n \"$_br\" ] && printf 'BRANCH\\t%s\\n' \"$_br\"\n\
  git --no-optional-locks status --porcelain -uall 2>/dev/null | head -n 40 | while IFS= read -r _st; do\n\
    [ -n \"$_st\" ] && printf 'PORCELAIN\\t%s\\n' \"$_st\"\n\
  done\n\
fi\n\
printf '%s\\n' '{sentinel}_END'\n"
    )
}

/// Parses the output of `build_handoff_git_context_script` into `(branch, sorted_dirty_files)`.
pub fn parse_handoff_git_context_output(
    stdout: &str,
    sentinel: &str,
) -> (Option<String>, Vec<String>) {
    let start_marker = format!("{sentinel}_START");
    let end_marker = format!("{sentinel}_END");

    let mut in_block = false;
    let mut branch: Option<String> = None;
    let mut files: BTreeSet<String> = BTreeSet::new();

    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line == start_marker {
            in_block = true;
            continue;
        }
        if line == end_marker {
            break;
        }
        if !in_block {
            continue;
        }
        let Some((tag, val)) = line.split_once('\t') else {
            continue;
        };
        match tag {
            "BRANCH" => {
                let b = val.trim();
                if !b.is_empty() {
                    branch = Some(b.to_string());
                }
            }
            "PORCELAIN" => {
                if let Some(path) = parse_porcelain_entry(val) {
                    files.insert(path);
                }
            }
            _ => {}
        }
    }

    (branch, files.into_iter().collect())
}

fn parse_porcelain_entry(raw: &str) -> Option<String> {
    if raw.len() < 4 {
        return None;
    }
    let rest = raw.get(3..)?.trim();
    if rest.is_empty() {
        return None;
    }
    let path = match rest.rsplit_once(" -> ") {
        Some((_, dest)) => dest.trim(),
        None => rest,
    };
    let unquoted = path.trim_matches('"');
    if unquoted.is_empty() {
        None
    } else {
        Some(unquoted.to_string())
    }
}

/// Extracts up to `max_lines` recent non-empty ANSI-stripped lines from a pane's
/// captured terminal output or history.
pub fn extract_recent_pane_context(pane: &TrackedPane, max_lines: usize) -> Vec<String> {
    if max_lines == 0 {
        return Vec::new();
    }
    let raw = pane
        .raw
        .captured_ansi
        .as_deref()
        .or(pane.raw.history_text.as_deref())
        .unwrap_or("");
    let stripped = strip_ansi_lines(raw);
    let non_empty: Vec<String> = stripped
        .into_iter()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    let skip = non_empty.len().saturating_sub(max_lines);
    non_empty
        .into_iter()
        .skip(skip)
        .map(|line| truncate_chars(&line, MAX_CONTEXT_LINE_CHARS))
        .collect()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// Selects candidate replacement agents on the same host, excluding the source agent
/// whenever at least one alternative agent is installed.
pub fn select_handoff_candidates(
    installed: &[InstalledAgent],
    source_agent: &AgentKind,
) -> Vec<InstalledAgent> {
    let alternatives: Vec<InstalledAgent> = installed
        .iter()
        .filter(|a| &a.kind != source_agent)
        .cloned()
        .collect();
    if !alternatives.is_empty() {
        alternatives
    } else {
        installed.to_vec()
    }
}

/// Generates a concise handoff prompt summarizing workspace, git branch, modified files,
/// and recent context from the previous agent.
pub fn build_handoff_prompt(ctx: &HandoffContext) -> String {
    let mut out = format!(
        "Continue the in-progress task handed off from {} in {}.\n",
        ctx.source_agent.as_str(),
        ctx.working_dir
    );

    if let Some(branch) = ctx
        .git_branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        out.push_str(&format!("Git branch: {branch}\n"));
    }

    if !ctx.dirty_files.is_empty() {
        let shown: Vec<&str> = ctx
            .dirty_files
            .iter()
            .take(MAX_DIRTY_FILES_IN_PROMPT)
            .map(String::as_str)
            .collect();
        let extra = ctx
            .dirty_files
            .len()
            .saturating_sub(MAX_DIRTY_FILES_IN_PROMPT);
        if extra > 0 {
            out.push_str(&format!(
                "Modified files: {} (+{extra} more)\n",
                shown.join(", ")
            ));
        } else {
            out.push_str(&format!("Modified files: {}\n", shown.join(", ")));
        }
    }

    if !ctx.recent_context.is_empty() {
        out.push_str("\nRecent output from previous agent:\n");
        for line in &ctx.recent_context {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
    }

    out.push_str(
        "\nReview the current workspace state and continue from where the previous agent stopped.",
    );
    out
}

/// Builds a `LaunchRequest` that launches `target_agent` in the exact same working
/// directory or git worktree (`GitLaunchAction::UseAsIs`).
pub fn build_handoff_launch_request(
    host: &str,
    target_agent: &InstalledAgent,
    working_dir: &str,
    source_session: &str,
    existing_sessions: &[String],
    placement: HandoffPlacement,
) -> LaunchRequest {
    let tmux_placement = match placement {
        HandoffPlacement::NewWindowInSession if !source_session.trim().is_empty() => {
            TmuxPlacement::NewWindowInSession {
                session_name: source_session.trim().to_string(),
            }
        }
        _ => {
            let folder = working_dir
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("handoff");
            let base =
                sanitize_tmux_session_name(&format!("{folder}-{}", target_agent.kind.as_str()));
            TmuxPlacement::NewSession {
                session_name: unique_session_name(&base, existing_sessions),
            }
        }
    };

    LaunchRequest {
        host: host.to_string(),
        agent: target_agent.kind.clone(),
        launch_command: target_agent.launch_command.clone(),
        base_dir: working_dir.to_string(),
        repo_root: None,
        git_action: GitLaunchAction::UseAsIs,
        tmux_placement,
        session_mode: SessionStartMode::New,
        initial_size: None,
    }
}

/// Inspects the source pane's host (installed agents and tmux sessions) and working
/// directory (git branch and dirty files) over local or SSH `HostTransport`.
pub async fn inspect_handoff_source(
    transport: &dyn HostTransport,
    cwd: &str,
    custom_agents: &[CustomAgentConfig],
) -> Result<HandoffInspection> {
    let host_info = inspect_host_for_launch(transport, &[cwd.to_string()], custom_agents).await?;

    let (git_branch, dirty_files) = if !cwd.trim().is_empty() && !cwd.chars().any(char::is_control)
    {
        let sentinel = generate_sentinel();
        let script = build_handoff_git_context_script(cwd, &sentinel);
        match transport.exec_shell(&script).await {
            Ok(stdout) => parse_handoff_git_context_output(&stdout, &sentinel),
            Err(_) => (None, Vec::new()),
        }
    } else {
        (None, Vec::new())
    };

    Ok(HandoffInspection {
        installed_agents: host_info.installed_agents,
        existing_sessions: host_info.existing_sessions,
        git_branch,
        dirty_files,
    })
}
