use std::time::Instant;

use atm::config::CustomAgentConfig;
use atm::launch::{
    branch_to_slug, build_agent_launch_command, build_dir_inspect_script_for_agent,
    build_host_inspect_script, build_resize_detached_pane_script, compute_sibling_worktree_path,
    extract_launch_binary, is_protected_branch, parse_dir_inspect_output,
    parse_host_inspect_output, parse_launch_output, parse_list_subdirs_output,
    parse_resize_detached_pane_output, sanitize_tmux_session_name, unique_session_name,
    validate_branch_name, DetachedResizeOutcome, DirGitInfo, DirListing, GitLaunchAction,
    HostLaunchInfo, InstalledAgent, LaunchRequest, ResumableSession, SessionStartMode,
    TmuxPlacement,
};
use atm::model::{AgentKind, PaneKey};
use atm::ui::app::{AppState, InputMode};
use atm::ui::keymap::{map_key_event, UiCommand};
use atm::ui::launch_modal::{
    GitChoice, LaunchModalState, LaunchStep, LaunchTransition, TmuxChoice,
};
use atm::ui::render;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

#[test]
fn launch_validation_slug_and_naming_helpers() {
    assert!(is_protected_branch("main"));
    assert!(is_protected_branch("MASTER"));
    assert!(is_protected_branch("develop"));
    assert!(is_protected_branch("dev"));
    assert!(is_protected_branch("staging"));
    assert!(is_protected_branch("STAGING"));
    assert!(!is_protected_branch("feat/launch-agent"));

    let dirty_info = DirGitInfo {
        abs_path: "/home/dev/repos/myrepo".to_string(),
        project_name: "myrepo".to_string(),
        is_git_repo: true,
        repo_root: Some("/home/dev/repos/myrepo".to_string()),
        repo_name: Some("myrepo".to_string()),
        repo_parent: Some("/home/dev/repos".to_string()),
        current_branch: Some("staging".to_string()),
        is_protected_branch: true,
        is_dirty: true,
        existing_sessions: vec![],
        recent_sessions: vec![],
    };
    assert!(GitChoice::CreateBranch
        .label(&dirty_info)
        .contains("carries uncommitted changes"));

    assert_eq!(
        validate_branch_name("feat/new-agent").unwrap(),
        "feat/new-agent"
    );
    assert!(validate_branch_name("").is_err());
    assert!(validate_branch_name("bad branch").is_err());
    assert!(validate_branch_name("-leading-dash").is_err());
    assert!(validate_branch_name("feat..bad").is_err());
    assert!(validate_branch_name("feat@{1}").is_err());
    assert!(validate_branch_name("feat.lock").is_err());
    assert!(validate_branch_name("feat:bad").is_err());

    assert_eq!(branch_to_slug("feat/auth-v2"), "feat-auth-v2");
    assert_eq!(
        compute_sibling_worktree_path("/home/dev/repos", "myrepo", "feat/auth-v2"),
        "/home/dev/repos/myrepo-feat-auth-v2"
    );

    assert_eq!(sanitize_tmux_session_name("my.proj:1/foo"), "my-proj-1-foo");
    assert_eq!(sanitize_tmux_session_name("   "), "agent");

    let existing = vec!["myrepo".to_string(), "myrepo-2".to_string()];
    assert_eq!(unique_session_name("myrepo", &existing), "myrepo-3");
    assert_eq!(unique_session_name("other", &existing), "other");
}

