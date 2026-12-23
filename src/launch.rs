use std::collections::HashSet;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::agents::registered_launch_specs;
use crate::config::CustomAgentConfig;
use crate::model::AgentKind;
use crate::transport::probe_script::{generate_sentinel, shell_quote};
use crate::transport::HostTransport;

const PROTECTED_BRANCHES: &[&str] = &["main", "master", "develop", "dev", "staging", "trunk"];
const RECENT_SESSIONS_PROBE_PY: &str = include_str!("agents/probes/recent_sessions.py");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumableSession {
    pub session_id: String,
    pub title: String,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SessionStartMode {
    #[default]
    New,
    Resume {
        session_id: String,
    },
    Fork {
        session_id: String,
    },
}

pub fn agent_supports_resume(agent: &AgentKind) -> bool {
    matches!(
        agent,
        AgentKind::Claude
            | AgentKind::Codex
            | AgentKind::OpenCode
            | AgentKind::Pi
            | AgentKind::Hermes
            | AgentKind::Agy
            | AgentKind::Gemini
    )
}

pub fn agent_supports_fork(agent: &AgentKind) -> bool {
    matches!(agent, AgentKind::Claude | AgentKind::Codex | AgentKind::Agy)
}

/// Builds the full shell launch command for `agent` combining `base_cmd` with
/// any requested session resume or fork flags.
pub fn build_agent_launch_command(
    agent: &AgentKind,
    base_cmd: &str,
    mode: &SessionStartMode,
) -> Result<String> {
    let cmd = base_cmd.trim();
    if cmd.is_empty() || cmd.chars().any(char::is_control) {
        bail!("launch command is invalid");
    }
    match mode {
        SessionStartMode::New => Ok(cmd.to_string()),
        SessionStartMode::Resume { session_id } => {
            let sid = validate_session_id(session_id)?;
            let q = shell_quote(sid);
            match agent {
                AgentKind::Claude => Ok(format!("{cmd} --resume {q}")),
                AgentKind::Codex => Ok(format!("{cmd} resume {q}")),
                AgentKind::OpenCode => Ok(format!("{cmd} -s {q}")),
                AgentKind::Pi => Ok(format!("{cmd} --session {q}")),
                AgentKind::Hermes => Ok(format!("{cmd} --resume {q}")),
                AgentKind::Agy => Ok(format!("{cmd} --resume {q}")),
                AgentKind::Gemini => Ok(format!("{cmd} --resume {q}")),
                other => {
                    bail!("agent '{other}' does not support session resume")
                }
            }
        }
        SessionStartMode::Fork { session_id } => {
            let sid = validate_session_id(session_id)?;
            let q = shell_quote(sid);
            match agent {
                AgentKind::Claude => Ok(format!("{cmd} --resume {q} --fork-session")),
                AgentKind::Codex => Ok(format!("{cmd} fork {q}")),
                AgentKind::Agy => Ok(format!("{cmd} --fork {q}")),
                other => bail!("agent '{other}' does not support session forking"),
            }
        }
    }
}

fn validate_session_id(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("session ID must not be empty");
    }
    if trimmed.chars().any(char::is_control) {
        bail!("session ID contains invalid control characters");
    }
    Ok(trimmed)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledAgent {
    pub kind: AgentKind,
    pub display_name: String,
    pub binary: String,
    pub launch_command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostLaunchInfo {
    pub host: String,
    pub home_dir: String,
    pub installed_agents: Vec<InstalledAgent>,
    pub existing_sessions: Vec<String>,
    pub suggested_dirs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirListing {
    pub query_parent: String,
    pub abs_parent: String,
    pub subdirs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirGitInfo {
    pub abs_path: String,
    pub project_name: String,
    pub is_git_repo: bool,
    pub repo_root: Option<String>,
    pub repo_name: Option<String>,
    pub repo_parent: Option<String>,
    pub current_branch: Option<String>,
    pub is_protected_branch: bool,
    pub is_dirty: bool,
    pub existing_sessions: Vec<String>,
    pub recent_sessions: Vec<ResumableSession>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum GitLaunchAction {
    UseAsIs,
    CreateBranch {
        branch: String,
    },
    CreateWorktree {
        branch: String,
        worktree_path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "placement", rename_all = "snake_case")]
pub enum TmuxPlacement {
    NewSession { session_name: String },
    NewWindowInSession { session_name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    pub host: String,
    pub agent: AgentKind,
    pub launch_command: String,
    pub base_dir: String,
    pub repo_root: Option<String>,
    pub git_action: GitLaunchAction,
    pub tmux_placement: TmuxPlacement,
    pub session_mode: SessionStartMode,
    /// Optional initial `(cols, rows)` for newly created detached tmux sessions so TUI
    /// agents render cleanly for `atm`'s preview pane width instead of inheriting a
    /// wider attached client or falling back to 80x24.
    pub initial_size: Option<(u16, u16)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchResult {
    pub host: String,
    pub agent: AgentKind,
    pub session_name: String,
    pub pane_id: String,
    pub working_dir: String,
    pub branch_created: Option<String>,
    pub worktree_created: Option<String>,
}

pub fn is_protected_branch(branch: &str) -> bool {
    let trimmed = branch.trim();
    PROTECTED_BRANCHES
        .iter()
        .any(|&b| trimmed.eq_ignore_ascii_case(b))
}

pub fn validate_branch_name(raw: &str) -> Result<String> {
    let branch = raw.trim();
    if branch.is_empty() {
        bail!("branch name must not be empty");
    }
    if branch.len() > 120 {
        bail!("branch name is too long (max 120 characters)");
    }
    if branch.starts_with('-') || branch.starts_with('/') || branch.ends_with('/') {
        bail!("invalid branch name '{branch}'");
    }
    if branch.ends_with('.') || branch.ends_with(".lock") {
        bail!("invalid branch name '{branch}'");
    }
    if branch.contains("..") || branch.contains("@{") || branch.contains("//") {
        bail!("invalid branch name '{branch}'");
    }
    if branch.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    }) {
        bail!("branch name contains invalid characters: '{branch}'");
    }
    if branch.split('/').any(|seg| seg.is_empty() || seg == ".") {
        bail!("invalid branch name '{branch}'");
    }
    Ok(branch.to_string())
}

pub fn branch_to_slug(branch: &str) -> String {
    let mut slug = String::with_capacity(branch.len());
    let mut last_dash = false;
    for ch in branch.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() > 48 {
        slug.truncate(48);
        while slug.ends_with('-') {
            slug.pop();
        }
    }
    if slug.is_empty() {
        "work".to_string()
    } else {
        slug
    }
}

pub fn compute_sibling_worktree_path(repo_parent: &str, repo_name: &str, branch: &str) -> String {
    let slug = branch_to_slug(branch);
    let folder = format!("{repo_name}-{slug}");
    let parent = repo_parent.trim_end_matches('/');
    if parent.is_empty() {
        format!("/{folder}")
    } else {
        format!("{parent}/{folder}")
    }
}

pub fn sanitize_tmux_session_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            last_dash = ch == '-';
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() > 48 {
        out.truncate(48);
        while out.ends_with('-') {
            out.pop();
        }
    }
    if out.is_empty() {
        "agent".to_string()
    } else {
        out
    }
}

pub fn unique_session_name(base: &str, existing: &[String]) -> String {
    let clean = sanitize_tmux_session_name(base);
    if !existing.iter().any(|s| s == &clean) {
        return clean;
    }
    for n in 2..=999 {
        let candidate = format!("{clean}-{n}");
        if !existing.iter().any(|s| s == &candidate) {
            return candidate;
        }
    }
    format!("{clean}-new")
}

fn tmux_helper_fn(tmux_bin: Option<&str>, tmux_socket: Option<&str>) -> String {
    let bin = tmux_bin
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("tmux");
    let quoted_bin = shell_quote(bin);
    let socket_clause = match tmux_socket.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sock) if sock.starts_with('/') => format!(" -S {}", shell_quote(sock)),
        Some(sock) => format!(" -L {}", shell_quote(sock)),
        None => String::new(),
    };
    // Pass `-u` so tmux preserves UTF-8 and literal `\t` format delimiters even
    // when non-interactive SSH (for example from Windows OpenSSH) runs in C locale.
    format!("run_tmux() {{\n  {quoted_bin} -u{socket_clause} \"$@\"\n}}\n")
}

fn login_path_preamble() -> &'static str {
    r#"USER_SHELL="${SHELL:-/bin/sh}"
if [ ! -x "$USER_SHELL" ]; then
  USER_SHELL="/bin/sh"
fi
_atm_add_path() {
  if [ -d "$1" ]; then
    case ":$PATH:" in
      *":$1:"*) ;;
      *) PATH="$1:$PATH" ;;
    esac
  fi
}
for _d in \
  "$HOME/.local/bin" \
  "$HOME/.cargo/bin" \
  "$HOME/.hermes/bin" \
  "$HOME/.opencode/bin" \
  "$HOME/.npm-global/bin" \
  "$HOME/.npm/bin" \
  "$HOME/.volta/bin" \
  "$HOME/.bun/bin" \
  "$HOME/.yarn/bin" \
  "$HOME/.local/share/pnpm" \
  "$HOME/Library/pnpm" \
  "$HOME/.local/share/mise/shims" \
  "$HOME/.asdf/shims" \
  "$HOME/.nodenv/shims" \
  "$HOME/.fnm/current/bin" \
  "$HOME/.local/share/fnm/aliases/default/bin" \
  /opt/homebrew/bin \
  /usr/local/bin; do
  _atm_add_path "$_d"
