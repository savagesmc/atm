use std::collections::HashMap;

use crate::github::{issue_to_branch_name, GithubIssue};
use crate::launch::{
    agent_supports_fork, agent_supports_resume, branch_to_slug, compute_sibling_worktree_path,
    sanitize_tmux_session_name, unique_session_name, validate_branch_name, DirGitInfo, DirListing,
    GitLaunchAction, HostLaunchInfo, InstalledAgent, LaunchRequest, SessionStartMode,
    TmuxPlacement,
};

const BRANCH_PREFIXES: &[&str] = &["feat/", "fix/", "chore/", "refactor/", ""];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirCandidate {
    pub display: String,
    pub path: String,
    pub is_current_dir: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchStep {
    Host,
    InspectingHost,
    Agent,
    Directory,
    InspectingDir,
    SessionMode,
    GitOptions,
    BranchName,
    TmuxTarget,
    Launching,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitChoice {
    CreateWorktree,
    CreateBranch,
    UseAsIs,
}

impl GitChoice {
    pub fn label(self, dir_info: &DirGitInfo) -> String {
        let branch = dir_info.current_branch.as_deref().unwrap_or("HEAD");
        match self {
            Self::CreateWorktree => {
                let repo = dir_info
                    .repo_name
                    .as_deref()
                    .unwrap_or(&dir_info.project_name);
                format!("Create git worktree + new branch (sibling ../{repo}-<slug>)")
            }
            Self::CreateBranch => {
                if dir_info.is_dirty {
                    format!(
                        "Create & switch to new branch here (carries uncommitted changes from {branch})"
                    )
                } else {
                    format!("Create & switch to new branch from '{branch}'")
                }
            }
            Self::UseAsIs => {
                if dir_info.is_protected_branch {
                    format!("Stay on protected branch '{branch}' in this checkout")
                } else {
                    format!("Use current checkout on '{branch}' as-is")
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxChoice {
    NewSession { session_name: String },
    NewWindow { session_name: String },
}

impl TmuxChoice {
    pub fn label(&self) -> String {
        match self {
            Self::NewSession { session_name } => {
                format!("Create new tmux session '{session_name}'")
            }
            Self::NewWindow { session_name } => {
                format!("Add new window to existing tmux session '{session_name}'")
            }
        }
    }

    pub fn to_placement(&self) -> TmuxPlacement {
        match self {
            Self::NewSession { session_name } => TmuxPlacement::NewSession {
                session_name: session_name.clone(),
            },
            Self::NewWindow { session_name } => TmuxPlacement::NewWindowInSession {
                session_name: session_name.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchTransition {
    Stay,
    InspectHost {
        host: String,
        generation: u64,
    },
    InspectDir {
        host: String,
        raw_dir: String,
        generation: u64,
    },
    Execute {
        req: LaunchRequest,
        generation: u64,
    },
}

#[derive(Debug, Clone)]
pub struct LaunchModalState {
    pub step: LaunchStep,
    pub generation: u64,
    pub hosts: Vec<String>,
    pub host_idx: usize,
    pub host_info: Option<HostLaunchInfo>,
    pub agent_idx: usize,
    pub dir_input: String,
    pub dir_suggestion_idx: Option<usize>,
    pub dir_listings: HashMap<String, DirListing>,
    pub dir_listing_inflight: Option<String>,
    pub dir_info: Option<DirGitInfo>,
    pub session_idx: usize,
    pub fork_selected_session: bool,
    pub git_options: Vec<GitChoice>,
    pub git_idx: usize,
    pub branch_input: String,
    pub branch_prefix_idx: usize,
    pub github_issues: Vec<GithubIssue>,
    pub github_issues_loading: bool,
    pub github_issues_fetched_for: Option<String>,
    pub github_issues_generation: u64,
    pub selected_issue_idx: Option<usize>,
    pub tmux_options: Vec<TmuxChoice>,
    pub tmux_idx: usize,
    pub error: Option<String>,
}

impl LaunchModalState {
    pub fn new(hosts: Vec<String>, preferred_host: Option<&str>) -> Self {
        let host_idx = preferred_host
            .and_then(|pref| hosts.iter().position(|h| h == pref))
            .unwrap_or(0);
        Self {
            step: LaunchStep::Host,
            generation: 1,
            hosts,
            host_idx,
            host_info: None,
            agent_idx: 0,
            dir_input: String::new(),
            dir_suggestion_idx: None,
            dir_listings: HashMap::new(),
            dir_listing_inflight: None,
            dir_info: None,
            session_idx: 0,
            fork_selected_session: false,
            git_options: Vec::new(),
            git_idx: 0,
            branch_input: "feat/".to_string(),
            branch_prefix_idx: 0,
            github_issues: Vec::new(),
            github_issues_loading: false,
            github_issues_fetched_for: None,
            github_issues_generation: 0,
            selected_issue_idx: None,
            tmux_options: Vec::new(),
            tmux_idx: 0,
            error: None,
        }
    }

    pub fn selected_host(&self) -> Option<&str> {
        self.hosts.get(self.host_idx).map(String::as_str)
    }

    pub fn selected_agent(&self) -> Option<&InstalledAgent> {
        self.host_info
            .as_ref()
            .and_then(|info| info.installed_agents.get(self.agent_idx))
    }

    pub fn selected_session_mode(&self) -> SessionStartMode {
        if self.session_idx == 0 {
            return SessionStartMode::New;
        }
        let Some(ses) = self
            .dir_info
            .as_ref()
            .and_then(|d| d.recent_sessions.get(self.session_idx - 1))
        else {
            return SessionStartMode::New;
        };
        let can_fork = self
            .selected_agent()
            .is_some_and(|a| agent_supports_fork(&a.kind));
        if self.fork_selected_session && can_fork {
            SessionStartMode::Fork {
                session_id: ses.session_id.clone(),
            }
        } else {
            SessionStartMode::Resume {
                session_id: ses.session_id.clone(),
            }
        }
    }

    pub fn has_recent_sessions(&self) -> bool {
        let supports_resume = self
            .selected_agent()
            .is_some_and(|a| agent_supports_resume(&a.kind));
        supports_resume
            && self
                .dir_info
                .as_ref()
                .is_some_and(|d| !d.recent_sessions.is_empty())
    }

    pub fn selected_agent_supports_fork(&self) -> bool {
        self.selected_agent()
            .is_some_and(|a| agent_supports_fork(&a.kind))
    }

    pub fn selected_git_choice(&self) -> Option<GitChoice> {
        self.git_options.get(self.git_idx).copied()
    }

    pub fn selected_tmux_choice(&self) -> Option<&TmuxChoice> {
        self.tmux_options.get(self.tmux_idx)
    }

    pub fn is_text_step(&self) -> bool {
        match self.step {
            LaunchStep::Directory | LaunchStep::BranchName => true,
            LaunchStep::TmuxTarget => {
                matches!(
                    self.selected_tmux_choice(),
                    Some(TmuxChoice::NewSession { .. })
                )
            }
            _ => false,
        }
    }

    /// Computes Telescope-style narrowed directory candidates for `dir_input`:
    /// - Freeform text (no leading `/` or `~/`): fuzzy/substring filters `suggested_dirs`.
    /// - Path prefix (`/...` or `~/...`): lists and filters direct subfolders of the
    ///   typed parent directory (showing `. (use <dir>)` first when ending with `/`).
    pub fn dir_candidates(&self) -> Vec<DirCandidate> {
        let trimmed = self.dir_input.trim();
        let suggested = self
            .host_info
            .as_ref()
            .map(|i| i.suggested_dirs.as_slice())
            .unwrap_or(&[]);

        if let Some((parent_key, fragment)) = browse_parent_and_fragment(trimmed) {
            let show_hidden = fragment.starts_with('.');
            let mut out = Vec::new();

            if let Some(listing) = self.dir_listings.get(&parent_key) {
                let effective_parent = if !listing.abs_parent.is_empty() {
                    listing.abs_parent.clone()
                } else {
                    parent_key.trim_end_matches('/').to_string()
                };

                if fragment.is_empty() && !effective_parent.is_empty() {
                    out.push(DirCandidate {
                        display: format!(".  (use {effective_parent})"),
                        path: effective_parent,
                        is_current_dir: true,
                    });
                }

                let mut scored: Vec<(i32, String, String)> = Vec::new();
                for sub in &listing.subdirs {
                    let base = path_basename(sub);
                    if !show_hidden && base.starts_with('.') {
                        continue;
                    }
                    if fragment.is_empty() {
                        scored.push((100, sub.clone(), format!("{base}/")));
                    } else if let Some(score) = score_dir_match(&fragment, base, sub) {
                        scored.push((score, sub.clone(), format!("{base}/")));
                    }
                }
                scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
                for (_, path, display) in scored {
                    out.push(DirCandidate {
                        display,
                        path,
                        is_current_dir: false,
                    });
                }
                return out;
            }

            // While the remote subfolder listing is loading, show matching known suggestions
            // plus the current folder if ending with `/`.
            if fragment.is_empty() {
                let clean = parent_key.trim_end_matches('/');
                let resolved = if clean.is_empty() { "/" } else { clean };
                out.push(DirCandidate {
                    display: format!(".  (use {resolved})"),
                    path: resolved.to_string(),
                    is_current_dir: true,
                });
            }
            let expanded_prefix = self.expand_home_prefix(trimmed);
            for dir in suggested {
                if dir
                    .to_ascii_lowercase()
                    .starts_with(&expanded_prefix.to_ascii_lowercase())
                    || score_dir_match(trimmed, path_basename(dir), dir).is_some()
                {
                    out.push(DirCandidate {
                        display: dir.clone(),
                        path: dir.clone(),
                        is_current_dir: false,
                    });
                }
            }
            return out;
        }

        if trimmed.is_empty() {
            return suggested
                .iter()
                .map(|dir| DirCandidate {
                    display: dir.clone(),
                    path: dir.clone(),
                    is_current_dir: false,
                })
                .collect();
        }

        let mut scored: Vec<(i32, usize, &String)> = suggested
            .iter()
            .enumerate()
            .filter_map(|(idx, dir)| {
                score_dir_match(trimmed, path_basename(dir), dir).map(|score| (score, idx, dir))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .map(|(_, _, dir)| DirCandidate {
                display: dir.clone(),
                path: dir.clone(),
                is_current_dir: false,
            })
            .collect()
    }

    /// Returns `(host, parent_dir, generation)` if the currently typed path needs a live
    /// subfolder listing fetched from the target host.
    pub fn take_needed_dir_listing(&mut self) -> Option<(String, String, u64)> {
        if self.step != LaunchStep::Directory {
            return None;
        }
        let host = self.selected_host()?.to_string();
        let (parent_key, _) = browse_parent_and_fragment(self.dir_input.trim())?;
        if self.dir_listings.contains_key(&parent_key)
            || self.dir_listing_inflight.as_deref() == Some(parent_key.as_str())
        {
            return None;
        }
        self.dir_listing_inflight = Some(parent_key.clone());
        Some((host, parent_key, self.generation))
    }

    pub fn apply_dir_listing(&mut self, generation: u64, result: Result<DirListing, String>) {
        if generation != self.generation {
            return;
        }
        match result {
            Ok(listing) => {
                if self.dir_listing_inflight.as_deref() == Some(listing.query_parent.as_str()) {
                    self.dir_listing_inflight = None;
                }
                let query_key = listing.query_parent.clone();
                if !listing.abs_parent.is_empty() {
                    let abs_key = ensure_trailing_slash(&listing.abs_parent);
                    if abs_key != query_key {
                        let mut alias = listing.clone();
                        alias.query_parent = abs_key.clone();
                        self.dir_listings.insert(abs_key, alias);
                    }
                }
                self.dir_listings.insert(query_key, listing);
                self.sync_dir_selection_after_edit();
            }
            Err(_) => {
                self.dir_listing_inflight = None;
            }
        }
    }

    pub fn is_dir_listing_loading(&self) -> bool {
        if self.step != LaunchStep::Directory {
            return false;
        }
        let Some((parent_key, _)) = browse_parent_and_fragment(self.dir_input.trim()) else {
            return false;
        };
        self.dir_listing_inflight.as_deref() == Some(parent_key.as_str())
    }

    /// Returns `(host, repo_dir, generation)` if open GitHub issues should be fetched
    /// asynchronously for the inspected git repository.
    pub fn take_needed_github_issues(&mut self) -> Option<(String, String, u64)> {
        let info = self.dir_info.as_ref()?;
        if !info.is_git_repo || self.github_issues_loading {
            return None;
        }
        let repo_dir = info
            .repo_root
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&info.abs_path);
        if self.github_issues_fetched_for.as_deref() == Some(repo_dir) {
            return None;
        }
        let host = self.selected_host()?.to_string();
        self.github_issues_loading = true;
        self.github_issues_fetched_for = Some(repo_dir.to_string());
        self.github_issues_generation = self.github_issues_generation.wrapping_add(1);
        Some((host, repo_dir.to_string(), self.github_issues_generation))
    }

    pub fn apply_github_issues(&mut self, generation: u64, issues: Vec<GithubIssue>) {
        if generation != self.github_issues_generation {
            return;
        }
        self.github_issues_loading = false;
        self.github_issues = issues;
        self.selected_issue_idx = None;
    }

    pub fn selected_github_issue(&self) -> Option<&GithubIssue> {
        self.selected_issue_idx
            .and_then(|idx| self.github_issues.get(idx))
    }

    pub fn preview_worktree_path(&self) -> Option<String> {
        if self.selected_git_choice() != Some(GitChoice::CreateWorktree) {
            return None;
        }
        let info = self.dir_info.as_ref()?;
        let parent = info.repo_parent.as_deref()?;
        let repo = info.repo_name.as_deref().unwrap_or(&info.project_name);
        let candidate = self.branch_input.trim();
        let preview_branch = if candidate.is_empty() || candidate.ends_with('/') {
            "task"
        } else {
            candidate
        };
        Some(compute_sibling_worktree_path(parent, repo, preview_branch))
    }

    pub fn move_up(&mut self) {
        self.error = None;
        match self.step {
            LaunchStep::Host if !self.hosts.is_empty() => {
                self.host_idx = if self.host_idx == 0 {
                    self.hosts.len() - 1
                } else {
                    self.host_idx - 1
                };
            }
            LaunchStep::Agent => {
                if let Some(info) = &self.host_info {
                    if !info.installed_agents.is_empty() {
                        self.agent_idx = if self.agent_idx == 0 {
                            info.installed_agents.len() - 1
                        } else {
                            self.agent_idx - 1
                        };
                    }
                }
            }
            LaunchStep::Directory => {
                let len = self.dir_candidates().len();
                if len > 0 {
                    let next = match self.dir_suggestion_idx {
                        None | Some(0) => len - 1,
                        Some(i) => i.min(len - 1).saturating_sub(1),
                    };
                    self.dir_suggestion_idx = Some(next);
                }
            }
            LaunchStep::SessionMode => {
                let len = self
                    .dir_info
                    .as_ref()
                    .map(|d| d.recent_sessions.len() + 1)
                    .unwrap_or(1);
                if len > 0 {
                    self.session_idx = if self.session_idx == 0 {
                        len - 1
                    } else {
                        self.session_idx - 1
                    };
                }
            }
            LaunchStep::GitOptions if !self.git_options.is_empty() => {
                self.git_idx = if self.git_idx == 0 {
                    self.git_options.len() - 1
                } else {
                    self.git_idx - 1
                };
            }
            LaunchStep::BranchName if !self.github_issues.is_empty() => {
                let len = self.github_issues.len();
                let next = match self.selected_issue_idx {
                    None | Some(0) => len - 1,
                    Some(i) => i.min(len - 1).saturating_sub(1),
                };
                self.select_github_issue(next);
            }
            LaunchStep::TmuxTarget if !self.tmux_options.is_empty() => {
                self.tmux_idx = if self.tmux_idx == 0 {
                    self.tmux_options.len() - 1
                } else {
                    self.tmux_idx - 1
                };
            }
            _ => {}
        }
    }

    pub fn move_down(&mut self) {
        self.error = None;
        match self.step {
            LaunchStep::Host if !self.hosts.is_empty() => {
                self.host_idx = (self.host_idx + 1) % self.hosts.len();
            }
            LaunchStep::Agent => {
                if let Some(info) = &self.host_info {
                    if !info.installed_agents.is_empty() {
                        self.agent_idx = (self.agent_idx + 1) % info.installed_agents.len();
                    }
                }
            }
            LaunchStep::Directory => {
                let len = self.dir_candidates().len();
                if len > 0 {
                    let next = match self.dir_suggestion_idx {
                        None => 0,
                        Some(i) => (i + 1) % len,
                    };
                    self.dir_suggestion_idx = Some(next);
                }
            }
            LaunchStep::SessionMode => {
                let len = self
                    .dir_info
                    .as_ref()
                    .map(|d| d.recent_sessions.len() + 1)
                    .unwrap_or(1);
                if len > 0 {
                    self.session_idx = (self.session_idx + 1) % len;
                }
            }
            LaunchStep::GitOptions if !self.git_options.is_empty() => {
                self.git_idx = (self.git_idx + 1) % self.git_options.len();
            }
            LaunchStep::BranchName if !self.github_issues.is_empty() => {
                let len = self.github_issues.len();
                let next = match self.selected_issue_idx {
                    None => 0,
                    Some(i) => (i + 1) % len,
                };
                self.select_github_issue(next);
            }
            LaunchStep::TmuxTarget if !self.tmux_options.is_empty() => {
                self.tmux_idx = (self.tmux_idx + 1) % self.tmux_options.len();
            }
            _ => {}
        }
    }

    pub fn handle_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        self.error = None;
        match self.step {
            LaunchStep::Directory => {
                self.dir_input.push(ch);
                self.sync_dir_selection_after_edit();
            }
            LaunchStep::BranchName => {
                if !ch.is_whitespace() {
                    self.branch_input.push(ch);
                    self.selected_issue_idx = None;
                }
            }
            LaunchStep::Host | LaunchStep::Agent | LaunchStep::GitOptions => match ch {
                'j' => self.move_down(),
                'k' => self.move_up(),
                _ => {}
            },
            LaunchStep::SessionMode => match ch {
                'j' => self.move_down(),
                'k' => self.move_up(),
                'f' | 'F' if self.session_idx > 0 && self.selected_agent_supports_fork() => {
                    self.fork_selected_session = !self.fork_selected_session;
                }
                _ => {}
            },
            LaunchStep::TmuxTarget => {
                if let Some(TmuxChoice::NewSession { session_name }) =
                    self.tmux_options.get_mut(self.tmux_idx)
                {
                    if session_name.len() < 48 {
                        let mapped = if ch == ' ' { '-' } else { ch };
                        if mapped.is_ascii_alphanumeric() || matches!(mapped, '-' | '_') {
                            session_name.push(mapped);
                        }
                    }
                } else {
                    match ch {
                        'j' => self.move_down(),
                        'k' => self.move_up(),
                        _ => {}
                    }
                }
            }
            LaunchStep::InspectingHost | LaunchStep::InspectingDir | LaunchStep::Launching => {}
        }
    }

    pub fn insert_pasted_text(&mut self, text: &str) {
        let single_line: String = text
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        if single_line.is_empty() {
            return;
        }
        self.error = None;
        match self.step {
            LaunchStep::Directory => {
                self.dir_input.push_str(&single_line);
                self.sync_dir_selection_after_edit();
            }
            LaunchStep::BranchName => {
                for ch in single_line.chars() {
                    if !ch.is_whitespace() {
                        self.branch_input.push(ch);
                    }
                }
                self.selected_issue_idx = None;
            }
            LaunchStep::TmuxTarget => {
                if let Some(TmuxChoice::NewSession { session_name }) =
                    self.tmux_options.get_mut(self.tmux_idx)
                {
                    for ch in single_line.chars() {
                        if session_name.len() >= 48 {
                            break;
                        }
                        let mapped = if ch == ' ' { '-' } else { ch };
                        if mapped.is_ascii_alphanumeric() || matches!(mapped, '-' | '_') {
                            session_name.push(mapped);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub fn handle_tab(&mut self) {
        self.error = None;
        match self.step {
            LaunchStep::Directory => {
                // Drill into the highlighted candidate directory (appending `/`) so its
                // subfolders load immediately below, Telescope/shell-completion style.
                let candidates = self.dir_candidates();
                if let Some(chosen) = self
                    .dir_suggestion_idx
                    .and_then(|idx| candidates.get(idx))
                    .or_else(|| candidates.first())
                {
                    self.dir_input = ensure_trailing_slash(&chosen.path);
                    self.sync_dir_selection_after_edit();
                } else if !self.dir_input.trim().is_empty() && !self.dir_input.ends_with('/') {
                    self.dir_input.push('/');
                    self.sync_dir_selection_after_edit();
                }
            }
            LaunchStep::SessionMode => {
                if self.session_idx > 0 && self.selected_agent_supports_fork() {
                    self.fork_selected_session = !self.fork_selected_session;
                }
            }
            LaunchStep::BranchName => {
                let current_prefix = BRANCH_PREFIXES[self.branch_prefix_idx];
                let rest = self
                    .branch_input
                    .strip_prefix(current_prefix)
                    .unwrap_or(&self.branch_input)
                    .to_string();
                self.branch_prefix_idx = (self.branch_prefix_idx + 1) % BRANCH_PREFIXES.len();
                let next_prefix = BRANCH_PREFIXES[self.branch_prefix_idx];
                self.branch_input = format!("{next_prefix}{rest}");
            }
            _ => {}
        }
    }

    pub fn handle_backspace(&mut self) {
        self.error = None;
        match self.step {
            LaunchStep::Directory => {
                self.dir_input.pop();
                self.sync_dir_selection_after_edit();
            }
            LaunchStep::BranchName => {
                self.branch_input.pop();
                self.selected_issue_idx = None;
            }
            LaunchStep::TmuxTarget => {
                if let Some(TmuxChoice::NewSession { session_name }) =
                    self.tmux_options.get_mut(self.tmux_idx)
                {
                    session_name.pop();
                } else {
                    self.go_back();
                }
            }
            _ => {
                self.go_back();
            }
        }
    }

    pub fn handle_clear_input(&mut self) {
        self.error = None;
        match self.step {
            LaunchStep::Directory => {
                self.dir_input.clear();
                self.sync_dir_selection_after_edit();
            }
            LaunchStep::BranchName => {
                self.branch_input.clear();
                self.selected_issue_idx = None;
            }
            LaunchStep::TmuxTarget => {
                if let Some(TmuxChoice::NewSession { session_name }) =
                    self.tmux_options.get_mut(self.tmux_idx)
                {
                    session_name.clear();
                }
            }
            _ => {}
        }
    }

    pub fn handle_delete_word(&mut self) {
        self.error = None;
        match self.step {
            LaunchStep::Directory => {
                delete_last_path_segment(&mut self.dir_input);
                self.sync_dir_selection_after_edit();
            }
            LaunchStep::BranchName => {
                delete_last_identifier_segment(&mut self.branch_input);
                self.selected_issue_idx = None;
            }
            LaunchStep::TmuxTarget => {
                if let Some(TmuxChoice::NewSession { session_name }) =
                    self.tmux_options.get_mut(self.tmux_idx)
                {
                    delete_last_identifier_segment(session_name);
                }
            }
            _ => {}
        }
    }

    pub fn go_back(&mut self) {
        self.error = None;
        self.generation = self.generation.wrapping_add(1);
        self.dir_listing_inflight = None;
        match self.step {
            LaunchStep::Host => {}
            LaunchStep::InspectingHost | LaunchStep::Agent => {
                self.step = LaunchStep::Host;
            }
            LaunchStep::Directory | LaunchStep::InspectingDir => {
                self.step = LaunchStep::Agent;
            }
            LaunchStep::SessionMode => {
                self.step = LaunchStep::Directory;
                self.sync_dir_selection_after_edit();
            }
            LaunchStep::GitOptions => {
                if self.has_recent_sessions() {
                    self.step = LaunchStep::SessionMode;
                } else {
                    self.step = LaunchStep::Directory;
                    self.sync_dir_selection_after_edit();
                }
            }
            LaunchStep::BranchName => {
                self.step = LaunchStep::GitOptions;
            }
            LaunchStep::TmuxTarget | LaunchStep::Launching => {
                let needs_branch = matches!(
                    self.selected_git_choice(),
                    Some(GitChoice::CreateWorktree | GitChoice::CreateBranch)
                );
                if self.dir_info.as_ref().is_some_and(|d| d.is_git_repo) {
                    self.step = if needs_branch {
                        LaunchStep::BranchName
                    } else {
                        LaunchStep::GitOptions
                    };
                } else if self.has_recent_sessions() {
                    self.step = LaunchStep::SessionMode;
                } else {
                    self.step = LaunchStep::Directory;
                    self.sync_dir_selection_after_edit();
                }
            }
        }
    }

    pub fn confirm(&mut self) -> LaunchTransition {
        self.error = None;
        match self.step {
            LaunchStep::Host => {
                let Some(host) = self.selected_host().map(str::to_string) else {
                    self.error = Some("No connected hosts available".to_string());
                    return LaunchTransition::Stay;
                };
                self.generation = self.generation.wrapping_add(1);
                self.step = LaunchStep::InspectingHost;
                LaunchTransition::InspectHost {
                    host,
                    generation: self.generation,
                }
            }
            LaunchStep::Agent => {
                let has_agent = self.selected_agent().is_some();
                if !has_agent {
                    self.error = Some("No installed agents detected on this host".to_string());
                    return LaunchTransition::Stay;
                }
                self.step = LaunchStep::Directory;
                self.sync_dir_selection_after_edit();
                LaunchTransition::Stay
            }
            LaunchStep::Directory => {
                let candidates = self.dir_candidates();
                let selected_path = self
                    .dir_suggestion_idx
                    .and_then(|idx| candidates.get(idx))
                    .map(|c| c.path.clone())
                    .unwrap_or_else(|| self.dir_input.trim().to_string());
                if selected_path.is_empty() {
                    self.error = Some("Enter or select a directory path".to_string());
                    return LaunchTransition::Stay;
                }
                let Some(host) = self.selected_host().map(str::to_string) else {
                    return LaunchTransition::Stay;
                };
                self.dir_input = selected_path.clone();
                self.generation = self.generation.wrapping_add(1);
                self.dir_listing_inflight = None;
                self.step = LaunchStep::InspectingDir;
                LaunchTransition::InspectDir {
                    host,
                    raw_dir: selected_path,
                    generation: self.generation,
                }
            }
            LaunchStep::SessionMode => {
                if self.dir_info.as_ref().is_some_and(|d| d.is_git_repo) {
                    self.step = LaunchStep::GitOptions;
                } else {
                    self.prepare_tmux_step();
                    self.step = LaunchStep::TmuxTarget;
                }
                LaunchTransition::Stay
            }
            LaunchStep::GitOptions => match self.selected_git_choice() {
                Some(GitChoice::CreateWorktree | GitChoice::CreateBranch) => {
                    if self.branch_input.trim().is_empty() {
                        self.branch_prefix_idx = 0;
                        self.branch_input = BRANCH_PREFIXES[0].to_string();
                    }
                    self.step = LaunchStep::BranchName;
                    LaunchTransition::Stay
                }
                Some(GitChoice::UseAsIs) | None => {
                    self.prepare_tmux_step();
                    self.step = LaunchStep::TmuxTarget;
                    LaunchTransition::Stay
                }
            },
            LaunchStep::BranchName => match validate_branch_name(&self.branch_input) {
                Ok(valid) => {
                    self.branch_input = valid;
                    self.prepare_tmux_step();
                    self.step = LaunchStep::TmuxTarget;
                    LaunchTransition::Stay
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                    LaunchTransition::Stay
                }
            },
            LaunchStep::TmuxTarget => {
                if let Some(TmuxChoice::NewSession { session_name }) = self.selected_tmux_choice() {
                    if session_name.trim().is_empty() {
                        self.error = Some("Session name must not be empty".to_string());
                        return LaunchTransition::Stay;
                    }
                }
                let Some(req) = self.build_launch_request() else {
                    self.error = Some("Incomplete launch selection".to_string());
                    return LaunchTransition::Stay;
                };
                self.generation = self.generation.wrapping_add(1);
                self.step = LaunchStep::Launching;
                LaunchTransition::Execute {
                    req,
                    generation: self.generation,
                }
            }
            LaunchStep::InspectingHost | LaunchStep::InspectingDir | LaunchStep::Launching => {
                LaunchTransition::Stay
            }
        }
    }

    pub fn apply_host_info(&mut self, generation: u64, result: Result<HostLaunchInfo, String>) {
        if generation != self.generation || self.step != LaunchStep::InspectingHost {
            return;
        }
        match result {
            Ok(info) => {
                self.dir_input.clear();
                self.dir_listings.clear();
                self.dir_listing_inflight = None;
                self.dir_suggestion_idx = if info.suggested_dirs.is_empty() {
                    None
                } else {
                    Some(0)
                };
                self.agent_idx = 0;
                self.host_info = Some(info);
                self.error = None;
                self.step = LaunchStep::Agent;
            }
            Err(err) => {
                self.error = Some(err);
                self.step = LaunchStep::Host;
            }
        }
    }

    pub fn apply_dir_info(&mut self, generation: u64, result: Result<DirGitInfo, String>) {
        if generation != self.generation || self.step != LaunchStep::InspectingDir {
            return;
        }
        match result {
            Ok(info) => {
                let is_git = info.is_git_repo;
                let protected = info.is_protected_branch;
                let has_recent = !info.recent_sessions.is_empty()
                    && self
                        .selected_agent()
                        .is_some_and(|a| agent_supports_resume(&a.kind));
                self.dir_input = info.abs_path.clone();
                self.dir_info = Some(info);
                self.session_idx = 0;
                self.fork_selected_session = false;
                self.github_issues.clear();
                self.github_issues_loading = false;
                self.github_issues_fetched_for = None;
                self.selected_issue_idx = None;
                self.error = None;

                if is_git {
                    self.git_options = if protected {
                        vec![
                            GitChoice::CreateWorktree,
                            GitChoice::CreateBranch,
                            GitChoice::UseAsIs,
                        ]
                    } else {
                        vec![
                            GitChoice::UseAsIs,
                            GitChoice::CreateWorktree,
                            GitChoice::CreateBranch,
                        ]
                    };
                    self.git_idx = 0;
                } else {
                    self.git_options = vec![GitChoice::UseAsIs];
                    self.git_idx = 0;
                }

                if has_recent {
                    self.step = LaunchStep::SessionMode;
                } else if is_git {
                    self.step = LaunchStep::GitOptions;
                } else {
                    self.prepare_tmux_step();
                    self.step = LaunchStep::TmuxTarget;
                }
            }
            Err(err) => {
                self.error = Some(err);
                self.step = LaunchStep::Directory;
                self.sync_dir_selection_after_edit();
            }
        }
    }

    pub fn apply_launch_error(&mut self, generation: u64, err: String) {
        if generation != self.generation || self.step != LaunchStep::Launching {
            return;
        }
        self.error = Some(err);
        self.step = LaunchStep::TmuxTarget;
    }

    fn select_github_issue(&mut self, idx: usize) {
        if let Some(issue) = self.github_issues.get(idx) {
            self.selected_issue_idx = Some(idx);
            self.branch_input = issue_to_branch_name(issue);
            if let Some(pos) = BRANCH_PREFIXES
                .iter()
                .position(|p| !p.is_empty() && self.branch_input.starts_with(p))
            {
                self.branch_prefix_idx = pos;
            }
        }
    }

    fn sync_dir_selection_after_edit(&mut self) {
        let len = self.dir_candidates().len();
        self.dir_suggestion_idx = if len == 0 { None } else { Some(0) };
    }

    fn expand_home_prefix(&self, raw: &str) -> String {
        if let Some(home) = self
            .host_info
            .as_ref()
            .map(|i| i.home_dir.as_str())
            .filter(|h| !h.is_empty())
        {
            if raw == "~" {
                return home.to_string();
            }
            if let Some(rest) = raw.strip_prefix("~/") {
                return format!("{}/{rest}", home.trim_end_matches('/'));
            }
        }
        raw.to_string()
    }

    fn prepare_tmux_step(&mut self) {
        let Some(dir_info) = &self.dir_info else {
            self.tmux_options = vec![TmuxChoice::NewSession {
                session_name: "agent".to_string(),
            }];
            self.tmux_idx = 0;
            return;
        };

        let existing = &dir_info.existing_sessions;
        let project_sess = sanitize_tmux_session_name(&dir_info.project_name);

        let preferred_new = match self.selected_git_choice() {
            Some(GitChoice::CreateWorktree) => {
                let repo = dir_info
                    .repo_name
                    .as_deref()
                    .unwrap_or(&dir_info.project_name);
                let slug = branch_to_slug(&self.branch_input);
                unique_session_name(&format!("{repo}-{slug}"), existing)
            }
            _ => unique_session_name(&project_sess, existing),
        };

        let mut opts = vec![TmuxChoice::NewSession {
            session_name: preferred_new,
        }];
        if existing.iter().any(|s| s == &project_sess) {
            opts.push(TmuxChoice::NewWindow {
                session_name: project_sess,
            });
        }

        self.tmux_options = opts;
        self.tmux_idx = 0;
    }

    fn build_launch_request(&self) -> Option<LaunchRequest> {
        let host = self.selected_host()?.to_string();
        let agent = self.selected_agent()?;
        let dir_info = self.dir_info.as_ref()?;
        let tmux_choice = self.selected_tmux_choice()?;

        let git_action = match self.selected_git_choice() {
            Some(GitChoice::CreateWorktree) => {
                let branch = self.branch_input.trim().to_string();
                let parent = dir_info.repo_parent.as_deref()?;
                let repo = dir_info
                    .repo_name
                    .as_deref()
                    .unwrap_or(&dir_info.project_name);
                let worktree_path = compute_sibling_worktree_path(parent, repo, &branch);
                GitLaunchAction::CreateWorktree {
                    branch,
                    worktree_path,
                }
            }
            Some(GitChoice::CreateBranch) => GitLaunchAction::CreateBranch {
                branch: self.branch_input.trim().to_string(),
            },
            Some(GitChoice::UseAsIs) | None => GitLaunchAction::UseAsIs,
        };

        Some(LaunchRequest {
            host,
            agent: agent.kind.clone(),
            launch_command: agent.launch_command.clone(),
            base_dir: dir_info.abs_path.clone(),
            repo_root: dir_info.repo_root.clone(),
            git_action,
            tmux_placement: tmux_choice.to_placement(),
            session_mode: self.selected_session_mode(),
            initial_size: None,
        })
    }
}

fn delete_last_path_segment(input: &mut String) {
    if input.is_empty() {
        return;
    }
    if input == "/" {
        input.clear();
        return;
    }
    while input.ends_with('/') && input.len() > 1 {
        input.pop();
    }
    if let Some(slash_idx) = input.rfind('/') {
        input.truncate(slash_idx + 1);
    } else {
        input.clear();
    }
}

fn delete_last_identifier_segment(input: &mut String) {
    while input
        .chars()
        .last()
        .is_some_and(|c| matches!(c, '/' | '-' | '_'))
    {
        input.pop();
    }
    while input
        .chars()
        .last()
        .is_some_and(|c| !matches!(c, '/' | '-' | '_'))
    {
        input.pop();
    }
}

pub fn browse_parent_and_fragment(input: &str) -> Option<(String, String)> {
    let trimmed = input.trim();
    if !(trimmed.starts_with('/') || trimmed.starts_with("~/")) {
        return None;
    }
    if trimmed.ends_with('/') {
        return Some((trimmed.to_string(), String::new()));
    }
    let last_slash = trimmed.rfind('/')?;
    let (parent, frag) = trimmed.split_at(last_slash + 1);
    Some((parent.to_string(), frag.to_string()))
}

fn ensure_trailing_slash(path: &str) -> String {
    if path.ends_with('/') {
        path.to_string()
    } else {
        format!("{path}/")
    }
}

fn path_basename(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// Telescope-style case-insensitive ranking:
/// basename prefix > basename substring > full-path substring > fuzzy subsequence.
fn score_dir_match(query: &str, basename: &str, full_path: &str) -> Option<i32> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let base_l = basename.to_ascii_lowercase();
    let full_l = full_path.to_ascii_lowercase();

    if base_l == q {
        return Some(1000);
    }
    if base_l.starts_with(&q) {
        return Some(800 - (base_l.len().saturating_sub(q.len()) as i32).min(200));
    }
    if let Some(pos) = base_l.find(&q) {
        return Some(600 - (pos as i32).min(150));
    }
    if let Some(pos) = full_l.find(&q) {
        return Some(400 - (pos as i32).min(150));
    }
    // Multi-word AND substring match (e.g. "repos helper")
    let terms: Vec<&str> = q.split_whitespace().collect();
    if terms.len() > 1 && terms.iter().all(|t| full_l.contains(t)) {
        return Some(350);
    }
    // Fuzzy subsequence match on basename first, then full path.
    if let Some(bonus) = fuzzy_subsequence_score(&q, &base_l) {
        return Some(250 + bonus);
    }
    if let Some(bonus) = fuzzy_subsequence_score(&q, &full_l) {
        return Some(100 + bonus);
    }
    None
}

fn fuzzy_subsequence_score(needle: &str, haystack: &str) -> Option<i32> {
    let mut h_chars = haystack.chars().enumerate();
    let mut consecutive = 0i32;
    let mut prev_idx: Option<usize> = None;
    let mut score = 0i32;
    for nc in needle.chars() {
        let mut matched = None;
        for (idx, hc) in h_chars.by_ref() {
            if hc == nc {
                matched = Some(idx);
                break;
            }
        }
        let idx = matched?;
        if prev_idx.is_some_and(|p| idx == p + 1) {
            consecutive += 1;
            score += 10 + consecutive * 2;
        } else {
            consecutive = 0;
            score += 2;
        }
        prev_idx = Some(idx);
    }
    Some(score.min(120))
}