#[test]
fn launch_parsers_frame_sentinels_and_ignore_motd_noise() {
    let sentinel = "__ATM_TEST_LAUNCH__";
    let custom_agents = vec![CustomAgentConfig {
        name: "my-agent".to_string(),
        process_patterns: vec!["my-agent-cli".to_string()],
        waiting_patterns: vec![],
        working_patterns: vec![],
        launch_command: Some("FOO=bar my-agent-cli --interactive".to_string()),
    }];
    assert_eq!(
        extract_launch_binary("FOO=bar my-agent-cli --interactive"),
        Some("my-agent-cli")
    );
    let inspect_script = build_host_inspect_script(sentinel, None, None, &custom_agents);
    assert!(inspect_script.contains("CUSTOM_AGENT"));
    assert!(inspect_script.contains("my-agent-cli"));

    let host_stdout = format!(
        "Welcome banner noise\n\
         AGENT\tfake\tfake\n\
         {sentinel} BEGIN\n\
         HOME\t/home/dev\n\
         AGENT\tclaude\tclaude\n\
         AGENT\topencode\topencode\n\
         CUSTOM_AGENT\tmy-agent\tmy-agent-cli\n\
         SESSION\tmyrepo\n\
         DIR\t/home/dev/repos/myrepo\n\
         {sentinel} END\n\
         trailing noise\n"
    );
    let host_info = parse_host_inspect_output(
        "devbox",
        sentinel,
        &host_stdout,
        &["/home/dev/repos/active".to_string()],
        &custom_agents,
    )
    .expect("parse host inspect");
    assert_eq!(host_info.home_dir, "/home/dev");
    assert_eq!(host_info.installed_agents.len(), 3);
    assert_eq!(host_info.installed_agents[0].kind, AgentKind::Claude);
    assert_eq!(host_info.installed_agents[1].kind, AgentKind::OpenCode);
    assert_eq!(
        host_info.installed_agents[2].kind,
        AgentKind::Custom("my-agent".to_string())
    );
    assert_eq!(
        host_info.installed_agents[2].launch_command,
        "FOO=bar my-agent-cli --interactive"
    );
    assert_eq!(host_info.existing_sessions, vec!["myrepo"]);
    assert_eq!(
        host_info.suggested_dirs,
        vec![
            "/home/dev/repos/active",
            "/home/dev/repos/myrepo",
            "/home/dev"
        ]
    );

    let dir_stdout = format!(
        "{sentinel} BEGIN\n\
         ABS\t/home/dev/repos/myrepo\n\
         NAME\tmyrepo\n\
         GIT\t1\n\
         REPO_ROOT\t/home/dev/repos/myrepo\n\
         REPO_NAME\tmyrepo\n\
         REPO_PARENT\t/home/dev/repos\n\
         BRANCH\tmain\n\
         DIRTY\t1\n\
         SESSION\tmyrepo\n\
         {sentinel} END\n"
    );
    let dir_info = parse_dir_inspect_output(sentinel, &dir_stdout).expect("parse dir");
    assert!(dir_info.is_git_repo);
    assert!(dir_info.is_protected_branch);
    assert!(dir_info.is_dirty);
    assert_eq!(dir_info.current_branch.as_deref(), Some("main"));
    assert_eq!(dir_info.repo_parent.as_deref(), Some("/home/dev/repos"));

    let req = LaunchRequest {
        host: "devbox".to_string(),
        agent: AgentKind::Claude,
        launch_command: "claude".to_string(),
        base_dir: "/home/dev/repos/myrepo".to_string(),
        repo_root: Some("/home/dev/repos/myrepo".to_string()),
        git_action: GitLaunchAction::CreateWorktree {
            branch: "feat/demo".to_string(),
            worktree_path: "/home/dev/repos/myrepo-feat-demo".to_string(),
        },
        tmux_placement: TmuxPlacement::NewSession {
            session_name: "myrepo-feat-demo".to_string(),
        },
        session_mode: SessionStartMode::New,
        initial_size: Some((118, 40)),
    };
    let script =
        atm::launch::build_launch_script(sentinel, &req, None, None).expect("build script");
    assert!(script.contains("-x 118 -y 40"));
    assert!(script.contains("@atm_launched 1"));
    assert!(script.contains("resize-window -t \"$PANE_ID\" -x 118 -y 40"));
    assert!(script.contains("client-attached 'set-window-option -u window-size'"));
    assert!(script.contains("client-session-changed 'set-window-option -u window-size'"));

    let resize_script =
        build_resize_detached_pane_script(sentinel, "%42", 140, 46, None, None).expect("resize");
    assert!(resize_script.contains("@atm_launched"));
    assert!(resize_script.contains("resize-window -t '%42' -x 140 -y 46"));
    assert_eq!(
        parse_resize_detached_pane_output(
            sentinel,
            &format!("{sentinel} BEGIN\nSTATUS\tRESIZED\n{sentinel} END\n")
        )
        .expect("parse resized"),
        DetachedResizeOutcome::Resized
    );
    assert_eq!(
        parse_resize_detached_pane_output(
            sentinel,
            &format!("{sentinel} BEGIN\nSTATUS\tATTACHED\n{sentinel} END\n")
        )
        .expect("parse attached"),
        DetachedResizeOutcome::SkippedAttached
    );
    assert_eq!(
        parse_resize_detached_pane_output(
            sentinel,
            &format!("{sentinel} BEGIN\nSTATUS\tNOT_LAUNCHED\n{sentinel} END\n")
        )
        .expect("parse not launched"),
        DetachedResizeOutcome::SkippedNotLaunched
    );
    let launch_stdout = format!(
        "{sentinel} BEGIN\n\
         CREATED\tmyrepo-feat-demo\t%42\n\
         DIR\t/home/dev/repos/myrepo-feat-demo\n\
         {sentinel} END\n"
    );
    let launched = parse_launch_output(sentinel, &req, &launch_stdout).expect("parse launch");
    assert_eq!(launched.session_name, "myrepo-feat-demo");
    assert_eq!(launched.pane_id, "%42");
    assert_eq!(
        launched.worktree_created.as_deref(),
        Some("/home/dev/repos/myrepo-feat-demo")
    );
}

