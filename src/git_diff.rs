use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::model::{PaneKey, TrackedPane};
use crate::transport::probe_script::{generate_sentinel, shell_quote};
use crate::transport::HostTransport;

const MAX_DIFF_BYTES: usize = 512 * 1024;
const MAX_UNTRACKED_PREVIEWS: usize = 16;
const MAX_UNTRACKED_FILE_BYTES: usize = 32 * 1024;
const MAX_UNTRACKED_LINES: usize = 200;
const MAX_INLINE_TOKENS: usize = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffScope {
    #[default]
    WorkingTree,
    BranchVsBase,
}

impl DiffScope {
    pub fn toggle(self) -> Self {
        match self {
            Self::WorkingTree => Self::BranchVsBase,
            Self::BranchVsBase => Self::WorkingTree,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WorkingTree => "Working Tree",
            Self::BranchVsBase => "Branch vs Base",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffLayout {
    #[default]
    Unified,
    SideBySide,
}

impl DiffLayout {
    pub fn toggle(self) -> Self {
        match self {
            Self::Unified => Self::SideBySide,
            Self::SideBySide => Self::Unified,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unified => "Unified",
            Self::SideBySide => "Split",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
}

impl FileStatus {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "?",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Addition,
    Deletion,
    Meta,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffHunk {
    pub header: String,
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffFile {
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub additions: usize,
    pub deletions: usize,
    pub is_binary: bool,
    pub hunks: Vec<DiffHunk>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitDiffReport {
    pub is_git_repo: bool,
    pub repo_root: Option<String>,
    pub branch: Option<String>,
    pub base_ref: Option<String>,
    pub scope: DiffScope,
    pub files: Vec<DiffFile>,
    pub total_additions: usize,
    pub total_deletions: usize,
    pub truncated: bool,
}

pub async fn fetch_git_diff(
    transport: &dyn HostTransport,
    cwd: &str,
    scope: DiffScope,
) -> Result<GitDiffReport> {
    let sentinel = generate_sentinel();
    let script = build_git_diff_script(cwd, scope, &sentinel);
    let raw = transport.exec_shell(&script).await?;
    parse_git_diff_output(&raw, &sentinel, scope)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDirtyState {
    pub cwd: String,
    pub common_dir: String,
    pub worktree_root: String,
    pub modified_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeConflict {
    pub host: String,
    pub common_dir: String,
    pub path: String,
    pub panes: Vec<PaneKey>,
}

/// Builds a read-only POSIX shell script scanning `git --no-optional-locks status --porcelain`
/// across a batch of directories on a single host.
pub fn build_worktree_dirty_scan_script(cwds: &[String], sentinel: &str) -> String {
    let mut script = format!("printf '%s\\n' '{sentinel}_START'\n");
    for cwd in cwds {
        let trimmed = cwd.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            continue;
        }
        let q = shell_quote(trimmed);
        script.push_str(&format!(
            "if cd {q} 2>/dev/null; then\n\
  _top=$(git --no-optional-locks rev-parse --show-toplevel 2>/dev/null || true)\n\
  _com=$(git --no-optional-locks rev-parse --git-common-dir 2>/dev/null || true)\n\
  if [ -n \"$_top\" ] && [ -n \"$_com\" ]; then\n\
    _top_abs=$(cd \"$_top\" 2>/dev/null && pwd -P || printf '%s' \"$_top\")\n\
    _com_abs=$(cd \"$_com\" 2>/dev/null && pwd -P || printf '%s' \"$_com\")\n\
    printf 'CWD\\t%s\\n' {q}\n\
    printf 'COMMON\\t%s\\n' \"$_com_abs\"\n\
    printf 'TOP\\t%s\\n' \"$_top_abs\"\n\
    git --no-optional-locks status --porcelain -uall 2>/dev/null | head -n 400 | while IFS= read -r _st; do\n\
      [ -n \"$_st\" ] && printf 'PORCELAIN\\t%s\\n' \"$_st\"\n\
    done\n\
    printf 'END_CWD\\n'\n\
  fi\n\
fi\n"
        ));
    }
    script.push_str(&format!("printf '%s\\n' '{sentinel}_END'\n"));
    script
}

pub fn parse_worktree_dirty_scan_output(
    stdout: &str,
    sentinel: &str,
) -> Result<Vec<WorktreeDirtyState>> {
    let start_marker = format!("{sentinel}_START");
    let end_marker = format!("{sentinel}_END");

    let mut in_block = false;
    let mut saw_end = false;
    let mut out = Vec::new();

    let mut cur_cwd: Option<String> = None;
    let mut cur_common: Option<String> = None;
    let mut cur_top: Option<String> = None;
    let mut cur_files: BTreeSet<String> = BTreeSet::new();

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

        if line == "END_CWD" {
            if let (Some(cwd), Some(common_dir), Some(worktree_root)) =
                (cur_cwd.take(), cur_common.take(), cur_top.take())
            {
                out.push(WorktreeDirtyState {
                    cwd,
                    common_dir,
                    worktree_root,
                    modified_files: std::mem::take(&mut cur_files).into_iter().collect(),
                });
            } else {
                cur_files.clear();
            }
            continue;
        }

        let Some((tag, val)) = line.split_once('\t') else {
            continue;
        };
        match tag {
            "CWD" => {
                cur_cwd = Some(val.trim().to_string());
                cur_common = None;
                cur_top = None;
                cur_files.clear();
            }
            "COMMON" => cur_common = Some(val.trim().to_string()),
            "TOP" => cur_top = Some(val.trim().to_string()),
            "FILE" => {
                let path = val.trim();
                if !path.is_empty() {
                    cur_files.insert(path.to_string());
                }
            }
            "PORCELAIN" => {
                if let Some(path) = parse_porcelain_path(val) {
                    cur_files.insert(path);
                }
            }
            _ => {}
        }
    }

    if !in_block || !saw_end {
        bail!("worktree dirty scan did not return expected sentinel");
    }

    Ok(out)
}

fn parse_porcelain_path(porcelain_line: &str) -> Option<String> {
    if porcelain_line.len() < 4 {
        return None;
    }
    let rest = porcelain_line.get(3..)?.trim();
    if rest.is_empty() {
        return None;
    }
    let target = match rest.rsplit_once(" -> ") {
        Some((_, new_path)) => new_path.trim(),
        None => rest,
    };
    let unquoted = target.trim_matches('"');
    (!unquoted.is_empty()).then(|| unquoted.to_string())
}

pub async fn scan_host_worktree_dirty_files(
    transport: &dyn HostTransport,
    cwds: &[String],
) -> Result<Vec<WorktreeDirtyState>> {
    let unique: Vec<String> = cwds
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if unique.is_empty() {
        return Ok(Vec::new());
    }
    let sentinel = generate_sentinel();
    let script = build_worktree_dirty_scan_script(&unique, &sentinel);
    let stdout = transport.exec_shell(&script).await?;
    parse_worktree_dirty_scan_output(&stdout, &sentinel)
}

/// Computes overlapping modified files across active panes that live in distinct
/// sibling worktrees sharing the same git common directory on the same host.
pub fn compute_worktree_conflicts(
    panes: &[TrackedPane],
    host_dirty_states: &HashMap<String, Vec<WorktreeDirtyState>>,
) -> Vec<WorktreeConflict> {
    type ConflictKey = (String, String, String);
    type ConflictEntry = (BTreeSet<String>, Vec<PaneKey>);

    // Map: (host, common_dir, file_path) -> (distinct worktree_roots, panes)
    let mut index: BTreeMap<ConflictKey, ConflictEntry> = BTreeMap::new();

    for pane in panes {
        let Some(states) = host_dirty_states.get(&pane.key.host) else {
            continue;
        };
        let cwd = pane.raw.pane_current_path.trim();
        if cwd.is_empty() {
            continue;
        }
        let Some(state) = states.iter().find(|s| s.cwd == cwd) else {
            continue;
        };
        for file in &state.modified_files {
            let entry = index
                .entry((
                    pane.key.host.clone(),
                    state.common_dir.clone(),
                    file.clone(),
                ))
                .or_default();
            entry.0.insert(state.worktree_root.clone());
            if !entry.1.contains(&pane.key) {
                entry.1.push(pane.key.clone());
            }
        }
    }

    let mut conflicts = Vec::new();
    for ((host, common_dir, path), (roots, mut conflict_panes)) in index {
        if roots.len() >= 2 && conflict_panes.len() >= 2 {
            conflict_panes
                .sort_by(|a, b| a.host.cmp(&b.host).then_with(|| a.pane_id.cmp(&b.pane_id)));
            conflicts.push(WorktreeConflict {
                host,
                common_dir,
                path,
                panes: conflict_panes,
            });
        }
    }
    conflicts
}

pub fn conflicts_for_pane<'a>(
    conflicts: &'a [WorktreeConflict],
    key: &PaneKey,
) -> Vec<&'a WorktreeConflict> {
    conflicts.iter().filter(|c| c.panes.contains(key)).collect()
}

/// Builds a strictly read-only POSIX shell script that collects git metadata,
/// porcelain status, unified diff, and bounded previews of untracked text files.
pub fn build_git_diff_script(cwd: &str, scope: DiffScope, sentinel: &str) -> String {
    let quoted_cwd = shell_quote(cwd);
    let scope_str = match scope {
        DiffScope::WorkingTree => "working",
        DiffScope::BranchVsBase => "branch",
    };

    format!(
        r#"S={sentinel}
DIR={quoted_cwd}
SCOPE={scope_str}
printf '%s:BEGIN\n' "$S"
if ! command -v git >/dev/null 2>&1; then
  printf 'IS_GIT=0\nERROR=git not installed\n'
  printf '%s:END\n' "$S"
  exit 0
fi
ROOT=$(git --no-optional-locks -C "$DIR" rev-parse --show-toplevel 2>/dev/null || true)
if [ -z "$ROOT" ]; then
  printf 'IS_GIT=0\n'
  printf '%s:END\n' "$S"
  exit 0
fi
BRANCH=$(git --no-optional-locks -C "$ROOT" rev-parse --abbrev-ref HEAD 2>/dev/null || true)
HAS_HEAD=0
if git --no-optional-locks -C "$ROOT" rev-parse --verify HEAD >/dev/null 2>&1; then
  HAS_HEAD=1
fi
BASE_REF=""
MERGE_BASE=""
if [ "$HAS_HEAD" -eq 1 ]; then
  ORIGIN_HEAD=$(git --no-optional-locks -C "$ROOT" symbolic-ref -q --short refs/remotes/origin/HEAD 2>/dev/null || true)
  for cand in "$ORIGIN_HEAD" origin/staging origin/main origin/master staging main master develop; do
    [ -z "$cand" ] && continue
    if [ "$cand" = "$BRANCH" ]; then
      continue
    fi
    if git --no-optional-locks -C "$ROOT" rev-parse --verify "$cand" >/dev/null 2>&1; then
      MB=$(git --no-optional-locks -C "$ROOT" merge-base "$cand" HEAD 2>/dev/null || true)
      if [ -n "$MB" ]; then
        BASE_REF="$cand"
        MERGE_BASE="$MB"
        break
      fi
    fi
  done
fi
printf 'IS_GIT=1\n'
printf 'ROOT=%s\n' "$ROOT"
printf 'BRANCH=%s\n' "$BRANCH"
printf 'HAS_HEAD=%s\n' "$HAS_HEAD"
printf 'BASE_REF=%s\n' "$BASE_REF"
printf 'MERGE_BASE=%s\n' "$MERGE_BASE"

printf '%s:STATUS\n' "$S"
git --no-optional-locks -C "$ROOT" status --porcelain=v1 -uall 2>/dev/null || true

printf '%s:DIFF\n' "$S"
if [ "$SCOPE" = "branch" ] && [ -n "$MERGE_BASE" ]; then
  git --no-optional-locks -C "$ROOT" diff --no-color --no-ext-diff -U3 "$MERGE_BASE" 2>/dev/null | head -c {MAX_DIFF_BYTES} || true
elif [ "$HAS_HEAD" -eq 1 ]; then
  git --no-optional-locks -C "$ROOT" diff --no-color --no-ext-diff -U3 HEAD 2>/dev/null | head -c {MAX_DIFF_BYTES} || true
else
  {{
    git --no-optional-locks -C "$ROOT" diff --cached --no-color --no-ext-diff -U3 2>/dev/null || true
    git --no-optional-locks -C "$ROOT" diff --no-color --no-ext-diff -U3 2>/dev/null || true
  }} | head -c {MAX_DIFF_BYTES}
fi
printf '\n%s:UNTRACKED\n' "$S"
COUNT=0
git --no-optional-locks -C "$ROOT" ls-files --others --exclude-standard 2>/dev/null | while IFS= read -r rel; do
  [ -z "$rel" ] && continue
  full="$ROOT/$rel"
  [ -f "$full" ] || continue
  [ -L "$full" ] && continue
  COUNT=$((COUNT + 1))
  if [ "$COUNT" -gt {MAX_UNTRACKED_PREVIEWS} ]; then
    printf '%s:UNTRACKED_SKIP\t%s\n' "$S" "$rel"
    continue
  fi
  sz=$(wc -c < "$full" 2>/dev/null | tr -d ' ' || echo 999999)
  if [ "$sz" -gt {MAX_UNTRACKED_FILE_BYTES} ]; then
    printf '%s:UNTRACKED_BIN\t%s\n' "$S" "$rel"
    continue
  fi
  n1=$(LC_ALL=C head -c 8192 "$full" 2>/dev/null | wc -c | tr -d ' ')
  n2=$(LC_ALL=C head -c 8192 "$full" 2>/dev/null | LC_ALL=C tr -d '\000' | wc -c | tr -d ' ')
  if [ "$n1" != "$n2" ]; then
    printf '%s:UNTRACKED_BIN\t%s\n' "$S" "$rel"
    continue
  fi
  printf '%s:UNTRACKED_FILE\t%s\n' "$S" "$rel"
  head -n {MAX_UNTRACKED_LINES} "$full" 2>/dev/null || true
  printf '\n%s:UNTRACKED_EOF\n' "$S"
done
printf '%s:END\n' "$S"
"#
    )
}

pub fn parse_git_diff_output(raw: &str, sentinel: &str, scope: DiffScope) -> Result<GitDiffReport> {
    let begin_marker = format!("{sentinel}:BEGIN");
    let end_marker = format!("{sentinel}:END");
    let status_marker = format!("{sentinel}:STATUS");
    let diff_marker = format!("{sentinel}:DIFF");
    let untracked_marker = format!("{sentinel}:UNTRACKED");

    let begin_idx = raw
        .find(&begin_marker)
        .ok_or_else(|| anyhow::anyhow!("missing git diff begin sentinel"))?;
    let body = &raw[begin_idx + begin_marker.len()..];
    let body = body.strip_prefix('\n').unwrap_or(body);
    let end_idx = body
        .find(&end_marker)
        .ok_or_else(|| anyhow::anyhow!("missing git diff end sentinel"))?;
    let framed = &body[..end_idx];

    let (meta_sec, rest) = split_section(framed, &status_marker);
    let (status_sec, rest) = split_section(rest, &diff_marker);
    let (diff_sec, untracked_sec) = split_section(rest, &untracked_marker);

    let mut is_git_repo = false;
    let mut repo_root = None;
    let mut branch = None;
    let mut base_ref = None;
    let mut error_msg = None;

    for line in meta_sec.lines() {
        if let Some(v) = line.strip_prefix("IS_GIT=") {
            is_git_repo = v.trim() == "1";
        } else if let Some(v) = line.strip_prefix("ROOT=") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                repo_root = Some(trimmed.to_string());
            }
        } else if let Some(v) = line.strip_prefix("BRANCH=") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                branch = Some(trimmed.to_string());
            }
        } else if let Some(v) = line.strip_prefix("BASE_REF=") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                base_ref = Some(trimmed.to_string());
            }
        } else if let Some(v) = line.strip_prefix("ERROR=") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                error_msg = Some(trimmed.to_string());
            }
        }
    }

    if let Some(err) = error_msg {
        bail!("{err}");
    }

    if !is_git_repo {
        return Ok(GitDiffReport {
            is_git_repo: false,
            repo_root: None,
            branch: None,
            base_ref: None,
            scope,
            files: Vec::new(),
            total_additions: 0,
            total_deletions: 0,
            truncated: false,
        });
    }

    let status_map = parse_porcelain_status(status_sec);
    let truncated = diff_sec.len() >= MAX_DIFF_BYTES.saturating_sub(16);
    let mut files = parse_unified_diff(diff_sec, &status_map);

    let untracked_files = parse_untracked_section(untracked_sec, sentinel);
    for uf in untracked_files {
        if !files.iter().any(|existing| existing.path == uf.path) {
            files.push(uf);
        }
    }

    let total_additions = files.iter().map(|f| f.additions).sum();
    let total_deletions = files.iter().map(|f| f.deletions).sum();

    Ok(GitDiffReport {
        is_git_repo: true,
        repo_root,
        branch,
        base_ref,
        scope,
        files,
        total_additions,
        total_deletions,
        truncated,
    })
}

