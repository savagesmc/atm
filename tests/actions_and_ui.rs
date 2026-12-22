use std::sync::Mutex;
use std::time::Instant;

use anyhow::Result;
use async_trait::async_trait;
use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

use atm::actions::{
    execute_session_lifecycle, format_pane_locator, inspect_pane_worktree, parse_png_dimensions,
    remove_linked_worktree, rename_agent_pane, sanitize_agent_name, sanitize_prompt_for_paste,
    send_prompt, send_prompt_with_attachments, send_quick_key, try_load_image_from_pasted_path,
    verify_pane_is_agent, ActionError, ImageAttachment, QuickKey, SessionLifecycleAction,
    WorktreeInspection, WorktreeRemovalRequest, MAX_IMAGE_ATTACHMENT_BYTES,
};
use atm::config::Config;
use atm::model::{
    AgentKind, AgentState, DetectionSource, HostHealth, HostProbeResult, PaneKey, RawPane,
    TrackedPane, WaitKind,
};
use atm::state::{sanitize_osc_text, session_meta_key, SessionMetaStore};
use atm::supervisor::{DashboardSnapshot, HostInfo};
use atm::transport::HostTransport;
use atm::ui::app::{
    extract_selected_text, extract_selected_text_with_mode, AppState, DragState, FilterMode,
    FocusedPane, InputMode, LifecycleConfirmGuard, PreviewSelection, SearchTarget, SelectionMode,
    SortMode, TextPos, MAX_SPLIT_PERCENT, MIN_SPLIT_PERCENT,
};
use atm::ui::keymap::{map_key_event, map_key_event_for_context, UiCommand};
use atm::ui::mouse::{map_mouse_event, MouseAction};
use atm::ui::render;
use atm::ui::theme::{adapt_preview_colors, PreviewColorMode, Theme, ThemeName};

#[derive(Debug, Clone)]
struct RecordedCall {
    args: Vec<String>,
    stdin: Option<Vec<u8>>,
}

struct MockTransport {
    host: String,
    panes: Mutex<Vec<RawPane>>,
    calls: Mutex<Vec<RecordedCall>>,
    probed_panes: Mutex<Vec<Vec<String>>>,
    uploads: Mutex<Vec<(String, Vec<u8>)>>,
}

impl MockTransport {
    fn new(host: &str, panes: Vec<RawPane>) -> Self {
        Self {
            host: host.to_string(),
            panes: Mutex::new(panes),
            calls: Mutex::new(Vec::new()),
            probed_panes: Mutex::new(Vec::new()),
            uploads: Mutex::new(Vec::new()),
        }
    }

    fn recorded_calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().expect("calls lock").clone()
    }

    fn recorded_probes(&self) -> Vec<Vec<String>> {
        self.probed_panes.lock().expect("probes lock").clone()
    }

    fn recorded_uploads(&self) -> Vec<(String, Vec<u8>)> {
        self.uploads.lock().expect("uploads lock").clone()
    }
}

#[async_trait]
impl HostTransport for MockTransport {
    fn host_name(&self) -> &str {
        &self.host
    }

    fn is_local(&self) -> bool {
        self.host == "local"
    }

    async fn probe(
        &self,
        capture_panes: &[String],
        _deep_capture: Option<(&str, u32)>,
    ) -> Result<HostProbeResult> {
        self.probed_panes
            .lock()
            .expect("probes lock")
            .push(capture_panes.to_vec());

        Ok(HostProbeResult {
            host: self.host.clone(),
            tmux_version: None,
            panes: self.panes.lock().expect("panes lock").clone(),
            unmanaged_agents: Vec::new(),
            probed_at: Utc::now(),
        })
    }

    async fn exec_tmux(&self, args: &[&str], stdin_data: Option<&[u8]>) -> Result<String> {
        self.calls.lock().expect("calls lock").push(RecordedCall {
            args: args.iter().map(|s| (*s).to_string()).collect(),
            stdin: stdin_data.map(|b| b.to_vec()),
        });
        Ok(String::new())
    }

    async fn upload_file(&self, remote_path: &str, bytes: &[u8]) -> Result<()> {
        self.uploads
            .lock()
            .expect("uploads lock")
            .push((remote_path.to_string(), bytes.to_vec()));
        Ok(())
    }
}

fn make_raw_pane(pane_id: &str, command: &str, session: &str, win: u32, idx: u32) -> RawPane {
    RawPane {
        session_name: session.to_string(),
        window_index: win,
        window_name: "code".to_string(),
        pane_id: pane_id.to_string(),
        pane_index: idx,
        pane_pid: 4242,
        pane_current_command: command.to_string(),
        pane_current_path: "/Users/dev/project-alpha".to_string(),
        captured_ansi: Some(
            "\x1b[32mReady>\x1b[0m \x1b[1mAllow bash tool?\x1b[0m\n[y/n]".to_string(),
        ),
        ..RawPane::default()
    }
}

fn make_tracked_pane(
    host: &str,
    pane_id: &str,
    session: &str,
    agent: AgentKind,
    state: AgentState,
    unacked_done: bool,
) -> TrackedPane {
    let now = Utc::now();
    TrackedPane {
        key: PaneKey::new(host, pane_id),
        raw: make_raw_pane(pane_id, agent.as_str(), session, 1, 0),
        agent,
        state,
        source: DetectionSource::HookOption,
        reason: "test fixture".to_string(),
        tokens: None,
        state_since: now,
        unacked_done,
        last_seen: now,
    }
}

fn make_sample_snapshot() -> DashboardSnapshot {
    DashboardSnapshot {
        hosts: vec![
            HostInfo {
                name: "local".to_string(),
                ssh_target: None,
                is_local: true,
                auto_detected: false,
                health: HostHealth::Connected,
                tmux_version: None,
                agent_count: 2,
                last_ok: Some(Utc::now()),
            },
            HostInfo {
                name: "devbox".to_string(),
                ssh_target: Some("dev@devbox".to_string()),
                is_local: false,
                auto_detected: true,
                health: HostHealth::Connected,
                tmux_version: None,
                agent_count: 1,
                last_ok: Some(Utc::now()),
            },
            HostInfo {
                name: "gpu-01".to_string(),
                ssh_target: Some("gpu-01".to_string()),
                is_local: false,
                auto_detected: false,
                health: HostHealth::Offline("ssh timeout".to_string()),
                tmux_version: None,
                agent_count: 0,
                last_ok: None,
            },
        ],
        panes: vec![
            make_tracked_pane(
                "local",
                "%1",
                "main",
                AgentKind::Claude,
                AgentState::Working {
                    detail: Some("editing files".to_string()),
                },
                false,
            ),
            make_tracked_pane(
                "devbox",
                "%12",
                "api-server",
                AgentKind::Codex,
                AgentState::Waiting {
                    kind: WaitKind::Permission,
                    detail: Some("run cargo test".to_string()),
                },
                false,
            ),
            make_tracked_pane(
                "local",
                "%2",
                "web",
                AgentKind::OpenCode,
                AgentState::Done {
                    detail: Some("finished refactor".to_string()),
                },
                true,
            ),
        ],
        unmanaged_agents: Vec::new(),
        worktree_conflicts: Vec::new(),
        pr_statuses: Vec::new(),
        updated_at: Utc::now(),
    }
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

#[test]
fn sanitize_prompt_strips_escape_nul_c1_and_normalizes_cr() {
    let raw =
        "line1\r\n\x1b[201~injected\u{009b}201~c1\x1b[31m\0line2\rbare_cr\tkept\nutf8: café 日本語";
    let cleaned = sanitize_prompt_for_paste(raw);
    assert!(!cleaned.contains('\x1b'));
    assert!(!cleaned.contains('\u{009b}'));
    assert!(!cleaned.contains('\0'));
    assert!(!cleaned.contains('\r'));
    assert_eq!(
        cleaned,
        "line1\n[201~injected201~c1[31mline2\nbare_cr\tkept\nutf8: café 日本語"
    );

    let osc = sanitize_osc_text("ok\u{009c}injected\x07\x1b\tline\r\nend");
    assert!(!osc.contains('\u{009c}'));
    assert!(!osc.contains('\x07'));
    assert!(!osc.contains('\x1b'));
    assert_eq!(osc, "okinjected line  end");
}

#[tokio::test]
async fn send_prompt_verifies_agent_and_uses_bracketed_paste_sequence() {
    let transport = MockTransport::new("devbox", vec![make_raw_pane("%12", "claude", "api", 1, 0)]);
    let config = Config::default();

    let agent = send_prompt(
        &transport,
        "%12",
        "fix tests\r\n\x1b[201~and run clippy\0",
        &config,
    )
    .await
    .expect("send_prompt succeeds for agent pane");

    assert_eq!(agent, AgentKind::Claude);
    assert_eq!(transport.recorded_probes(), vec![vec!["%12".to_string()]]);

    let calls = transport.recorded_calls();
    assert_eq!(
        calls.len(),
        3,
        "expected load-buffer, paste-buffer, send-keys"
    );

    // 1. load-buffer -b atm_<pid>_<nanos> -
    assert_eq!(calls[0].args[0], "load-buffer");
    assert_eq!(calls[0].args[1], "-b");
    let buf_name = calls[0].args[2].clone();
    assert!(
        buf_name.starts_with("atm_"),
        "unexpected buffer name: {buf_name}"
    );
    assert_eq!(calls[0].args[3], "-");
    assert_eq!(
        calls[0].stdin.as_deref(),
        Some(b"fix tests\n[201~and run clippy".as_slice())
    );

    // 2. paste-buffer -p -d -b <buf_name> -t %12
    assert_eq!(
        calls[1].args,
        vec!["paste-buffer", "-p", "-d", "-b", &buf_name, "-t", "%12"]
    );
    assert!(calls[1].stdin.is_none());

    // 3. send-keys -t %12 Enter
    assert_eq!(calls[2].args, vec!["send-keys", "-t", "%12", "Enter"]);
    assert!(calls[2].stdin.is_none());
}

#[tokio::test]
async fn send_prompt_deletes_buffer_when_paste_buffer_fails() {
    struct FailPasteTransport {
        pane: RawPane,
        calls: Mutex<Vec<Vec<String>>>,
    }

    #[async_trait]
    impl HostTransport for FailPasteTransport {
        fn host_name(&self) -> &str {
            "local"
        }

        fn is_local(&self) -> bool {
            true
        }

        async fn probe(
            &self,
            _capture_panes: &[String],
            _deep_capture: Option<(&str, u32)>,
        ) -> Result<HostProbeResult> {
            Ok(HostProbeResult {
                host: "local".to_string(),
                tmux_version: None,
                panes: vec![self.pane.clone()],
                unmanaged_agents: Vec::new(),
                probed_at: Utc::now(),
            })
        }

        async fn exec_tmux(&self, args: &[&str], _stdin_data: Option<&[u8]>) -> Result<String> {
            self.calls
                .lock()
                .expect("calls")
                .push(args.iter().map(|s| (*s).to_string()).collect());
            if args.first().copied() == Some("paste-buffer") {
                anyhow::bail!("simulated paste-buffer failure");
            }
            Ok(String::new())
        }

        async fn upload_file(&self, _remote_path: &str, _bytes: &[u8]) -> Result<()> {
            Ok(())
        }
    }

    let transport = FailPasteTransport {
        pane: make_raw_pane("%1", "claude", "work", 0, 0),
        calls: Mutex::new(Vec::new()),
    };

    let err = send_prompt(&transport, "%1", "hello", &Config::default())
        .await
        .expect_err("paste-buffer failure must return Err");
    assert!(matches!(err, ActionError::Transport(_)));

    let calls = transport.calls.lock().expect("calls").clone();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0][0], "load-buffer");
    let buf_name = calls[0][2].clone();
    assert_eq!(calls[1][0], "paste-buffer");
    assert_eq!(calls[2], vec!["delete-buffer", "-b", &buf_name]);
}

#[tokio::test]
async fn send_prompt_and_quick_key_block_bare_shell_panes() {
    let transport = MockTransport::new("local", vec![make_raw_pane("%5", "zsh", "shell", 0, 0)]);
    let config = Config::default();

    let prompt_err = send_prompt(&transport, "%5", "rm -rf /", &config)
        .await
        .expect_err("must block sending prompt to zsh");
    assert!(
        matches!(prompt_err, ActionError::AgentExitedToShell { ref command, .. } if command == "zsh")
    );

    let key_err = send_quick_key(&transport, "%5", QuickKey::Yes, &config)
        .await
        .expect_err("must block sending quick key to zsh");
    assert!(
        matches!(key_err, ActionError::AgentExitedToShell { ref command, .. } if command == "zsh")
    );

    assert!(
        transport.recorded_calls().is_empty(),
        "no tmux send commands may run when pane is a bare shell"
    );
}

#[tokio::test]
async fn send_quick_key_succeeds_for_agent_and_rejects_missing_pane() {
    let transport = MockTransport::new("local", vec![make_raw_pane("%9", "codex", "work", 0, 0)]);
    let config = Config::default();

    send_quick_key(&transport, "%9", QuickKey::Yes, &config)
        .await
        .expect("send Yes");
    send_quick_key(&transport, "%9", QuickKey::Choice(2), &config)
        .await
        .expect("send Choice(2)");
    send_quick_key(&transport, "%9", QuickKey::Interrupt, &config)
        .await
        .expect("send Interrupt");

    let calls = transport.recorded_calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].args, vec!["send-keys", "-t", "%9", "y"]);
    assert_eq!(calls[1].args, vec!["send-keys", "-t", "%9", "2"]);
    assert_eq!(calls[2].args, vec!["send-keys", "-t", "%9", "C-c"]);

    let missing_err = send_quick_key(&transport, "%99", QuickKey::Enter, &config)
        .await
        .expect_err("missing pane should fail");
    assert!(matches!(missing_err, ActionError::PaneNotFound { .. }));
}

#[tokio::test]
async fn send_prompt_rejects_empty_or_whitespace_input() {
    let transport = MockTransport::new("local", vec![make_raw_pane("%1", "claude", "work", 0, 0)]);
    let config = Config::default();

    let err = send_prompt(&transport, "%1", "   \n\t  ", &config)
        .await
        .expect_err("empty prompt must fail");
    assert!(matches!(err, ActionError::EmptyPrompt));
    assert!(transport.recorded_probes().is_empty());
    assert!(transport.recorded_calls().is_empty());
}

#[tokio::test]
async fn verify_and_send_prompt_block_bare_shell_with_stale_hook_agent() {
    let mut stale_shell = make_raw_pane("%5", "zsh", "shell", 0, 0);
    stale_shell.hook_agent = Some("claude".to_string());
    stale_shell.hook_state = Some("done".to_string());
    stale_shell.hook_ts = Some(Utc::now().timestamp());
    stale_shell.pane_program_name = Some("claude".to_string());

    // Also test a non-shell non-agent process with stale hook_agent (must still fail live-process check).
    let mut non_agent = make_raw_pane("%6", "vim", "edit", 0, 0);
    non_agent.hook_agent = Some("claude".to_string());
    non_agent.hook_state = Some("working".to_string());
    non_agent.hook_ts = Some(Utc::now().timestamp());

    let transport = MockTransport::new("local", vec![stale_shell, non_agent]);
    let config = Config::default();

    let verify_shell_err = verify_pane_is_agent(&transport, "%5", &config)
        .await
        .expect_err("bare shell with stale @atm_agent must be blocked");
    assert!(matches!(
        verify_shell_err,
        ActionError::AgentExitedToShell { ref command, .. } if command == "zsh"
    ));

    let prompt_err = send_prompt(&transport, "%5", "echo pwned", &config)
        .await
        .expect_err("send_prompt must block bare shell with stale @atm_agent");
    assert!(matches!(
        prompt_err,
        ActionError::AgentExitedToShell { ref command, .. } if command == "zsh"
    ));

    let verify_vim_err = verify_pane_is_agent(&transport, "%6", &config)
        .await
        .expect_err("verify_pane_is_agent must require live agent process, never hook_agent alone");
    assert!(matches!(
        verify_vim_err,
        ActionError::AgentExitedToShell { ref command, .. } if command == "vim"
    ));

    assert!(
        transport.recorded_calls().is_empty(),
        "no tmux commands may execute when verification fails"
    );
}

#[test]
fn format_pane_locator_handles_local_and_remote() {
    let snap = make_sample_snapshot();
    let local_pane = &snap.panes[0];
    let remote_pane = &snap.panes[1];

    let local_loc = format_pane_locator(local_pane, None);
    assert_eq!(
        local_loc,
        "tmux switch-client -t 'main' \\; select-window -t 'main:1' \\; select-pane -t '%1'"
    );

    let remote_loc = format_pane_locator(remote_pane, Some("dev@devbox"));
    assert!(remote_loc.starts_with("ssh -t -- 'dev@devbox' '"));
    assert!(remote_loc.contains("api-server:1"));
    assert!(remote_loc.contains("%12"));
}

#[test]
fn format_pane_locator_safely_quotes_shell_metacharacters() {
    let dangerous_session = "a'b; $(id) work";
    let mut pane = make_tracked_pane(
        "devbox",
        "%12",
        dangerous_session,
        AgentKind::Claude,
        AgentState::Idle,
        false,
    );
    pane.raw.window_index = 2;

    let local_loc = format_pane_locator(&pane, None);
    assert_eq!(
        local_loc,
        "tmux switch-client -t 'a'\\''b; $(id) work' \\; select-window -t 'a'\\''b; $(id) work:2' \\; select-pane -t '%12'"
    );

    let remote_loc = format_pane_locator(&pane, Some("-oProxyCommand=id dev@host"));
    assert!(
        remote_loc.starts_with("ssh -t -- '-oProxyCommand=id dev@host' '"),
        "target must follow -- and be single-quoted: {remote_loc}"
    );
    assert!(
        !remote_loc.contains("select-window -t a'b"),
        "session name must never appear unquoted: {remote_loc}"
    );
}

#[test]
fn app_sticky_selection_survives_resorting_and_snapshot_refresh() {
    let mut app = AppState::new();
    let snap = make_sample_snapshot();
    app.update_snapshot(snap.clone());

    // Urgency order: devbox:%12 (Waiting), local:%2 (Done), local:%1 (Working).
    let visible: Vec<PaneKey> = app.visible_panes().iter().map(|p| p.key.clone()).collect();
    assert_eq!(
        visible,
        vec![
            PaneKey::new("devbox", "%12"),
            PaneKey::new("local", "%2"),
            PaneKey::new("local", "%1"),
        ]
    );
    assert_eq!(app.selected_key, Some(PaneKey::new("devbox", "%12")));

    // Move selection to local:%1, then toggle sort to HostAndSession.
    app.select_next();
    app.select_next();
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%1")));

    app.toggle_sort();
    assert_eq!(app.sort, SortMode::HostAndSession);
    // Selection stays pinned to local:%1 even though order changed.
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%1")));
    let visible_after_sort: Vec<PaneKey> =
        app.visible_panes().iter().map(|p| p.key.clone()).collect();
    assert_eq!(
        visible_after_sort,
        vec![
            PaneKey::new("local", "%1"),
            PaneKey::new("local", "%2"),
            PaneKey::new("devbox", "%12"),
        ]
    );

    // Refresh with reordered vector: sticky selection still tracks local:%1.
    let mut reversed_snap = snap;
    reversed_snap.panes.reverse();
    app.update_snapshot(reversed_snap);
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%1")));
}

#[test]
fn app_tab_jumps_between_attention_panes_and_filter_cycles() {
    let mut app = AppState::new();
    app.update_snapshot(make_sample_snapshot());

    // Initially on devbox:%12 (Waiting). Next attention pane is local:%2 (unacked Done).
    assert_eq!(app.selected_key, Some(PaneKey::new("devbox", "%12")));
    let next = app.select_next_attention();
    assert_eq!(next, Some(PaneKey::new("local", "%2")));

    // Wrapping around skips local:%1 (Working) and lands back on devbox:%12.
    let wrap = app.select_next_attention();
    assert_eq!(wrap, Some(PaneKey::new("devbox", "%12")));

    // Filter cycle: All -> NeedsAttention -> Host(local) -> Host(devbox) -> Host(gpu-01) -> All.
    assert_eq!(app.filter, FilterMode::All);
    app.cycle_filter();
    assert_eq!(app.filter, FilterMode::NeedsAttention);
    assert_eq!(app.visible_panes().len(), 2);

    app.cycle_filter();
    assert_eq!(app.filter, FilterMode::Host("local".to_string()));
    assert_eq!(app.visible_panes().len(), 2);

    app.cycle_filter();
    assert_eq!(app.filter, FilterMode::Host("devbox".to_string()));
    assert_eq!(app.visible_panes().len(), 1);

    app.cycle_filter();
    assert_eq!(app.filter, FilterMode::Host("gpu-01".to_string()));
    assert!(app.visible_panes().is_empty());

    app.cycle_filter();
    assert_eq!(app.filter, FilterMode::All);
}