#[test]
fn launch_wizard_walks_git_worktree_and_existing_tmux_session_choices() {
    // Keymap opens launch modal on N and + without stealing n (SelectNextAttention).
    assert_eq!(
        map_key_event(
            InputMode::Browse,
            KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT)
        ),
        UiCommand::EnterLaunch
    );
    assert_eq!(
        map_key_event(
            InputMode::Browse,
            KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE)
        ),
        UiCommand::EnterLaunch
    );

    let mut modal = LaunchModalState::new(
        vec!["local".to_string(), "devbox".to_string()],
        Some("devbox"),
    );
    assert_eq!(modal.selected_host(), Some("devbox"));

    // Step 1 -> InspectHost
    let t1 = modal.confirm();
    let gen1 = match t1 {
        LaunchTransition::InspectHost { host, generation } => {
            assert_eq!(host, "devbox");
            generation
        }
        other => panic!("expected InspectHost, got {other:?}"),
    };
    assert_eq!(modal.step, LaunchStep::InspectingHost);

    // Stale generation response is ignored.
    modal.apply_host_info(gen1 + 99, Err("stale".to_string()));
    assert_eq!(modal.step, LaunchStep::InspectingHost);

    modal.apply_host_info(
        gen1,
        Ok(HostLaunchInfo {
            host: "devbox".to_string(),
            home_dir: "/home/dev".to_string(),
            installed_agents: vec![
                InstalledAgent {
                    kind: AgentKind::Claude,
                    display_name: "Claude Code".to_string(),
                    binary: "claude".to_string(),
                    launch_command: "claude".to_string(),
                },
                InstalledAgent {
                    kind: AgentKind::OpenCode,
                    display_name: "OpenCode".to_string(),
                    binary: "opencode".to_string(),
                    launch_command: "opencode".to_string(),
                },
            ],
            existing_sessions: vec!["myrepo".to_string()],
            suggested_dirs: vec!["/home/dev/repos/myrepo".to_string()],
        }),
    );
    assert_eq!(modal.step, LaunchStep::Agent);

    // Pick second agent (OpenCode) -> Step 3 Directory (starts empty with top match highlighted)
    modal.move_down();
    assert_eq!(modal.selected_agent().unwrap().kind, AgentKind::OpenCode);
    assert_eq!(modal.confirm(), LaunchTransition::Stay);
    assert_eq!(modal.step, LaunchStep::Directory);
    assert_eq!(modal.dir_input, "");
    assert_eq!(modal.dir_candidates()[0].path, "/home/dev/repos/myrepo");

    // Step 3 -> InspectDir picks the highlighted Telescope candidate on Enter
    let gen2 = match modal.confirm() {
        LaunchTransition::InspectDir {
            host,
            raw_dir,
            generation,
        } => {
            assert_eq!(host, "devbox");
            assert_eq!(raw_dir, "/home/dev/repos/myrepo");
            generation
        }
        other => panic!("expected InspectDir, got {other:?}"),
    };

    // Repo on protected `main` with existing tmux session `myrepo`.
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
            existing_sessions: vec!["myrepo".to_string()],
            recent_sessions: vec![],
        }),
    );
    assert_eq!(modal.step, LaunchStep::GitOptions);
    // Default option on protected branch is CreateWorktree.
    assert_eq!(modal.selected_git_choice(), Some(GitChoice::CreateWorktree));

    // Confirm worktree -> Step 4b BranchName
    assert_eq!(modal.confirm(), LaunchTransition::Stay);
    assert_eq!(modal.step, LaunchStep::BranchName);
    assert_eq!(modal.branch_input, "feat/");
    modal.handle_tab();
    assert_eq!(modal.branch_input, "fix/");
    for ch in "auth-bug".chars() {
        modal.handle_char(ch);
    }
    assert_eq!(
        modal.preview_worktree_path().as_deref(),
        Some("/home/dev/repos/myrepo-fix-auth-bug")
    );

    // Confirm branch -> Step 5 TmuxTarget (offers both new session AND new window in existing `myrepo`).
    assert_eq!(modal.confirm(), LaunchTransition::Stay);
    assert_eq!(modal.step, LaunchStep::TmuxTarget);
    assert_eq!(modal.tmux_options.len(), 2);
    assert_eq!(
        modal.tmux_options[0],
        TmuxChoice::NewSession {
            session_name: "myrepo-fix-auth-bug".to_string()
        }
    );
    assert_eq!(
        modal.tmux_options[1],
        TmuxChoice::NewWindow {
            session_name: "myrepo".to_string()
        }
    );

    // Choose adding a new window to existing `myrepo` and confirm -> Execute.
    modal.move_down();
    let req = match modal.confirm() {
        LaunchTransition::Execute { req, .. } => req,
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(req.host, "devbox");
    assert_eq!(req.agent, AgentKind::OpenCode);
    assert_eq!(
        req.git_action,
        GitLaunchAction::CreateWorktree {
            branch: "fix/auth-bug".to_string(),
            worktree_path: "/home/dev/repos/myrepo-fix-auth-bug".to_string(),
        }
    );
    assert_eq!(
        req.tmux_placement,
        TmuxPlacement::NewWindowInSession {
            session_name: "myrepo".to_string()
        }
    );

    // Render smoke test across launch modal steps.
    let mut app = AppState::new();
    app.mode = InputMode::Launch;
    app.launch_modal = Some(modal);
    app.pending_select_key = Some(PaneKey::new("devbox", "%99"));
    let backend = TestBackend::new(120, 34);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    let now = Instant::now();
    for step in [
        LaunchStep::Host,
        LaunchStep::InspectingHost,
        LaunchStep::Agent,
        LaunchStep::Directory,
        LaunchStep::InspectingDir,
        LaunchStep::GitOptions,
        LaunchStep::BranchName,
        LaunchStep::TmuxTarget,
        LaunchStep::Launching,
    ] {
        app.launch_modal.as_mut().unwrap().step = step;
        terminal
            .draw(|f| render::draw(f, &mut app, now))
            .expect("render launch step");
    }
}