fn split_section<'a>(input: &'a str, marker: &str) -> (&'a str, &'a str) {
    let needle = format!("\n{marker}\n");
    if let Some(idx) = input.find(&needle) {
        return (&input[..idx], &input[idx + needle.len()..]);
    }
    let start_needle = format!("{marker}\n");
    if let Some(rest) = input.strip_prefix(&start_needle) {
        return ("", rest);
    }
    if let Some(idx) = input.find(marker) {
        let after = &input[idx + marker.len()..];
        let after = after.strip_prefix('\n').unwrap_or(after);
        return (&input[..idx], after);
    }
    (input, "")
}

fn parse_porcelain_status(section: &str) -> HashMap<String, FileStatus> {
    let mut map = HashMap::new();
    for line in section.lines() {
        if line.len() < 4 {
            continue;
        }
        let xy = &line[..2];
        let raw_path = line[3..].trim();
        let path = if let Some((_, dst)) = raw_path.split_once(" -> ") {
            dst.trim_matches('"').to_string()
        } else {
            raw_path.trim_matches('"').to_string()
        };
        let status = match xy {
            "??" => FileStatus::Untracked,
            s if s.contains('R') => FileStatus::Renamed,
            s if s.contains('A') => FileStatus::Added,
            s if s.contains('D') => FileStatus::Deleted,
            _ => FileStatus::Modified,
        };
        map.insert(path, status);
    }
    map
}