done
for _nvm_bin in "$HOME/.nvm/versions/node/"*/bin; do
  _atm_add_path "$_nvm_bin"
done
_atm_shell_probe() {
  if command -v timeout >/dev/null 2>&1; then
    if command -v setsid >/dev/null 2>&1; then
      timeout -k 1 3 setsid "$@" </dev/null 2>/dev/null || true
    else
      timeout -k 1 3 "$@" </dev/null 2>/dev/null || true
    fi
  elif command -v setsid >/dev/null 2>&1; then
    setsid "$@" </dev/null 2>/dev/null || true
  else
    "$@" </dev/null 2>/dev/null || true
  fi
}
_atm_can_probe_interactive_bash() {
  command -v setsid >/dev/null 2>&1 || ! (exec </dev/tty) 2>/dev/null
}
_atm_extract_path() {
  printf '%s\n' "$1" | sed -n 's/.*__ATM_P__\(.*\)__ATM_P__.*/\1/p' | tail -n 1
}
case "$(basename "$USER_SHELL" 2>/dev/null || true)" in
  zsh)
    _RAW_LP=$(_atm_shell_probe "$USER_SHELL" -lc 'printf "__ATM_P__%s__ATM_P__\n" "$PATH"')
    _LP=$(_atm_extract_path "$_RAW_LP")
    if [ -n "$_LP" ]; then
      PATH="$_LP:$PATH"
    fi
    _ZDIR="${ZDOTDIR:-$HOME}"
    if [ -f "$_ZDIR/.zshrc" ] || [ -f "$_ZDIR/.zshenv" ] || [ -f "$_ZDIR/.zprofile" ] || [ -f "$_ZDIR/.zlogin" ]; then
      _RAW_IP=$(_atm_shell_probe "$USER_SHELL" +m -ic 'printf "__ATM_P__%s__ATM_P__\n" "$PATH"')
      _IP=$(_atm_extract_path "$_RAW_IP")
      if [ -n "$_IP" ]; then
        PATH="$_IP:$PATH"
      fi
    fi
    ;;
  bash)
    _RAW_LP=$(_atm_shell_probe "$USER_SHELL" -lc 'printf "__ATM_P__%s__ATM_P__\n" "$PATH"')
    _LP=$(_atm_extract_path "$_RAW_LP")
    if [ -n "$_LP" ]; then
      PATH="$_LP:$PATH"
    fi
    if _atm_can_probe_interactive_bash; then
      _RAW_IP=$(_atm_shell_probe "$USER_SHELL" -ic 'printf "__ATM_P__%s__ATM_P__\n" "$PATH"')
      _IP=$(_atm_extract_path "$_RAW_IP")
      if [ -n "$_IP" ]; then
        PATH="$_IP:$PATH"
      fi
    fi
    ;;
  fish)
    _RAW_IP=$(_atm_shell_probe "$USER_SHELL" -ic 'printf "__ATM_P__%s__ATM_P__\n" (string join : $PATH)')
    _IP=$(_atm_extract_path "$_RAW_IP")
    if [ -n "$_IP" ]; then
      PATH="$_IP:$PATH"
    fi
    ;;