#[test]
fn telescope_directory_picker_narrows_live_and_lists_subfolders_on_slash() {
    let sentinel = "__ATM_LIST_TEST__";
    let parsed_listing = parse_list_subdirs_output(
        sentinel,
        "/home/dev/repos/",
        &format!(
            "{sentinel} BEGIN\n\
             ABS\t/home/dev/repos\n\
             SUB\t/home/dev/repos/.hidden\n\
             SUB\t/home/dev/repos/alpha\n\
             SUB\t/home/dev/repos/agent_helper\n\
             SUB\t/home/dev/repos/beta\n\
             {sentinel} END\n"
        ),
    )
    .expect("parse dir listing");
    assert_eq!(parsed_listing.subdirs.len(), 4);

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
            suggested_dirs: vec![
                "/home/dev/repos/alpha".to_string(),
                "/home/dev/repos/agent_helper".to_string(),
                "/home/dev/repos/beta".to_string(),
            ],
        }),
    );
    modal.confirm(); // Agent -> Directory
    assert_eq!(modal.step, LaunchStep::Directory);
    assert_eq!(modal.dir_input, "");
    assert_eq!(modal.dir_candidates().len(), 3);

    // 1. Freeform Telescope fuzzy/substring narrowing without clobbering input on Up/Down.
    for ch in "aghlp".chars() {
        modal.handle_char(ch);
    }
    let narrowed = modal.dir_candidates();
    assert_eq!(narrowed.len(), 1);
    assert_eq!(narrowed[0].path, "/home/dev/repos/agent_helper");
    modal.move_down();
    assert_eq!(modal.dir_input, "aghlp");

    // 2. Typing a path ending in `/` requests live subfolder listing for that parent.
    modal.dir_input.clear();
    for ch in "/home/dev/repos/".chars() {
        modal.handle_char(ch);
    }
    let (host, parent, gen_l) = modal
        .take_needed_dir_listing()
        .expect("should request subfolder listing on trailing slash");
    assert_eq!(host, "local");
    assert_eq!(parent, "/home/dev/repos/");
    assert!(modal.is_dir_listing_loading());
    modal.apply_dir_listing(gen_l, Ok(parsed_listing));
    assert!(!modal.is_dir_listing_loading());

    // Lists `. (use /home/dev/repos)` first, plus visible subfolders (hiding `.hidden`).
    let subs = modal.dir_candidates();
    assert!(subs[0].is_current_dir);
    assert_eq!(subs[0].path, "/home/dev/repos");
    let sub_names: Vec<&str> = subs.iter().map(|c| c.display.as_str()).collect();
    assert!(sub_names.contains(&"alpha/"));
    assert!(sub_names.contains(&"agent_helper/"));
    assert!(sub_names.contains(&"beta/"));
    assert!(!sub_names.contains(&".hidden/"));

    // 3. Typing fragment after `/` narrows subfolders live.
    for ch in "be".chars() {
        modal.handle_char(ch);
    }
    let sub_narrowed = modal.dir_candidates();
    assert_eq!(sub_narrowed.len(), 1);
    assert_eq!(sub_narrowed[0].path, "/home/dev/repos/beta");

    // 4. Typing `.` after `/` reveals hidden subfolders.
    modal.handle_backspace();
    modal.handle_backspace();
    modal.handle_char('.');
    let hidden_cands = modal.dir_candidates();
    assert_eq!(hidden_cands.len(), 1);
    assert_eq!(hidden_cands[0].path, "/home/dev/repos/.hidden");

    // 5. Pressing Tab drills into the highlighted folder with a trailing `/` and triggers listing.
    modal.handle_backspace();
    for ch in "al".chars() {
        modal.handle_char(ch);
    }
    modal.handle_tab();
    assert_eq!(modal.dir_input, "/home/dev/repos/alpha/");
    let (_, next_parent, next_gen) = modal
        .take_needed_dir_listing()
        .expect("tab drill-down should request child listing");
    assert_eq!(next_parent, "/home/dev/repos/alpha/");
    modal.apply_dir_listing(
        next_gen,
        Ok(DirListing {
            query_parent: "/home/dev/repos/alpha/".to_string(),
            abs_parent: "/home/dev/repos/alpha".to_string(),
            subdirs: vec!["/home/dev/repos/alpha/src".to_string()],
        }),
    );
    let alpha_subs = modal.dir_candidates();
    assert_eq!(alpha_subs[0].path, "/home/dev/repos/alpha");
    assert_eq!(alpha_subs[1].display, "src/");

    // 6. Ctrl+W deletes one path segment (keeping parent trailing `/`), Ctrl+U clears completely.
    assert_eq!(
        map_key_event(
            InputMode::Launch,
            KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)
        ),
        UiCommand::LaunchDeleteWord
    );
    assert_eq!(
        map_key_event(
            InputMode::Launch,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)
        ),
        UiCommand::LaunchClearInput
    );
    modal.handle_delete_word();
    assert_eq!(modal.dir_input, "/home/dev/repos/");
    modal.handle_delete_word();
    assert_eq!(modal.dir_input, "/home/dev/");
    modal.handle_clear_input();
    assert_eq!(modal.dir_input, "");

    // 7. Horizontal scrolling keeps long single-line inputs + cursor within budget.
    let (short_vis, short_cur) = render::fit_single_line_input("/short/path", 30);
    assert_eq!(short_vis, "/short/path");
    assert_eq!(short_cur, 11);
    let long_path = "/home/developer/workspace/organization/very-long-repository-name/subdir/src";
    let (long_vis, long_cur) = render::fit_single_line_input(long_path, 24);
    assert!(long_vis.starts_with('…'));
    assert!(long_vis.ends_with("/subdir/src"));
    assert!(long_cur < 24);
}

