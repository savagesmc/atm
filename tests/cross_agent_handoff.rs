use std::time::Instant;

use atm::handoff::{
    build_handoff_git_context_script, build_handoff_launch_request, build_handoff_prompt,
    extract_recent_pane_context, parse_handoff_git_context_output, select_handoff_candidates,
    HandoffContext, HandoffInspection, HandoffPlacement,
};
use atm::launch::{GitLaunchAction, InstalledAgent, TmuxPlacement};
use atm::model::{
    AgentKind, AgentState, DetectionSource, HostHealth, PaneKey, RawPane, TrackedPane,
};
use atm::supervisor::{DashboardSnapshot, HostInfo};
use atm::ui::app::{AppState, FocusedPane, InputMode};
use atm::ui::keymap::{map_key_event, map_key_event_for_context, UiCommand};
use atm::ui::render;
use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn make_pane(host: &str, pane_id: &str, agent: AgentKind, cwd: &str, ansi: &str) -> TrackedPane {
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
            pane_current_command: agent.as_str().to_string(),
            pane_current_path: cwd.to_string(),
            pane_title: "Working".to_string(),
            pane_width: 120,
            pane_height: 40,
            atm_launched: true,
            captured_ansi: Some(ansi.to_string()),
            ..RawPane::default()
        },
        agent,
        state: AgentState::Error {
            detail: Some("rate limit exceeded".to_string()),
        },
        source: DetectionSource::Heuristic,
        reason: "quota error".to_string(),
        tokens: None,
        state_since: now,
        unacked_done: false,
        last_seen: now,
    }
}

#[test]
fn handoff_git_context_script_and_parser_extract_branch_and_dirty_files() {
    let sentinel = "__ATM_HANDOFF_GIT_TEST__";
    let script = build_handoff_git_context_script("/home/dev/repos/myrepo", sentinel);
    assert!(script.contains("--no-optional-locks"));
    assert!(script.contains("status --porcelain"));

    let stdout = format!(
        "noise\n\
         {sentinel}_START\n\
         BRANCH\tfeat/auth-refactor\n\
         PORCELAIN\t M src/auth.rs\n\
         PORCELAIN\t?? tests/auth.rs\n\
         PORCELAIN\tR  src/old.rs -> src/new.rs\n\
         {sentinel}_END\n"
    );
    let (branch, dirty) = parse_handoff_git_context_output(&stdout, sentinel);
    assert_eq!(branch.as_deref(), Some("feat/auth-refactor"));
    assert_eq!(dirty, vec!["src/auth.rs", "src/new.rs", "tests/auth.rs"]);

    let non_git = format!("{sentinel}_START\n{sentinel}_END\n");
    let (branch2, dirty2) = parse_handoff_git_context_output(&non_git, sentinel);
    assert!(branch2.is_none());
    assert!(dirty2.is_empty());
}

#[test]
fn extract_recent_context_and_build_handoff_prompt_format_cleanly() {
    let pane = make_pane(
        "devbox",
        "%7",
        AgentKind::Claude,
        "/home/dev/repos/myrepo-wt",
        "\x1b[32mStep 1: updated parser\x1b[0m\n\n\x1b[31mError: usage limit reached\x1b[0m\n",
    );
    let recent = extract_recent_pane_context(&pane, 8);
    assert_eq!(
        recent,
        vec![
            "Step 1: updated parser".to_string(),
            "Error: usage limit reached".to_string()
        ]
    );

    let ctx = HandoffContext {
        source_agent: AgentKind::Claude,
        host: "devbox".to_string(),
        working_dir: "/home/dev/repos/myrepo-wt".to_string(),
        session_name: "work".to_string(),
        git_branch: Some("feat/auth-refactor".to_string()),
        dirty_files: vec!["src/auth.rs".to_string(), "tests/auth.rs".to_string()],
        recent_context: recent,
    };

    let prompt = build_handoff_prompt(&ctx);
    assert!(prompt.contains("claude"));
    assert!(prompt.contains("/home/dev/repos/myrepo-wt"));
    assert!(prompt.contains("feat/auth-refactor"));
    assert!(prompt.contains("src/auth.rs"));
    assert!(prompt.contains("Error: usage limit reached"));
}

#[test]
fn select_handoff_candidates_prioritizes_other_agents_and_builds_same_cwd_launch() {
    let installed = vec![
        InstalledAgent {
            kind: AgentKind::Claude,
            display_name: "Claude Code".to_string(),
            binary: "claude".to_string(),
            launch_command: "claude".to_string(),
        },
        InstalledAgent {
            kind: AgentKind::Codex,
            display_name: "Codex".to_string(),
            binary: "codex".to_string(),
            launch_command: "codex".to_string(),
        },
        InstalledAgent {
            kind: AgentKind::Gemini,
            display_name: "Gemini CLI".to_string(),
            binary: "gemini".to_string(),
            launch_command: "gemini".to_string(),
        },
    ];

    let candidates = select_handoff_candidates(&installed, &AgentKind::Claude);
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].kind, AgentKind::Codex);
    assert_eq!(candidates[1].kind, AgentKind::Gemini);

    let req_window = build_handoff_launch_request(
        "devbox",
        &candidates[0],
        "/home/dev/repos/myrepo-wt",
        "work",
        &["work".to_string()],
        HandoffPlacement::NewWindowInSession,
    );
    assert_eq!(req_window.host, "devbox");
    assert_eq!(req_window.agent, AgentKind::Codex);
    assert_eq!(req_window.base_dir, "/home/dev/repos/myrepo-wt");
    assert_eq!(req_window.git_action, GitLaunchAction::UseAsIs);
    assert_eq!(
        req_window.tmux_placement,
        TmuxPlacement::NewWindowInSession {
            session_name: "work".to_string()
        }
    );

    let req_session = build_handoff_launch_request(
        "devbox",
        &candidates[1],
        "/home/dev/repos/myrepo-wt",
        "work",
        &["myrepo-wt-gemini".to_string()],
        HandoffPlacement::NewSession,
    );
    assert_eq!(
        req_session.tmux_placement,
        TmuxPlacement::NewSession {
            session_name: "myrepo-wt-gemini-2".to_string()
        }
    );
}