#[test]
fn keymap_never_binds_ctrl_hjkl_in_any_mode() {
    let modes = [
        InputMode::Browse,
        InputMode::Visual,
        InputMode::QuickAction,
        InputMode::Compose,
        InputMode::Rename,
        InputMode::Lifecycle,
        InputMode::Handoff,
        InputMode::SessionMeta,
        InputMode::Search,
        InputMode::Launch,
        InputMode::Help,
    ];
    for mode in modes {
        for ch in ['h', 'j', 'k', 'l', 'H', 'J', 'K', 'L'] {
            let cmd = map_key_event(mode, key(KeyCode::Char(ch), KeyModifiers::CONTROL));
            assert_eq!(
                cmd,
                UiCommand::None,
                "Ctrl+{ch} must remain unbound in {mode:?}"
            );
        }
    }
}

#[test]
fn keymap_gates_quick_actions_behind_modal_and_handles_compose() {
    // Stray action keys in Browse mode must NEVER emit SendQuickKey.
    for code in [
        KeyCode::Char('y'),
        KeyCode::Char('n'),
        KeyCode::Char('1'),
        KeyCode::Char('9'),
        KeyCode::Char('e'),
        KeyCode::Enter,
    ] {
        let cmd = map_key_event(InputMode::Browse, key(code, KeyModifiers::NONE));
        assert!(
            !matches!(cmd, UiCommand::SendQuickKey(_)),
            "Browse mode key {code:?} must not emit SendQuickKey (got {cmd:?})"
        );
    }

    // Inside QuickAction modal, keys map cleanly.
    assert_eq!(
        map_key_event(
            InputMode::QuickAction,
            key(KeyCode::Char('y'), KeyModifiers::NONE)
        ),
        UiCommand::SendQuickKey(QuickKey::Yes)
    );
    assert_eq!(
        map_key_event(
            InputMode::QuickAction,
            key(KeyCode::Char('n'), KeyModifiers::NONE)
        ),
        UiCommand::SendQuickKey(QuickKey::No)
    );
    assert_eq!(
        map_key_event(
            InputMode::QuickAction,
            key(KeyCode::Char('3'), KeyModifiers::NONE)
        ),
        UiCommand::SendQuickKey(QuickKey::Choice(3))
    );
    assert_eq!(
        map_key_event(
            InputMode::QuickAction,
            key(KeyCode::Char('c'), KeyModifiers::NONE)
        ),
        UiCommand::SendQuickKey(QuickKey::Interrupt)
    );

    // Compose mode multiline + submit bindings.
    assert_eq!(
        map_key_event(InputMode::Compose, key(KeyCode::Enter, KeyModifiers::ALT)),
        UiCommand::ComposeNewline
    );
    assert_eq!(
        map_key_event(InputMode::Compose, key(KeyCode::Enter, KeyModifiers::SHIFT)),
        UiCommand::ComposeNewline
    );
    assert_eq!(
        map_key_event(InputMode::Compose, key(KeyCode::Enter, KeyModifiers::NONE)),
        UiCommand::ComposeSubmit
    );
    assert_eq!(
        map_key_event(
            InputMode::Compose,
            key(KeyCode::Char('s'), KeyModifiers::CONTROL)
        ),
        UiCommand::ComposeSubmit
    );
}

#[test]
fn compose_multiline_buffer_editing_works_with_unicode() {
    let mut app = AppState::new();
    app.update_snapshot(make_sample_snapshot());
    assert!(app.enter_compose());

    for ch in "hello café".chars() {
        app.composer_insert_char(ch);
    }
    app.composer_insert_newline();
    for ch in "second line".chars() {
        app.composer_insert_char(ch);
    }
    assert_eq!(app.composer_text(), "hello café\nsecond line");

    app.composer_move_home();
    app.composer_backspace();
    assert_eq!(app.composer_text(), "hello cafésecond line");

    app.cancel_modal();
    assert_eq!(app.mode, InputMode::Browse);
    assert_eq!(app.composer_text(), "");
    assert_eq!(app.modal_target, None);
}

#[test]
fn modal_cancels_with_error_toast_and_never_retargets_when_pinned_pane_disappears() {
    // 1. Compose mode
    let mut app = AppState::new();
    let snap = make_sample_snapshot();
    app.update_snapshot(snap.clone());
    let pinned = PaneKey::new("devbox", "%12");
    assert_eq!(app.selected_key, Some(pinned.clone()));

    assert!(app.enter_compose());
    assert_eq!(app.mode, InputMode::Compose);
    assert_eq!(app.modal_target, Some(pinned.clone()));
    assert_eq!(app.modal_target_pane().map(|p| &p.key), Some(&pinned));
    app.composer_insert_char('x');

    // Snapshot arrives without devbox:%12 (remaining panes: local:%1, local:%2).
    let mut without_pinned = snap.clone();
    without_pinned.panes.retain(|p| p.key != pinned);
    app.update_snapshot(without_pinned.clone());

    assert_eq!(app.mode, InputMode::Browse);
    assert_eq!(app.modal_target, None);
    assert!(app.modal_target_pane().is_none());
    assert_eq!(app.composer_text(), "");
    // Selection moved to another pane, but modal was cancelled so action cannot retarget it.
    assert_ne!(app.selected_key, Some(pinned.clone()));
    let (toast_msg, is_error) = app
        .active_toast(Instant::now())
        .expect("error toast must be set");
    assert!(is_error);
    assert!(toast_msg.contains("Target pane closed"));

    // 2. QuickAction mode
    let mut qa_app = AppState::new();
    qa_app.update_snapshot(snap);
    assert!(qa_app.enter_quick_action());
    assert_eq!(qa_app.mode, InputMode::QuickAction);
    assert_eq!(qa_app.modal_target, Some(pinned));

    qa_app.update_snapshot(without_pinned);
    assert_eq!(qa_app.mode, InputMode::Browse);
    assert_eq!(qa_app.modal_target, None);
    assert!(qa_app.modal_target_pane().is_none());
    let (qa_toast, qa_is_err) = qa_app
        .active_toast(Instant::now())
        .expect("error toast must be set for quick action");
    assert!(qa_is_err);
    assert!(qa_toast.contains("Target pane closed"));
}

#[test]
fn ratatui_test_backend_renders_all_modes_without_panicking() {
    let mut app = AppState::new();
    app.update_snapshot(make_sample_snapshot());
    let now = Instant::now();
    app.set_toast("Sent prompt to devbox:%12", false, now);

    let backend = TestBackend::new(120, 34);
    let mut terminal = Terminal::new(backend).expect("test terminal");

    // 1. Browse mode (including scrolled preview indicator).
    app.preview_scroll = Some(0);
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render browse");
    let buf_text = buffer_to_string(terminal.backend().buffer());
    assert!(buf_text.contains("atm"));
    assert!(buf_text.contains("devbox"));
    assert!(buf_text.contains("[WAIT]"));
    assert!(buf_text.contains("Sent prompt to devbox:%12"));

    // 2. QuickAction modal.
    assert!(app.enter_quick_action());
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render quick action");
    let quick_text = buffer_to_string(terminal.backend().buffer());
    assert!(quick_text.contains("Quick Action"));
    assert!(quick_text.contains("devbox / api-server:1.0"));
    assert!(quick_text.contains("[y]"));

    // 3. Compose mode (including wrapping/scrolling on a line wider than the Working pane).
    assert!(app.enter_compose());
    for ch in "x".repeat(140).chars().chain(" TAIL_MARKER".chars()) {
        app.composer_insert_char(ch);
    }
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render compose");
    let compose_text = buffer_to_string(terminal.backend().buffer());
    assert!(compose_text.contains("Send prompt to devbox:%12"));
    assert!(compose_text.contains("TAIL_MARKER"));

    // 4. Help modal.
    app.mode = InputMode::Help;
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render help");
    let help_text = buffer_to_string(terminal.backend().buffer());
    assert!(help_text.contains("Keybindings"));
    assert!(help_text.contains("Ctrl+h"));

    // 5. Empty state render.
    let mut empty_app = AppState::new();
    terminal
        .draw(|frame| render::draw(frame, &mut empty_app, now))
        .expect("render empty");
    let empty_text = buffer_to_string(terminal.backend().buffer());
    assert!(empty_text.contains("No coding agents detected"));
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

fn mouse_ev(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn split_resizing_via_mouse_drag_and_keyboard_clamps_to_bounds() {
    let mut app = AppState::new();
    app.update_snapshot(make_sample_snapshot());
    let now = Instant::now();

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("initial render");

    let divider_x = app.layout.split_divider_x;
    let divider_y = app.layout.main_area.y + 2;
    assert!(app.is_on_split_divider(divider_x, divider_y));
    assert!(app.is_on_split_divider(divider_x.saturating_sub(1), divider_y));
    assert!(app.is_on_split_divider(divider_x.saturating_add(1), divider_y));
    assert!(!app.is_on_split_divider(divider_x.saturating_add(3), divider_y));

    // Drag divider right to 60%
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(
                MouseEventKind::Down(MouseButton::Left),
                divider_x,
                divider_y
            )
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.drag_state, DragState::ResizingSplit);

    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(MouseEventKind::Drag(MouseButton::Left), 60, divider_y)
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.split_percent, 60);

    // Drag past right clamp -> clamped to MAX_SPLIT_PERCENT (75)
    map_mouse_event(
        &mut app,
        mouse_ev(MouseEventKind::Drag(MouseButton::Left), 98, divider_y),
    );
    assert_eq!(app.split_percent, MAX_SPLIT_PERCENT);

    // Drag past left clamp -> clamped to MIN_SPLIT_PERCENT (15)
    map_mouse_event(
        &mut app,
        mouse_ev(MouseEventKind::Drag(MouseButton::Left), 2, divider_y),
    );
    assert_eq!(app.split_percent, MIN_SPLIT_PERCENT);

    // Release drag
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(MouseEventKind::Up(MouseButton::Left), 2, divider_y)
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.drag_state, DragState::None);

    // Keyboard [ and ] map cleanly and adjust split with clamping
    assert_eq!(
        map_key_event(
            InputMode::Browse,
            key(KeyCode::Char('['), KeyModifiers::NONE)
        ),
        UiCommand::ResizeSplitLeft
    );
    assert_eq!(
        map_key_event(
            InputMode::Browse,
            key(KeyCode::Char(']'), KeyModifiers::NONE)
        ),
        UiCommand::ResizeSplitRight
    );
    assert_eq!(
        map_key_event(
            InputMode::Browse,
            key(KeyCode::Char('m'), KeyModifiers::NONE)
        ),
        UiCommand::ToggleMouseCapture
    );
    assert_eq!(
        map_key_event(
            InputMode::Browse,
            key(KeyCode::Char('y'), KeyModifiers::NONE)
        ),
        UiCommand::CopyPreviewSelection
    );
    assert_eq!(
        map_key_event(InputMode::Browse, key(KeyCode::Esc, KeyModifiers::NONE)),
        UiCommand::ClearPreviewSelection
    );

    app.adjust_split_percent(-10);
    assert_eq!(app.split_percent, MIN_SPLIT_PERCENT);
    app.adjust_split_percent(200);
    assert_eq!(app.split_percent, MAX_SPLIT_PERCENT);

    // Resizing split also works while in Compose mode
    assert!(app.enter_compose());
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render compose");
    let compose_div = app.layout.split_divider_x;
    let compose_y = app.layout.main_area.y + 1;
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(
                MouseEventKind::Down(MouseButton::Left),
                compose_div,
                compose_y
            )
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.drag_state, DragState::ResizingSplit);
    map_mouse_event(
        &mut app,
        mouse_ev(MouseEventKind::Drag(MouseButton::Left), 45, compose_y),
    );
    assert_eq!(app.split_percent, 45);
    map_mouse_event(
        &mut app,
        mouse_ev(MouseEventKind::Up(MouseButton::Left), 45, compose_y),
    );
    assert_eq!(app.drag_state, DragState::None);
}

#[test]
fn mouse_roster_click_with_scroll_offset_and_preview_wheel_scroll() {
    let mut snap = make_sample_snapshot();
    // Add enough panes to force roster scrolling in a short terminal
    for i in 10..20 {
        snap.panes.push(make_tracked_pane(
            "local",
            &format!("%{i}"),
            &format!("sess-{i}"),
            AgentKind::Claude,
            AgentState::Idle,
            false,
        ));
    }
    // Give the selected pane long preview output so it scrolls
    let long_output: String = (0..40)
        .map(|i| format!("output line {i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    for pane in &mut snap.panes {
        pane.raw.captured_ansi = Some(long_output.clone());
    }

    let mut app = AppState::new();
    app.update_snapshot(snap);
    let now = Instant::now();

    let backend = TestBackend::new(100, 14);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("initial render");

    // Click second roster item (row index 1 -> unacked Done local:%2)
    let roster_x = app.layout.roster_inner.x + 1;
    let second_item_y = app.layout.roster_inner.y + 2;
    let action = map_mouse_event(
        &mut app,
        mouse_ev(
            MouseEventKind::Down(MouseButton::Left),
            roster_x,
            second_item_y,
        ),
    );
    assert_eq!(
        action,
        MouseAction::AcknowledgeAndRedraw(PaneKey::new("local", "%2"))
    );
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%2")));

    // Move near the end so roster_scroll_offset > 0
    for _ in 0..10 {
        app.select_next();
    }
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("scrolled roster render");
    assert!(
        app.layout.roster_scroll_offset > 0,
        "expected non-zero roster_scroll_offset, got {}",
        app.layout.roster_scroll_offset
    );

    let offset = app.layout.roster_scroll_offset;
    let expected_key = app.visible_panes()[offset + 1].key.clone();
    let click_y = app.layout.roster_inner.y + 2;
    map_mouse_event(
        &mut app,
        mouse_ev(MouseEventKind::Down(MouseButton::Left), roster_x, click_y),
    );
    assert_eq!(app.selected_key, Some(expected_key));

    // Wheel scroll up/down over preview area
    let preview_x = app.layout.preview_inner.x + 2;
    let preview_y = app.layout.preview_inner.y + 1;
    let max_scroll = app.last_preview_max_scroll;
    assert!(max_scroll >= 6);
    assert_eq!(app.preview_scroll, None);

    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(MouseEventKind::ScrollUp, preview_x, preview_y)
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.preview_scroll, Some(max_scroll - 3));

    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(MouseEventKind::ScrollDown, preview_x, preview_y)
        ),
        MouseAction::Redraw
    );
    // Snaps back to bottom (None)
    assert_eq!(app.preview_scroll, None);

    // Wheel scroll over preview also works while composing, and right-click pastes
    assert!(app.enter_compose());
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(MouseEventKind::ScrollUp, preview_x, preview_y)
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.preview_scroll, Some(max_scroll - 3));
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(
                MouseEventKind::Down(MouseButton::Right),
                preview_x,
                preview_y
            )
        ),
        MouseAction::PasteFromClipboard
    );
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(
                MouseEventKind::Down(MouseButton::Middle),
                preview_x,
                preview_y
            )
        ),
        MouseAction::PasteFromClipboard
    );

    // Help modal closes on left click
    app.mode = InputMode::Help;
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(MouseEventKind::Down(MouseButton::Left), 5, 5)
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.mode, InputMode::Browse);
}

#[test]
fn preview_selection_extracts_unicode_reverse_drag_and_edge_autoscrolls() {
    let lines = vec![
        "alpha beta   ".to_string(),
        "a日本語z   ".to_string(),
        "tail line   ".to_string(),
    ];

    // Single-line ASCII slice (inclusive end column)
    assert_eq!(
        extract_selected_text(
            &lines,
            &[],
            &[],
            TextPos { line: 0, col: 6 },
            TextPos { line: 0, col: 9 }
        ),
        "beta"
    );
    // Single-line trailing spaces kept when end col is within line width, trimmed past end
    assert_eq!(
        extract_selected_text(
            &lines,
            &[],
            &[],
            TextPos { line: 0, col: 6 },
            TextPos { line: 0, col: 11 }
        ),
        "beta  "
    );
    assert_eq!(
        extract_selected_text(
            &lines,
            &[],
            &[],
            TextPos { line: 0, col: 6 },
            TextPos { line: 0, col: 20 }
        ),
        "beta"
    );

    // Single-line Unicode wide chars: 'a'(0), '日'(1..3), '本'(3..5), '語'(5..7), 'z'(7)
    assert_eq!(
        extract_selected_text(
            &lines,
            &[],
            &[],
            TextPos { line: 1, col: 1 },
            TextPos { line: 1, col: 6 }
        ),
        "日本語"
    );
    assert_eq!(
        extract_selected_text(
            &lines,
            &[],
            &[],
            TextPos { line: 1, col: 2 },
            TextPos { line: 1, col: 7 }
        ),
        "日本語z"
    );

    // Multi-line reverse drag (bottom-to-top)
    assert_eq!(
        extract_selected_text(
            &lines,
            &[],
            &[],
            TextPos { line: 2, col: 3 },
            TextPos { line: 0, col: 6 }
        ),
        "beta\na日本語z\ntail"
    );

    // Full mouse drag + edge auto-scroll test
    let mut snap = make_sample_snapshot();
    let long_output: String = (0..30)
        .map(|i| format!("line-{i:02} hello world"))
        .collect::<Vec<_>>()
        .join("\n");
    snap.panes[1].raw.captured_ansi = Some(long_output);

    let mut app = AppState::new();
    app.update_snapshot(snap);
    let now = Instant::now();

    let backend = TestBackend::new(124, 14);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render");

    let inner = app.layout.preview_inner;
    let initial_scroll_y = app.layout.preview_scroll_y;
    assert!(initial_scroll_y >= 4);

    // Start selection on row 1, col 8 ("hello")
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(
                MouseEventKind::Down(MouseButton::Left),
                inner.x + 8,
                inner.y + 1
            )
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.drag_state, DragState::SelectingPreview);

    // Drag above top edge -> auto-scrolls preview UP by 2 lines
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(
                MouseEventKind::Drag(MouseButton::Left),
                inner.x + 4,
                inner.y.saturating_sub(1)
            )
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.preview_scroll, Some(initial_scroll_y - 2));
    assert_eq!(app.layout.preview_scroll_y, initial_scroll_y - 2);
    assert_eq!(
        app.preview_selection.unwrap().cursor.line,
        (initial_scroll_y - 2) as usize
    );

    // Drag below bottom edge -> auto-scrolls preview DOWN by 2 lines
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(
                MouseEventKind::Drag(MouseButton::Left),
                inner.x + 12,
                inner.bottom() + 1
            )
        ),
        MouseAction::Redraw
    );
    assert_eq!(app.preview_scroll, None);
    assert_eq!(app.layout.preview_scroll_y, initial_scroll_y);

    // Finish drag -> emits CopyText with non-empty multi-line selection
    let finish = map_mouse_event(
        &mut app,
        mouse_ev(
            MouseEventKind::Up(MouseButton::Left),
            inner.x + 12,
            inner.bottom(),
        ),
    );
    match finish {
        MouseAction::CopyText(copied) => {
            assert!(copied.contains("hello world"));
            assert!(copied.contains('\n'));
        }
        other => panic!("expected CopyText, got {other:?}"),
    }
    assert_eq!(app.drag_state, DragState::None);

    // Render with active selection + ANSI + mouse_capture_enabled=false without panicking
    app.mouse_capture_enabled = false;
    app.preview_scroll = Some(initial_scroll_y - 2);
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render selection highlight");
    let rendered = buffer_to_string(terminal.backend().buffer());
    assert!(rendered.contains("[mouse:off]"));
    assert!(rendered.contains("[SELECTED - y to copy / Esc clear]"));
    assert!(rendered.contains("[SCROLLED - press G / scroll down]"));

    // Plain click without drag clears selection and returns Redraw (no copy)
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(
                MouseEventKind::Down(MouseButton::Left),
                inner.x + 2,
                inner.y + 1
            )
        ),
        MouseAction::Redraw
    );
    assert_eq!(
        map_mouse_event(
            &mut app,
            mouse_ev(
                MouseEventKind::Up(MouseButton::Left),
                inner.x + 2,
                inner.y + 1
            )
        ),
        MouseAction::Redraw
    );
    assert!(app.preview_selection.is_none());
}