#[test]
fn launch_wizard_allows_custom_tmux_session_name_editing() {
    let mut modal = LaunchModalState::new(vec!["local".to_string()], Some("local"));
    let g1 = match modal.confirm() {
        LaunchTransition::InspectHost { generation, .. } => generation,
        other => panic!("expected InspectHost, got {other:?}"),
    };
    modal.apply_host_info(
        g1,
        Ok(HostLaunchInfo {
            host: "local".to_string(),
            home_dir: "/home/dev".to_string(),
            installed_agents: vec![InstalledAgent {
                kind: AgentKind::Claude,
                display_name: "Claude Code".to_string(),
                binary: "claude".to_string(),
                launch_command: "claude".to_string(),
            }],
            existing_sessions: vec!["demo".to_string()],
            suggested_dirs: vec!["/home/dev/demo".to_string()],
        }),
    );
    modal.confirm(); // Agent -> Directory
    let g2 = match modal.confirm() {
        LaunchTransition::InspectDir { generation, .. } => generation,
        other => panic!("expected InspectDir, got {other:?}"),
    };
    modal.apply_dir_info(
        g2,
        Ok(DirGitInfo {
            abs_path: "/home/dev/demo".to_string(),
            project_name: "demo".to_string(),
            is_git_repo: false,
            repo_root: None,
            repo_name: None,
            repo_parent: None,
            current_branch: None,
            is_protected_branch: false,
            is_dirty: false,
            existing_sessions: vec!["demo".to_string()],
            recent_sessions: vec![],
        }),
    );
    assert_eq!(modal.step, LaunchStep::TmuxTarget);
    assert!(modal.is_text_step());

    // Clear with Ctrl+U -> confirming empty name shows inline validation error.
    modal.handle_clear_input();
    assert_eq!(modal.confirm(), LaunchTransition::Stay);
    assert!(modal.error.is_some());

    // Type custom name with space (converted to '-') and delete word with Ctrl+W.
    for ch in "my custom task".chars() {
        modal.handle_char(ch);
    }
    modal.handle_delete_word();
    for ch in "work".chars() {
        modal.handle_char(ch);
    }
    let req = match modal.confirm() {
        LaunchTransition::Execute { req, .. } => req,
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        req.tmux_placement,
        TmuxPlacement::NewSession {
            session_name: "my-custom-work".to_string()
        }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn end_to_end_local_git_worktree_and_isolated_tmux_launch() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use atm::launch::{execute_launch, inspect_dir_for_launch, inspect_host_for_launch};
    use atm::transport::local::LocalTransport;
    use tempfile::TempDir;

    // Skip cleanly if tmux or git is unavailable in the test environment.
    if !Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success())
        || !Command::new("git")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    {
        return;
    }

    let temp = TempDir::new().expect("tempdir");
    let socket_path = temp.path().join("atm-launch.sock");
    let socket_str = socket_path.to_str().unwrap().to_string();

    // Ensure isolated tmux server cleanup on drop.
    struct TmuxCleanup(String);
    impl Drop for TmuxCleanup {
        fn drop(&mut self) {
            let _ = Command::new("tmux")
                .args(["-S", &self.0, "kill-server"])
                .output();
        }
    }
    let _cleanup = TmuxCleanup(socket_str.clone());

    // Create a real git repo on `main`.
    let repo_dir = temp.path().join("demo_repo");
    fs::create_dir_all(&repo_dir).expect("mkdir repo");
    assert!(Command::new("git")
        .args(["init", "-b", "main"])
        .current_dir(&repo_dir)
        .status()
        .expect("git init")
        .success());
    assert!(Command::new("git")
        .args(["config", "user.name", "Test User"])
        .current_dir(&repo_dir)
        .status()
        .expect("git config name")
        .success());
    assert!(Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(&repo_dir)
        .status()
        .expect("git config email")
        .success());
    fs::write(repo_dir.join("README.md"), "# demo\n").expect("write readme");
    assert!(Command::new("git")
        .args(["add", "README.md"])
        .current_dir(&repo_dir)
        .status()
        .expect("git add")
        .success());
    assert!(Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(&repo_dir)
        .status()
        .expect("git commit")
        .success());

    // Fake agent script so launch doesn't require real network/credentials.
    let fake_agent = temp.path().join("fake-agent");
    fs::write(&fake_agent, "#!/bin/sh\nsleep 30\n").expect("write fake agent");
    fs::set_permissions(&fake_agent, fs::Permissions::from_mode(0o755)).expect("chmod");

    let transport = LocalTransport::with_options("local", None, Some(socket_str.clone()));

    let host_info =
        inspect_host_for_launch(&transport, &[repo_dir.to_str().unwrap().to_string()], &[])
            .await
            .expect("inspect local host");
    assert!(!host_info.home_dir.is_empty());

    let dir_info = inspect_dir_for_launch(&transport, repo_dir.to_str().unwrap())
        .await
        .expect("inspect git repo");
    assert!(dir_info.is_git_repo);
    assert_eq!(dir_info.current_branch.as_deref(), Some("main"));
    assert!(dir_info.is_protected_branch);
    assert!(!dir_info.is_dirty);

    let wt_path = compute_sibling_worktree_path(
        dir_info.repo_parent.as_deref().unwrap(),
        dir_info.repo_name.as_deref().unwrap(),
        "feat/worktree-test",
    );

    // 1. Launch into a new sibling git worktree + new detached tmux session.
    let req1 = LaunchRequest {
        host: "local".to_string(),
        agent: AgentKind::Claude,
        launch_command: fake_agent.to_str().unwrap().to_string(),
        base_dir: dir_info.abs_path.clone(),
        repo_root: dir_info.repo_root.clone(),
        git_action: GitLaunchAction::CreateWorktree {
            branch: "feat/worktree-test".to_string(),
            worktree_path: wt_path.clone(),
        },
        tmux_placement: TmuxPlacement::NewSession {
            session_name: "demo_repo".to_string(),
        },
        session_mode: SessionStartMode::New,
        initial_size: Some((116, 38)),
    };
    let res1 = execute_launch(&transport, &req1)
        .await
        .expect("launch worktree session");
    assert_eq!(res1.session_name, "demo_repo");
    assert!(res1.pane_id.starts_with('%'));
    assert!(std::path::Path::new(&wt_path).is_dir());

    // Verify detached tmux pane actually got the requested 116x38 dimensions and @atm_launched=1.
    let dims_out = Command::new("tmux")
        .args([
            "-S",
            &socket_str,
            "display-message",
            "-t",
            &res1.pane_id,
            "-p",
            "#{pane_width}x#{pane_height}:#{@atm_launched}",
        ])
        .output()
        .expect("tmux dims");
    assert_eq!(String::from_utf8_lossy(&dims_out.stdout).trim(), "116x38:1");

    // Verify detached resize sync resizes an @atm_launched=1 pane, reports Unchanged on repeat,
    // and refuses to resize a session not launched by atm.
    use atm::launch::resize_detached_launched_pane;
    assert_eq!(
        resize_detached_launched_pane(&transport, &res1.pane_id, 132, 44)
            .await
            .expect("resize launched pane"),
        DetachedResizeOutcome::Resized
    );
    assert_eq!(
        resize_detached_launched_pane(&transport, &res1.pane_id, 132, 44)
            .await
            .expect("repeat resize"),
        DetachedResizeOutcome::Unchanged
    );
    let dims_after = Command::new("tmux")
        .args([
            "-S",
            &socket_str,
            "display-message",
            "-t",
            &res1.pane_id,
            "-p",
            "#{pane_width}x#{pane_height}",
        ])
        .output()
        .expect("tmux dims after resize");
    assert_eq!(String::from_utf8_lossy(&dims_after.stdout).trim(), "132x44");

    // A regular non-atm session must never be resized by resize_detached_launched_pane.
    let ext_pane = Command::new("tmux")
        .args([
            "-S",
            &socket_str,
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{pane_id}",
            "-s",
            "external_sess",
            "sleep 30",
        ])
        .output()
        .expect("create external tmux session");
    let ext_pane_id = String::from_utf8_lossy(&ext_pane.stdout).trim().to_string();
    assert_eq!(
        resize_detached_launched_pane(&transport, &ext_pane_id, 132, 44)
            .await
            .expect("refuse external resize"),
        DetachedResizeOutcome::SkippedNotLaunched
    );

    // Verify git branch in sibling worktree is `feat/worktree-test` while main repo stays on `main`.
    let wt_branch = Command::new("git")
        .args(["-C", &wt_path, "symbolic-ref", "--short", "HEAD"])
        .output()
        .expect("wt branch");
    assert_eq!(
        String::from_utf8_lossy(&wt_branch.stdout).trim(),
        "feat/worktree-test"
    );

    // 2. Launch a second agent as a new window inside the existing `demo_repo` session.
    let req2 = LaunchRequest {
        host: "local".to_string(),
        agent: AgentKind::OpenCode,
        launch_command: fake_agent.to_str().unwrap().to_string(),
        base_dir: dir_info.abs_path.clone(),
        repo_root: dir_info.repo_root.clone(),
        git_action: GitLaunchAction::UseAsIs,
        tmux_placement: TmuxPlacement::NewWindowInSession {
            session_name: "demo_repo".to_string(),
        },
        session_mode: SessionStartMode::New,
        initial_size: None,
    };
    let res2 = execute_launch(&transport, &req2)
        .await
        .expect("launch second window");
    assert_eq!(res2.session_name, "demo_repo");
    assert_ne!(res2.pane_id, res1.pane_id);
}