fn parse_unified_diff(diff: &str, status_map: &HashMap<String, FileStatus>) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut current_file: Option<DiffFile> = None;
    let mut current_hunk: Option<DiffHunk> = None;
    let mut old_line: u32 = 0;
    let mut new_line: u32 = 0;

    let flush_hunk = |file: &mut Option<DiffFile>, hunk: &mut Option<DiffHunk>| {
        if let (Some(f), Some(h)) = (file.as_mut(), hunk.take()) {
            f.hunks.push(h);
        }
    };
    let flush_file =
        |files: &mut Vec<DiffFile>, file: &mut Option<DiffFile>, hunk: &mut Option<DiffHunk>| {
            flush_hunk(file, hunk);
            if let Some(f) = file.take() {
                files.push(f);
            }
        };

    for raw_line in diff.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush_file(&mut files, &mut current_file, &mut current_hunk);
            let (old_p, new_p) = parse_diff_git_paths(rest);
            let status = status_map
                .get(&new_p)
                .copied()
                .unwrap_or(FileStatus::Modified);
            current_file = Some(DiffFile {
                path: new_p,
                old_path: if old_p.is_empty() { None } else { Some(old_p) },
                status,
                additions: 0,
                deletions: 0,
                is_binary: false,
                hunks: Vec::new(),
            });
            continue;
        }

        let Some(file) = current_file.as_mut() else {
            continue;
        };

        if current_hunk.is_none() {
            if line.starts_with("new file mode") {
                file.status = FileStatus::Added;
                continue;
            }
            if line.starts_with("deleted file mode") {
                file.status = FileStatus::Deleted;
                continue;
            }
            if let Some(from) = line.strip_prefix("rename from ") {
                file.status = FileStatus::Renamed;
                file.old_path = Some(from.to_string());
                continue;
            }
            if let Some(to) = line.strip_prefix("rename to ") {
                file.status = FileStatus::Renamed;
                file.path = to.to_string();
                continue;
            }
            if line.starts_with("Binary files ") || line == "GIT binary patch" {
                file.is_binary = true;
                continue;
            }
            if line.starts_with("index ")
                || line.starts_with("old mode ")
                || line.starts_with("new mode ")
                || line.starts_with("similarity index ")
                || line.starts_with("--- ")
                || line.starts_with("+++ ")
            {
                continue;
            }
        }

        if line.starts_with("@@ ") {
            flush_hunk(&mut current_file, &mut current_hunk);
            let (os, ns) = parse_hunk_starts(line).unwrap_or((1, 1));
            old_line = os;
            new_line = ns;
            current_hunk = Some(DiffHunk {
                header: line.to_string(),
                old_start: os,
                new_start: ns,
                lines: Vec::new(),
            });
            continue;
        }

        let Some(hunk) = current_hunk.as_mut() else {
            continue;
        };

        if let Some(text) = line.strip_prefix('+') {
            file.additions += 1;
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Addition,
                old_line: None,
                new_line: Some(new_line),
                text: text.to_string(),
            });
            new_line = new_line.saturating_add(1);
        } else if let Some(text) = line.strip_prefix('-') {
            file.deletions += 1;
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Deletion,
                old_line: Some(old_line),
                new_line: None,
                text: text.to_string(),
            });
            old_line = old_line.saturating_add(1);
        } else if let Some(text) = line.strip_prefix(' ') {
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(old_line),
                new_line: Some(new_line),
                text: text.to_string(),
            });
            old_line = old_line.saturating_add(1);
            new_line = new_line.saturating_add(1);
        } else if line.starts_with("\\ ") {
            hunk.lines.push(DiffLine {
                kind: DiffLineKind::Meta,
                old_line: None,
                new_line: None,
                text: line.to_string(),
            });
        }
    }

    flush_file(&mut files, &mut current_file, &mut current_hunk);
    files
}