esac
export PATH
"#
}

/// Extracts the executable binary token from a custom agent `launch_command`
/// (skipping leading `KEY=VALUE` environment variable assignments).
pub fn extract_launch_binary(launch_command: &str) -> Option<&str> {
    for token in launch_command.split_whitespace() {
        let trimmed = token.trim_matches(|c| matches!(c, '\'' | '"'));
        if trimmed.is_empty() {
            continue;
        }
        if let Some((lhs, _)) = trimmed.split_once('=') {
            if !lhs.is_empty()
                && !lhs.starts_with('/')
                && lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                continue;
            }
        }
        return Some(trimmed);
    }
    None
}

pub fn build_host_inspect_script(
    sentinel: &str,
    tmux_bin: Option<&str>,
    tmux_socket: Option<&str>,
    custom_agents: &[CustomAgentConfig],
) -> String {
    let quoted_sentinel = shell_quote(sentinel);
    let tmux_fn = tmux_helper_fn(tmux_bin, tmux_socket);
    let preamble = login_path_preamble();

    let mut agent_checks = String::new();
    for (kind, spec) in registered_launch_specs() {
        let kind_str = shell_quote(kind.as_str());
        let bins: Vec<String> = spec.binaries.iter().map(|b| shell_quote(b)).collect();
        agent_checks.push_str(&format!(
            "for _b in {bins}; do\n  if command -v \"$_b\" >/dev/null 2>&1; then\n    printf 'AGENT\\t%s\\t%s\\n' {kind_str} \"$_b\"\n    break\n  fi\ndone\n",
            bins = bins.join(" "),
        ));
    }
    for custom in custom_agents {
        let name = custom.name.trim();
        let Some(cmd) = custom
            .launch_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        else {
            continue;
        };
        if name.is_empty() || name.chars().any(char::is_control) {
            continue;
        }
        let Some(bin) = extract_launch_binary(cmd) else {
            continue;
        };
        let q_name = shell_quote(name);
        let q_bin = shell_quote(bin);
        agent_checks.push_str(&format!(
            "if command -v {q_bin} >/dev/null 2>&1; then\n  printf 'CUSTOM_AGENT\\t%s\\t%s\\n' {q_name} {q_bin}\nfi\n"
        ));
    }

    format!(
        r#"S={quoted_sentinel}
{preamble}{tmux_fn}printf '%s BEGIN\n' "$S"
printf 'HOME\t%s\n' "$HOME"
{agent_checks}run_tmux list-sessions -F '#{{session_name}}' 2>/dev/null | while IFS= read -r _s; do
  [ -n "$_s" ] && printf 'SESSION\t%s\n' "$_s"
done
_count=0
for _base in "$HOME/repos" "$HOME/projects" "$HOME/src" "$HOME/code" "$HOME/work"; do
  [ -d "$_base" ] || continue
  for _sub in "$_base"/*; do
    [ -d "$_sub" ] || continue
    printf 'DIR\t%s\n' "$_sub"
    _count=$((_count + 1))
    [ "$_count" -ge 24 ] && break 2
  done
done
printf '%s END\n' "$S"
"#
    )
}

pub fn parse_host_inspect_output(
    host: &str,
    sentinel: &str,
    stdout: &str,
    extra_dirs: &[String],
    custom_agents: &[CustomAgentConfig],
) -> Result<HostLaunchInfo> {
    let begin = format!("{sentinel} BEGIN");
    let end = format!("{sentinel} END");
    let mut active = false;
    let mut seen = false;
    let mut home_dir = String::new();
    let mut installed_agents = Vec::new();
    let mut existing_sessions = Vec::new();
    let mut discovered_dirs = Vec::new();

    let specs = registered_launch_specs();

    for line in stdout.lines() {
        if line == begin {
            active = true;
            seen = true;
            continue;
        }
        if line == end {
            active = false;
            continue;
        }
        if !active {
            continue;
        }
        let mut parts = line.split('\t');
        match parts.next() {
            Some("HOME") => {
                if let Some(h) = parts.next() {
                    home_dir = h.trim().to_string();
                }
            }
            Some("AGENT") => {
                if let (Some(kind_raw), Some(bin)) = (parts.next(), parts.next()) {
                    if let Some((kind, spec)) = specs.iter().find(|(k, _)| k.as_str() == kind_raw) {
                        if !installed_agents
                            .iter()
                            .any(|a: &InstalledAgent| a.kind == *kind)
                        {
                            installed_agents.push(InstalledAgent {
                                kind: kind.clone(),
                                display_name: spec.display_name.to_string(),
                                binary: bin.trim().to_string(),
                                launch_command: spec.launch_command.to_string(),
                            });
                        }
                    }
                }
            }
            Some("CUSTOM_AGENT") => {
                if let (Some(name_raw), Some(bin)) = (parts.next(), parts.next()) {
                    if let Some(custom) = custom_agents
                        .iter()
                        .find(|c| c.name.trim().eq_ignore_ascii_case(name_raw.trim()))
                    {
                        if let Some(cmd) = custom
                            .launch_command
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            let kind = AgentKind::Custom(custom.name.trim().to_string());
                            if !installed_agents
                                .iter()
                                .any(|a: &InstalledAgent| a.kind == kind)
                            {
                                installed_agents.push(InstalledAgent {
                                    kind,
                                    display_name: custom.name.trim().to_string(),
                                    binary: bin.trim().to_string(),
                                    launch_command: cmd.to_string(),
                                });
                            }
                        }
                    }
                }
            }
            Some("SESSION") => {
                if let Some(s) = parts.next() {
                    let s = s.trim();
                    if !s.is_empty() && !existing_sessions.iter().any(|e| e == s) {
                        existing_sessions.push(s.to_string());
                    }
                }
            }
            Some("DIR") => {
                if let Some(d) = parts.next() {
                    let d = d.trim();
                    if !d.is_empty() {
                        discovered_dirs.push(d.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    if !seen {
        bail!("host inspection on '{host}' did not return expected sentinel");
    }

    let mut suggested_dirs = Vec::new();
    let mut seen_dirs = HashSet::new();
    for dir in extra_dirs.iter().chain(discovered_dirs.iter()) {
        let trimmed = dir.trim();
        if !trimmed.is_empty() && seen_dirs.insert(trimmed.to_string()) {
            suggested_dirs.push(trimmed.to_string());
        }
    }
    if !home_dir.is_empty() && seen_dirs.insert(home_dir.clone()) {
        suggested_dirs.push(home_dir.clone());
    }

    Ok(HostLaunchInfo {
        host: host.to_string(),
        home_dir,
        installed_agents,
        existing_sessions,
        suggested_dirs,
    })
}

pub fn build_list_subdirs_script(sentinel: &str, raw_parent: &str) -> String {
    let quoted_sentinel = shell_quote(sentinel);
    let quoted_parent = shell_quote(raw_parent.trim());

    format!(
        r#"S={quoted_sentinel}
RAW_DIR={quoted_parent}
case "$RAW_DIR" in
  "~") TARGET_DIR="$HOME" ;;
  "~/"*) TARGET_DIR="$HOME/${{RAW_DIR#~/}}" ;;
  *) TARGET_DIR="$RAW_DIR" ;;
esac
printf '%s BEGIN\n' "$S"
if [ -d "$TARGET_DIR" ]; then
  ABS_DIR=$(cd -- "$TARGET_DIR" 2>/dev/null && pwd -P || true)
  if [ -n "$ABS_DIR" ]; then
    printf 'ABS\t%s\n' "$ABS_DIR"
    _count=0
    for _entry in "$ABS_DIR"/* "$ABS_DIR"/.[!.]* "$ABS_DIR"/..?*; do
      [ -d "$_entry" ] || continue
      _base=$(basename -- "$_entry")
      [ "$_base" = ".git" ] && continue
      printf 'SUB\t%s\n' "$_entry"
      _count=$((_count + 1))
      [ "$_count" -ge 200 ] && break
    done
  fi
fi
printf '%s END\n' "$S"
"#
    )
}

pub fn parse_list_subdirs_output(
    sentinel: &str,
    query_parent: &str,
    stdout: &str,
) -> Result<DirListing> {
    let begin = format!("{sentinel} BEGIN");
    let end = format!("{sentinel} END");
    let mut active = false;
    let mut seen = false;
    let mut abs_parent = String::new();
    let mut subdirs = Vec::new();

    for line in stdout.lines() {
        if line == begin {
            active = true;
            seen = true;
            continue;
        }
        if line == end {
            active = false;
            continue;
        }
        if !active {
            continue;
        }
        let Some((key, val)) = line.split_once('\t') else {
            continue;
        };
        let val = val.trim();
        match key {
            "ABS" if !val.is_empty() => abs_parent = val.to_string(),
            "SUB" if !val.is_empty() => subdirs.push(val.to_string()),
            _ => {}
        }
    }

    if !seen {
        bail!("directory listing did not return expected sentinel");
    }

    subdirs.sort();
    subdirs.dedup();

    Ok(DirListing {
        query_parent: query_parent.to_string(),
        abs_parent,
        subdirs,
    })
}

pub async fn list_subdirs_for_launch(
    transport: &dyn HostTransport,
    raw_parent: &str,
) -> Result<DirListing> {
    let sentinel = generate_sentinel();
    let script = build_list_subdirs_script(&sentinel, raw_parent);
    let stdout = transport.exec_shell(&script).await?;
    parse_list_subdirs_output(&sentinel, raw_parent, &stdout)
}

pub fn build_dir_inspect_script(
    sentinel: &str,
    raw_dir: &str,
    tmux_bin: Option<&str>,
    tmux_socket: Option<&str>,
) -> String {
    build_dir_inspect_script_for_agent(sentinel, raw_dir, None, tmux_bin, tmux_socket)
}

pub fn build_dir_inspect_script_for_agent(
    sentinel: &str,
    raw_dir: &str,
    agent: Option<&AgentKind>,
    tmux_bin: Option<&str>,
    tmux_socket: Option<&str>,
) -> String {
    let quoted_sentinel = shell_quote(sentinel);
    let quoted_raw = shell_quote(raw_dir.trim());
    let tmux_fn = tmux_helper_fn(tmux_bin, tmux_socket);
    let preamble = login_path_preamble();

    let recent_sessions_block = match agent.filter(|a| agent_supports_resume(a)) {
        Some(kind) => {
            let q_agent = shell_quote(kind.as_str());
            format!(
                "if command -v python3 >/dev/null 2>&1; then\n\
  python3 - {q_agent} \"$ABS_DIR\" <<'__ATM_RECENT_PY__' 2>/dev/null || true\n\
{RECENT_SESSIONS_PROBE_PY}\n\
__ATM_RECENT_PY__\n\
fi\n"
            )
        }
        None => String::new(),
    };

    format!(
        r#"S={quoted_sentinel}
{preamble}{tmux_fn}RAW_DIR={quoted_raw}
case "$RAW_DIR" in
  "~") TARGET_DIR="$HOME" ;;
  "~/"*) TARGET_DIR="$HOME/${{RAW_DIR#~/}}" ;;
  *) TARGET_DIR="$RAW_DIR" ;;
esac
printf '%s BEGIN\n' "$S"
if [ ! -d "$TARGET_DIR" ]; then
  printf 'ERROR\tdirectory does not exist: %s\n' "$TARGET_DIR"
  printf '%s END\n' "$S"
  exit 0
fi
ABS_DIR=$(cd -- "$TARGET_DIR" 2>/dev/null && pwd -P) || {{
  printf 'ERROR\tcannot access directory: %s\n' "$TARGET_DIR"
  printf '%s END\n' "$S"
  exit 0
}}
printf 'ABS\t%s\n' "$ABS_DIR"
printf 'NAME\t%s\n' "$(basename -- "$ABS_DIR")"
if command -v git >/dev/null 2>&1; then
  REPO_ROOT=$(git -C "$ABS_DIR" rev-parse --show-toplevel 2>/dev/null || true)
  if [ -n "$REPO_ROOT" ]; then
    printf 'GIT\t1\n'
    printf 'REPO_ROOT\t%s\n' "$REPO_ROOT"
    printf 'REPO_NAME\t%s\n' "$(basename -- "$REPO_ROOT")"
    printf 'REPO_PARENT\t%s\n' "$(dirname -- "$REPO_ROOT")"
    BRANCH=$(git -C "$ABS_DIR" symbolic-ref --short HEAD 2>/dev/null || git -C "$ABS_DIR" rev-parse --short HEAD 2>/dev/null || true)
    printf 'BRANCH\t%s\n' "$BRANCH"
    DIRTY=$(git -C "$ABS_DIR" status --porcelain 2>/dev/null | head -n 1 || true)
    if [ -n "$DIRTY" ]; then
      printf 'DIRTY\t1\n'
    else
      printf 'DIRTY\t0\n'
    fi
  else
    printf 'GIT\t0\n'
  fi
else
  printf 'GIT\t0\n'
fi
run_tmux list-sessions -F '#{{session_name}}' 2>/dev/null | while IFS= read -r _s; do
  [ -n "$_s" ] && printf 'SESSION\t%s\n' "$_s"
done
{recent_sessions_block}printf '%s END\n' "$S"
"#
    )
}

pub fn parse_dir_inspect_output(sentinel: &str, stdout: &str) -> Result<DirGitInfo> {
    let begin = format!("{sentinel} BEGIN");
    let end = format!("{sentinel} END");
    let mut active = false;
    let mut seen = false;
    let mut abs_path = String::new();
    let mut project_name = String::new();
    let mut is_git_repo = false;
    let mut repo_root = None;
    let mut repo_name = None;
    let mut repo_parent = None;
    let mut current_branch = None;
    let mut is_dirty = false;
    let mut existing_sessions = Vec::new();
    let mut recent_sessions = Vec::new();

    for line in stdout.lines() {
        if line == begin {
            active = true;
            seen = true;
            continue;
        }
        if line == end {
            active = false;
            continue;
        }
        if !active {
            continue;
        }
        let Some((key, val)) = line.split_once('\t') else {
            continue;
        };
        let val = val.trim();
        match key {
            "ERROR" => bail!("{val}"),
            "ABS" => abs_path = val.to_string(),
            "NAME" => project_name = val.to_string(),
            "GIT" => is_git_repo = val == "1",
            "REPO_ROOT" if !val.is_empty() => repo_root = Some(val.to_string()),
            "REPO_NAME" if !val.is_empty() => repo_name = Some(val.to_string()),
            "REPO_PARENT" if !val.is_empty() => repo_parent = Some(val.to_string()),
            "BRANCH" if !val.is_empty() => current_branch = Some(val.to_string()),
            "DIRTY" => is_dirty = val == "1",
            "SESSION" if !val.is_empty() && !existing_sessions.iter().any(|s| s == val) => {
                existing_sessions.push(val.to_string());
            }
            "RECENT_SESSION" => {
                let mut parts = val.splitn(3, '\t');
                if let Some(sid) = parts.next().map(str::trim).filter(|s| !s.is_empty()) {
                    let updated_at = parts
                        .next()
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .filter(|&ts| ts > 0);
                    let title = parts
                        .next()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(sid)
                        .to_string();
                    if !recent_sessions
                        .iter()
                        .any(|r: &ResumableSession| r.session_id == sid)
                    {
                        recent_sessions.push(ResumableSession {
                            session_id: sid.to_string(),
                            title,
                            updated_at,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    if !seen {
        bail!("directory inspection did not return expected sentinel");
    }
    if abs_path.is_empty() {
        bail!("directory inspection returned empty path");
    }

    let protected = current_branch.as_deref().is_some_and(is_protected_branch);

    Ok(DirGitInfo {
        abs_path,
        project_name,
        is_git_repo,
        repo_root,
        repo_name,
        repo_parent,
        current_branch,
        is_protected_branch: protected,
        is_dirty,
        existing_sessions,
        recent_sessions,
    })
}

pub fn build_launch_script(
    sentinel: &str,
    req: &LaunchRequest,
    tmux_bin: Option<&str>,
    tmux_socket: Option<&str>,
) -> Result<String> {
    if req.base_dir.trim().is_empty() || req.base_dir.chars().any(char::is_control) {
        bail!("base directory is invalid");
    }
    if req.launch_command.trim().is_empty() || req.launch_command.chars().any(char::is_control) {
        bail!("launch command is invalid");
    }

    let quoted_sentinel = shell_quote(sentinel);
    let quoted_base = shell_quote(req.base_dir.trim());
    let quoted_window = shell_quote(req.agent.as_str());
    let tmux_fn = tmux_helper_fn(tmux_bin, tmux_socket);
    let preamble = login_path_preamble();

    let git_block = match &req.git_action {
        GitLaunchAction::UseAsIs => String::from("TARGET_DIR=\"$BASE_DIR\"\n"),
        GitLaunchAction::CreateBranch { branch } => {
            let valid = validate_branch_name(branch)?;
            let q_branch = shell_quote(&valid);
            format!(
                "TARGET_DIR=\"$BASE_DIR\"\n\
                 git -C \"$TARGET_DIR\" checkout -b {q_branch} >/dev/null || exit 1\n"
            )
        }
        GitLaunchAction::CreateWorktree {
            branch,
            worktree_path,
        } => {
            let valid = validate_branch_name(branch)?;
            let wt = worktree_path.trim();
            if wt.is_empty() || wt.chars().any(char::is_control) {
                bail!("worktree path is invalid");
            }
            let repo_root = req
                .repo_root
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(req.base_dir.trim());
            let q_root = shell_quote(repo_root);
            let q_branch = shell_quote(&valid);
            let q_wt = shell_quote(wt);
            format!(
                "if [ -e {q_wt} ]; then\n  echo \"worktree path already exists: \" {q_wt} >&2\n  exit 1\nfi\n\
                 git -C {q_root} worktree add -b {q_branch} {q_wt} >/dev/null || exit 1\n\
                 TARGET_DIR={q_wt}\n"
            )
        }
    };

    // Launch the agent inside a login shell so user PATH/env loads properly, and drop into an
    // interactive shell when the agent exits so startup errors or final output remain visible.
    let effective_cmd =
        build_agent_launch_command(&req.agent, &req.launch_command, &req.session_mode)?;
    let inner_cmd = format!("{effective_cmd}; exec \"${{SHELL:-/bin/sh}}\" -i");
    let q_inner_cmd = shell_quote(&inner_cmd);

    let (init_cols, init_rows) = req
        .initial_size
        .map(|(c, r)| (c.clamp(40, 500), r.clamp(12, 200)))
        .unwrap_or((118, 40));

    // Avoid `-i` for zsh when no user startup files exist; otherwise zsh launches
    // `zsh-newuser-install` interactively and blocks before executing `-c`.
    let shell_flags_block = "case \"$(basename \"$USER_SHELL\" 2>/dev/null || true)\" in\n  zsh)\n    _ZDIR=\"${ZDOTDIR:-$HOME}\"\n    if [ -f \"$_ZDIR/.zshrc\" ] || [ -f \"$_ZDIR/.zshenv\" ] || [ -f \"$_ZDIR/.zprofile\" ] || [ -f \"$_ZDIR/.zlogin\" ]; then\n      _SHELL_FLAGS=\"-lic\"\n    else\n      _SHELL_FLAGS=\"-lc\"\n    fi\n    ;;\n  bash|fish) _SHELL_FLAGS=\"-lic\" ;;\n  *) _SHELL_FLAGS=\"-lc\" ;;\nesac\n";

    let tmux_block = match &req.tmux_placement {
        TmuxPlacement::NewSession { session_name } => {
            let clean = sanitize_tmux_session_name(session_name);
            let q_sess = shell_quote(&clean);
            format!(
                "{shell_flags_block}SESS={q_sess}\n\
                 if run_tmux has-session -t \"=$SESS\" 2>/dev/null; then\n\
                   _n=2\n\
                   while run_tmux has-session -t \"=${{SESS}}-${{_n}}\" 2>/dev/null; do\n\
                     _n=$((_n + 1))\n\
                   done\n\
                   SESS=\"${{SESS}}-${{_n}}\"\n\
                 fi\n\
                 CREATED=$(run_tmux new-session -d -P -F '#{{session_name}}	#{{pane_id}}' -x {init_cols} -y {init_rows} -s \"$SESS\" -n {quoted_window} -c \"$TARGET_DIR\" -- env PATH=\"$PATH\" \"$USER_SHELL\" \"$_SHELL_FLAGS\" {q_inner_cmd}) || exit 1\n\
                 PANE_ID=$(printf '%s' \"$CREATED\" | cut -f2)\n\
                 run_tmux set-option -t \"$SESS\" @atm_launched 1 2>/dev/null || true\n\
                 if [ -n \"$PANE_ID\" ]; then\n\
                   run_tmux resize-window -t \"$PANE_ID\" -x {init_cols} -y {init_rows} 2>/dev/null || true\n\
                 fi\n\
                 run_tmux set-hook -t \"$SESS\" client-attached 'set-window-option -u window-size' 2>/dev/null || true\n\
                 run_tmux set-hook -t \"$SESS\" client-session-changed 'set-window-option -u window-size' 2>/dev/null || true\n"
            )
        }
        TmuxPlacement::NewWindowInSession { session_name } => {
            let clean = sanitize_tmux_session_name(session_name);
            let q_sess = shell_quote(&clean);
            format!(
                "{shell_flags_block}SESS={q_sess}\n\
                 CREATED=$(run_tmux new-window -d -P -F '#{{session_name}}	#{{pane_id}}' -t \"=$SESS:\" -n {quoted_window} -c \"$TARGET_DIR\" -- env PATH=\"$PATH\" \"$USER_SHELL\" \"$_SHELL_FLAGS\" {q_inner_cmd}) || exit 1\n"
            )
        }
    };

    Ok(format!(
        r#"set -e
S={quoted_sentinel}
{preamble}{tmux_fn}BASE_DIR={quoted_base}
{git_block}{tmux_block}printf '%s BEGIN\n' "$S"
printf 'CREATED\t%s\n' "$CREATED"
printf 'DIR\t%s\n' "$TARGET_DIR"
printf '%s END\n' "$S"
"#
    ))
}

pub fn parse_launch_output(
    sentinel: &str,
    req: &LaunchRequest,
    stdout: &str,
) -> Result<LaunchResult> {
    let begin = format!("{sentinel} BEGIN");
    let end = format!("{sentinel} END");
    let mut active = false;
    let mut seen = false;
    let mut session_name = String::new();
    let mut pane_id = String::new();
    let mut working_dir = req.base_dir.clone();

    for line in stdout.lines() {
        if line == begin {
            active = true;
            seen = true;
            continue;
        }
        if line == end {
            active = false;
            continue;
        }
        if !active {
            continue;
        }
        if let Some(rest) = line.strip_prefix("CREATED\t") {
            if let Some((sess, pane)) = rest.split_once('\t') {
                session_name = sess.trim().to_string();
                pane_id = pane.trim().to_string();
            }
        } else if let Some(dir) = line.strip_prefix("DIR\t") {
            let dir = dir.trim();
            if !dir.is_empty() {
                working_dir = dir.to_string();
            }
        }
    }

    if !seen || session_name.is_empty() || pane_id.is_empty() {
        bail!("launch command completed without returning tmux session/pane id");
    }

    let (branch_created, worktree_created) = match &req.git_action {
        GitLaunchAction::UseAsIs => (None, None),
        GitLaunchAction::CreateBranch { branch } => (Some(branch.clone()), None),
        GitLaunchAction::CreateWorktree {
            branch,
            worktree_path,
        } => (Some(branch.clone()), Some(worktree_path.clone())),
    };

    Ok(LaunchResult {
        host: req.host.clone(),
        agent: req.agent.clone(),
        session_name,
        pane_id,
        working_dir,
        branch_created,
        worktree_created,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetachedResizeOutcome {
    Resized,
    Unchanged,
    SkippedAttached,
    SkippedNotLaunched,
    Failed,
}

fn is_valid_pane_id(pane_id: &str) -> bool {
    pane_id
        .strip_prefix('%')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

pub fn build_resize_detached_pane_script(
    sentinel: &str,
    pane_id: &str,
    cols: u16,
    rows: u16,
    tmux_bin: Option<&str>,
    tmux_socket: Option<&str>,
) -> Result<String> {
    let pane = pane_id.trim();
    if !is_valid_pane_id(pane) {
        bail!("invalid tmux pane id '{pane}'");
    }
    let cols = cols.clamp(40, 500);
    let rows = rows.clamp(12, 200);
    let quoted_sentinel = shell_quote(sentinel);
    let quoted_pane = shell_quote(pane);
    let tmux_fn = tmux_helper_fn(tmux_bin, tmux_socket);

    Ok(format!(
        r##"S={quoted_sentinel}
{tmux_fn}TAB=$(printf '\t')
META=$(run_tmux display-message -t {quoted_pane} -p "#{{session_attached}}${{TAB}}#{{@atm_launched}}${{TAB}}#{{pane_width}}${{TAB}}#{{pane_height}}" 2>/dev/null || true)
printf '%s BEGIN\n' "$S"
if [ -z "$META" ]; then
  printf 'STATUS\tFAILED\n'
else
  IFS="$TAB" read -r _att _launched _w _h <<EOF
$META
EOF
  if [ "$_launched" != "1" ]; then
    printf 'STATUS\tNOT_LAUNCHED\n'
  elif [ "$_att" != "0" ]; then
    printf 'STATUS\tATTACHED\n'
  elif [ "$_w" = "{cols}" ] && [ "$_h" = "{rows}" ]; then
    printf 'STATUS\tUNCHANGED\n'
  else
    if run_tmux resize-window -t {quoted_pane} -x {cols} -y {rows} 2>/dev/null; then
      printf 'STATUS\tRESIZED\n'
    else
      printf 'STATUS\tFAILED\n'
    fi
  fi
fi
printf '%s END\n' "$S"
"##
    ))
}

pub fn parse_resize_detached_pane_output(
    sentinel: &str,
    stdout: &str,
) -> Result<DetachedResizeOutcome> {
    let begin = format!("{sentinel} BEGIN");
    let end = format!("{sentinel} END");
    let mut active = false;
    let mut seen = false;
    let mut outcome = DetachedResizeOutcome::Failed;

    for line in stdout.lines() {
        if line == begin {
            active = true;
            seen = true;
            continue;
        }
        if line == end {
            active = false;
            continue;
        }
        if !active {
            continue;
        }
        if let Some(status) = line.strip_prefix("STATUS\t") {
            outcome = match status.trim() {
                "RESIZED" => DetachedResizeOutcome::Resized,
                "UNCHANGED" => DetachedResizeOutcome::Unchanged,
                "ATTACHED" => DetachedResizeOutcome::SkippedAttached,
                "NOT_LAUNCHED" => DetachedResizeOutcome::SkippedNotLaunched,
                _ => DetachedResizeOutcome::Failed,
            };
        }
    }

    if !seen {
        bail!("resize command did not return expected sentinel");
    }

    Ok(outcome)
}

pub async fn resize_detached_launched_pane(
    transport: &dyn HostTransport,
    pane_id: &str,
    cols: u16,
    rows: u16,
) -> Result<DetachedResizeOutcome> {
    let sentinel = generate_sentinel();
    let script = build_resize_detached_pane_script(
        &sentinel,
        pane_id,
        cols,
        rows,
        transport.tmux_bin(),
        transport.tmux_socket(),
    )?;
    let stdout = transport.exec_shell(&script).await?;
    parse_resize_detached_pane_output(&sentinel, &stdout)
}

pub async fn inspect_host_for_launch(
    transport: &dyn HostTransport,
    known_host_dirs: &[String],
    custom_agents: &[CustomAgentConfig],
) -> Result<HostLaunchInfo> {
    let sentinel = generate_sentinel();
    let script = build_host_inspect_script(
        &sentinel,
        transport.tmux_bin(),
        transport.tmux_socket(),
        custom_agents,
    );
    let stdout = transport.exec_shell(&script).await?;
    parse_host_inspect_output(
        transport.host_name(),
        &sentinel,
        &stdout,
        known_host_dirs,
        custom_agents,
    )
}

pub async fn inspect_dir_for_launch(
    transport: &dyn HostTransport,
    raw_dir: &str,
) -> Result<DirGitInfo> {
    inspect_dir_for_launch_for_agent(transport, raw_dir, None).await
}

pub async fn inspect_dir_for_launch_for_agent(
    transport: &dyn HostTransport,
    raw_dir: &str,
    agent: Option<&AgentKind>,
) -> Result<DirGitInfo> {
    let sentinel = generate_sentinel();
    let script = build_dir_inspect_script_for_agent(
        &sentinel,
        raw_dir,
        agent,
        transport.tmux_bin(),
        transport.tmux_socket(),
    );
    let stdout = transport.exec_shell(&script).await?;
    parse_dir_inspect_output(&sentinel, &stdout)
}

pub async fn execute_launch(
    transport: &dyn HostTransport,
    req: &LaunchRequest,
) -> Result<LaunchResult> {
    let sentinel = generate_sentinel();
    let script = build_launch_script(
        &sentinel,
        req,
        transport.tmux_bin(),
        transport.tmux_socket(),
    )?;
    let stdout = transport.exec_shell(&script).await?;
    parse_launch_output(&sentinel, req, &stdout)
}