#[test]
fn build_agent_launch_command_formats_resume_and_fork_safely() {
    assert_eq!(
        build_agent_launch_command(
            &AgentKind::Claude,
            "claude",
            &SessionStartMode::Resume {
                session_id: "ses_123".to_string()
            }
        )
        .expect("claude resume"),
        "claude --resume 'ses_123'"
    );
    assert_eq!(
        build_agent_launch_command(
            &AgentKind::Claude,
            "claude",
            &SessionStartMode::Fork {
                session_id: "ses_123".to_string()
            }
        )
        .expect("claude fork"),
        "claude --resume 'ses_123' --fork-session"
    );
    assert_eq!(
        build_agent_launch_command(
            &AgentKind::Codex,
            "codex",
            &SessionStartMode::Resume {
                session_id: "c_42".to_string()
            }
        )
        .expect("codex resume"),
        "codex resume 'c_42'"
    );
    assert_eq!(
        build_agent_launch_command(
            &AgentKind::Codex,
            "codex",
            &SessionStartMode::Fork {
                session_id: "c_42".to_string()
            }
        )
        .expect("codex fork"),
        "codex fork 'c_42'"
    );
    assert_eq!(
        build_agent_launch_command(
            &AgentKind::OpenCode,
            "opencode",
            &SessionStartMode::Resume {
                session_id: "oc-9".to_string()
            }
        )
        .expect("opencode resume"),
        "opencode -s 'oc-9'"
    );
    assert_eq!(
        build_agent_launch_command(
            &AgentKind::Pi,
            "pi",
            &SessionStartMode::Resume {
                session_id: "/tmp/s1.jsonl".to_string()
            }
        )
        .expect("pi resume"),
        "pi --session '/tmp/s1.jsonl'"
    );
    assert_eq!(
        build_agent_launch_command(
            &AgentKind::Hermes,
            "hermes",
            &SessionStartMode::Resume {
                session_id: "h-7".to_string()
            }
        )
        .expect("hermes resume"),
        "hermes --resume 'h-7'"
    );
    assert_eq!(
        build_agent_launch_command(
            &AgentKind::Agy,
            "agy",
            &SessionStartMode::Fork {
                session_id: "a-5".to_string()
            }
        )
        .expect("agy fork"),
        "agy --fork 'a-5'"
    );

    // Rejects empty or control-character session IDs.
    assert!(build_agent_launch_command(
        &AgentKind::Claude,
        "claude",
        &SessionStartMode::Resume {
            session_id: "bad\nid".to_string()
        }
    )
    .is_err());
    // Safely quotes metacharacters in session IDs.
    let quoted = build_agent_launch_command(
        &AgentKind::Claude,
        "claude",
        &SessionStartMode::Resume {
            session_id: "id'$(whoami)".to_string(),
        },
    )
    .expect("quoted");
    assert_eq!(quoted, "claude --resume 'id'\\''$(whoami)'");
}