#[test]
fn preview_selection_highlight_renders_ansi_and_unicode_cleanly() {
    let mut snap = make_sample_snapshot();
    snap.panes[1].raw.captured_ansi = Some(
        "\x1b[32mGreen\x1b[0m \x1b[31m日本語\x1b[0m tail\n\x1b[1;34mSecond\x1b[0m line".to_string(),
    );
    let mut app = AppState::new();
    app.update_snapshot(snap);
    app.preview_selection = Some(PreviewSelection {
        anchor: TextPos { line: 0, col: 3 },
        cursor: TextPos { line: 1, col: 4 },
        mode: SelectionMode::Char,
        active: false,
        keyboard: false,
    });

    let backend = TestBackend::new(100, 20);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render ansi + unicode selection");
    let buf = terminal.backend().buffer();
    let out = buffer_to_string(buf);
    assert!(out.contains("Green"));
    assert!(out.contains('日') && out.contains('本') && out.contains('語'));
    assert!(out.contains("Second"));

    // Verify selected cells received the selection highlight background color
    let sel_bg = Theme::from_name(app.theme_name).preview_sel_bg;
    let inner = app.layout.preview_inner;
    assert_ne!(buf[(inner.x + 2, inner.y)].bg, sel_bg);
    assert_eq!(buf[(inner.x + 3, inner.y)].bg, sel_bg);
    assert_eq!(buf[(inner.x + 4, inner.y + 1)].bg, sel_bg);
    assert_ne!(buf[(inner.x + 5, inner.y + 1)].bg, sel_bg);
}

#[test]
fn composer_insert_str_normalizes_newlines_unicode_and_strips_control_chars() {
    let mut app = AppState::new();
    app.update_snapshot(make_sample_snapshot());
    assert!(app.enter_compose());

    // Start with prefix + suffix and insert in the middle
    app.composer_insert_str("start end");
    assert_eq!(app.composer_text(), "start end");
    assert_eq!((app.composer_row, app.composer_col), (0, 9));

    app.composer_col = 6; // right before "end"
    app.composer_insert_str("café\r\n\x1b[201~line2\0\r日本語\tok ");
    assert_eq!(
        app.composer_text(),
        "start café\n[201~line2\n日本語\tok end"
    );
    assert_eq!(app.composer_row, 2);
    assert_eq!(app.composer_col, 7); // "日本語\tok " = 7 chars

    // Control-only paste is a no-op
    app.composer_insert_str("\x1b\0\u{0007}");
    assert_eq!(
        app.composer_text(),
        "start café\n[201~line2\n日本語\tok end"
    );
    assert_eq!((app.composer_row, app.composer_col), (2, 7));
}

fn make_fake_png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(32);
    bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    bytes.extend_from_slice(&13u32.to_be_bytes());
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

#[test]
fn wrap_styled_text_preserves_styles_marks_soft_wraps_and_rejoins_selection() {
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span, Text};

    let green = Style::default().fg(Color::Green);
    let bold_red = Style::default().fg(Color::Red).add_modifier(Modifier::BOLD);

    let text = Text::from(vec![
        Line::from(vec![
            Span::styled("hello ", green),
            Span::styled("world from rust", bold_red),
        ]),
        Line::from(""),
        Line::from(Span::styled("second line", green)),
    ]);

    let wrapped = render::wrap_styled_text(text, 12);
    assert_eq!(
        wrapped.plain_lines,
        vec!["hello world ", "from rust", "", "second line"]
    );
    assert_eq!(wrapped.soft_wrapped, vec![false, true, false, false]);

    // Verify styles survived wrapping across lines.
    assert_eq!(wrapped.lines[0].spans[0].content, "hello ");
    assert_eq!(wrapped.lines[0].spans[0].style, green);
    assert_eq!(wrapped.lines[0].spans[1].content, "world ");
    assert_eq!(wrapped.lines[0].spans[1].style, bold_red);
    assert_eq!(wrapped.lines[1].spans[0].content, "from rust");
    assert_eq!(wrapped.lines[1].spans[0].style, bold_red);

    // Selecting across the soft-wrapped line rejoins without inserting a fake newline,
    // while preserving the real empty line and real newline before "second line".
    let selected = extract_selected_text(
        &wrapped.plain_lines,
        &wrapped.soft_wrap_kinds,
        &wrapped.synthetic_indents,
        TextPos { line: 0, col: 0 },
        TextPos { line: 3, col: 10 },
    );
    assert_eq!(selected, "hello world from rust\n\nsecond line");

    // Hard character-wrap for long contiguous URLs/paths also rejoins losslessly.
    let url_text = Text::from(Line::from("https://example.com/very/long/path"));
    let wrapped_url = render::wrap_styled_text(url_text, 10);
    assert!(wrapped_url.plain_lines.len() >= 4);
    assert!(!wrapped_url.soft_wrapped[0]);
    assert!(wrapped_url.soft_wrapped[1..].iter().all(|&s| s));
    let rejoined_url = extract_selected_text(
        &wrapped_url.plain_lines,
        &wrapped_url.soft_wrap_kinds,
        &wrapped_url.synthetic_indents,
        TextPos { line: 0, col: 0 },
        TextPos {
            line: wrapped_url.plain_lines.len() - 1,
            col: 20,
        },
    );
    assert_eq!(rejoined_url, "https://example.com/very/long/path");

    // Tab expansion aligns columns and max_width=0 passes through unchanged.
    let tab_text = Text::from(Line::from("a\tb"));
    let wrapped_tab = render::wrap_styled_text(tab_text, 20);
    assert_eq!(wrapped_tab.plain_lines, vec!["a       b"]);
    assert_eq!(wrapped_tab.soft_wrapped, vec![false]);
}

#[test]
fn wrap_composer_lines_wraps_unicode_and_tracks_cursor_across_wrapped_rows() {
    let lines = vec!["hello world".to_string(), "a日本語z".to_string()];

    // Word-wrap line 0 at width 8: ["hello ", "world"], line 1 at width 8: ["a日本語z"] (width 8).
    let w1 = render::wrap_composer_lines(&lines, 8, 0, 5);
    assert_eq!(w1.visual_lines, vec!["hello ", "world", "a日本語z"]);
    assert_eq!((w1.cursor_visual_row, w1.cursor_visual_col), (0, 5));

    // Cursor right at the start of the wrapped continuation segment ('w', char_idx 6).
    let w2 = render::wrap_composer_lines(&lines, 8, 0, 6);
    assert_eq!((w2.cursor_visual_row, w2.cursor_visual_col), (1, 0));

    // Cursor at end of line 0 ('d' + 1 = char_idx 11).
    let w3 = render::wrap_composer_lines(&lines, 8, 0, 11);
    assert_eq!((w3.cursor_visual_row, w3.cursor_visual_col), (1, 5));

    // Narrow width 5 wraps CJK wide chars cleanly: "a日本" (width 5), "語z" (width 3).
    let w_cjk_mid = render::wrap_composer_lines(&lines[1..], 5, 0, 2);
    assert_eq!(w_cjk_mid.visual_lines, vec!["a日本", "語z"]);
    assert_eq!(
        (w_cjk_mid.cursor_visual_row, w_cjk_mid.cursor_visual_col),
        (0, 3)
    );

    let w_cjk_wrap = render::wrap_composer_lines(&lines[1..], 5, 0, 3);
    assert_eq!(
        (w_cjk_wrap.cursor_visual_row, w_cjk_wrap.cursor_visual_col),
        (1, 0)
    );

    let w_cjk_end = render::wrap_composer_lines(&lines[1..], 5, 0, 5);
    assert_eq!(
        (w_cjk_end.cursor_visual_row, w_cjk_end.cursor_visual_col),
        (1, 3)
    );

    // Space right at the right edge must not yank the preceding word to row 1
    // or leave a stray leading space on row 1, and cursor must advance to (1, 0).
    let exact_edge = vec!["hello test".to_string()];
    let w_edge = render::wrap_composer_lines(&exact_edge, 10, 0, 10);
    assert_eq!(w_edge.visual_lines, vec!["hello test", ""]);
    assert_eq!((w_edge.cursor_visual_row, w_edge.cursor_visual_col), (1, 0));

    let edge_space = vec!["hello test ".to_string()];
    let w_space = render::wrap_composer_lines(&edge_space, 10, 0, 11);
    assert_eq!(w_space.visual_lines, vec!["hello test", ""]);
    assert_eq!(
        (w_space.cursor_visual_row, w_space.cursor_visual_col),
        (1, 0)
    );

    let edge_next = vec!["hello test x".to_string()];
    let w_next = render::wrap_composer_lines(&edge_next, 10, 0, 12);
    assert_eq!(w_next.visual_lines, vec!["hello test", "x"]);
    assert_eq!((w_next.cursor_visual_row, w_next.cursor_visual_col), (1, 1));

    // Long word after a short prefix wraps cleanly at the earlier space instead of chopping mid-word.
    let long_word = vec!["hi supercalifragilistic".to_string()];
    let w_long = render::wrap_composer_lines(&long_word, 20, 0, 23);
    assert_eq!(w_long.visual_lines, vec!["hi ", "supercalifragilistic", ""]);
    assert_eq!((w_long.cursor_visual_row, w_long.cursor_visual_col), (2, 0));
}

#[test]
fn wrap_styled_text_reflows_displayed_user_prompts_with_hanging_indent() {
    use ratatui::text::{Line, Text};

    let prompt_block = Text::from(vec![
        Line::from(
            "❯ Can you commit this boxed table fix and also check why the user prompt display in the session preview wraps oddly",
        ),
        Line::from("  when the prompt is longer than the preview width?"),
    ]);
    let wrapped = render::wrap_styled_text(prompt_block, 70);
    assert!(wrapped.plain_lines.len() >= 3);
    assert!(wrapped.plain_lines[0].starts_with("❯ "));
    for row in &wrapped.plain_lines[1..] {
        assert!(
            row.starts_with("  "),
            "expected 2-space hanging indent: {row:?}"
        );
    }
    assert!(wrapped.soft_wrapped[1..].iter().all(|&s| s));
}

#[test]
fn try_load_image_from_pasted_path_handles_formats_dimensions_and_rejections() {
    let dir = tempfile::tempdir().expect("tempdir");
    let png_bytes = make_fake_png(1280, 720);
    assert_eq!(parse_png_dimensions(&png_bytes), Some((1280, 720)));

    let spaced_path = dir.path().join("my shot 1.png");
    std::fs::write(&spaced_path, &png_bytes).expect("write png");

    // 1. Bare path
    let bare = try_load_image_from_pasted_path(spaced_path.to_str().unwrap())
        .expect("bare ok")
        .expect("bare some");
    assert_eq!(bare.filename, "my shot 1.png");
    assert_eq!(bare.extension, "png");
    assert_eq!((bare.width, bare.height), (Some(1280), Some(720)));
    assert_eq!(bare.bytes, png_bytes);

    // 2. Single-quoted and double-quoted paths
    let single_quoted = format!("'{}'", spaced_path.display());
    let sq = try_load_image_from_pasted_path(&single_quoted)
        .expect("single-quoted ok")
        .expect("single-quoted some");
    assert_eq!(sq.filename, "my shot 1.png");

    let double_quoted = format!("\"{}\"", spaced_path.display());
    let dq = try_load_image_from_pasted_path(&double_quoted)
        .expect("double-quoted ok")
        .expect("double-quoted some");
    assert_eq!(dq.filename, "my shot 1.png");

    // 3. file:// URL with %20 percent-encoding
    let raw_spaced = spaced_path.to_str().unwrap().replace(' ', "%20");
    let file_url = if raw_spaced.starts_with('/') {
        format!("file://{raw_spaced}")
    } else {
        format!("file:///{}", raw_spaced.replace('\\', "/"))
    };
    let url_img = try_load_image_from_pasted_path(&file_url)
        .expect("file url ok")
        .expect("file url some");
    assert_eq!(url_img.filename, "my shot 1.png");
    assert_eq!((url_img.width, url_img.height), (Some(1280), Some(720)));

    // 4. POSIX backslash-escaped spaces (Terminal/iTerm drag-and-drop)
    #[cfg(unix)]
    {
        let escaped = spaced_path.to_str().unwrap().replace(' ', "\\ ");
        let esc_img = try_load_image_from_pasted_path(&escaped)
            .expect("escaped ok")
            .expect("escaped some");
        assert_eq!(esc_img.filename, "my shot 1.png");
    }

    // 5. Rejects plain text and non-image files cleanly with Ok(None)
    assert!(try_load_image_from_pasted_path("hello world")
        .unwrap()
        .is_none());
    let txt_path = dir.path().join("notes.txt");
    std::fs::write(&txt_path, b"not an image").expect("write txt");
    assert!(try_load_image_from_pasted_path(txt_path.to_str().unwrap())
        .unwrap()
        .is_none());

    // 6. Rejects empty image file with InvalidImage error
    let empty_png = dir.path().join("empty.png");
    std::fs::write(&empty_png, b"").expect("write empty png");
    let empty_err = try_load_image_from_pasted_path(empty_png.to_str().unwrap())
        .expect_err("empty png must fail");
    assert!(matches!(empty_err, ActionError::InvalidImage(_)));

    // 7. Rejects oversized image file with InvalidImage error (sparse file)
    let big_png = dir.path().join("huge.png");
    let file = std::fs::File::create(&big_png).expect("create huge png");
    file.set_len((MAX_IMAGE_ATTACHMENT_BYTES as u64) + 1)
        .expect("set_len");
    let big_err = try_load_image_from_pasted_path(big_png.to_str().unwrap())
        .expect_err("oversized png must fail");
    assert!(matches!(big_err, ActionError::InvalidImage(_)));
}

#[tokio::test]
async fn send_prompt_with_attachments_handles_standard_agents_hermes_multi_and_empty_text() {
    let config = Config::default();
    let img1 = ImageAttachment {
        filename: "shot1.png".to_string(),
        extension: "png".to_string(),
        bytes: make_fake_png(800, 600),
        width: Some(800),
        height: Some(600),
    };
    let img2 = ImageAttachment {
        filename: "shot2.png".to_string(),
        extension: "png".to_string(),
        bytes: make_fake_png(640, 480),
        width: Some(640),
        height: Some(480),
    };

    // 1. Standard agent (Claude) with 1 image + prompt text:
    //    upload_file -> bare path paste -> leading-space prompt paste -> Enter.
    let claude_transport =
        MockTransport::new("devbox", vec![make_raw_pane("%1", "claude", "work", 0, 0)]);
    let agent = send_prompt_with_attachments(
        &claude_transport,
        "%1",
        "inspect this bug",
        std::slice::from_ref(&img1),
        &config,
    )
    .await
    .expect("claude image send succeeds");
    assert_eq!(agent, AgentKind::Claude);

    let uploads = claude_transport.recorded_uploads();
    assert_eq!(uploads.len(), 1);
    assert!(uploads[0].0.starts_with("/tmp/atm-uploads/img-"));
    assert!(uploads[0].0.ends_with(".png"));
    assert!(!uploads[0].0.contains(' '));
    assert_eq!(uploads[0].1, img1.bytes);

    let calls = claude_transport.recorded_calls();
    // load(path), paste(path), load(" inspect this bug"), paste, send-keys Enter
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[0].args[0], "load-buffer");
    assert_eq!(calls[0].stdin.as_deref(), Some(uploads[0].0.as_bytes()));
    assert_eq!(calls[1].args[0], "paste-buffer");
    assert_eq!(calls[2].args[0], "load-buffer");
    assert_eq!(
        calls[2].stdin.as_deref(),
        Some(b" inspect this bug".as_slice())
    );
    assert_eq!(calls[3].args[0], "paste-buffer");
    assert_eq!(calls[4].args, vec!["send-keys", "-t", "%1", "Enter"]);

    // 2. Empty text fallback ("See attached image.") for image-only send (e.g. agy).
    let agy_transport = MockTransport::new("local", vec![make_raw_pane("%2", "agy", "work", 0, 0)]);
    let agy_agent = send_prompt_with_attachments(
        &agy_transport,
        "%2",
        "   ",
        std::slice::from_ref(&img1),
        &config,
    )
    .await
    .expect("agy image-only send succeeds");
    assert_eq!(agy_agent, AgentKind::Agy);
    let agy_calls = agy_transport.recorded_calls();
    assert_eq!(agy_calls.len(), 5);
    assert_eq!(
        agy_calls[2].stdin.as_deref(),
        Some(b" See attached image.".as_slice())
    );
    assert_eq!(agy_calls[4].args, vec!["send-keys", "-t", "%2", "Enter"]);

    // 3. Multi-image Hermes uses `/image <path>` + Enter per image, then prompt + Enter.
    let hermes_transport =
        MockTransport::new("devbox", vec![make_raw_pane("%3", "hermes", "work", 0, 0)]);
    let hermes_agent = send_prompt_with_attachments(
        &hermes_transport,
        "%3",
        "",
        &[img1.clone(), img2.clone()],
        &config,
    )
    .await
    .expect("hermes multi-image send succeeds");
    assert_eq!(hermes_agent, AgentKind::Hermes);

    let h_uploads = hermes_transport.recorded_uploads();
    assert_eq!(h_uploads.len(), 2);
    let h_calls = hermes_transport.recorded_calls();
    // 2x (load /image <p>, paste, Enter) + (load "See attached images.", paste, Enter) = 9 calls
    assert_eq!(h_calls.len(), 9);
    assert_eq!(
        h_calls[0].stdin.as_deref(),
        Some(format!("/image {}", h_uploads[0].0).as_bytes())
    );
    assert_eq!(h_calls[2].args, vec!["send-keys", "-t", "%3", "Enter"]);
    assert_eq!(
        h_calls[3].stdin.as_deref(),
        Some(format!("/image {}", h_uploads[1].0).as_bytes())
    );
    assert_eq!(h_calls[5].args, vec!["send-keys", "-t", "%3", "Enter"]);
    assert_eq!(
        h_calls[6].stdin.as_deref(),
        Some(b"See attached images.".as_slice())
    );
    assert_eq!(h_calls[8].args, vec!["send-keys", "-t", "%3", "Enter"]);

    // 4. Single-image Hermes uses the standard bare-path + leading-space path (no /image).
    let hermes_single =
        MockTransport::new("local", vec![make_raw_pane("%4", "hermes", "work", 0, 0)]);
    send_prompt_with_attachments(
        &hermes_single,
        "%4",
        "check this",
        std::slice::from_ref(&img1),
        &config,
    )
    .await
    .expect("hermes single image succeeds");
    let hs_calls = hermes_single.recorded_calls();
    assert_eq!(hs_calls.len(), 5);
    assert_eq!(
        hs_calls[2].stdin.as_deref(),
        Some(b" check this".as_slice())
    );
}

#[test]
fn render_smoke_test_wrapped_preview_wrapped_composer_and_image_chips() {
    let mut snap = make_sample_snapshot();
    snap.panes[1].raw.captured_ansi = Some(
        "\x1b[36mThis is a very long ANSI styled line that must visually soft-wrap inside the session preview pane cleanly.\x1b[0m\nLine two."
            .to_string(),
    );

    let mut app = AppState::new();
    app.update_snapshot(snap);
    assert!(app.enter_compose());

    // Keymap checks for Ctrl+V and Ctrl+X in Compose mode.
    assert_eq!(
        map_key_event(
            InputMode::Compose,
            key(KeyCode::Char('v'), KeyModifiers::CONTROL)
        ),
        UiCommand::ComposePasteClipboard
    );
    assert_eq!(
        map_key_event(
            InputMode::Compose,
            key(KeyCode::Char('x'), KeyModifiers::CONTROL)
        ),
        UiCommand::ComposeRemoveLastAttachment
    );

    // Attach an image and type a multi-line wrapping prompt.
    assert!(app.composer_add_attachment(ImageAttachment {
        filename: "screenshot.png".to_string(),
        extension: "png".to_string(),
        bytes: make_fake_png(1280, 720),
        width: Some(1280),
        height: Some(720),
    }));
    app.composer_insert_str(
        "Please examine this wrapped prompt carefully across multiple visual lines in the dynamic composer box.",
    );

    let backend = TestBackend::new(80, 26);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render wrapped preview + composer + chips");

    let rendered = buffer_to_string(terminal.backend().buffer());
    assert!(rendered.contains("Images:"));
    assert!(rendered.contains("[1: screenshot.png 1280x720"));
    assert!(rendered.contains("Ctrl+X drop img"));
    assert!(rendered.contains("dynamic") && rendered.contains("composer box."));
    assert!(app.preview_soft_wrapped.iter().any(|&s| s));

    // Removing last attachment clears it cleanly.
    let removed = app.composer_remove_last_attachment().expect("removed");
    assert_eq!(removed.filename, "screenshot.png");
    assert!(app.composer_attachments.is_empty());
}