fn parse_untracked_section(section: &str, sentinel: &str) -> Vec<DiffFile> {
    let file_prefix = format!("{sentinel}:UNTRACKED_FILE\t");
    let eof_marker = format!("{sentinel}:UNTRACKED_EOF");
    let bin_prefix = format!("{sentinel}:UNTRACKED_BIN\t");
    let skip_prefix = format!("{sentinel}:UNTRACKED_SKIP\t");

    let mut out = Vec::new();
    let mut active_path: Option<String> = None;
    let mut active_lines: Vec<String> = Vec::new();

    for raw_line in section.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(path) = line.strip_prefix(&file_prefix) {
            active_path = Some(path.to_string());
            active_lines.clear();
            continue;
        }
        if line == eof_marker {
            if let Some(path) = active_path.take() {
                // Trim a single synthetic trailing blank line inserted by shell printf.
                if active_lines.last().is_some_and(String::is_empty) && active_lines.len() > 1 {
                    active_lines.pop();
                }
                let count = active_lines.len();
                let diff_lines: Vec<DiffLine> = active_lines
                    .drain(..)
                    .enumerate()
                    .map(|(idx, text)| DiffLine {
                        kind: DiffLineKind::Addition,
                        old_line: None,
                        new_line: Some((idx + 1) as u32),
                        text,
                    })
                    .collect();
                let hunk = DiffHunk {
                    header: format!("@@ -0,0 +1,{count} @@ (untracked file)"),
                    old_start: 0,
                    new_start: 1,
                    lines: diff_lines,
                };
                out.push(DiffFile {
                    path,
                    old_path: None,
                    status: FileStatus::Untracked,
                    additions: count,
                    deletions: 0,
                    is_binary: false,
                    hunks: vec![hunk],
                });
            }
            continue;
        }
        if let Some(path) = line.strip_prefix(&bin_prefix) {
            out.push(DiffFile {
                path: path.to_string(),
                old_path: None,
                status: FileStatus::Untracked,
                additions: 0,
                deletions: 0,
                is_binary: true,
                hunks: Vec::new(),
            });
            continue;
        }
        if let Some(path) = line.strip_prefix(&skip_prefix) {
            out.push(DiffFile {
                path: path.to_string(),
                old_path: None,
                status: FileStatus::Untracked,
                additions: 0,
                deletions: 0,
                is_binary: false,
                hunks: vec![DiffHunk {
                    header: "@@ untracked preview omitted (file limit reached) @@".to_string(),
                    old_start: 0,
                    new_start: 0,
                    lines: Vec::new(),
                }],
            });
            continue;
        }
        if active_path.is_some() {
            active_lines.push(line.to_string());
        }
    }

    out
}