#[cfg(unix)]
#[test]
fn recent_sessions_probe_discovers_claude_and_pi_sessions_readonly() {
    use std::process::Command;

    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_home = tmp.path().join("home");
    let proj_dir = tmp.path().join("myproj");
    std::fs::create_dir_all(&proj_dir).expect("proj dir");
    let proj_canon = std::fs::canonicalize(&proj_dir).expect("canon");
    let proj_str = proj_canon.to_str().expect("utf8");

    // Seed Claude JSONL session file.
    let enc_claude: String = proj_str
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let claude_dir = fake_home.join(".claude").join("projects").join(enc_claude);
    std::fs::create_dir_all(&claude_dir).expect("claude dir");
    std::fs::write(
        claude_dir.join("uuid-claude-1.jsonl"),
        r#"{"type":"user","message":{"role":"user","content":"Implement OAuth refresh flow"}}"#,
    )
    .expect("write claude jsonl");

    let sentinel = "__ATM_RECENT_TEST__";
    let script = build_dir_inspect_script_for_agent(
        sentinel,
        proj_str,
        Some(&AgentKind::Claude),
        None,
        None,
    );
    let out = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .env("HOME", &fake_home)
        .output()
        .expect("run inspect script");
    assert!(out.status.success(), "inspect script failed");
    let parsed = parse_dir_inspect_output(sentinel, &String::from_utf8_lossy(&out.stdout))
        .expect("parse dir inspect");
    assert_eq!(parsed.recent_sessions.len(), 1);
    assert_eq!(parsed.recent_sessions[0].session_id, "uuid-claude-1");
    assert!(parsed.recent_sessions[0]
        .title
        .contains("Implement OAuth refresh flow"));
}

#[test]
fn launch_wizard_session_resume_and_fork_flow_with_worktree_and_render() {
    let mut modal = LaunchModalState::new(vec!["local".to_string()], Some("local"));
    assert!(matches!(
        modal.confirm(),
        LaunchTransition::InspectHost { .. }
    ));
    let g = modal.generation;
    modal.apply_host_info(
        g,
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
            suggested_dirs: vec!["/home/dev/repos/app".to_string()],
        }),
    );

    // Select Claude -> Directory -> confirm dir.
    assert_eq!(modal.step, LaunchStep::Agent);
    modal.confirm();
    assert_eq!(modal.step, LaunchStep::Directory);
    let tr = modal.confirm();
    assert!(matches!(tr, LaunchTransition::InspectDir { .. }));
    let g2 = modal.generation;

    modal.apply_dir_info(
        g2,
        Ok(DirGitInfo {
            abs_path: "/home/dev/repos/app".to_string(),
            project_name: "app".to_string(),
            is_git_repo: true,
            repo_root: Some("/home/dev/repos/app".to_string()),
            repo_name: Some("app".to_string()),
            repo_parent: Some("/home/dev/repos".to_string()),
            current_branch: Some("main".to_string()),
            is_protected_branch: true,
            is_dirty: false,
            existing_sessions: vec![],
            recent_sessions: vec![ResumableSession {
                session_id: "ses_abc123".to_string(),
                title: "Refactor billing service".to_string(),
                updated_at: Some(1_700_000_000),
            }],
        }),
    );

    // Recent sessions present -> enters SessionMode step!
    assert_eq!(modal.step, LaunchStep::SessionMode);

    // Move down to the recent session and toggle Fork mode with `f` (or `Tab`).
    modal.move_down();
    modal.handle_char('f');

    // Render modal in SessionMode step.
    let mut app = AppState::new();
    app.mode = InputMode::Launch;
    app.launch_modal = Some(modal.clone());
    let backend = TestBackend::new(110, 28);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render launch session mode");
    let rendered = buffer_to_string(terminal.backend().buffer());
    assert!(rendered.contains("Refactor billing service"));
    assert!(rendered.contains("FORK"));

    // Confirm SessionMode -> GitOptions (CreateWorktree) -> BranchName -> TmuxTarget -> Execute.
    modal.confirm();
    assert_eq!(modal.step, LaunchStep::GitOptions);
    modal.confirm();
    assert_eq!(modal.step, LaunchStep::BranchName);
    for ch in "billing-fork".chars() {
        modal.handle_char(ch);
    }
    modal.confirm();
    assert_eq!(modal.step, LaunchStep::TmuxTarget);
    let exec = modal.confirm();
    let LaunchTransition::Execute { req, .. } = exec else {
        panic!("expected Execute transition, got {exec:?}");
    };
    assert_eq!(
        req.session_mode,
        SessionStartMode::Fork {
            session_id: "ses_abc123".to_string()
        }
    );
    let script = atm::launch::build_launch_script("__S__", &req, None, None).expect("script");
    assert!(
        script.contains("claude --resume '\\''ses_abc123'\\'' --fork-session"),
        "expected safely quoted resume/fork launch command in script: {script}"
    );
}