#[test]
fn sanitize_preview_ansi_strips_non_sgr_escapes_control_bytes_and_variation_selectors() {
    let raw = "\x1b[32mOK\x1b[0m \x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ \x1b[20C\r\x07\u{26A0}\u{FE0F} Gemini 4 Neon · high";
    let cleaned = render::sanitize_preview_ansi(raw);

    assert!(cleaned.contains("\x1b[32mOK\x1b[0m"));
    assert!(cleaned.contains("link"));
    assert!(cleaned.contains("Gemini 4 Neon · high"));
    assert!(!cleaned.contains("https://example.com"));
    assert!(!cleaned.contains("\x1b]"));
    assert!(!cleaned.contains("\x1b[20C"));
    assert!(!cleaned.contains('\r'));
    assert!(!cleaned.contains('\x07'));

    let colon_cleaned = render::sanitize_preview_ansi(
        "\x1b[4:3m\x1b[38:2::140:150:160mstatus\x1b[0m \x1b[48:5:236mbg\x1b[0m",
    );
    assert_eq!(
        colon_cleaned,
        "\x1b[38;2;140;150;160mstatus\x1b[0m \x1b[48;5;236mbg\x1b[0m"
    );

    // Also verify colon-separated SGR sequences and variation selectors never leak raw
    // control bytes or overflow preview cells when drawn in a TestBackend.
    let mut snap = make_sample_snapshot();
    snap.panes[1].raw.captured_ansi = Some(format!(
        "{raw}\n\x1b[4:3m\x1b[38:2::140:150:160mstatus \u{2699}\u{FE0F} Gemini 4 Neon · high\x1b[0m"
    ));

    let mut app = AppState::new();
    app.update_snapshot(snap);

    let backend = TestBackend::new(80, 20);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render sanitized preview");

    for line in &app.preview_plain_lines {
        assert!(
            !line.chars().any(|c| c.is_control() || c == '\u{FE0F}'),
            "found control or variation selector in rendered preview line: {line:?}"
        );
        assert!(
            !line.contains("4:3m") && !line.contains("38:2"),
            "leaked raw colon SGR into preview line: {line:?}"
        );
    }

    // Confirm no cell in the left Agents pane (x == 0) was overwritten with preview text.
    let buf = terminal.backend().buffer();
    for y in app.layout.roster_area.y..app.layout.roster_area.bottom() {
        let sym = buf[(0, y)].symbol();
        assert!(
            matches!(sym, "┌" | "│" | "└"),
            "unexpected symbol at left border (0, {y}): {sym:?}"
        );
    }
}

#[test]
fn quick_action_supports_navigation_keys_stays_open_and_docks_below_preview() {
    for (code, expected_key, expected_tmux, stays_open) in [
        (KeyCode::Up, QuickKey::Up, "Up", true),
        (KeyCode::Down, QuickKey::Down, "Down", true),
        (KeyCode::Left, QuickKey::Left, "Left", true),
        (KeyCode::Right, QuickKey::Right, "Right", true),
        (KeyCode::Tab, QuickKey::Tab, "Tab", true),
        (KeyCode::BackTab, QuickKey::BackTab, "BTab", true),
        (KeyCode::Char(' '), QuickKey::Space, "Space", true),
        (KeyCode::Backspace, QuickKey::Backspace, "BSpace", true),
        (KeyCode::Enter, QuickKey::Enter, "Enter", false),
        (KeyCode::Char('y'), QuickKey::Yes, "y", false),
    ] {
        let cmd = map_key_event(InputMode::QuickAction, key(code, KeyModifiers::NONE));
        assert_eq!(cmd, UiCommand::SendQuickKey(expected_key));
        assert_eq!(expected_key.to_tmux_key().expect("tmux key"), expected_tmux);
        assert_eq!(expected_key.keeps_modal_open(), stays_open);
    }

    // Verify docked Quick-Action bar keeps preview dialog text unobstructed.
    let mut snap = make_sample_snapshot();
    snap.panes[1].raw.captured_ansi =
        Some("Permission required\nAllow once   Allow always   Reject".to_string());
    let mut app = AppState::new();
    app.update_snapshot(snap);
    assert!(app.enter_quick_action());

    let backend = TestBackend::new(100, 20);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render docked quick action bar");

    let rendered = buffer_to_string(terminal.backend().buffer());
    assert!(rendered.contains("Allow once   Allow always   Reject"));
    assert!(rendered.contains("Quick Action ->"));
    assert!(rendered.contains("Navigate & toggle (stays open)"));
}

#[test]
fn wrap_styled_text_trims_wide_tui_trailing_padding_and_clamps_horizontal_rules() {
    use ratatui::style::{Color, Style};
    use ratatui::text::{Line, Span, Text};

    let bg = Style::default().bg(Color::Rgb(16, 16, 16));
    let bar_bg = Style::default().bg(Color::Rgb(30, 30, 36));
    let padded_blank = " ".repeat(160);
    let padded_border = format!("│{}", " ".repeat(159));
    let padded_text = format!("  Build · GPT 5.6{}", " ".repeat(140));
    let wide_rule = "─".repeat(160);

    let text = Text::from(vec![
        Line::from(Span::styled(padded_blank, bg)),
        Line::from(Span::styled(padded_border, bar_bg)),
        Line::from(Span::styled(padded_text, bg)),
        Line::from(Span::styled(wide_rule, bg)),
    ]);

    let wrapped = render::wrap_styled_text(text, 60);
    // Must remain exactly 4 lines — zero extra zebra-striped continuation lines!
    assert_eq!(wrapped.plain_lines.len(), 4);
    assert_eq!(wrapped.soft_wrapped, vec![false, false, false, false]);
    assert_eq!(wrapped.plain_lines[0], "");
    assert_eq!(wrapped.plain_lines[1], "│");
    assert_eq!(wrapped.plain_lines[2], "  Build · GPT 5.6");
    assert_eq!(wrapped.plain_lines[3], "─".repeat(60));

    // Decorated/titled separator lines (working spinners, box corners, right labels)
    // must compress cleanly to a single row without wrapping a stub onto a second line.
    let working_sep = format!("─── ⠋ Working (12s) {}", "─".repeat(120));
    let box_top = format!("╭{}╮", "─".repeat(140));
    let right_label_sep = format!("{} esc to cancel", "─".repeat(130));
    let decorated = Text::from(vec![
        Line::from(working_sep),
        Line::from(box_top),
        Line::from(right_label_sep),
    ]);
    let wrapped_dec = render::wrap_styled_text(decorated, 60);
    assert_eq!(wrapped_dec.plain_lines.len(), 3);
    assert_eq!(wrapped_dec.soft_wrapped, vec![false, false, false]);
    assert!(wrapped_dec.plain_lines[0].contains("⠋ Working (12s)"));
    assert_eq!(wrapped_dec.plain_lines[0].chars().count(), 60);
    assert!(wrapped_dec.plain_lines[1].starts_with('╭'));
    assert!(wrapped_dec.plain_lines[1].ends_with('╮'));
    assert_eq!(wrapped_dec.plain_lines[1].chars().count(), 60);
    assert!(wrapped_dec.plain_lines[2].ends_with(" esc to cancel"));
    assert_eq!(wrapped_dec.plain_lines[2].chars().count(), 60);
}

#[test]
fn adapt_preview_colors_strips_dominant_canvas_bg_and_preserves_button_and_diff_highlights() {
    use ratatui::style::{Color, Style};
    use ratatui::text::{Line, Span, Text};

    let canvas_bg = Color::Rgb(10, 10, 10);
    let card_bg = Color::Rgb(26, 26, 30);
    let button_bg = Color::Rgb(245, 178, 66);
    let button_fg = Color::Rgb(16, 16, 16);
    let diff_add_bg = Color::Rgb(22, 68, 36);
    let diff_del_bg = Color::Rgb(84, 24, 28);
    let syntax_fg = Color::Rgb(120, 200, 255);

    let make_doc = || {
        Text::from(vec![
            Line::from(Span::styled(" ".repeat(80), Style::default().bg(canvas_bg))),
            Line::from(vec![
                Span::styled("  code ", Style::default().fg(syntax_fg).bg(canvas_bg)),
                Span::styled(
                    " card header ",
                    Style::default().fg(Color::White).bg(card_bg),
                ),
                Span::styled(" ".repeat(40), Style::default().bg(canvas_bg)),
            ]),
            Line::from(vec![
                Span::styled("  ", Style::default().bg(canvas_bg)),
                Span::styled(" Allow once ", Style::default().fg(button_fg).bg(button_bg)),
                Span::styled(
                    " +added line ",
                    Style::default().fg(Color::White).bg(diff_add_bg),
                ),
                Span::styled(
                    " -removed ",
                    Style::default().fg(Color::White).bg(diff_del_bg),
                ),
            ]),
        ])
    };

    // Under Terminal theme: dominant canvas bg and dark surface card bg become None (transparent),
    // while syntax fg, amber button highlight, and diff green/red backgrounds remain untouched.
    let mut terminal_text = make_doc();
    let terminal_theme = Theme::from_name(ThemeName::Terminal);
    adapt_preview_colors(&mut terminal_text, &terminal_theme, PreviewColorMode::Adapt);

    assert_eq!(terminal_text.lines[0].spans[0].style.bg, None);
    assert_eq!(terminal_text.lines[1].spans[0].style.bg, None);
    assert_eq!(terminal_text.lines[1].spans[0].style.fg, Some(syntax_fg));
    assert_eq!(terminal_text.lines[1].spans[1].style.bg, None);
    assert_eq!(terminal_text.lines[2].spans[0].style.bg, None);
    assert_eq!(terminal_text.lines[2].spans[1].style.bg, Some(button_bg));
    assert_eq!(terminal_text.lines[2].spans[1].style.fg, Some(button_fg));
    assert_eq!(terminal_text.lines[2].spans[2].style.bg, Some(diff_add_bg));
    assert_eq!(terminal_text.lines[2].spans[3].style.bg, Some(diff_del_bg));

    // Under TokyoNight preset: dominant canvas bg remaps to preview_bg, neutral card bg remaps
    // to surface_bg, and vivid button/diff highlights stay untouched.
    let mut tokyo_text = make_doc();
    let tokyo_theme = Theme::from_name(ThemeName::TokyoNight);
    adapt_preview_colors(&mut tokyo_text, &tokyo_theme, PreviewColorMode::Adapt);

    assert_eq!(
        tokyo_text.lines[0].spans[0].style.bg,
        Some(tokyo_theme.preview_bg)
    );
    assert_eq!(
        tokyo_text.lines[1].spans[0].style.bg,
        Some(tokyo_theme.preview_bg)
    );
    assert_eq!(tokyo_text.lines[1].spans[0].style.fg, Some(syntax_fg));
    assert_eq!(
        tokyo_text.lines[1].spans[1].style.bg,
        Some(tokyo_theme.surface_bg)
    );
    assert_eq!(tokyo_text.lines[2].spans[1].style.bg, Some(button_bg));
    assert_eq!(tokyo_text.lines[2].spans[1].style.fg, Some(button_fg));
    assert_eq!(tokyo_text.lines[2].spans[2].style.bg, Some(diff_add_bg));
    assert_eq!(tokyo_text.lines[2].spans[3].style.bg, Some(diff_del_bg));
}

#[test]
fn adapt_preview_colors_passthrough_and_theme_modes() {
    use ratatui::style::{Color, Style};
    use ratatui::text::{Line, Span, Text};

    let canvas_bg = Color::Rgb(12, 12, 14);
    let button_bg = Color::Rgb(245, 178, 66);
    let button_fg = Color::Rgb(16, 16, 16);
    let red_fg = Color::Rgb(240, 60, 60);
    let green_fg = Color::Rgb(60, 210, 100);
    let muted_fg = Color::Rgb(110, 114, 120);

    let make_doc = || {
        Text::from(vec![
            Line::from(Span::styled(" ".repeat(60), Style::default().bg(canvas_bg))),
            Line::from(vec![
                Span::styled("err", Style::default().fg(red_fg).bg(canvas_bg)),
                Span::styled("ok", Style::default().fg(green_fg).bg(canvas_bg)),
                Span::styled("dim", Style::default().fg(muted_fg).bg(canvas_bg)),
                Span::styled(" Allow once ", Style::default().fg(button_fg).bg(button_bg)),
            ]),
        ])
    };

    let nord = Theme::from_name(ThemeName::Nord);

    // Passthrough leaves every foreground and background color untouched.
    let mut passthrough = make_doc();
    adapt_preview_colors(&mut passthrough, &nord, PreviewColorMode::Passthrough);
    assert_eq!(passthrough.lines[0].spans[0].style.bg, Some(canvas_bg));
    assert_eq!(passthrough.lines[1].spans[0].style.fg, Some(red_fg));
    assert_eq!(passthrough.lines[1].spans[0].style.bg, Some(canvas_bg));
    assert_eq!(passthrough.lines[1].spans[3].style.bg, Some(button_bg));
    assert_eq!(passthrough.lines[1].spans[3].style.fg, Some(button_fg));

    // Theme mode remaps canvas bg and regular foregrounds to Nord semantic colors,
    // while keeping vivid button bg and fg intact so button contrast is preserved.
    let mut themed = make_doc();
    adapt_preview_colors(&mut themed, &nord, PreviewColorMode::Theme);
    assert_eq!(themed.lines[0].spans[0].style.bg, Some(nord.preview_bg));
    assert_eq!(themed.lines[1].spans[0].style.bg, Some(nord.preview_bg));
    assert_eq!(themed.lines[1].spans[0].style.fg, Some(nord.err));
    assert_eq!(themed.lines[1].spans[1].style.fg, Some(nord.done));
    assert_eq!(themed.lines[1].spans[2].style.fg, Some(nord.muted));
    assert_eq!(themed.lines[1].spans[3].style.bg, Some(button_bg));
    assert_eq!(themed.lines[1].spans[3].style.fg, Some(button_fg));
}

#[test]
fn cycle_theme_cycles_all_presets_and_renders_cleanly() {
    assert_eq!(
        map_key_event(
            InputMode::Browse,
            key(KeyCode::Char('t'), KeyModifiers::NONE)
        ),
        UiCommand::CycleTheme
    );

    let mut app = AppState::new();
    app.update_snapshot(make_sample_snapshot());
    assert_eq!(app.theme_name, ThemeName::Terminal);

    let backend = TestBackend::new(120, 34);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    let now = Instant::now();

    let mut visited = Vec::new();
    for _ in 0..ThemeName::all().len() {
        let current = app.theme_name;
        visited.push(current);

        terminal
            .draw(|frame| render::draw(frame, &mut app, now))
            .expect("render theme preset");
        let rendered = buffer_to_string(terminal.backend().buffer());
        assert!(
            rendered.contains(&format!("theme: {}", current.as_str())),
            "header should display active theme {}",
            current.as_str()
        );
        assert!(rendered.contains("t theme"));

        let next = app.cycle_theme();
        assert_eq!(next, current.next());
    }

    assert_eq!(visited.as_slice(), ThemeName::all());
    assert_eq!(app.theme_name, ThemeName::Terminal);
}

#[test]
fn wrap_styled_text_reflows_wider_hard_wrapped_prose_and_preserves_hanging_indent() {
    use ratatui::text::{Line, Text};

    // Simulated 160-column OpenCode / Agy 4-space-indented paragraph hard-wrapped at ~150 cols.
    let line0 = "    This implementation updates the preview renderer so that prose paragraphs hard-wrapped by wider remote coding agent panes reflow cleanly into the";
    let line1 = "    narrower atm preview viewport without creating saw-tooth short orphan lines or losing the four-space left margin on wrapped continuation rows in";
    let line2 = "    every terminal session.";

    let text = Text::from(vec![
        Line::from(line0),
        Line::from(line1),
        Line::from(line2),
    ]);
    let wrapped = render::wrap_styled_text(text, 80);

    // Must reflow into a single contiguous paragraph (1 hard row + N soft continuations).
    assert!(wrapped.plain_lines.len() >= 4);
    assert!(!wrapped.soft_wrapped[0]);
    assert!(
        wrapped.soft_wrapped[1..].iter().all(|&s| s),
        "expected reflowed paragraph to wrap as one continuous block, got {:?}",
        wrapped.plain_lines
    );

    // Every visual row must preserve the 4-space margin and no non-final row may be a short saw-tooth stub.
    let last_idx = wrapped.plain_lines.len() - 1;
    for (idx, row) in wrapped.plain_lines.iter().enumerate() {
        assert!(
            row.starts_with("    ") && !row.starts_with("     "),
            "row {idx} must start with exactly 4 spaces: {row:?}"
        );
        assert!(row.len() <= 80, "row {idx} exceeded max_width 80: {row:?}");
        if idx > 0 {
            assert_eq!(wrapped.synthetic_indents[idx], 4);
        } else {
            assert_eq!(wrapped.synthetic_indents[idx], 0);
        }
        if idx < last_idx {
            assert!(
                row.trim_end().len() >= 55,
                "saw-tooth short non-final row {idx} (len {}): {row:?}",
                row.trim_end().len()
            );
        }
    }

    // Copying across the entire reflowed + hanging-indented paragraph reproduces clean single-spaced text.
    let copied = extract_selected_text(
        &wrapped.plain_lines,
        &wrapped.soft_wrap_kinds,
        &wrapped.synthetic_indents,
        TextPos { line: 0, col: 0 },
        TextPos {
            line: last_idx,
            col: 100,
        },
    );
    let expected = format!("{} {} {}", line0, line1.trim_start(), line2.trim_start());
    assert_eq!(copied, expected);
    assert!(!copied.contains("     "));

    // 3-line paragraph where line 2 breaks early before a long identifier on line 3
    // must still reflow all 3 lines into one continuous paragraph (no short break on line 2).
    let three_line = Text::from(vec![
        Line::from(
            "  This paragraph starts in a wider agy pane and runs past the atm preview column limit before breaking cleanly onto",
        ),
        Line::from("  line two where it breaks early before a very long symbol like"),
        Line::from(
            "  wrap_styled_text_reflows_wider_hard_wrapped_prose_cleanly and then finishes the rest of the sentence here.",
        ),
    ]);
    let wrapped3 = render::wrap_styled_text(three_line, 76);
    assert!(wrapped3.plain_lines.len() >= 4);
    assert!(!wrapped3.soft_wrapped[0]);
    assert!(
        wrapped3.soft_wrapped[1..].iter().all(|&s| s),
        "expected all 3 source lines to reflow as one paragraph, got {:?}",
        wrapped3.plain_lines
    );
    let copied3 = extract_selected_text(
        &wrapped3.plain_lines,
        &wrapped3.soft_wrap_kinds,
        &wrapped3.synthetic_indents,
        TextPos { line: 0, col: 0 },
        TextPos {
            line: wrapped3.plain_lines.len() - 1,
            col: 120,
        },
    );
    assert_eq!(
        copied3,
        "  This paragraph starts in a wider agy pane and runs past the atm preview column limit before breaking cleanly onto line two where it breaks early before a very long symbol like wrap_styled_text_reflows_wider_hard_wrapped_prose_cleanly and then finishes the rest of the sentence here."
    );
}

#[test]
fn wrap_styled_text_reflows_bullets_and_never_merges_code_tables_or_borders() {
    use ratatui::text::{Line, Text};

    // 1. Long bullet items align continuation lines under the bullet text column and do not merge across items.
    let bullet_text = Text::from(vec![
        Line::from(
            "  - First bullet explains a detailed constraint spanning well past seventy display columns in a wide pane",
        ),
        Line::from("    and continues cleanly on a second source line with matching hanging indent."),
        Line::from(
            "  - Second bullet starts a distinct list item that must remain separate from the first bullet item even when wide",
        ),
        Line::from("    with its own continuation."),
    ]);

    let wrapped_bullets = render::wrap_styled_text(bullet_text, 64);
    let second_bullet_idx = wrapped_bullets
        .plain_lines
        .iter()
        .position(|l| l.starts_with("  - Second bullet"))
        .expect("second bullet must start on its own visual line");
    assert!(
        !wrapped_bullets.soft_wrapped[second_bullet_idx],
        "second bullet must be a hard break, not merged into first bullet"
    );
    // Continuation rows of bullet 1 must have 4-space hanging indent aligned under 'F'.
    assert!(second_bullet_idx >= 2);
    for idx in 1..second_bullet_idx {
        assert!(wrapped_bullets.soft_wrapped[idx]);
        assert_eq!(wrapped_bullets.synthetic_indents[idx], 4);
        assert!(
            wrapped_bullets.plain_lines[idx].starts_with("    ")
                && !wrapped_bullets.plain_lines[idx].starts_with("     "),
            "bullet continuation row {idx} should align under column 4: {:?}",
            wrapped_bullets.plain_lines[idx]
        );
    }
    // Continuation rows of bullet 2 must also align under column 4.
    for idx in (second_bullet_idx + 1)..wrapped_bullets.plain_lines.len() {
        assert!(wrapped_bullets.soft_wrapped[idx]);
        assert_eq!(wrapped_bullets.synthetic_indents[idx], 4);
        assert!(wrapped_bullets.plain_lines[idx].starts_with("    "));
    }

    // 2. Structural elements (borders, headings, tool lines, pipe tables, colon intros) must never merge.
    let structured_lines = [
        "│ Left bordered box text that easily exceeds seventy columns inside a wider remote agent pane │",
        "│ Second bordered box line that must stay separate from the first bordered line at all times │",
        "# Very Long Markdown Heading Line Exceeding Seventy Columns Inside Narrow Preview Pane",
        "Paragraph immediately following heading must never merge onto the heading line above.",
        "  ↳ Read /Users/dev/project/src/some/very/long/path/to/a/source_file_exceeding_seventy_cols.rs",
        "  ● Running cargo clippy --all-targets -- -D warnings with very long arguments past seventy cols",
        "| Column A | Column B | Long pipe table description cell exceeding seventy display columns |",
        "| Value A  | Value B  | Second pipe table row cell exceeding seventy display columns here  |",
        "    Run the following verification command to check formatting, lint, and tests across targets:",
        "    cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test",
    ];
    let structured_text = Text::from(
        structured_lines
            .iter()
            .copied()
            .map(Line::from)
            .collect::<Vec<_>>(),
    );
    let wrapped_structured = render::wrap_styled_text(structured_text, 64);

    // Count hard line starts (soft_wrapped == false): must equal the exact number of input lines
    // because NONE of these structural lines may be merged together.
    let hard_line_count = wrapped_structured
        .soft_wrapped
        .iter()
        .filter(|&&s| !s)
        .count();
    assert_eq!(
        hard_line_count,
        structured_lines.len(),
        "structural lines must never merge together; got lines: {:?}",
        wrapped_structured.plain_lines
    );
}

