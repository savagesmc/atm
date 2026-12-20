use std::collections::HashMap;
use std::time::Instant;

use atm::github::{
    build_list_issues_script, build_pr_status_scan_script, issue_to_branch_name,
    match_pane_pr_badges, parse_list_issues_output, parse_pr_status_scan_output, CiCheckState,
    GithubIssue, PanePrStatus, PrStatusBadge,
};
use atm::launch::{validate_branch_name, DirGitInfo, HostLaunchInfo, InstalledAgent};
use atm::model::{AgentKind, AgentState, DetectionSource, PaneKey, RawPane, TrackedPane};
use atm::supervisor::{DashboardSnapshot, HostInfo};
use atm::ui::app::{AppState, InputMode};
use atm::ui::launch_modal::{GitChoice, LaunchModalState, LaunchStep, LaunchTransition};
use atm::ui::render;
use chrono::Utc;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn make_pane(host: &str, pane_id: &str, cwd: &str) -> TrackedPane {
    let now = Utc::now();
    TrackedPane {
        key: PaneKey::new(host, pane_id),
        raw: RawPane {
            pane_id: pane_id.to_string(),
            session_name: "work".to_string(),
            window_index: 0,
            window_name: "agent".to_string(),
            pane_index: 0,
            pane_pid: 1234,
            pane_current_command: "claude".to_string(),
            pane_current_path: cwd.to_string(),
            pane_title: "Claude".to_string(),
            pane_width: 120,
            pane_height: 40,
            atm_launched: true,
            captured_ansi: Some("working on PR".to_string()),
            ..RawPane::default()
        },
        agent: AgentKind::Claude,
        state: AgentState::Working {
            detail: Some("Working".to_string()),
        },
        source: DetectionSource::HookOption,
        reason: "test".to_string(),
        tokens: None,
        state_since: now,
        unacked_done: false,
        last_seen: now,
    }
}

#[test]
fn issue_to_branch_name_infers_prefix_from_labels_and_validates() {
    let feat = GithubIssue {
        number: 42,
        title: "Add GitHub issue picker & PR badges!".to_string(),
        labels: vec!["enhancement".to_string()],
    };
    let feat_branch = issue_to_branch_name(&feat);
    assert_eq!(
        feat_branch,
        "feat/issue-42-add-github-issue-picker-pr-badges"
    );
    assert!(validate_branch_name(&feat_branch).is_ok());

    let bug = GithubIssue {
        number: 17,
        title: "Crash when SSH host drops".to_string(),
        labels: vec!["Bug".to_string(), "priority:high".to_string()],
    };
    assert_eq!(
        issue_to_branch_name(&bug),
        "fix/issue-17-crash-when-ssh-host-drops"
    );

    let chore = GithubIssue {
        number: 9,
        title: "Update Cargo.lock dependencies".to_string(),
        labels: vec!["chore".to_string()],
    };
    assert_eq!(
        issue_to_branch_name(&chore),
        "chore/issue-9-update-cargo-lock-dependencies"
    );

    let refactor = GithubIssue {
        number: 88,
        title: "Split supervisor state".to_string(),
        labels: vec!["refactor".to_string()],
    };
    assert_eq!(
        issue_to_branch_name(&refactor),
        "refactor/issue-88-split-supervisor-state"
    );

    let empty_title = GithubIssue {
        number: 5,
        title: "!!!".to_string(),
        labels: vec![],
    };
    assert_eq!(issue_to_branch_name(&empty_title), "feat/issue-5");
}

#[test]
fn parse_list_issues_output_parses_json_and_degrades_cleanly_when_unavailable() {
    let sentinel = "__ATM_GH_ISSUES_TEST__";
    let script = build_list_issues_script(sentinel, "/home/dev/repos/myrepo", 20);
    assert!(script.contains("gh issue list"));
    assert!(script.contains("GH_PROMPT_DISABLED=1"));
    assert!(script.contains("command -v gh"));

    let stdout = format!(
        "noise before\n\
         {sentinel}_START\n\
         [{{\"number\":35,\"title\":\"Add GitHub intake\",\"labels\":[{{\"name\":\"enhancement\"}},{{\"name\":\"tier-4\"}}]}},{{\"number\":12,\"title\":\"Fix crash\",\"labels\":[{{\"name\":\"bug\"}}]}}]\n\
         {sentinel}_END\n"
    );
    let issues = parse_list_issues_output(&stdout, sentinel);
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0].number, 35);
    assert_eq!(issues[0].title, "Add GitHub intake");
    assert_eq!(issues[0].labels, vec!["enhancement", "tier-4"]);
    assert_eq!(issues[1].number, 12);
    assert_eq!(issues[1].labels, vec!["bug"]);

    let unavailable = format!("{sentinel}_START\nUNAVAILABLE\n{sentinel}_END\n");
    assert!(parse_list_issues_output(&unavailable, sentinel).is_empty());

    assert!(parse_list_issues_output("no markers here", sentinel).is_empty());
}