#[test]
fn handoff_keymap_and_ctrl_hjkl_invariant() {
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Roster,
            key(KeyCode::Char('H'), KeyModifiers::SHIFT)
        ),
        UiCommand::EnterHandoff
    );
    assert_eq!(
        map_key_event(
            InputMode::Handoff,
            key(KeyCode::Char('j'), KeyModifiers::NONE)
        ),
        UiCommand::HandoffNext
    );
    assert_eq!(
        map_key_event(
            InputMode::Handoff,
            key(KeyCode::Char('k'), KeyModifiers::NONE)
        ),
        UiCommand::HandoffPrev
    );
    assert_eq!(
        map_key_event(
            InputMode::Handoff,
            key(KeyCode::Char('p'), KeyModifiers::NONE)
        ),
        UiCommand::HandoffTogglePrompt
    );
    assert_eq!(
        map_key_event(
            InputMode::Handoff,
            key(KeyCode::Char('w'), KeyModifiers::NONE)
        ),
        UiCommand::HandoffTogglePlacement
    );
    assert_eq!(
        map_key_event(InputMode::Handoff, key(KeyCode::Enter, KeyModifiers::NONE)),
        UiCommand::HandoffConfirm
    );
    assert_eq!(
        map_key_event(InputMode::Handoff, key(KeyCode::Esc, KeyModifiers::NONE)),
        UiCommand::CancelModal
    );

    for ch in ['h', 'j', 'k', 'l', 'H', 'J', 'K', 'L'] {
        assert_eq!(
            map_key_event_for_context(
                InputMode::Handoff,
                FocusedPane::Roster,
                key(KeyCode::Char(ch), KeyModifiers::CONTROL)
            ),
            UiCommand::None,
            "Ctrl+{ch} must never be bound in Handoff mode"
        );
    }
}

#[test]
fn app_handoff_modal_flow_draft_staging_and_render() {
    let mut app = AppState::new();
    let pane = make_pane(
        "local",
        "%1",
        AgentKind::Claude,
        "/home/dev/repos/myrepo-wt",
        "Quota exhausted on Claude\n",
    );
    let snap = DashboardSnapshot {
        hosts: vec![HostInfo {
            name: "local".to_string(),
            ssh_target: None,
            is_local: true,
            auto_detected: false,
            health: HostHealth::Connected,
            tmux_version: None,
            agent_count: 1,
            last_ok: Some(Utc::now()),
        }],
        panes: vec![pane],
        unmanaged_agents: vec![],
        worktree_conflicts: vec![],
        pr_statuses: vec![],
        updated_at: Utc::now(),
    };
    app.update_snapshot(snap.clone());

    let gen = app.enter_handoff().expect("enter handoff modal");
    assert_eq!(app.mode, InputMode::Handoff);

    app.apply_handoff_inspection(
        gen,
        Ok(HandoffInspection {
            installed_agents: vec![
                InstalledAgent {
                    kind: AgentKind::Claude,
                    display_name: "Claude Code".to_string(),
                    binary: "claude".to_string(),
                    launch_command: "claude".to_string(),
                },
                InstalledAgent {
                    kind: AgentKind::Codex,
                    display_name: "Codex".to_string(),
                    binary: "codex".to_string(),
                    launch_command: "codex".to_string(),
                },
            ],
            existing_sessions: vec!["work".to_string()],
            git_branch: Some("feat/auth".to_string()),
            dirty_files: vec!["src/auth.rs".to_string()],
        }),
    );

    // Render modal cleanly.
    let backend = TestBackend::new(110, 32);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|f| render::draw(f, &mut app, Instant::now()))
        .expect("render handoff modal");
    let buf = terminal.backend().buffer();
    let mut rendered = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            rendered.push_str(buf[(x, y)].symbol());
        }
        rendered.push('\n');
    }
    assert!(
        rendered.contains("Cross-Agent Handoff") && rendered.contains("Codex"),
        "handoff modal did not render expected content:\n{rendered}"
    );

    let (req, prompt) = app
        .build_handoff_submission()
        .expect("build handoff submission");
    assert_eq!(req.agent, AgentKind::Codex);
    let prompt_text = prompt.expect("handoff prompt should be enabled by default");
    assert!(prompt_text.contains("feat/auth"));
    assert!(prompt_text.contains("src/auth.rs"));

    // Stage prompt draft for newly launched pane before it appears in a snapshot.
    let new_key = PaneKey::new("local", "%9");
    app.cancel_modal();
    app.pending_select_key = Some(new_key.clone());
    app.stage_composer_draft(new_key.clone(), &prompt_text);

    // Intermediate snapshot without %9 must NOT evict the staged handoff draft.
    app.update_snapshot(snap.clone());
    assert!(app.has_draft_for(&new_key));

    // Next snapshot with %9 selects %9 and `enter_compose` loads the staged handoff prompt.
    let mut snap2 = snap;
    snap2.panes.push(make_pane(
        "local",
        "%9",
        AgentKind::Codex,
        "/home/dev/repos/myrepo-wt",
        "Codex ready\n",
    ));
    app.update_snapshot(snap2);
    assert_eq!(app.selected_key.as_ref(), Some(&new_key));
    assert!(app.enter_compose());
    assert!(app.composer_text().contains("feat/auth"));
}