#[test]
fn toggle_preview_wrap_switches_between_wrapped_and_raw_lines() {
    assert_eq!(
        map_key_event(
            InputMode::Browse,
            key(KeyCode::Char('w'), KeyModifiers::NONE)
        ),
        UiCommand::TogglePreviewWrap
    );

    let long_line = "    ".to_string() + &"alpha beta gamma delta ".repeat(8);
    let mut snap = make_sample_snapshot();
    snap.panes[1].raw.captured_ansi = Some(format!("{long_line}\nsecond line"));

    let mut app = AppState::new();
    app.update_snapshot(snap);
    assert!(app.preview_wrap);

    let backend = TestBackend::new(100, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    let now = Instant::now();

    // With wrap ON (default): long line soft-wraps across multiple rows and no [wrap:off] badge appears.
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render wrapped preview");
    let wrapped_count = app.preview_plain_lines.len();
    assert!(wrapped_count > 2);
    assert!(app.preview_soft_wrapped.iter().any(|&s| s));
    let rendered_on = buffer_to_string(terminal.backend().buffer());
    assert!(!rendered_on.contains("[wrap:off]"));

    // Toggle wrap OFF: raw lines pass through without wrapping and header shows [wrap:off].
    assert!(!app.toggle_preview_wrap());
    assert!(!app.preview_wrap);
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render raw preview");
    assert_eq!(app.preview_plain_lines.len(), 2);
    assert_eq!(app.preview_soft_wrapped, vec![false, false]);
    let rendered_off = buffer_to_string(terminal.backend().buffer());
    assert!(rendered_off.contains("[wrap:off]"));

    // Toggle wrap back ON: soft wrapping resumes cleanly.
    assert!(app.toggle_preview_wrap());
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render re-wrapped preview");
    assert_eq!(app.preview_plain_lines.len(), wrapped_count);
    let rendered_back_on = buffer_to_string(terminal.backend().buffer());
    assert!(!rendered_back_on.contains("[wrap:off]"));
}

#[test]
fn wrap_styled_text_reformats_wide_claude_boxed_table_with_aligned_borders() {
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span, Text};
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

    let border_style = Style::default().fg(Color::DarkGray);
    let header_style = Style::default()
        .fg(Color::White)
        .add_modifier(Modifier::BOLD);
    let code_style = Style::default().fg(Color::Cyan);
    let status_style = Style::default().fg(Color::Green);

    // 130-col 3-column Claude Code boxed table:
    // col 0 inner width = 14 (12 content + 2 pad), col 1 = 10 (8 + 2), col 2 = 102 (100 + 2).
    // Total width = 1 + 14 + 1 + 10 + 1 + 102 + 1 = 130.
    let top = format!(
        "┌{}┬{}┬{}┐",
        "─".repeat(14),
        "─".repeat(10),
        "─".repeat(102)
    );
    let mid = format!(
        "├{}┼{}┼{}┤",
        "─".repeat(14),
        "─".repeat(10),
        "─".repeat(102)
    );
    let bot = format!(
        "└{}┴{}┴{}┘",
        "─".repeat(14),
        "─".repeat(10),
        "─".repeat(102)
    );

    let border = |s: &str| Span::styled(s.to_string(), border_style);

    let row1_desc_prefix = "Reformats wide boxed tables using ";
    let row1_code = "wrap_styled_text";
    let row1_desc_suffix = " so narrow columns stay intact while cells wrap.";
    let row1_pad = 100 - (row1_desc_prefix.len() + row1_code.len() + row1_desc_suffix.len());

    // Pre-wrapped 2-line Claude cell between ├──┼──┤ dividers that should merge and reflow cleanly.
    let row2_part1 = "Detects contiguous boxed tables across multiple lines and reflows cells that Claude already";
    let row2_part2 =
        "pre-wrapped at 130 columns without creating saw-tooth short lines inside narrow panes.";

    let text = Text::from(vec![
        Line::from(Span::styled(top, border_style)),
        Line::from(vec![
            border("│"),
            Span::styled(format!(" {:<12} ", "File"), header_style),
            border("│"),
            Span::styled(format!(" {:<8} ", "Status"), header_style),
            border("│"),
            Span::styled(format!(" {:<100} ", "Description"), header_style),
            border("│"),
        ]),
        Line::from(Span::styled(mid.clone(), border_style)),
        Line::from(vec![
            border("│"),
            Span::raw(format!(" {:<12} ", "render.rs")),
            border("│"),
            Span::styled(format!(" {:<8} ", "Updated"), status_style),
            border("│"),
            Span::raw(format!(" {row1_desc_prefix}")),
            Span::styled(row1_code, code_style),
            Span::raw(format!("{row1_desc_suffix}{} ", " ".repeat(row1_pad))),
            border("│"),
        ]),
        Line::from(Span::styled(mid, border_style)),
        Line::from(vec![
            border("│"),
            Span::raw(format!(" {:<12} ", "table.rs")),
            border("│"),
            Span::styled(format!(" {:<8} ", "Added"), status_style),
            border("│"),
            Span::raw(format!(" {:<100} ", row2_part1)),
            border("│"),
        ]),
        Line::from(vec![
            border("│"),
            Span::raw(format!(" {:<12} ", "")),
            border("│"),
            Span::raw(format!(" {:<8} ", "")),
            border("│"),
            Span::raw(format!(" {:<100} ", row2_part2)),
            border("│"),
        ]),
        Line::from(Span::styled(bot, border_style)),
    ]);

    let wrapped = render::wrap_styled_text(text, 80);
    assert!(wrapped.plain_lines.len() > 8);
    assert!(wrapped.soft_wrapped.iter().all(|&s| !s));
    assert!(wrapped.synthetic_indents.iter().all(|&ind| ind == 0));

    // Every rendered row must fit within 80 columns and share the exact same visual width.
    let expected_width = wrapped.plain_lines[0].width();
    assert!(
        expected_width <= 80,
        "table width exceeded 80: {expected_width}"
    );
    for (idx, row) in wrapped.plain_lines.iter().enumerate() {
        assert_eq!(
            row.width(),
            expected_width,
            "row {idx} width mismatch: {row:?}"
        );
    }

    // All vertical border glyphs must align at the exact same 4 visual columns on every row.
    let border_cols = |row: &str| -> Vec<usize> {
        let mut cols = Vec::new();
        let mut x = 0usize;
        for ch in row.chars() {
            if matches!(
                ch,
                '┌' | '┬' | '┐' | '├' | '┼' | '┤' | '└' | '┴' | '┘' | '│'
            ) {
                cols.push(x);
            }
            x += UnicodeWidthChar::width(ch).unwrap_or(0);
        }
        cols
    };

    let expected_border_cols = border_cols(&wrapped.plain_lines[0]);
    assert_eq!(expected_border_cols.len(), 4);
    for (idx, row) in wrapped.plain_lines.iter().enumerate() {
        assert_eq!(
            border_cols(row),
            expected_border_cols,
            "border alignment mismatch on row {idx}: {row:?}"
        );
    }

    // Narrow columns stay completely unwrapped on a single line.
    assert!(wrapped.plain_lines.iter().any(|l| l.contains("│ File ")));
    assert!(wrapped
        .plain_lines
        .iter()
        .any(|l| l.contains("│ render.rs ")));
    assert!(wrapped.plain_lines.iter().any(|l| l.contains("│ Updated ")));
    assert!(wrapped
        .plain_lines
        .iter()
        .any(|l| l.contains("│ table.rs ")));
    assert!(wrapped.plain_lines.iter().any(|l| l.contains("│ Added ")));

    // ANSI inline code style inside the wrapped Description column must be preserved.
    let has_styled_code = wrapped.lines.iter().any(|line| {
        line.spans
            .iter()
            .any(|span| span.style == code_style && span.content.contains("wrap_styled_text"))
    });
    assert!(
        has_styled_code,
        "expected ANSI code style to survive table cell wrapping"
    );

    // Pre-wrapped Claude cell must have merged across the source line break smoothly:
    // "already pre-wrapped" should join onto the same wrapped cell line or flow cleanly without
    // leaving a short orphan break right after "already".
    let table_rs_row_idx = wrapped
        .plain_lines
        .iter()
        .position(|l| l.contains("│ table.rs "))
        .expect("table.rs row exists");
    let bot_idx = wrapped.plain_lines.len() - 1;
    let desc_rows: Vec<&str> = wrapped.plain_lines[table_rs_row_idx..bot_idx]
        .iter()
        .map(|row| {
            let parts: Vec<&str> = row.split('│').collect();
            parts[3].trim()
        })
        .collect();
    let joined_desc = desc_rows.join(" ");
    assert_eq!(joined_desc, format!("{row2_part1} {row2_part2}"));
    // Non-final wrapped sub-rows inside the description cell must be reasonably full (no saw-tooth).
    for (idx, cell_line) in desc_rows[..desc_rows.len() - 1].iter().enumerate() {
        assert!(
            cell_line.len() >= 30,
            "saw-tooth short sub-row {idx} in reflowed cell: {desc_rows:?}"
        );
    }
}

#[test]
fn wrap_styled_text_leaves_fitting_table_and_left_only_bars_untouched() {
    use ratatui::text::{Line, Text};

    // 1. A boxed table already narrower than max_width stays 100% untouched.
    let fitting_rows = vec![
        "┌──────┬────────┐".to_string(),
        "│ Name │ Status │".to_string(),
        "├──────┼────────┤".to_string(),
        "│ atm  │ Ready  │".to_string(),
        "└──────┴────────┘".to_string(),
    ];
    let fitting_text = Text::from(
        fitting_rows
            .iter()
            .cloned()
            .map(Line::from)
            .collect::<Vec<_>>(),
    );
    let wrapped_fit = render::wrap_styled_text(fitting_text, 80);
    assert_eq!(wrapped_fit.plain_lines, fitting_rows);
    assert!(wrapped_fit.soft_wrapped.iter().all(|&s| !s));

    // 2. OpenCode-style left-only `│` prompt lines (no closing `│`) must NEVER be treated as tables.
    let opencode_lines = [
        "│ This is a long OpenCode left-bordered prompt line without any closing bar on the right side at all",
        "│ Second OpenCode left-bordered line that also has no right border glyph anywhere",
        "│ Third OpenCode line with no horizontal table borders",
    ];
    let opencode_text = Text::from(
        opencode_lines
            .iter()
            .copied()
            .map(Line::from)
            .collect::<Vec<_>>(),
    );
    let wrapped_oc = render::wrap_styled_text(opencode_text, 50);
    assert!(
        wrapped_oc.soft_wrapped.iter().any(|&s| s),
        "left-only bars should fall through to normal soft-wrapping"
    );
    assert!(
        wrapped_oc.plain_lines.iter().all(|l| !l.ends_with('│')),
        "left-only bars must not gain synthetic right borders: {:?}",
        wrapped_oc.plain_lines
    );

    // 3. Extremely narrow width where even 1 char per column cannot fit must bail out safely without panicking.
    let wide_table = Text::from(vec![
        Line::from("╔═══════╦═══════╦═══════╦═══════╗"),
        Line::from("║ Alpha ║ Beta  ║ Gamma ║ Delta ║"),
        Line::from("╚═══════╩═══════╩═══════╩═══════╝"),
    ]);
    let wrapped_tiny = render::wrap_styled_text(wide_table, 6);
    assert!(!wrapped_tiny.plain_lines.is_empty());
}

#[test]
fn wrap_styled_text_reformats_table_and_reflows_surrounding_prose() {
    use ratatui::text::{Line, Text};
    use unicode_width::UnicodeWidthStr;

    let pre0 = "  This introductory paragraph was hard-wrapped in a wide 140-column remote tmux pane and should reflow cleanly before the";
    let pre1 = "  boxed table appears below it without leaving short orphan lines.";

    let top = format!("╭{}┬{}╮", "─".repeat(12), "─".repeat(96));
    let hdr = format!("│ {:<10} │ {:<94} │", "Metric", "Details");
    let mid = format!("├{}┼{}┤", "─".repeat(12), "─".repeat(96));
    let dat = format!(
        "│ {:<10} │ {:<94} │",
        "Latency",
        "Measured across all hosts with zero dropped frames and aligned box borders in narrow panes."
    );
    let bot = format!("╰{}┴{}╯", "─".repeat(12), "─".repeat(96));

    let post0 = "  Following the summary table, this concluding paragraph was also hard-wrapped at a wide column limit and must reflow";
    let post1 = "  smoothly into the narrower preview viewport right after the bottom border.";

    let text = Text::from(vec![
        Line::from(pre0),
        Line::from(pre1),
        Line::from(""),
        Line::from(top),
        Line::from(hdr),
        Line::from(mid),
        Line::from(dat),
        Line::from(bot),
        Line::from(""),
        Line::from(post0),
        Line::from(post1),
    ]);

    let wrapped = render::wrap_styled_text(text, 72);

    for (idx, row) in wrapped.plain_lines.iter().enumerate() {
        assert!(
            row.width() <= 72,
            "row {idx} exceeded max_width 72 (width {}): {row:?}",
            row.width()
        );
    }

    // Locate the reformatted rounded table block.
    let table_start = wrapped
        .plain_lines
        .iter()
        .position(|l| l.starts_with('╭'))
        .expect("table top border present");
    let table_end = wrapped
        .plain_lines
        .iter()
        .position(|l| l.starts_with('╰'))
        .expect("table bottom border present");
    assert!(table_end > table_start + 3);

    // Every table row has identical width and is marked hard (not soft-wrapped).
    let table_w = wrapped.plain_lines[table_start].width();
    for idx in table_start..=table_end {
        assert_eq!(wrapped.plain_lines[idx].width(), table_w);
        assert!(!wrapped.soft_wrapped[idx]);
    }

    // Prose before the table reflowed into a single contiguous paragraph (1 hard row + soft continuations).
    let pre_end = table_start - 1; // blank separator line
    assert_eq!(wrapped.plain_lines[pre_end], "");
    assert!(!wrapped.soft_wrapped[0]);
    assert!(pre_end >= 2);
    assert!(
        wrapped.soft_wrapped[1..pre_end].iter().all(|&s| s),
        "expected pre-table prose to reflow into one paragraph: {:?}",
        &wrapped.plain_lines[..pre_end]
    );

    // Prose after the table reflowed into a single contiguous paragraph as well.
    let post_start = table_end + 2; // skip blank separator line
    assert_eq!(wrapped.plain_lines[table_end + 1], "");
    assert!(!wrapped.soft_wrapped[post_start]);
    assert!(wrapped.plain_lines.len() >= post_start + 2);
    assert!(
        wrapped.soft_wrapped[(post_start + 1)..].iter().all(|&s| s),
        "expected post-table prose to reflow into one paragraph: {:?}",
        &wrapped.plain_lines[post_start..]
    );
}

#[test]
fn format_state_detail_cleans_heuristic_noise_and_deduplicates_labels() {
    // Redundant working noise (box drawing, spinners, agent names, interrupt hints) is suppressed.
    assert_eq!(
        render::format_state_detail(
            &AgentState::Working {
                detail: Some("── ⠏ Working ────────────────────────────".into()),
            },
            &AgentKind::Pi,
        ),
        None
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Working {
                detail: Some("⠂ Claude Code".into()),
            },
            &AgentKind::Claude,
        ),
        None
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Working {
                detail: Some("Esc to interrupt".into()),
            },
            &AgentKind::Claude,
        ),
        None
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Working {
                detail: Some("agent running".into()),
            },
            &AgentKind::Pi,
        ),
        None
    );

    // Meaningful working context is cleaned of spinners and interrupt suffixes.
    assert_eq!(
        render::format_state_detail(
            &AgentState::Working {
                detail: Some("⣾  Running command... 10s".into()),
            },
            &AgentKind::Agy,
        ),
        Some("Running command... 10s".into())
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Working {
                detail: Some("⠙ General Task — Review compatibility".into()),
            },
            &AgentKind::OpenCode,
        ),
        Some("General Task — Review compatibility".into())
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Working {
                detail: Some("✻ Crunching… (esc to interrupt · 12s)".into()),
            },
            &AgentKind::Claude,
        ),
        Some("Crunching…".into())
    );

    // Waiting states produce crisp human labels and avoid boilerplate duplication.
    assert_eq!(
        render::format_state_detail(
            &AgentState::Waiting {
                kind: WaitKind::Permission,
                detail: Some("1. Allow once".into()),
            },
            &AgentKind::Claude,
        ),
        Some("needs permission".into())
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Waiting {
                kind: WaitKind::Permission,
                detail: Some("Permission required: edit src/main.rs".into()),
            },
            &AgentKind::OpenCode,
        ),
        Some("needs permission: edit src/main.rs".into())
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Waiting {
                kind: WaitKind::Question,
                detail: Some("Select an option".into()),
            },
            &AgentKind::Agy,
        ),
        Some("question".into())
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Waiting {
                kind: WaitKind::Auth,
                detail: Some("Sign in to Claude".into()),
            },
            &AgentKind::Claude,
        ),
        Some("needs auth: Sign in to Claude".into())
    );

    // Done suppresses boilerplate but preserves custom summaries.
    assert_eq!(
        render::format_state_detail(
            &AgentState::Done {
                detail: Some("turn complete".into()),
            },
            &AgentKind::Claude,
        ),
        None
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Done {
                detail: Some("build succeeded".into()),
            },
            &AgentKind::Claude,
        ),
        Some("build succeeded".into())
    );

    // Error keeps informative errors and drops bare generic "error".
    assert_eq!(
        render::format_state_detail(
            &AgentState::Error {
                detail: Some("API Error: 529 overloaded_error".into()),
            },
            &AgentKind::Claude,
        ),
        Some("API Error: 529 overloaded_error".into())
    );
    assert_eq!(
        render::format_state_detail(
            &AgentState::Error {
                detail: Some("error".into()),
            },
            &AgentKind::Claude,
        ),
        None
    );

    // Idle never has a detail string.
    assert_eq!(
        render::format_state_detail(&AgentState::Idle, &AgentKind::Hermes),
        None
    );
}