#[test]
fn parse_pr_status_scan_and_match_pane_badges_across_worktrees() {
    let sentinel = "__ATM_GH_PR_TEST__";
    let cwds = vec![
        "/home/dev/repos/myrepo".to_string(),
        "/home/dev/repos/myrepo-feat-auth".to_string(),
    ];
    let script = build_pr_status_scan_script(&cwds, sentinel);
    assert!(script.contains("gh pr list"));
    assert!(script.contains("--no-optional-locks"));
    assert!(script.contains("GH_PROMPT_DISABLED=1"));

    let prs_json = r#"[{"number":45,"headRefName":"feat/auth","state":"OPEN","isDraft":false,"url":"https://github.com/org/repo/pull/45","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"},{"status":"COMPLETED","conclusion":"SKIPPED"}]},{"number":46,"headRefName":"fix/ci","state":"OPEN","isDraft":false,"url":"https://github.com/org/repo/pull/46","statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"},{"status":"IN_PROGRESS","conclusion":""}]},{"number":47,"headRefName":"feat/broken","state":"OPEN","isDraft":true,"url":"https://github.com/org/repo/pull/47","statusCheckRollup":[{"state":"FAILURE"}]}]"#;

    let stdout = format!(
        "{sentinel}_START\n\
         CWD\t/home/dev/repos/myrepo\t/home/dev/repos/myrepo/.git\tfix/ci\n\
         CWD\t/home/dev/repos/myrepo-feat-auth\t/home/dev/repos/myrepo/.git\tfeat/auth\n\
         CWD\t/home/dev/repos/myrepo-broken\t/home/dev/repos/myrepo/.git\tfeat/broken\n\
         CWD\t/home/dev/repos/myrepo-main\t/home/dev/repos/myrepo/.git\tmain\n\
         REPO_PRS\t/home/dev/repos/myrepo/.git\t{prs_json}\n\
         {sentinel}_END\n"
    );

    let parsed = parse_pr_status_scan_output(&stdout, sentinel).expect("parse PR scan");
    assert_eq!(parsed.cwd_branches.len(), 4);
    assert_eq!(parsed.repo_prs.len(), 1);

    let mut by_host = HashMap::new();
    by_host.insert("local".to_string(), parsed);

    let panes = vec![
        make_pane("local", "%1", "/home/dev/repos/myrepo-feat-auth"),
        make_pane("local", "%2", "/home/dev/repos/myrepo"),
        make_pane("local", "%3", "/home/dev/repos/myrepo-broken"),
        make_pane("local", "%4", "/home/dev/repos/myrepo-main"),
    ];

    let badges = match_pane_pr_badges(&panes, &by_host);
    assert_eq!(badges.len(), 3);

    let b1 = badges
        .iter()
        .find(|b| b.pane == PaneKey::new("local", "%1"))
        .unwrap();
    assert_eq!(b1.badge.number, 45);
    assert_eq!(b1.badge.ci, CiCheckState::Passing);
    assert_eq!(b1.badge.format_compact(), "#45 ✓");

    let b2 = badges
        .iter()
        .find(|b| b.pane == PaneKey::new("local", "%2"))
        .unwrap();
    assert_eq!(b2.badge.number, 46);
    assert_eq!(b2.badge.ci, CiCheckState::Pending);
    assert_eq!(b2.badge.format_compact(), "#46 ●");

    let b3 = badges
        .iter()
        .find(|b| b.pane == PaneKey::new("local", "%3"))
        .unwrap();
    assert_eq!(b3.badge.number, 47);
    assert!(b3.badge.is_draft);
    assert_eq!(b3.badge.ci, CiCheckState::Failing);
    assert_eq!(b3.badge.format_compact(), "#47 ✕");
}