fn parse_diff_git_paths(rest: &str) -> (String, String) {
    if let Some((a, b)) = rest.split_once(" b/") {
        let old_p = a.trim().trim_matches('"');
        let old_p = old_p.strip_prefix("a/").unwrap_or(old_p);
        let new_p = b.trim().trim_matches('"');
        return (old_p.to_string(), new_p.to_string());
    }
    let mut parts = rest.split_whitespace();
    let a = parts.next().unwrap_or("").trim_matches('"');
    let b = parts.next().unwrap_or(a).trim_matches('"');
    (
        a.strip_prefix("a/").unwrap_or(a).to_string(),
        b.strip_prefix("b/").unwrap_or(b).to_string(),
    )
}

fn parse_hunk_starts(header: &str) -> Option<(u32, u32)> {
    let rest = header.strip_prefix("@@ ")?;
    let end = rest.find(" @@")?;
    let coords = &rest[..end];
    let mut parts = coords.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let old_start = old_part.split(',').next()?.parse::<u32>().ok()?;
    let new_start = new_part.split(',').next()?.parse::<u32>().ok()?;
    Some((old_start, new_start))
}

pub type ByteRange = (usize, usize);

/// Computes changed byte ranges `(old_changed_ranges, new_changed_ranges)` for
/// an adjacent deletion/addition pair so the diff renderer can highlight exact
/// modified words/tokens inside changed lines.
pub fn compute_inline_diff_ranges(old: &str, new: &str) -> (Vec<ByteRange>, Vec<ByteRange>) {
    let old_tokens = tokenize_for_inline_diff(old);
    let new_tokens = tokenize_for_inline_diff(new);
    if old_tokens.is_empty()
        || new_tokens.is_empty()
        || old_tokens.len() > MAX_INLINE_TOKENS
        || new_tokens.len() > MAX_INLINE_TOKENS
    {
        return (Vec::new(), Vec::new());
    }

    let mut prefix = 0usize;
    let min_len = old_tokens.len().min(new_tokens.len());
    while prefix < min_len && old_tokens[prefix].text == new_tokens[prefix].text {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (min_len - prefix)
        && old_tokens[old_tokens.len() - 1 - suffix].text
            == new_tokens[new_tokens.len() - 1 - suffix].text
    {
        suffix += 1;
    }

    let old_mid = &old_tokens[prefix..old_tokens.len() - suffix];
    let new_mid = &new_tokens[prefix..new_tokens.len() - suffix];

    if old_mid.is_empty() && new_mid.is_empty() {
        return (Vec::new(), Vec::new());
    }

    // Small LCS over the differing interior tokens so unchanged interior words stay soft.
    let m = old_mid.len();
    let n = new_mid.len();
    let mut dp = vec![vec![0u16; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old_mid[i].text == new_mid[j].text {
                dp[i + 1][j + 1].saturating_add(1)
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut old_changed = Vec::new();
    let mut new_changed = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if old_mid[i].text == new_mid[j].text {
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            push_merged_range(&mut old_changed, old_mid[i].start, old_mid[i].end);
            i += 1;
        } else {
            push_merged_range(&mut new_changed, new_mid[j].start, new_mid[j].end);
            j += 1;
        }
    }
    while i < m {
        push_merged_range(&mut old_changed, old_mid[i].start, old_mid[i].end);
        i += 1;
    }
    while j < n {
        push_merged_range(&mut new_changed, new_mid[j].start, new_mid[j].end);
        j += 1;
    }

    // If nearly the entire line changed, skip noisy full-line emphasis so soft tint stays clean.
    let old_changed_bytes: usize = old_changed.iter().map(|(a, b)| b - a).sum();
    let new_changed_bytes: usize = new_changed.iter().map(|(a, b)| b - a).sum();
    if old_changed_bytes * 100 > old.len().max(1) * 85
        && new_changed_bytes * 100 > new.len().max(1) * 85
    {
        return (Vec::new(), Vec::new());
    }

    (old_changed, new_changed)
}

#[derive(Debug, Clone, Copy)]
struct InlineToken<'a> {
    start: usize,
    end: usize,
    text: &'a str,
}

fn tokenize_for_inline_diff(s: &str) -> Vec<InlineToken<'_>> {
    let mut out = Vec::new();
    let mut iter = s.char_indices().peekable();
    while let Some(&(start, ch)) = iter.peek() {
        let cls = token_class(ch);
        iter.next();
        if cls == 2 {
            // Keep individual punctuation tokens separate for sharper inline diffs.
            let end = iter.peek().map(|&(i, _)| i).unwrap_or(s.len());
            out.push(InlineToken {
                start,
                end,
                text: &s[start..end],
            });
            continue;
        }
        while let Some(&(_, next_ch)) = iter.peek() {
            if token_class(next_ch) == cls {
                iter.next();
            } else {
                break;
            }
        }
        let end = iter.peek().map(|&(i, _)| i).unwrap_or(s.len());
        out.push(InlineToken {
            start,
            end,
            text: &s[start..end],
        });
    }
    out
}

fn token_class(ch: char) -> u8 {
    if ch.is_alphanumeric() || ch == '_' {
        0
    } else if ch.is_whitespace() {
        1
    } else {
        2
    }
}

fn push_merged_range(ranges: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    if let Some(last) = ranges.last_mut() {
        if last.1 == start {
            last.1 = end;
            return;
        }
    }
    ranges.push((start, end));
}