#[test]
fn roster_omits_source_badge_and_preview_header_displays_it() {
    let mut snapshot = make_sample_snapshot();
    // Replace working pane detail with raw Pi box-drawing spinner noise to verify cleanup in UI.
    for pane in &mut snapshot.panes {
        if pane.state.is_working() {
            pane.state = AgentState::Working {
                detail: Some("── ⠏ Working ────────────────────────────".into()),
            };
        }
    }

    let mut app = AppState::new();
    app.update_snapshot(snapshot);
    let now = Instant::now();

    let backend = TestBackend::new(140, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render browse");

    let buf = terminal.backend().buffer();
    let roster_end_x = app.layout.split_divider_x;

    // Extract left roster pane text and preview header row separately.
    let mut roster_text = String::new();
    for y in app.layout.roster_inner.y..(app.layout.roster_inner.y + app.layout.roster_inner.height)
    {
        for x in app.layout.roster_inner.x..roster_end_x {
            roster_text.push_str(buf[(x, y)].symbol());
        }
        roster_text.push('\n');
    }

    let mut preview_header = String::new();
    let header_y = app.layout.preview_area.y;
    for x in app.layout.preview_area.x..(app.layout.preview_area.x + app.layout.preview_area.width)
    {
        preview_header.push_str(buf[(x, header_y)].symbol());
    }

    // Source tags (HOOK/HEUR/OSC) no longer clutter the Agents roster.
    assert!(
        !roster_text.contains("HEUR") && !roster_text.contains("HOOK"),
        "roster must not show detection source tags:\n{roster_text}"
    );
    // Raw box-drawing spinner detail is suppressed.
    assert!(
        !roster_text.contains("⠏ Working"),
        "roster must not show raw spinner noise:\n{roster_text}"
    );
    // Clear waiting label appears in the roster.
    assert!(
        roster_text.contains("needs permission"),
        "roster should show clean waiting label:\n{roster_text}"
    );
    // Preview header shows the source badge in brackets.
    assert!(
        preview_header.contains("[HEUR]") || preview_header.contains("[HOOK]"),
        "preview header must display source badge: {preview_header:?}"
    );
}

#[test]
fn roster_shows_compact_context_badge_and_preview_footer_shows_full_tokens() {
    use atm::model::TokenUsage;

    let mut snapshot = make_sample_snapshot();
    for pane in &mut snapshot.panes {
        pane.tokens = Some(TokenUsage {
            context_used: Some(126_000),
            context_limit: Some(1_100_000),
            context_percent: Some(12),
            input_tokens: Some(48_200),
            output_tokens: Some(9_100),
            cache_read_tokens: Some(347_000_000),
        });
    }

    let mut app = AppState::new();
    app.update_snapshot(snapshot);
    let now = Instant::now();

    let backend = TestBackend::new(140, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render tokens");

    let buf = terminal.backend().buffer();
    let roster_end_x = app.layout.split_divider_x;

    let mut roster_text = String::new();
    for y in app.layout.roster_inner.y..(app.layout.roster_inner.y + app.layout.roster_inner.height)
    {
        for x in app.layout.roster_inner.x..roster_end_x {
            roster_text.push_str(buf[(x, y)].symbol());
        }
        roster_text.push('\n');
    }

    let footer_y = app.layout.preview_area.y + app.layout.preview_area.height - 1;
    let mut preview_footer = String::new();
    for x in app.layout.preview_area.x..(app.layout.preview_area.x + app.layout.preview_area.width)
    {
        preview_footer.push_str(buf[(x, footer_y)].symbol());
    }

    assert!(
        roster_text.contains("ctx 12%"),
        "roster line 2 should show compact ctx badge:\n{roster_text}"
    );
    assert!(
        !roster_text.contains("in 48.2k"),
        "roster line 2 should stay compact without full in/out breakdown:\n{roster_text}"
    );
    assert!(
        preview_footer.contains("ctx 12% (126k/1.1M) · in 48.2k · out 9.1k"),
        "preview bottom border should show full token breakdown: {preview_footer:?}"
    );
}

#[test]
fn roster_shows_unmanaged_agents_footer_when_enabled_and_hides_when_disabled() {
    use atm::model::UnmanagedAgent;

    let mut snapshot = make_sample_snapshot();
    snapshot.unmanaged_agents = vec![
        UnmanagedAgent {
            host: "local".to_string(),
            agent: AgentKind::OpenCode,
            pid: 4201,
            tty: "ttys004".to_string(),
        },
        UnmanagedAgent {
            host: "devbox".to_string(),
            agent: AgentKind::Claude,
            pid: 8812,
            tty: "pts/3".to_string(),
        },
    ];

    let mut app = AppState::new();
    app.warn_unmanaged_agents = true;
    app.update_snapshot(snapshot.clone());
    let now = Instant::now();

    let backend = TestBackend::new(140, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render with unmanaged notice");

    assert_eq!(
        render::format_unmanaged_notice(&snapshot.unmanaged_agents).as_deref(),
        Some("2 outside tmux: opencode (local), claude (devbox)")
    );
    let rendered = buffer_to_string(terminal.backend().buffer());
    assert!(
        rendered.contains("! 2 outside tmux: opencode (local)"),
        "expected unmanaged agents footer in Agents pane:\n{rendered}"
    );

    // Clicking on the footer row must NOT be inside `roster_inner` hit area.
    let footer_y = app.layout.roster_area.y + app.layout.roster_area.height - 2;
    assert!(
        footer_y >= app.layout.roster_inner.y + app.layout.roster_inner.height,
        "unmanaged footer must stay below roster_inner click area"
    );

    // Disabling warn_unmanaged_agents hides the footer cleanly.
    app.warn_unmanaged_agents = false;
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render with unmanaged notice hidden");
    let rendered_hidden = buffer_to_string(terminal.backend().buffer());
    assert!(
        !rendered_hidden.contains("outside tmux"),
        "unmanaged notice must be hidden when disabled:\n{rendered_hidden}"
    );
}

#[test]
fn alt_screen_preview_seamlessly_prepends_session_history_above_live_viewport() {
    let mut snapshot = make_sample_snapshot();
    // Pick the highest-urgency selected pane (devbox %12) and mark it alt=1 with history.
    for pane in &mut snapshot.panes {
        if pane.key.pane_id == "%12" {
            pane.raw.pane_alternate_on = true;
            pane.raw.captured_ansi = Some(
                (1..=20)
                    .map(|i| format!("LIVE_VIEWPORT_LINE_{i}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            pane.raw.history_text = Some(
                [
                    "❯ Earlier user question one",
                    "Earlier assistant answer line A",
                    "  ● Read(src/main.rs)",
                    "Earlier assistant answer line B",
                ]
                .join("\n"),
            );
        }
    }

    let mut app = AppState::new();
    app.update_snapshot(snapshot);
    let now = Instant::now();

    let backend = TestBackend::new(120, 20);
    let mut terminal = Terminal::new(backend).expect("test terminal");

    // 1. Default view (snapped to bottom) shows the live viewport immediately.
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render bottom");
    let bottom_view = buffer_to_string(terminal.backend().buffer());
    assert!(
        bottom_view.contains("LIVE_VIEWPORT_LINE_20"),
        "default view must stay snapped to live viewport:\n{bottom_view}"
    );
    assert!(
        app.last_preview_max_scroll > 5,
        "history should extend scrollable preview range, got max_scroll={}",
        app.last_preview_max_scroll
    );

    // 2. Scrolling all the way up seamlessly reveals earlier session history + viewport divider.
    app.scroll_preview_up(100);
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render scrolled top");
    let top_view = buffer_to_string(terminal.backend().buffer());
    assert!(
        top_view.contains("Earlier session history"),
        "scrolled view must show history header:\n{top_view}"
    );
    assert!(
        top_view.contains("Earlier user question one"),
        "scrolled view must show earlier user turn:\n{top_view}"
    );
    assert!(
        top_view.contains("Live terminal viewport"),
        "scrolled view must show live viewport divider:\n{top_view}"
    );
}

#[test]
fn wrap_styled_text_does_not_reflow_multi_column_sidebar_lines() {
    use ratatui::text::{Line, Text};

    // Two lines with a wide interior column gap (e.g. OpenCode main column + right sidebar).
    let text = Text::from(vec![
        Line::from(
            "     First paragraph text on the left column that is long enough to wrap          sidebar_file_a.rs +10 -2",
        ),
        Line::from(
            "     continuation on the left column on the second row                            sidebar_file_b.rs +4 -1",
        ),
    ]);
    let wrapped = render::wrap_styled_text(text, 70);
    // Line 1's sidebar must NOT be reflowed/joined with line 2's left column text.
    assert!(
        !wrapped
            .plain_lines
            .iter()
            .any(|l| l.contains("sidebar_file_a.rs") && l.contains("continuation on the left")),
        "multi-column lines must not be reflow-merged: {:?}",
        wrapped.plain_lines
    );
}

#[test]
fn wrap_styled_text_reflows_three_and_four_line_bullets_across_sentences_and_flush_indents() {
    use ratatui::text::{Line, Text};

    // 1. Hanging-indented 4-line bullet where line 2 ends a sentence early before a
    //    capitalized line 3 and backtick-prefixed line 4 (Issue #12).
    let hanging = Text::from(vec![
        Line::from(
            "  - First line of a detailed bullet item that runs long across the wide source terminal pane",
        ),
        Line::from("    and finishes its first sentence early."),
        Line::from(
            "    Second sentence starts capitalized on line three and explains more context before wrapping",
        ),
        Line::from("    `src/ui/render.rs` cleanly on line four."),
        Line::from("  - Next bullet item stays separate."),
    ]);
    let wrapped = render::wrap_styled_text(hanging, 60);
    // Find the bullet rows before "- Next bullet item stays separate.".
    let next_idx = wrapped
        .plain_lines
        .iter()
        .position(|l| l.contains("Next bullet item"))
        .expect("second bullet present");
    assert!(next_idx >= 4);
    // Every continuation row of the first bullet must be soft-wrapped (no orphaned hard break on line 3/4)
    // and maintain 4-space hanging indentation.
    for row in 1..next_idx {
        assert!(
            wrapped.soft_wrapped[row],
            "row {row} of first bullet should be soft-wrapped (not orphaned): {:?}",
            wrapped.plain_lines
        );
        assert!(
            wrapped.plain_lines[row].starts_with("    "),
            "row {row} should preserve 4-space hanging indent: {:?}",
            wrapped.plain_lines[row]
        );
    }
    assert!(!wrapped.soft_wrapped[next_idx]);

    // 2. Flush-aligned 3-line bullet (e.g. agy style where continuations align with bullet indent).
    let flush = Text::from(vec![
        Line::from(
            "  • Upgraded the launch pad layout with coastal dunes, horizon mist blending, and wider framing",
        ),
        Line::from("  that captures the full stack and incandescent liftoff plume before reaching"),
        Line::from("  `orbit/stage_two.rs` in the third wrapped line of the bullet."),
    ]);
    let wrapped_flush = render::wrap_styled_text(flush, 58);
    assert!(wrapped_flush.plain_lines.len() >= 4);
    for row in 1..wrapped_flush.plain_lines.len() {
        assert!(
            wrapped_flush.soft_wrapped[row],
            "flush bullet row {row} should be reflowed seamlessly: {:?}",
            wrapped_flush.plain_lines
        );
        assert!(
            wrapped_flush.plain_lines[row].starts_with("    "),
            "flush bullet continuation row {row} should hang-indent under bullet text: {:?}",
            wrapped_flush.plain_lines[row]
        );
    }
}

#[test]
fn roster_shows_task_title_on_line_one_and_agent_metadata_on_line_two() {
    use atm::model::{AgentMetadata, TokenUsage};

    let mut snapshot = make_sample_snapshot();
    // Configure panes explicitly in urgency order: Waiting (item 0), Done (item 1), Idle (item 2).
    let mut waiting_agent = String::new();
    let mut done_agent = String::new();
    for pane in &mut snapshot.panes {
        if pane.state.is_waiting() {
            waiting_agent = pane.agent.as_str().to_string();
            pane.raw.agent_metadata.push(AgentMetadata {
                agent: waiting_agent.clone(),
                title: Some("Refactor auth flow".into()),
                ..AgentMetadata::default()
            });
            pane.tokens = Some(TokenUsage {
                context_percent: Some(34),
                ..TokenUsage::default()
            });
        } else if pane.state.is_done() {
            done_agent = pane.agent.as_str().to_string();
            pane.raw.pane_title = "OC | Build parser module".into();
        } else {
            pane.state = AgentState::Idle;
            pane.raw.pane_title = "workstation.local".into();
            pane.raw.pane_current_path = "/home/dev/repos/my-project".into();
        }
    }

    let mut app = AppState::new();
    app.update_snapshot(snapshot);
    let now = Instant::now();

    let backend = TestBackend::new(150, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render reordered roster");

    let buf = terminal.backend().buffer();
    let roster_end_x = app.layout.split_divider_x;
    let mut rows = Vec::new();
    for y in app.layout.roster_inner.y..(app.layout.roster_inner.y + app.layout.roster_inner.height)
    {
        let mut row = String::new();
        for x in app.layout.roster_inner.x..roster_end_x {
            row.push_str(buf[(x, y)].symbol());
        }
        rows.push(row);
    }

    // Item 0: Line 1 shows task title + waiting detail (not leading with agent), Line 2 shows agent + location + ctx.
    assert!(
        rows[0].contains("[WAIT]") && rows[0].contains("Refactor auth flow"),
        "item 0 line 1 should show task title: {:?}",
        rows[0]
    );
    assert!(
        !rows[0].contains(&waiting_agent),
        "item 0 line 1 should not lead with agent type: {:?}",
        rows[0]
    );
    assert!(
        rows[1].contains(&waiting_agent) && rows[1].contains("ctx 34%"),
        "item 0 line 2 should show agent and stats: {:?}",
        rows[1]
    );

    // Item 1: Line 1 shows cleaned pane title ("Build parser module", stripping "OC | "), Line 2 shows agent.
    assert!(
        rows[2].contains("Build parser module") && !rows[2].contains("OC |"),
        "item 1 line 1 should show cleaned pane title: {:?}",
        rows[2]
    );
    assert!(
        rows[3].contains(&done_agent),
        "item 1 line 2 should show agent type: {:?}",
        rows[3]
    );

    // Item 2: Generic hostname pane_title falls back to directory basename on Line 1.
    assert!(
        rows[4].contains("my-project") && !rows[4].contains("workstation.local"),
        "item 2 line 1 should fall back to cwd basename: {:?}",
        rows[4]
    );
}

#[test]
fn wrap_styled_text_reformats_wide_open_grid_table_with_aligned_columns() {
    use ratatui::text::{Line, Text};
    use unicode_width::UnicodeWidthStr;

    let top_rule = format!("  {}", "─".repeat(138));
    let header = format!(
        "   {:<34} │ {:<48} │ {}",
        "Category", "Notable Examples", "How They Differ"
    );
    let divider = format!("  {}┼{}┼{}", "─".repeat(36), "─".repeat(50), "─".repeat(50));
    let r1_a = format!(
        "   {:<34} │ {:<48} │ {}",
        "Desktop / Web GUIs",
        "ToolA (17.5k), ToolB (16k), ToolC (6.4k),",
        "Heavy web apps with rich GUIs, diff viewers, and"
    );
    let r1_b = format!(
        "   {:<34} │ {:<48} │ {}",
        "", "ToolD (2.6k), ToolE (1.3k)", "mobile companions that replace your terminal."
    );
    let r2_a = format!(
        "   {:<34} │ {:<48} │ {}",
        "Autonomous Orchestrators",
        "OrchA (2.1k), OrchB (1.2k), OrchC (353),",
        "Focus on automated planning and dispatch rather"
    );
    // Continuation row where both col 0 and col 2 are empty (trailing spaces trimmed by prepare_line).
    let r2_b = format!("   {:<34} │ {:<48} │", "", "OrchD (231), OrchE (213)");
    let r3_a = format!(
        "   {:<34} │ {:<48} │ {}",
        "Terminal-First TUIs",
        "TuiA (741, TS), TuiB (204, TS), TuiC (171, Go +",
        "Closest peers, but require a remote server daemon"
    );
    let r3_b = format!(
        "   {:<34} │ {:<48} │ {}",
        "", "tmux)", "or own the entire runtime lifecycle."
    );
    // Continuation row where col 0 and col 1 are both empty.
    let r3_c = format!(
        "   {:<34} │ {:<48} │ {}",
        "", "", "Extra trailing detail in column three."
    );
    let bot_rule = format!("  {}", "─".repeat(138));

    let text = Text::from(vec![
        Line::from("  1. Landscape Breakdown"),
        Line::from(""),
        Line::from(top_rule),
        Line::from(header),
        Line::from(divider),
        Line::from(r1_a),
        Line::from(r1_b),
        Line::from(r2_a),
        Line::from(r2_b),
        Line::from(r3_a),
        Line::from(r3_b),
        Line::from(r3_c),
        Line::from(bot_rule),
        Line::from(""),
        Line::from("  2. Key Takeaways"),
    ]);

    let max_width = 96;
    let wrapped = render::wrap_styled_text(text, max_width);

    for (idx, row) in wrapped.plain_lines.iter().enumerate() {
        assert!(
            row.width() <= max_width,
            "row {idx} exceeded max_width {max_width} (width {}): {row:?}",
            row.width()
        );
    }

    let table_start = wrapped
        .plain_lines
        .iter()
        .position(|l| l.trim_start().starts_with('─') && !l.contains('┼'))
        .expect("top rule present");
    let divider_idx = wrapped
        .plain_lines
        .iter()
        .position(|l| l.contains('┼'))
        .expect("header divider present");
    let table_end = wrapped
        .plain_lines
        .iter()
        .rposition(|l| l.trim_start().starts_with('─') && !l.contains('┼'))
        .expect("bottom rule present");

    assert!(divider_idx > table_start);
    assert!(table_end > divider_idx + 3);

    // Every table row has identical width and aligned interior separators, with no outer box glyphs.
    let table_width = wrapped.plain_lines[divider_idx].width();
    let expected_cols: Vec<usize> = wrapped.plain_lines[divider_idx]
        .chars()
        .enumerate()
        .filter_map(|(pos, ch)| (ch == '┼').then_some(pos))
        .collect();
    assert_eq!(
        expected_cols.len(),
        2,
        "3-column open-grid table must have 2 interior junctions"
    );

    assert_eq!(wrapped.plain_lines[table_start].width(), table_width);
    assert_eq!(wrapped.plain_lines[table_end].width(), table_width);

    for idx in table_start..=table_end {
        let row = &wrapped.plain_lines[idx];
        assert!(
            !wrapped.soft_wrapped[idx],
            "reformatted open-grid table row {idx} must not be soft-wrapped: {row:?}"
        );
        assert_eq!(
            row.width(),
            table_width,
            "row {idx} width mismatch ({} vs {table_width}): {row:?}",
            row.width()
        );
        assert!(
            !row.contains('┌') && !row.contains('└') && !row.contains('├'),
            "open-grid table must not gain synthetic outer borders: {row:?}"
        );
        if idx != table_start && idx != divider_idx && idx != table_end {
            let bar_cols: Vec<usize> = row
                .chars()
                .enumerate()
                .filter_map(|(pos, ch)| (ch == '│').then_some(pos))
                .collect();
            assert_eq!(
                bar_cols, expected_cols,
                "row {idx} vertical separators misaligned: {row:?}"
            );
        }
    }

    // Verify merged continuation content per column (including empty-col-0/empty-col-2 row).
    let mut col_texts = [
        Vec::<String>::new(),
        Vec::<String>::new(),
        Vec::<String>::new(),
    ];
    for line in &wrapped.plain_lines[(divider_idx + 1)..table_end] {
        let parts: Vec<&str> = line.split('│').collect();
        assert_eq!(parts.len(), 3);
        for (col, part) in parts.iter().enumerate() {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                col_texts[col].push(trimmed.to_string());
            }
        }
    }
    let col0 = col_texts[0].join(" ");
    let col1 = col_texts[1].join(" ");
    let col2 = col_texts[2].join(" ");

    for (col_idx, col_text, expected) in [
        (0, &col0, "Desktop / Web GUIs"),
        (0, &col0, "Autonomous Orchestrators"),
        (0, &col0, "Terminal-First TUIs"),
        (1, &col1, "ToolE (1.3k)"),
        (1, &col1, "OrchD (231), OrchE (213)"),
        (1, &col1, "TuiC (171, Go + tmux)"),
        (2, &col2, "mobile companions that replace your terminal."),
        (2, &col2, "Extra trailing detail in column three."),
    ] {
        assert!(
            col_text.contains(expected),
            "column {col_idx} lost {expected:?}; got {col_text:?}\n{}",
            wrapped.plain_lines[table_start..=table_end].join("\n")
        );
    }
}

#[test]
fn wrap_styled_text_leaves_fitting_open_grid_table_untouched_and_handles_ruleless_open_tables() {
    use ratatui::text::{Line, Text};
    use unicode_width::UnicodeWidthStr;

    // 1. An open-grid table narrower than max_width stays untouched.
    let fitting = vec![
        "  Col A │ Col B".to_string(),
        "  ──────┼──────".to_string(),
        "  one   │ two".to_string(),
    ];
    let wrapped_fit = render::wrap_styled_text(
        Text::from(fitting.iter().cloned().map(Line::from).collect::<Vec<_>>()),
        60,
    );
    assert_eq!(wrapped_fit.plain_lines, fitting);

    // 2. A wide open-grid table without top or bottom horizontal rules still reformats cleanly.
    let wide_ruleless = Text::from(vec![
        Line::from(format!(" {:<18} │ {}", "Feature", "Description")),
        Line::from(format!("{}┼{}", "─".repeat(20), "─".repeat(80))),
        Line::from(format!(
            " {:<18} │ {}",
            "Open-grid reflow",
            "Reformats borderless-sides tables cleanly to fit narrow preview panes without breaking columns."
        )),
    ]);
    let wrapped = render::wrap_styled_text(wide_ruleless, 64);
    assert!(wrapped.plain_lines.iter().all(|l| l.width() <= 64));
    let div = wrapped
        .plain_lines
        .iter()
        .find(|l| l.contains('┼'))
        .expect("divider row preserved");
    let expected_pos = div.chars().position(|c| c == '┼').unwrap();
    for row in &wrapped.plain_lines {
        if !row.contains('┼') {
            assert_eq!(
                row.chars().position(|c| c == '│'),
                Some(expected_pos),
                "data row column divider should match header divider: {row:?}"
            );
        }
    }
}

#[test]
fn vim_pane_focus_navigation_and_ctrl_hjkl_invariant() {
    // 1. Ctrl+h/j/k/l must NEVER bind in any InputMode or FocusedPane (including Visual).
    for mode in [
        InputMode::Browse,
        InputMode::Visual,
        InputMode::QuickAction,
        InputMode::Compose,
        InputMode::Rename,
        InputMode::Lifecycle,
        InputMode::Handoff,
        InputMode::SessionMeta,
        InputMode::Search,
        InputMode::Launch,
        InputMode::Help,
    ] {
        for focus in [
            FocusedPane::Roster,
            FocusedPane::Preview,
            FocusedPane::PinnedPreview,
        ] {
            for ch in ['h', 'j', 'k', 'l', 'H', 'J', 'K', 'L'] {
                let cmd = map_key_event_for_context(
                    mode,
                    focus,
                    key(KeyCode::Char(ch), KeyModifiers::CONTROL),
                );
                assert_eq!(
                    cmd,
                    UiCommand::None,
                    "Ctrl+{ch} must never bind in ({mode:?}, {focus:?})"
                );
            }
        }
    }

    // 2. Pane focus keybindings and context-sensitive j/k/g/Esc/v/V/Ctrl+V.
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Roster,
            key(KeyCode::Char('l'), KeyModifiers::NONE)
        ),
        UiCommand::FocusPreview
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Roster,
            key(KeyCode::Enter, KeyModifiers::NONE)
        ),
        UiCommand::FocusPreview
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('h'), KeyModifiers::NONE)
        ),
        UiCommand::FocusRoster
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('j'), KeyModifiers::NONE)
        ),
        UiCommand::ScrollPreviewDown(1)
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('k'), KeyModifiers::NONE)
        ),
        UiCommand::ScrollPreviewUp(1)
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('b'), KeyModifiers::CONTROL)
        ),
        UiCommand::ScrollPreviewPageUp
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('f'), KeyModifiers::CONTROL)
        ),
        UiCommand::ScrollPreviewPageDown
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('u'), KeyModifiers::CONTROL)
        ),
        UiCommand::ScrollPreviewHalfPageUp
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('d'), KeyModifiers::CONTROL)
        ),
        UiCommand::ScrollPreviewHalfPageDown
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('v'), KeyModifiers::NONE)
        ),
        UiCommand::EnterVisual(SelectionMode::Char)
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('V'), KeyModifiers::SHIFT)
        ),
        UiCommand::EnterVisual(SelectionMode::Line)
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('v'), KeyModifiers::CONTROL)
        ),
        UiCommand::EnterVisual(SelectionMode::Block)
    );

    // 3. Render border focus shift + mode pills + mouse focus switch.
    let mut snap = make_sample_snapshot();
    snap.panes[1].raw.captured_ansi = Some(
        (0..60)
            .map(|i| format!("history line {i:02}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let mut app = AppState::new();
    app.update_snapshot(snap);

    let backend = TestBackend::new(110, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    let theme = Theme::from_name(app.theme_name);

    // Default focus is Roster -> Agents border focused, AGENTS badge shown.
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("draw roster focus");
    let buf = terminal.backend().buffer();
    assert_eq!(
        buf[(app.layout.roster_area.x, app.layout.roster_area.y)].fg,
        theme.border_focus
    );
    assert_eq!(
        buf[(app.layout.preview_area.x, app.layout.preview_area.y)].fg,
        theme.border
    );
    assert!(buffer_to_string(buf).contains(" AGENTS "));

    // Focus Preview -> Preview border focused, NORMAL badge shown, viewport-sized paging works.
    app.focus_preview();
    let page = app.preview_page_step();
    assert!(
        page >= 15,
        "viewport page step should scale with preview height, got {page}"
    );
    app.scroll_preview_up(page);
    assert!(app.preview_scroll.is_some());

    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("draw preview focus");
    let buf = terminal.backend().buffer();
    assert_eq!(
        buf[(app.layout.roster_area.x, app.layout.roster_area.y)].fg,
        theme.border
    );
    assert_eq!(
        buf[(app.layout.preview_area.x, app.layout.preview_area.y)].fg,
        theme.border_focus
    );
    assert!(buffer_to_string(buf).contains(" NORMAL "));

    // Clicking inside roster returns focus to Roster.
    let click_roster = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: app.layout.roster_inner.x + 2,
        row: app.layout.roster_inner.y + 1,
        modifiers: KeyModifiers::NONE,
    };
    let _ = map_mouse_event(&mut app, click_roster);
    assert_eq!(app.focus, FocusedPane::Roster);
}

#[test]
fn scoped_composer_renders_inside_working_pane_and_preserves_draft_on_esc() {
    let mut snap = make_sample_snapshot();
    snap.panes[1].raw.captured_ansi = Some("Agent output line 1\nAgent output line 2".to_string());
    let mut app = AppState::new();
    app.update_snapshot(snap);

    assert_eq!(
        map_key_event(InputMode::Compose, key(KeyCode::Esc, KeyModifiers::NONE)),
        UiCommand::ExitCompose
    );
    assert_eq!(
        map_key_event(
            InputMode::Compose,
            key(KeyCode::Char('c'), KeyModifiers::CONTROL)
        ),
        UiCommand::CancelModal
    );

    assert!(app.enter_compose());
    assert_eq!(app.mode, InputMode::Compose);
    assert_eq!(app.focus, FocusedPane::Preview);
    app.composer_insert_str("draft prompt line");

    let backend = TestBackend::new(110, 26);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render scoped composer");

    // Composer is docked exclusively inside the right-hand Working column while Agents stays full height.
    let composer_rect = app
        .layout
        .composer_area
        .expect("composer_area populated in Compose mode");
    assert_eq!(composer_rect.x, app.layout.preview_area.x);
    assert_eq!(composer_rect.width, app.layout.preview_area.width);
    assert_eq!(app.layout.roster_area.height, app.layout.main_area.height);
    assert_eq!(
        app.layout.preview_area.height + composer_rect.height,
        app.layout.main_area.height
    );

    let out = buffer_to_string(terminal.backend().buffer());
    assert!(out.contains(" INSERT "));
    assert!(out.contains("Send prompt to devbox:%12"));
    assert!(out.contains("draft prompt line"));

    // Esc exits to Working-pane NORMAL mode and preserves the draft.
    app.exit_compose_preserve_draft();
    assert_eq!(app.mode, InputMode::Browse);
    assert_eq!(app.focus, FocusedPane::Preview);
    assert!(app.has_draft_for_selected());

    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render draft badge");
    assert!(buffer_to_string(terminal.backend().buffer()).contains("[DRAFT - i resume]"));

    // Pressing `i` again restores the saved draft.
    assert!(app.enter_compose());
    assert_eq!(app.composer_text(), "draft prompt line");

    // Ctrl+C (cancel_modal) discards the draft completely.
    app.cancel_modal();
    assert!(!app.has_draft_for_selected());
    assert!(app.enter_compose());
    assert_eq!(app.composer_text(), "");
}

#[test]
fn visual_selection_char_line_and_block_modes_navigate_highlight_and_yank() {
    let mut snap = make_sample_snapshot();
    snap.panes[1].raw.captured_ansi = Some(
        [
            "01 │ alpha   │ first",
            "02 │ beta    │ second",
            "03 │ gamma   │ third",
            "04 │ 日本語  │ fourth",
        ]
        .join("\n"),
    );
    let mut app = AppState::new();
    app.update_snapshot(snap);

    let backend = TestBackend::new(100, 18);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("initial draw populates preview_plain_lines");

    // 1. Characterwise visual mode (`v`) + arrow/hjkl movement.
    assert!(app.enter_visual(SelectionMode::Char));
    assert_eq!(app.mode, InputMode::Visual);
    assert_eq!(app.visual_mode(), Some(SelectionMode::Char));
    app.visual_jump_top();
    app.visual_line_start();
    // Reset anchor to (0, 5) to test clean charwise slice.
    if let Some(sel) = &mut app.preview_selection {
        sel.anchor = TextPos { line: 0, col: 5 };
        sel.cursor = TextPos { line: 0, col: 5 };
    }
    for _ in 0..4 {
        app.visual_move_right();
    }
    assert_eq!(app.selected_preview_text().as_deref(), Some("alpha"));

    // 2. Switch seamlessly to Linewise visual mode (`V`) and move down one line.
    app.toggle_visual_mode(SelectionMode::Line);
    assert_eq!(app.visual_mode(), Some(SelectionMode::Line));
    app.visual_move_down(1);
    assert_eq!(
        app.selected_preview_text().as_deref(),
        Some("01 │ alpha   │ first\n02 │ beta    │ second")
    );

    // 3. Switch to Column/Block visual mode (`Ctrl+v`) and copy just the middle column across all 4 rows.
    app.toggle_visual_mode(SelectionMode::Block);
    assert_eq!(app.visual_mode(), Some(SelectionMode::Block));
    if let Some(sel) = &mut app.preview_selection {
        sel.anchor = TextPos { line: 0, col: 5 };
        sel.cursor = TextPos { line: 3, col: 10 };
    }
    assert_eq!(
        app.selected_preview_text().as_deref(),
        Some("alpha\nbeta\ngamma\n日本語")
    );

    // Render V-BLOCK mode and verify badge + cursor highlight render cleanly.
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("draw V-BLOCK selection");
    let rendered = buffer_to_string(terminal.backend().buffer());
    assert!(rendered.contains(" V-BLOCK "));
    assert!(rendered.contains("y yank"));

    // Pressing Ctrl+v again toggles Visual mode off cleanly.
    app.toggle_visual_mode(SelectionMode::Block);
    assert_eq!(app.mode, InputMode::Browse);
    assert_eq!(app.focus, FocusedPane::Preview);
    assert!(app.preview_selection.is_none());

    // Direct check of extract_selected_text_with_mode for reverse block coordinates.
    let lines = vec![
        "aa | 111 | xx".to_string(),
        "bb | 222 | yy".to_string(),
        "cc | 333 | zz".to_string(),
    ];
    let block = extract_selected_text_with_mode(
        &lines,
        &[],
        &[],
        TextPos { line: 2, col: 7 },
        TextPos { line: 0, col: 5 },
        SelectionMode::Block,
    );
    assert_eq!(block, "111\n222\n333");
}

#[tokio::test]
async fn rename_agent_pane_sets_and_resets_tmux_option_and_window_name() {
    assert_eq!(
        sanitize_agent_name("  auth\trefactor\n\x1b[31m  "),
        "auth refactor [31m"
    );
    assert_eq!(sanitize_agent_name("   \n\t  "), "");

    let transport = MockTransport::new("devbox", vec![make_sample_snapshot().panes[1].raw.clone()]);

    let renamed = rename_agent_pane(&transport, "%12", "  API   Refactor  ")
        .await
        .expect("rename succeeds");
    assert_eq!(renamed.as_deref(), Some("API Refactor"));
    let calls = transport.recorded_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0].args,
        vec!["set-option", "-p", "-t", "%12", "@atm_name", "API Refactor"]
    );
    assert_eq!(
        calls[1].args,
        vec!["rename-window", "-t", "%12", "API Refactor"]
    );

    // Empty name clears @atm_name and restores automatic-rename.
    let reset = rename_agent_pane(&transport, "%12", "   ")
        .await
        .expect("reset succeeds");
    assert_eq!(reset, None);
    let calls = transport.recorded_calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(
        calls[2].args,
        vec!["set-option", "-pu", "-t", "%12", "@atm_name"]
    );
    assert_eq!(
        calls[3].args,
        vec!["set-window-option", "-t", "%12", "automatic-rename", "on"]
    );
}