#[test]
fn launch_wizard_github_issue_picker_populates_branch_and_worktree_preview() {
    let mut modal = LaunchModalState::new(vec!["local".to_string()], Some("local"));
    let gen1 = match modal.confirm() {
        LaunchTransition::InspectHost { generation, .. } => generation,
        other => panic!("expected InspectHost, got {other:?}"),
    };
    modal.apply_host_info(
        gen1,
        Ok(HostLaunchInfo {
            host: "local".to_string(),
            home_dir: "/home/dev".to_string(),
            installed_agents: vec![InstalledAgent {
                kind: AgentKind::Claude,
                display_name: "Claude Code".to_string(),
                binary: "claude".to_string(),
                launch_command: "claude".to_string(),
            }],
            existing_sessions: vec![],
            suggested_dirs: vec!["/home/dev/repos/myrepo".to_string()],
        }),
    );
    assert_eq!(modal.confirm(), LaunchTransition::Stay);
    let gen2 = match modal.confirm() {
        LaunchTransition::InspectDir { generation, .. } => generation,
        other => panic!("expected InspectDir, got {other:?}"),
    };
    modal.apply_dir_info(
        gen2,
        Ok(DirGitInfo {
            abs_path: "/home/dev/repos/myrepo".to_string(),
            project_name: "myrepo".to_string(),
            is_git_repo: true,
            repo_root: Some("/home/dev/repos/myrepo".to_string()),
            repo_name: Some("myrepo".to_string()),
            repo_parent: Some("/home/dev/repos".to_string()),
            current_branch: Some("main".to_string()),
            is_protected_branch: true,
            is_dirty: false,
            existing_sessions: vec![],
            recent_sessions: vec![],
        }),
    );

    // Non-blocking GitHub issue fetch requested for the git repo.
    let (host, repo_dir, issue_gen) = modal
        .take_needed_github_issues()
        .expect("should request github issues for git repo");
    assert_eq!(host, "local");
    assert_eq!(repo_dir, "/home/dev/repos/myrepo");
    assert!(modal.take_needed_github_issues().is_none());

    modal.apply_github_issues(
        issue_gen,
        vec![
            GithubIssue {
                number: 42,
                title: "Fix login timeout".to_string(),
                labels: vec!["bug".to_string()],
            },
            GithubIssue {
                number: 55,
                title: "Add dark mode".to_string(),
                labels: vec!["enhancement".to_string()],
            },
        ],
    );

    assert_eq!(modal.selected_git_choice(), Some(GitChoice::CreateWorktree));
    assert_eq!(modal.confirm(), LaunchTransition::Stay);
    assert_eq!(modal.step, LaunchStep::BranchName);

    // Pressing Down selects issue #42 and populates branch + sibling worktree preview.
    modal.move_down();
    assert_eq!(modal.branch_input, "fix/issue-42-fix-login-timeout");
    assert_eq!(
        modal.preview_worktree_path().as_deref(),
        Some("/home/dev/repos/myrepo-fix-issue-42-fix-login-timeout")
    );

    // Pressing Down again selects issue #55.
    modal.move_down();
    assert_eq!(modal.branch_input, "feat/issue-55-add-dark-mode");
    assert_eq!(
        modal.preview_worktree_path().as_deref(),
        Some("/home/dev/repos/myrepo-feat-issue-55-add-dark-mode")
    );

    // Render BranchName step with GitHub issues visible.
    let mut app = AppState::new();
    app.mode = InputMode::Launch;
    app.launch_modal = Some(modal);
    let backend = TestBackend::new(110, 34);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|f| render::draw(f, &mut app, Instant::now()))
        .expect("render branch step with issues");
    let buf = terminal.backend().buffer();
    let mut rendered = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            rendered.push_str(buf[(x, y)].symbol());
        }
        rendered.push('\n');
    }
    assert!(
        rendered.contains("#42"),
        "rendered modal missing #42:\n{rendered}"
    );
    assert!(
        rendered.contains("#55"),
        "rendered modal missing #55:\n{rendered}"
    );
}

#[test]
fn tui_renders_pr_ci_badges_in_roster_and_preview_header() {
    let mut app = AppState::new();
    let pane = make_pane("local", "%1", "/home/dev/repos/myrepo");
    app.update_snapshot(DashboardSnapshot {
        hosts: vec![HostInfo {
            name: "local".to_string(),
            ssh_target: None,
            is_local: true,
            auto_detected: false,
            health: atm::model::HostHealth::Connected,
            tmux_version: None,
            agent_count: 1,
            last_ok: Some(Utc::now()),
        }],
        panes: vec![pane],
        unmanaged_agents: vec![],
        worktree_conflicts: vec![],
        pr_statuses: vec![PanePrStatus {
            pane: PaneKey::new("local", "%1"),
            branch: "feat/auth".to_string(),
            badge: PrStatusBadge {
                number: 45,
                state: "OPEN".to_string(),
                is_draft: false,
                ci: CiCheckState::Passing,
                url: Some("https://github.com/org/repo/pull/45".to_string()),
            },
        }],
        updated_at: Utc::now(),
    });

    let backend = TestBackend::new(140, 34);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|f| render::draw(f, &mut app, Instant::now()))
        .expect("render with PR badge");

    let buf = terminal.backend().buffer();
    let mut rendered = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            rendered.push_str(buf[(x, y)].symbol());
        }
        rendered.push('\n');
    }
    assert!(
        rendered.contains("#45 ✓"),
        "expected PR badge '#45 ✓' in rendered frame:\n{rendered}"
    );
}
