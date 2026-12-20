use std::collections::{BTreeMap, HashMap};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::launch::branch_to_slug;
use crate::model::{PaneKey, TrackedPane};
use crate::transport::probe_script::{generate_sentinel, shell_quote};
use crate::transport::HostTransport;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubIssue {
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiCheckState {
    Passing,
    Pending,
    Failing,
    Unknown,
}

impl CiCheckState {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Passing => "✓",
            Self::Pending => "●",
            Self::Failing => "✕",
            Self::Unknown => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrStatusBadge {
    pub number: u64,
    pub state: String,
    pub is_draft: bool,
    pub ci: CiCheckState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl PrStatusBadge {
    pub fn format_compact(&self) -> String {
        let sym = self.ci.symbol();
        if sym.is_empty() {
            format!("#{}", self.number)
        } else {
            format!("#{} {sym}", self.number)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanePrStatus {
    pub pane: PaneKey,
    pub branch: String,
    pub badge: PrStatusBadge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CwdGitBranch {
    pub cwd: String,
    pub common_dir: String,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoPrEntry {
    pub head_ref: String,
    pub badge: PrStatusBadge,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostPrScan {
    pub cwd_branches: Vec<CwdGitBranch>,
    pub repo_prs: BTreeMap<String, Vec<RepoPrEntry>>,
}

/// Generates a validated git branch name from a GitHub issue, inferring the branch
/// prefix (`fix/`, `chore/`, `refactor/`, or `feat/`) from issue labels.
pub fn issue_to_branch_name(issue: &GithubIssue) -> String {
    let prefix = infer_issue_branch_prefix(&issue.labels);
    let title_slug = slugify_issue_title(&issue.title);
    if title_slug.is_empty() {
        format!("{prefix}issue-{}", issue.number)
    } else {
        format!("{prefix}issue-{}-{title_slug}", issue.number)
    }
}

fn infer_issue_branch_prefix(labels: &[String]) -> &'static str {
    let has = |needle: &str| {
        labels
            .iter()
            .any(|l| l.to_ascii_lowercase().contains(needle))
    };
    if has("bug") || has("fix") {
        "fix/"
    } else if has("chore") || has("deps") || has("dependencies") {
        "chore/"
    } else if has("refactor") {
        "refactor/"
    } else {
        "feat/"
    }
}

fn slugify_issue_title(title: &str) -> String {
    let trimmed = title.trim();
    if !trimmed.chars().any(|c| c.is_ascii_alphanumeric()) {
        return String::new();
    }
    let raw = branch_to_slug(trimmed);
    if raw.len() <= 40 {
        return raw;
    }
    let mut clipped = raw[..40].to_string();
    while clipped.ends_with('-') {
        clipped.pop();
    }
    clipped
}

fn gh_path_preamble() -> &'static str {
    "for _d in \"$HOME/.local/bin\" \"$HOME/.cargo/bin\" /opt/homebrew/bin /usr/local/bin; do\n\
  [ -d \"$_d\" ] && case \":$PATH:\" in *\":$_d:\"*) ;; *) PATH=\"$_d:$PATH\" ;; esac\n\
done\n\
export PATH\n\
export GH_PROMPT_DISABLED=1\n"
}

/// Builds a read-only POSIX shell script to list open GitHub issues via `gh issue list`.
/// Degrades cleanly to `UNAVAILABLE` if `gh` is missing, unauthenticated, or the directory
/// is not a GitHub repository.
pub fn build_list_issues_script(sentinel: &str, repo_dir: &str, limit: usize) -> String {
    let q_dir = shell_quote(repo_dir.trim());
    let capped = limit.clamp(1, 50);
    let preamble = gh_path_preamble();
    format!(
        "{preamble}printf '%s\\n' '{sentinel}_START'\n\
if command -v gh >/dev/null 2>&1 && cd {q_dir} 2>/dev/null; then\n\
  _out=$(gh issue list --state open --limit {capped} --json number,title,labels 2>/dev/null || true)\n\
  if [ -n \"$_out\" ]; then\n\
    printf '%s\\n' \"$_out\"\n\
  else\n\
    printf 'UNAVAILABLE\\n'\n\
  fi\n\
else\n\
  printf 'UNAVAILABLE\\n'\n\
fi\n\
printf '%s\\n' '{sentinel}_END'\n"
    )
}

/// Parses output from `build_list_issues_script`, returning an empty list if `gh` is
/// unavailable or output cannot be parsed.
pub fn parse_list_issues_output(stdout: &str, sentinel: &str) -> Vec<GithubIssue> {
    let start_marker = format!("{sentinel}_START");
    let end_marker = format!("{sentinel}_END");

    let mut in_block = false;
    let mut saw_end = false;
    let mut payload = String::new();

    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line == start_marker {
            in_block = true;
            continue;
        }
        if line == end_marker {
            saw_end = true;
            break;
        }
        if in_block {
            if !payload.is_empty() {
                payload.push('\n');
            }
            payload.push_str(line);
        }
    }

    if !in_block || !saw_end {
        return Vec::new();
    }

    let trimmed = payload.trim();
    if trimmed.is_empty() || trimmed == "UNAVAILABLE" {
        return Vec::new();
    }

    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(trimmed) else {
        return Vec::new();
    };

    items
        .into_iter()
        .filter_map(|item| {
            let number = item.get("number")?.as_u64()?;
            let title = item.get("title")?.as_str()?.trim().to_string();
            if title.is_empty() {
                return None;
            }
            let labels = item
                .get("labels")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|l| {
                            l.get("name")
                                .and_then(Value::as_str)
                                .or_else(|| l.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(GithubIssue {
                number,
                title,
                labels,
            })
        })
        .collect()
}

pub async fn fetch_github_issues(
    transport: &dyn HostTransport,
    repo_dir: &str,
    limit: usize,
) -> Vec<GithubIssue> {
    let trimmed = repo_dir.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Vec::new();
    }
    let sentinel = generate_sentinel();
    let script = build_list_issues_script(&sentinel, trimmed, limit);
    let Ok(stdout) = transport.exec_shell(&script).await else {
        return Vec::new();
    };
    parse_list_issues_output(&stdout, &sentinel)
}

/// Builds a read-only POSIX shell script scanning active pane directories on a host:
/// resolves `(cwd, git_common_dir, branch)` via `git --no-optional-locks`, then calls
/// `gh pr list` at most once per unique repository `common_dir`.
pub fn build_pr_status_scan_script(cwds: &[String], sentinel: &str) -> String {
    let preamble = gh_path_preamble();
    let mut script = format!(
        "{preamble}printf '%s\\n' '{sentinel}_START'\n\
if ! command -v gh >/dev/null 2>&1; then\n\
  printf '%s\\n' '{sentinel}_END'\n\
  exit 0\n\
fi\n\
_SEEN_COMMONS=''\n"
    );

    for cwd in cwds {
        let trimmed = cwd.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            continue;
        }
        let q = shell_quote(trimmed);
        script.push_str(&format!(
            "if cd {q} 2>/dev/null; then\n\
  _com=$(git --no-optional-locks rev-parse --git-common-dir 2>/dev/null || true)\n\
  _br=$(git --no-optional-locks symbolic-ref --short HEAD 2>/dev/null || true)\n\
  if [ -n \"$_com\" ] && [ -n \"$_br\" ]; then\n\
    _com_abs=$(cd \"$_com\" 2>/dev/null && pwd -P || printf '%s' \"$_com\")\n\
    printf 'CWD\\t%s\\t%s\\t%s\\n' {q} \"$_com_abs\" \"$_br\"\n\
    case \"$_SEEN_COMMONS\" in\n\
      *\"|$_com_abs|\"*) ;;\n\
      *)\n\
        _SEEN_COMMONS=\"$_SEEN_COMMONS|$_com_abs|\"\n\
        _prs=$(gh pr list --state open --limit 30 --json number,headRefName,state,isDraft,url,statusCheckRollup 2>/dev/null | tr '\\n\\r' '  ' || true)\n\
        if [ -n \"$_prs\" ]; then\n\
          printf 'REPO_PRS\\t%s\\t%s\\n' \"$_com_abs\" \"$_prs\"\n\
        fi\n\
        ;;\n\
    esac\n\
  fi\n\
fi\n"
        ));
    }

    script.push_str(&format!("printf '%s\\n' '{sentinel}_END'\n"));
    script
}

pub fn parse_pr_status_scan_output(stdout: &str, sentinel: &str) -> Result<HostPrScan> {
    let start_marker = format!("{sentinel}_START");
    let end_marker = format!("{sentinel}_END");

    let mut in_block = false;
    let mut saw_end = false;
    let mut scan = HostPrScan::default();

    for raw_line in stdout.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line == start_marker {
            in_block = true;
            continue;
        }
        if line == end_marker {
            saw_end = true;
            break;
        }
        if !in_block {
            continue;
        }

        let Some((tag, rest)) = line.split_once('\t') else {
            continue;
        };
        match tag {
            "CWD" => {
                let mut parts = rest.splitn(3, '\t');
                if let (Some(cwd), Some(common_dir), Some(branch)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    let cwd = cwd.trim();
                    let common_dir = common_dir.trim();
                    let branch = branch.trim();
                    if !cwd.is_empty() && !common_dir.is_empty() && !branch.is_empty() {
                        scan.cwd_branches.push(CwdGitBranch {
                            cwd: cwd.to_string(),
                            common_dir: common_dir.to_string(),
                            branch: branch.to_string(),
                        });
                    }
                }
            }
            "REPO_PRS" => {
                if let Some((common_dir, json_str)) = rest.split_once('\t') {
                    let common_dir = common_dir.trim();
                    if common_dir.is_empty() {
                        continue;
                    }
                    let entries = parse_pr_list_json(json_str);
                    if !entries.is_empty() {
                        scan.repo_prs.insert(common_dir.to_string(), entries);
                    }
                }
            }
            _ => {}
        }
    }

    if !in_block || !saw_end {
        bail!("PR status scan did not return expected markers");
    }

    Ok(scan)
}

fn parse_pr_list_json(raw: &str) -> Vec<RepoPrEntry> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw.trim()) else {
        return Vec::new();
    };

    items
        .into_iter()
        .filter_map(|item| {
            let number = item.get("number")?.as_u64()?;
            let head_ref = item.get("headRefName")?.as_str()?.trim().to_string();
            if head_ref.is_empty() {
                return None;
            }
            let state = item
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("OPEN")
                .to_string();
            let is_draft = item
                .get("isDraft")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let ci = summarize_status_rollup(item.get("statusCheckRollup"));
            Some(RepoPrEntry {
                head_ref,
                badge: PrStatusBadge {
                    number,
                    state,
                    is_draft,
                    ci,
                    url,
                },
            })
        })
        .collect()
}

pub fn summarize_status_rollup(rollup: Option<&Value>) -> CiCheckState {
    let Some(Value::Array(items)) = rollup else {
        return CiCheckState::Unknown;
    };
    if items.is_empty() {
        return CiCheckState::Unknown;
    }

    let mut any_pending = false;
    let mut any_seen = false;

    for item in items {
        // GitHub CheckRun object: { status, conclusion }
        if item.get("status").is_some() || item.get("conclusion").is_some() {
            any_seen = true;
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_uppercase();
            let conclusion = item
                .get("conclusion")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_uppercase();

            if matches!(
                conclusion.as_str(),
                "FAILURE"
                    | "TIMED_OUT"
                    | "CANCELLED"
                    | "ACTION_REQUIRED"
                    | "STARTUP_FAILURE"
                    | "STALE"
            ) {
                return CiCheckState::Failing;
            }
            if status != "COMPLETED" || conclusion.is_empty() {
                any_pending = true;
            }
            continue;
        }

        // Legacy StatusContext object: { state }
        if let Some(state) = item.get("state").and_then(Value::as_str) {
            any_seen = true;
            match state.to_ascii_uppercase().as_str() {
                "FAILURE" | "ERROR" => return CiCheckState::Failing,
                "PENDING" | "EXPECTED" => any_pending = true,
                _ => {}
            }
        }
    }

    if !any_seen {
        CiCheckState::Unknown
    } else if any_pending {
        CiCheckState::Pending
    } else {
        CiCheckState::Passing
    }
}

pub async fn scan_host_pr_statuses(
    transport: &dyn HostTransport,
    cwds: &[String],
) -> Result<HostPrScan> {
    if cwds.is_empty() {
        return Ok(HostPrScan::default());
    }
    let sentinel = generate_sentinel();
    let script = build_pr_status_scan_script(cwds, &sentinel);
    let stdout = transport.exec_shell(&script).await?;
    parse_pr_status_scan_output(&stdout, &sentinel)
}

/// Matches active panes against per-host PR status scans using each pane's
/// working directory -> `(common_dir, branch)` mapping.
pub fn match_pane_pr_badges(
    panes: &[TrackedPane],
    host_scans: &HashMap<String, HostPrScan>,
) -> Vec<PanePrStatus> {
    let mut out = Vec::new();
    for pane in panes {
        let Some(scan) = host_scans.get(&pane.key.host) else {
            continue;
        };
        let pane_cwd = pane.raw.pane_current_path.trim();
        let Some(cwd_info) = scan.cwd_branches.iter().find(|c| c.cwd == pane_cwd) else {
            continue;
        };
        let Some(prs) = scan.repo_prs.get(&cwd_info.common_dir) else {
            continue;
        };
        let Some(pr) = prs.iter().find(|p| p.head_ref == cwd_info.branch) else {
            continue;
        };
        out.push(PanePrStatus {
            pane: pane.key.clone(),
            branch: cwd_info.branch.clone(),
            badge: pr.badge.clone(),
        });
    }
    out
}

pub fn pr_status_for_pane<'a>(
    statuses: &'a [PanePrStatus],
    key: &PaneKey,
) -> Option<&'a PanePrStatus> {
    statuses.iter().find(|s| &s.pane == key)
}