#[test]
fn rename_modal_keybindings_editing_rendering_and_title_override() {
    // Both `,` and `R` open Rename mode from either pane.
    for focus in [FocusedPane::Roster, FocusedPane::Preview] {
        assert_eq!(
            map_key_event_for_context(
                InputMode::Browse,
                focus,
                key(KeyCode::Char(','), KeyModifiers::NONE)
            ),
            UiCommand::EnterRename
        );
        assert_eq!(
            map_key_event_for_context(
                InputMode::Browse,
                focus,
                key(KeyCode::Char('R'), KeyModifiers::SHIFT)
            ),
            UiCommand::EnterRename
        );
    }

    assert_eq!(
        map_key_event(InputMode::Rename, key(KeyCode::Enter, KeyModifiers::NONE)),
        UiCommand::RenameSubmit
    );
    assert_eq!(
        map_key_event(InputMode::Rename, key(KeyCode::Esc, KeyModifiers::NONE)),
        UiCommand::CancelModal
    );
    assert_eq!(
        map_key_event(
            InputMode::Rename,
            key(KeyCode::Char('u'), KeyModifiers::CONTROL)
        ),
        UiCommand::RenameClear
    );
    assert_eq!(
        map_key_event(
            InputMode::Rename,
            key(KeyCode::Char('w'), KeyModifiers::CONTROL)
        ),
        UiCommand::RenameDeleteWord
    );

    let mut app = AppState::new();
    app.update_snapshot(make_sample_snapshot());
    assert!(app.enter_rename());
    assert_eq!(app.mode, InputMode::Rename);

    app.rename_clear();
    app.rename_insert_str("Auth Fix");
    app.rename_delete_word();
    app.rename_insert_str("Service");
    assert_eq!(app.rename_input, "Auth Service");

    let backend = TestBackend::new(110, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render rename modal");
    let modal_out = buffer_to_string(terminal.backend().buffer());
    assert!(modal_out.contains("Rename Agent ->"));
    assert!(modal_out.contains("Auth Service"));
    assert!(modal_out.contains(" RENAME "));

    // Applying optimistic rename displays custom name in both Agents list and Preview header.
    let target = app.modal_target.clone().expect("modal target");
    app.apply_optimistic_rename(&target, Some("Auth Service".to_string()));
    app.cancel_modal();
    assert_eq!(app.mode, InputMode::Browse);

    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render custom name");
    let renamed_out = buffer_to_string(terminal.backend().buffer());
    assert!(renamed_out.contains("Auth Service"));
}

#[test]
fn search_keymap_bindings_and_ctrl_hjkl_invariant() {
    for focus in [FocusedPane::Roster, FocusedPane::Preview] {
        assert_eq!(
            map_key_event_for_context(
                InputMode::Browse,
                focus,
                key(KeyCode::Char('/'), KeyModifiers::NONE)
            ),
            UiCommand::EnterSearch
        );
        for ch in ['h', 'j', 'k', 'l', 'H', 'J', 'K', 'L'] {
            assert_eq!(
                map_key_event_for_context(
                    InputMode::Search,
                    focus,
                    key(KeyCode::Char(ch), KeyModifiers::CONTROL)
                ),
                UiCommand::None,
                "Ctrl+{ch} must never bind in Search mode"
            );
        }
    }

    // n / N remain attention / launch in Roster, and map to preview search jumps in Preview.
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Roster,
            key(KeyCode::Char('n'), KeyModifiers::NONE)
        ),
        UiCommand::SelectNextAttention
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Roster,
            key(KeyCode::Char('N'), KeyModifiers::SHIFT)
        ),
        UiCommand::EnterLaunch
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('n'), KeyModifiers::NONE)
        ),
        UiCommand::PreviewSearchNext
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('N'), KeyModifiers::SHIFT)
        ),
        UiCommand::PreviewSearchPrev
    );

    assert_eq!(
        map_key_event(
            InputMode::Search,
            key(KeyCode::Char('a'), KeyModifiers::NONE)
        ),
        UiCommand::SearchChar('a')
    );
    assert_eq!(
        map_key_event(
            InputMode::Search,
            key(KeyCode::Backspace, KeyModifiers::NONE)
        ),
        UiCommand::SearchBackspace
    );
    assert_eq!(
        map_key_event(InputMode::Search, key(KeyCode::Enter, KeyModifiers::NONE)),
        UiCommand::SearchLock
    );
    assert_eq!(
        map_key_event(InputMode::Search, key(KeyCode::Esc, KeyModifiers::NONE)),
        UiCommand::SearchCancel
    );
    assert_eq!(
        map_key_event(
            InputMode::Search,
            key(KeyCode::Char('u'), KeyModifiers::CONTROL)
        ),
        UiCommand::SearchClear
    );
    assert_eq!(
        map_key_event(
            InputMode::Search,
            key(KeyCode::Char('w'), KeyModifiers::CONTROL)
        ),
        UiCommand::SearchDeleteWord
    );
}

#[test]
fn roster_incremental_search_filters_across_fields_and_scrollback() {
    let mut snap = make_sample_snapshot();
    snap.panes[0].raw.custom_name = Some("Auth Migration".to_string());
    snap.panes[0].raw.pane_current_path = "/workspace/billing-service".to_string();
    snap.panes[0].raw.history_text = Some("Completed OAuth token refresh migration".to_string());
    snap.panes[1].raw.pane_current_path = "/srv/payments-api".to_string();
    snap.panes[1].raw.captured_ansi = Some("\x1b[31mERROR: timeout on postgres\x1b[0m".to_string());
    snap.panes[2].raw.pane_title = "Frontend Checkout Redesign".to_string();
    snap.panes[2].raw.pane_current_path = "/workspace/web-app".to_string();

    let mut app = AppState::new();
    app.update_snapshot(snap);
    assert_eq!(app.visible_panes().len(), 3);

    // Open incremental search in Roster pane.
    app.focus_roster();
    app.enter_search();
    assert_eq!(app.mode, InputMode::Search);
    assert_eq!(app.search_target, SearchTarget::Roster);

    // Match by custom title.
    app.search_insert_str("auth mig");
    assert_eq!(app.visible_panes().len(), 1);
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%1")));

    // Match by directory.
    app.search_clear_input();
    app.search_insert_str("payments-api");
    assert_eq!(app.visible_panes().len(), 1);
    assert_eq!(app.selected_key, Some(PaneKey::new("devbox", "%12")));

    // Match by host + agent type (multi-token).
    app.search_clear_input();
    app.search_insert_str("local opencode");
    assert_eq!(app.visible_panes().len(), 1);
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%2")));

    // Match by tmux session name.
    app.search_clear_input();
    app.search_insert_str("api-server");
    assert_eq!(app.visible_panes().len(), 1);
    assert_eq!(app.selected_key, Some(PaneKey::new("devbox", "%12")));

    // Match by pane title.
    app.search_clear_input();
    app.search_insert_str("checkout");
    assert_eq!(app.visible_panes().len(), 1);
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%2")));

    // Cross-session scrollback/history search via `~` prefix.
    app.search_clear_input();
    app.search_insert_str("~postgres");
    assert_eq!(app.visible_panes().len(), 1);
    assert_eq!(app.selected_key, Some(PaneKey::new("devbox", "%12")));

    app.search_clear_input();
    app.search_insert_str("~oauth");
    assert_eq!(app.visible_panes().len(), 1);
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%1")));

    // Lock filter with Enter: exits Search mode but preserves filtered roster.
    app.lock_search();
    assert_eq!(app.mode, InputMode::Browse);
    assert!(app.has_active_roster_search());
    assert_eq!(app.visible_panes().len(), 1);

    // Clear locked filter.
    assert!(app.clear_roster_search());
    assert!(!app.has_active_roster_search());
    assert_eq!(app.visible_panes().len(), 3);

    // Esc while searching clears filter immediately.
    app.enter_search();
    app.search_insert_str("devbox");
    assert_eq!(app.visible_panes().len(), 1);
    app.clear_active_search();
    assert_eq!(app.mode, InputMode::Browse);
    assert!(!app.has_active_roster_search());
    assert_eq!(app.visible_panes().len(), 3);
}