fn buffer_to_string(buf: &ratatui::buffer::Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[cfg(unix)]
#[test]
fn host_inspect_discovers_agents_in_nvm_and_interactive_bashrc_path() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_home = tmp.path();

    // 1. Codex installed under nvm (not on minimal SSH PATH).
    let nvm_bin = fake_home.join(".nvm/versions/node/v22.22.3/bin");
    std::fs::create_dir_all(&nvm_bin).expect("mkdir nvm bin");
    let codex_bin = nvm_bin.join("codex");
    std::fs::write(&codex_bin, "#!/bin/sh\necho codex\n").expect("write fake codex");
    std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o755))
        .expect("chmod codex");

    // 2. Gemini installed in a custom directory added only inside an interactive-guarded ~/.bashrc
    //    (matching Ubuntu/Debian's default `case $- in *i*) ;; *) return;; esac`), plus noisy stdout!
    let custom_bin = fake_home.join("custom-tools/bin");
    std::fs::create_dir_all(&custom_bin).expect("mkdir custom bin");
    let gemini_bin = custom_bin.join("gemini");
    std::fs::write(&gemini_bin, "#!/bin/sh\necho gemini\n").expect("write fake gemini");
    std::fs::set_permissions(&gemini_bin, std::fs::Permissions::from_mode(0o755))
        .expect("chmod gemini");

    std::fs::write(
        fake_home.join(".bashrc"),
        "case $- in\n  *i*) ;;\n  *) return;;\nesac\necho 'noisy interactive banner'\nexport PATH=\"$HOME/custom-tools/bin:$PATH\"\n",
    )
    .expect("write .bashrc");

    let bash_path = if std::path::Path::new("/bin/bash").exists() {
        "/bin/bash"
    } else {
        "/usr/bin/bash"
    };

    let sentinel = "__ATM_NVM_PATH_TEST__";
    let script = build_host_inspect_script(sentinel, None, None, &[]);
    let out = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .env_clear()
        .env("HOME", fake_home)
        .env("SHELL", bash_path)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .expect("run host inspect script");

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let info = parse_host_inspect_output("remote-box", sentinel, &stdout, &[], &[])
        .expect("parse host inspect output");

    assert!(
        info.installed_agents
            .iter()
            .any(|a| a.kind == AgentKind::Codex),
        "expected Codex discovered from ~/.nvm, got: {:?}",
        info.installed_agents
    );
    assert!(
        info.installed_agents
            .iter()
            .any(|a| a.kind == AgentKind::Gemini),
        "expected Gemini discovered from interactive ~/.bashrc, got: {:?}",
        info.installed_agents
    );
}

#[cfg(unix)]
#[test]
fn zsh_launch_without_rc_files_skips_newuser_install_wizard() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let Some(zsh_path) = ["/bin/zsh", "/usr/bin/zsh"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
    else {
        return;
    };
    if Command::new("tmux").arg("-V").output().is_err() {
        return;
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_home = tmp.path().join("empty-home");
    let sim_bin = tmp.path().join("bin");
    let work_dir = tmp.path().join("work");
    let marker = tmp.path().join("agent-started");
    std::fs::create_dir_all(&fake_home).expect("mkdir home");
    std::fs::create_dir_all(&sim_bin).expect("mkdir bin");
    std::fs::create_dir_all(&work_dir).expect("mkdir work");

    let claude_bin = sim_bin.join("claude");
    std::fs::write(
        &claude_bin,
        format!("#!/bin/sh\ntouch '{}'\nsleep 30\n", marker.display()),
    )
    .expect("write fake claude");
    std::fs::set_permissions(&claude_bin, std::fs::Permissions::from_mode(0o755))
        .expect("chmod claude");

    let socket = format!("atm-zsh-empty-home-{}", std::process::id());
    let req = LaunchRequest {
        host: "local".to_string(),
        agent: AgentKind::Claude,
        launch_command: "claude".to_string(),
        base_dir: work_dir.display().to_string(),
        repo_root: None,
        git_action: GitLaunchAction::UseAsIs,
        tmux_placement: TmuxPlacement::NewSession {
            session_name: "zsh-test".to_string(),
        },
        session_mode: SessionStartMode::New,
        initial_size: Some((80, 24)),
    };
    let sentinel = "__ATM_ZSH_TEST__";
    let script = atm::launch::build_launch_script(sentinel, &req, None, Some(&socket))
        .expect("build launch script");

    let path_env = format!("{}:/usr/local/bin:/usr/bin:/bin", sim_bin.display());
    let out = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .env_clear()
        .env("HOME", &fake_home)
        .env("SHELL", zsh_path)
        .env("PATH", &path_env)
        .output()
        .expect("execute launch script");

    assert!(
        out.status.success(),
        "launch script failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Wait briefly for the launched agent inside tmux to create the marker file instead of
    // blocking on zsh-newuser-install.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !marker.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let captured = Command::new("tmux")
        .args(["-L", &socket, "capture-pane", "-p", "-t", "zsh-test"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    let _ = Command::new("tmux")
        .args(["-L", &socket, "kill-server"])
        .output();

    assert!(
        marker.exists(),
        "expected agent to launch under empty-HOME zsh without blocking in zsh-newuser-install; pane captured:\n{captured}"
    );
}