#[test]
fn preview_history_search_finds_navigates_and_renders_matches() {
    let mut snap = make_sample_snapshot();
    snap.panes[1].raw.captured_ansi = Some(
        [
            "line 0: starting build",
            "line 1: warning: unused token in parser",
            "line 2: running tests",
            "line 3: error: TOKEN expired (token retry)",
            "line 4: done",
        ]
        .join("\n"),
    );

    let mut app = AppState::new();
    app.update_snapshot(snap);
    app.focus_preview();

    let backend = TestBackend::new(110, 26);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    let now = Instant::now();
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("initial draw");

    app.enter_search();
    assert_eq!(app.mode, InputMode::Search);
    assert_eq!(app.search_target, SearchTarget::Preview);

    app.search_insert_str("token");
    assert_eq!(app.preview_search_matches.len(), 3);
    assert_eq!(app.preview_search_matches[0].line, 1);
    assert_eq!(app.preview_search_matches[1].line, 3);
    assert_eq!(app.preview_search_matches[2].line, 3);
    assert!(app.preview_search_index.is_some());

    // Render while typing in Preview search mode.
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render preview search input");
    let typing_out = buffer_to_string(terminal.backend().buffer());
    assert!(typing_out.contains(" SEARCH "));
    assert!(typing_out.contains("/token"));
    assert!(typing_out.contains("/3"));

    // Lock search and cycle through matches with n / N.
    app.lock_search();
    assert_eq!(app.mode, InputMode::Browse);
    let idx0 = app.preview_search_index.expect("active match");
    let idx1 = app.preview_search_next().expect("next match");
    assert_eq!(idx1, (idx0 + 1) % 3);
    let idx2 = app.preview_search_next().expect("next match 2");
    assert_eq!(idx2, (idx0 + 2) % 3);
    let back = app.preview_search_prev().expect("prev match");
    assert_eq!(back, idx1);

    // Render locked preview search badge.
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render locked preview search");
    let locked_out = buffer_to_string(terminal.backend().buffer());
    assert!(locked_out.contains("token"));

    // Clear preview search.
    assert!(app.clear_preview_search());
    assert!(app.preview_search_matches.is_empty());
    assert!(app.preview_search_index.is_none());

    // Also render Roster search bar and verify layout renders cleanly.
    app.focus_roster();
    app.enter_search();
    app.search_insert_str("devbox");
    terminal
        .draw(|frame| render::draw(frame, &mut app, now))
        .expect("render roster search");
    let roster_out = buffer_to_string(terminal.backend().buffer());
    assert!(roster_out.contains("/devbox"));
    assert!(roster_out.contains(" SEARCH "));
}

#[test]
fn lifecycle_keymap_and_ctrl_hjkl_invariant() {
    for focus in [FocusedPane::Roster, FocusedPane::Preview] {
        assert_eq!(
            map_key_event_for_context(
                InputMode::Browse,
                focus,
                key(KeyCode::Char('x'), KeyModifiers::NONE)
            ),
            UiCommand::EnterLifecycle
        );
        for ch in ['h', 'j', 'k', 'l', 'H', 'J', 'K', 'L'] {
            assert_eq!(
                map_key_event_for_context(
                    InputMode::Lifecycle,
                    focus,
                    key(KeyCode::Char(ch), KeyModifiers::CONTROL)
                ),
                UiCommand::None,
                "Ctrl+{ch} must never bind in Lifecycle mode"
            );
        }
    }

    assert_eq!(
        map_key_event(
            InputMode::Lifecycle,
            key(KeyCode::Char('j'), KeyModifiers::NONE)
        ),
        UiCommand::LifecycleNext
    );
    assert_eq!(
        map_key_event(
            InputMode::Lifecycle,
            key(KeyCode::Char('k'), KeyModifiers::NONE)
        ),
        UiCommand::LifecyclePrev
    );
    assert_eq!(
        map_key_event(
            InputMode::Lifecycle,
            key(KeyCode::Char(' '), KeyModifiers::NONE)
        ),
        UiCommand::LifecycleToggleWorktree
    );
    assert_eq!(
        map_key_event(
            InputMode::Lifecycle,
            key(KeyCode::Char('f'), KeyModifiers::NONE)
        ),
        UiCommand::LifecycleToggleForceDirty
    );
    assert_eq!(
        map_key_event(
            InputMode::Lifecycle,
            key(KeyCode::Enter, KeyModifiers::NONE)
        ),
        UiCommand::LifecycleConfirm
    );
    assert_eq!(
        map_key_event(InputMode::Lifecycle, key(KeyCode::Esc, KeyModifiers::NONE)),
        UiCommand::CancelModal
    );
}

#[tokio::test]
async fn session_lifecycle_guards_non_agent_panes_and_mixed_sessions() {
    let config = Config::default();

    // 1. Bare shell pane is blocked for GracefulStop, KillPane, and KillSession.
    let shell_transport =
        MockTransport::new("local", vec![make_raw_pane("%5", "zsh", "dev", 0, 0)]);
    for action in [
        SessionLifecycleAction::GracefulStop,
        SessionLifecycleAction::KillPane,
        SessionLifecycleAction::KillSession,
    ] {
        let err = execute_session_lifecycle(&shell_transport, "%5", "dev", action, None, &config)
            .await
            .expect_err("must block terminating non-agent pane");
        assert!(matches!(err, ActionError::AgentExitedToShell { .. }));
    }
    assert!(shell_transport.recorded_calls().is_empty());

    // 2. KillSession is blocked when session contains another non-agent pane.
    let mixed_transport = MockTransport::new(
        "local",
        vec![
            make_raw_pane("%1", "claude", "mixed", 0, 0),
            make_raw_pane("%2", "vim", "mixed", 1, 0),
        ],
    );
    let err = execute_session_lifecycle(
        &mixed_transport,
        "%1",
        "mixed",
        SessionLifecycleAction::KillSession,
        None,
        &config,
    )
    .await
    .expect_err("must block killing session with non-agent panes");
    assert!(matches!(
        err,
        ActionError::SessionContainsNonAgentPanes {
            non_agent_count: 1,
            ..
        }
    ));
    assert!(mixed_transport.recorded_calls().is_empty());

    // 3. KillPane succeeds on verified agent pane even in mixed session.
    execute_session_lifecycle(
        &mixed_transport,
        "%1",
        "mixed",
        SessionLifecycleAction::KillPane,
        None,
        &config,
    )
    .await
    .expect("kill-pane succeeds on verified agent");
    assert_eq!(
        mixed_transport.recorded_calls()[0].args,
        vec!["kill-pane", "-t", "%1"]
    );

    // 4. KillSession succeeds when all panes in the session are verified agents.
    let agent_only_transport = MockTransport::new(
        "devbox",
        vec![
            make_raw_pane("%10", "claude", "agents", 0, 0),
            make_raw_pane("%11", "codex", "agents", 1, 0),
        ],
    );
    execute_session_lifecycle(
        &agent_only_transport,
        "%10",
        "agents",
        SessionLifecycleAction::KillSession,
        None,
        &config,
    )
    .await
    .expect("kill-session succeeds when all panes are agents");
    assert_eq!(
        agent_only_transport.recorded_calls()[0].args,
        vec!["kill-session", "-t", "agents"]
    );

    // 5. GracefulStop sends C-c (and C-d while still running agent).
    let stop_transport =
        MockTransport::new("local", vec![make_raw_pane("%7", "codex", "run", 0, 0)]);
    execute_session_lifecycle(
        &stop_transport,
        "%7",
        "run",
        SessionLifecycleAction::GracefulStop,
        None,
        &config,
    )
    .await
    .expect("graceful stop succeeds");
    let calls = stop_transport.recorded_calls();
    assert_eq!(calls[0].args, vec!["send-keys", "-t", "%7", "C-c"]);
    assert_eq!(calls[1].args, vec!["send-keys", "-t", "%7", "C-d"]);
}

#[cfg(unix)]
#[tokio::test]
async fn worktree_inspection_and_safe_removal_enforce_dirty_and_main_repo_guards() {
    use std::process::Command;

    let tmp = tempfile::tempdir().expect("tempdir");
    let main_repo = tmp.path().join("repo");
    let wt_dir = tmp.path().join("repo-feat-clean");
    std::fs::create_dir_all(&main_repo).expect("create repo dir");

    let run_git = |cwd: &std::path::Path, args: &[&str]| {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("git cmd");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run_git(&main_repo, &["init", "-b", "main"]);
    std::fs::write(main_repo.join("README.md"), "hello\n").expect("write readme");
    run_git(&main_repo, &["add", "README.md"]);
    run_git(&main_repo, &["commit", "-m", "init"]);
    run_git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat/test-wt",
            wt_dir.to_str().expect("wt path"),
        ],
    );

    let transport = atm::transport::local::LocalTransport::new();

    // Main repo is NOT a linked worktree and must never be removed.
    let main_info = inspect_pane_worktree(&transport, main_repo.to_str().expect("main"))
        .await
        .expect("inspect main repo");
    assert!(!main_info.is_linked_worktree);
    let main_err = remove_linked_worktree(&transport, &main_info, true)
        .await
        .expect_err("must block removing main repo");
    assert!(matches!(main_err, ActionError::WorktreeCleanupBlocked(_)));

    // Sibling linked worktree is detected cleanly.
    let wt_info = inspect_pane_worktree(&transport, wt_dir.to_str().expect("wt"))
        .await
        .expect("inspect linked worktree");
    assert!(wt_info.is_linked_worktree);
    assert!(!wt_info.is_dirty);
    assert_eq!(wt_info.branch.as_deref(), Some("feat/test-wt"));

    // Dirtying the worktree blocks non-forced removal.
    std::fs::write(wt_dir.join("dirty.txt"), "uncommitted\n").expect("write dirty");
    let dirty_info = inspect_pane_worktree(&transport, wt_dir.to_str().expect("wt"))
        .await
        .expect("inspect dirty worktree");
    assert!(dirty_info.is_dirty);
    assert!(dirty_info.dirty_count >= 1);

    let dirty_err = remove_linked_worktree(&transport, &dirty_info, false)
        .await
        .expect_err("must block non-forced removal of dirty worktree");
    assert!(matches!(dirty_err, ActionError::WorktreeDirty { .. }));
    assert!(wt_dir.exists(), "dirty worktree must remain on disk");

    // Explicit force=true removes the linked worktree cleanly.
    remove_linked_worktree(&transport, &dirty_info, true)
        .await
        .expect("forced removal of linked worktree succeeds");
    assert!(!wt_dir.exists(), "linked worktree must be removed");
    assert!(main_repo.exists(), "main repo must remain untouched");
}

#[test]
fn lifecycle_modal_requires_explicit_force_for_dirty_worktree_and_renders() {
    let mut app = AppState::new();
    app.update_snapshot(make_sample_snapshot());
    assert!(app.enter_lifecycle());
    assert_eq!(app.mode, InputMode::Lifecycle);

    let generation = app.lifecycle_modal.as_ref().expect("modal").generation;
    app.apply_lifecycle_worktree_info(
        generation,
        Ok(WorktreeInspection {
            is_linked_worktree: true,
            worktree_path: Some("/tmp/repo-feat-x".to_string()),
            main_repo_root: Some("/tmp/repo".to_string()),
            branch: Some("feat/x".to_string()),
            is_dirty: true,
            dirty_count: 2,
        }),
    );

    // Move to KillPane, toggle worktree removal ON.
    app.lifecycle_select_action(SessionLifecycleAction::KillPane);
    app.lifecycle_toggle_worktree();
    assert_eq!(
        app.lifecycle_confirm_guard(),
        LifecycleConfirmGuard::NeedsDirtyWorktreeForce(2)
    );

    // Render modal showing dirty warning.
    let backend = TestBackend::new(110, 28);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render lifecycle modal");
    let rendered = buffer_to_string(terminal.backend().buffer());
    assert!(rendered.contains("Session Lifecycle"));
    assert!(rendered.contains("Kill Pane"));
    assert!(rendered.contains("uncommitted"));
    assert!(rendered.contains(" CLOSE "));

    // Enabling force_dirty_worktree allows confirmation.
    app.lifecycle_toggle_force_dirty();
    assert_eq!(
        app.lifecycle_confirm_guard(),
        LifecycleConfirmGuard::Ready(Some(WorktreeRemovalRequest {
            inspection: WorktreeInspection {
                is_linked_worktree: true,
                worktree_path: Some("/tmp/repo-feat-x".to_string()),
                main_repo_root: Some("/tmp/repo".to_string()),
                branch: Some("feat/x".to_string()),
                is_dirty: true,
                dirty_count: 2,
            },
            force: true,
        }))
    );

    // Disappearing target pane auto-cancels modal safely.
    let mut empty_snap = make_sample_snapshot();
    empty_snap.panes.clear();
    app.update_snapshot(empty_snap);
    assert_eq!(app.mode, InputMode::Browse);
    assert!(app.lifecycle_modal.is_none());
}

#[test]
fn roster_displays_done_outcome_summary_while_preserving_wait_priority() {
    let mut snap = make_sample_snapshot();
    snap.panes[2].raw.custom_name = Some("Checkout API".to_string());
    snap.panes[2].state = AgentState::Done {
        detail: Some("3 files (+42/-8), 19 passed".to_string()),
    };
    snap.panes[1].raw.custom_name = Some("Payments".to_string());

    let mut app = AppState::new();
    app.update_snapshot(snap);

    let backend = TestBackend::new(160, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render done summary");
    let rendered = buffer_to_string(terminal.backend().buffer());
    assert!(
        rendered.contains("Checkout API") && rendered.contains("3 files (+42/-8), 19 passed"),
        "DONE row should show title and outcome summary: {rendered}"
    );
    assert!(
        rendered.contains("Payments") && rendered.contains("needs permission"),
        "WAIT row must preserve alert detail priority: {rendered}"
    );
}

#[test]
fn session_meta_store_persists_favorites_groups_notes_and_collapsed_groups() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("atm").join("session_meta.json");

    let snap = make_sample_snapshot();
    let p1 = &snap.panes[0];

    let mut store = SessionMetaStore::default();
    assert!(!store.is_favorite(p1));
    assert!(store.toggle_favorite(p1));
    assert!(store.is_favorite(p1));

    store.set_group(p1, Some("  backend \t api \n".to_string()));
    store.set_note(p1, Some("Check\x1b[31m migration PR #9".to_string()));
    assert_eq!(store.group_for(p1), Some("backend api"));
    assert_eq!(store.note_for(p1), Some("Check[31m migration PR #9"));

    assert!(store.toggle_group_collapsed("backend api"));
    assert!(store.is_group_collapsed("backend api"));

    store.save_to(&path).expect("save store");
    let loaded = SessionMetaStore::load_from(&path);
    assert_eq!(loaded, store);
    assert!(loaded.entries.contains_key(&session_meta_key(p1)));

    // Clearing all fields prunes the empty entry cleanly.
    let mut cleared = loaded;
    assert!(!cleared.toggle_favorite(p1));
    cleared.set_group(p1, Some("   ".to_string()));
    cleared.set_note(p1, None);
    assert!(!cleared.entries.contains_key(&session_meta_key(p1)));
}

#[test]
fn session_organization_keymap_and_ctrl_hjkl_invariant() {
    for focus in [FocusedPane::Roster, FocusedPane::Preview] {
        assert_eq!(
            map_key_event_for_context(
                InputMode::Browse,
                focus,
                key(KeyCode::Char('*'), KeyModifiers::NONE)
            ),
            UiCommand::ToggleFavorite
        );
        assert_eq!(
            map_key_event_for_context(
                InputMode::Browse,
                focus,
                key(KeyCode::Char('M'), KeyModifiers::SHIFT)
            ),
            UiCommand::EnterSessionMeta
        );
        assert_eq!(
            map_key_event_for_context(
                InputMode::Browse,
                focus,
                key(KeyCode::Char('z'), KeyModifiers::NONE)
            ),
            UiCommand::ToggleGroupCollapse
        );
        assert_eq!(
            map_key_event_for_context(
                InputMode::Browse,
                focus,
                key(KeyCode::Char('Z'), KeyModifiers::SHIFT)
            ),
            UiCommand::ExpandAllGroups
        );
        for ch in ['h', 'j', 'k', 'l', 'H', 'J', 'K', 'L'] {
            assert_eq!(
                map_key_event_for_context(
                    InputMode::SessionMeta,
                    focus,
                    key(KeyCode::Char(ch), KeyModifiers::CONTROL)
                ),
                UiCommand::None,
                "Ctrl+{ch} must never bind in SessionMeta mode"
            );
        }
    }

    assert_eq!(
        map_key_event(
            InputMode::SessionMeta,
            key(KeyCode::Tab, KeyModifiers::NONE)
        ),
        UiCommand::SessionMetaSwitchField
    );
    assert_eq!(
        map_key_event(
            InputMode::SessionMeta,
            key(KeyCode::Enter, KeyModifiers::NONE)
        ),
        UiCommand::SessionMetaSubmit
    );
    assert_eq!(
        map_key_event(
            InputMode::SessionMeta,
            key(KeyCode::Esc, KeyModifiers::NONE)
        ),
        UiCommand::CancelModal
    );
}

#[test]
fn favorites_pin_near_top_groups_collapse_and_notes_render_and_search() {
    let mut app = AppState::new();
    app.update_snapshot(make_sample_snapshot());

    // Initially Urgency order: devbox:%12 (Waiting), local:%2 (Done), local:%1 (Working).
    let initial: Vec<PaneKey> = app.visible_panes().iter().map(|p| p.key.clone()).collect();
    assert_eq!(
        initial,
        vec![
            PaneKey::new("devbox", "%12"),
            PaneKey::new("local", "%2"),
            PaneKey::new("local", "%1"),
        ]
    );

    // Select local:%1 and toggle favorite: pins ahead of non-favorite Done pane while Waiting stays on top.
    app.select_visible_index(2);
    assert_eq!(app.toggle_selected_favorite(), Some(true));
    let after_fav: Vec<PaneKey> = app.visible_panes().iter().map(|p| p.key.clone()).collect();
    assert_eq!(
        after_fav,
        vec![
            PaneKey::new("devbox", "%12"),
            PaneKey::new("local", "%1"),
            PaneKey::new("local", "%2"),
        ]
    );

    // Open SessionMeta modal on local:%1, set group "infra" and note "canary rollout".
    assert!(app.enter_session_meta());
    assert_eq!(app.mode, InputMode::SessionMeta);
    app.session_meta_insert_str("infra");
    app.session_meta_switch_field();
    app.session_meta_insert_str("canary rollout");

    let backend = TestBackend::new(130, 26);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render session meta modal");
    let modal_out = buffer_to_string(terminal.backend().buffer());
    assert!(modal_out.contains("Session Group & Note"));
    assert!(modal_out.contains("infra"));
    assert!(modal_out.contains("canary rollout"));

    app.commit_session_meta();
    assert_eq!(app.mode, InputMode::Browse);

    // Browse view renders favorite marker, group badge, and note.
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render browse with metadata");
    let browse_out = buffer_to_string(terminal.backend().buffer());
    assert!(browse_out.contains("* "));
    assert!(browse_out.contains("[infra]"));
    assert!(browse_out.contains("canary rollout"));

    // Incremental search matches both group and note.
    app.focus_roster();
    app.enter_search();
    app.search_insert_str("canary");
    assert_eq!(app.visible_panes().len(), 1);
    assert_eq!(app.visible_panes()[0].key, PaneKey::new("local", "%1"));
    app.clear_active_search();

    // Collapsing group hides its panes and renders collapsed indicator; expanding restores them.
    app.select_visible_index(1); // local:%1 in group "infra"
    assert_eq!(
        app.toggle_selected_group_collapse(),
        Some(("infra".to_string(), true))
    );
    assert_eq!(app.visible_panes().len(), 2);
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render collapsed group bar");
    let collapsed_out = buffer_to_string(terminal.backend().buffer());
    assert!(collapsed_out.contains("infra"));

    assert_eq!(app.expand_all_groups(), 1);
    assert_eq!(app.visible_panes().len(), 3);
}

#[test]
fn worktree_conflict_indicator_renders_in_roster_and_preview_banner() {
    use atm::git_diff::WorktreeConflict;

    let mut snap = make_sample_snapshot();
    snap.worktree_conflicts.push(WorktreeConflict {
        host: "devbox".to_string(),
        common_dir: "/srv/repo/.git".to_string(),
        path: "src/auth.rs".to_string(),
        panes: vec![PaneKey::new("devbox", "%12"), PaneKey::new("devbox", "%13")],
    });

    let mut app = AppState::new();
    app.update_snapshot(snap);

    let backend = TestBackend::new(140, 26);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| render::draw(frame, &mut app, Instant::now()))
        .expect("render worktree conflicts");
    let rendered = buffer_to_string(terminal.backend().buffer());
    assert!(
        rendered.contains("[!1 conflict]") || rendered.contains("conflict"),
        "roster should show worktree conflict badge: {rendered}"
    );
    assert!(
        rendered.contains("Worktree conflict: src/auth.rs"),
        "preview should show worktree conflict banner: {rendered}"
    );
}
