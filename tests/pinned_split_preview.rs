use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use atm::config::Config;
use atm::model::{
    AgentKind, AgentState, DetectionSource, HostHealth, HostProbeResult, PaneKey, RawPane,
    TrackedPane,
};
use atm::supervisor::{DashboardSnapshot, HostInfo, InitialHost, Supervisor};
use atm::transport::probe_script::{build_probe_script, ProbeOptions};
use atm::transport::HostTransport;
use atm::ui::app::{AppState, FocusedPane, InputMode};
use atm::ui::keymap::{map_key_event_for_context, UiCommand};
use atm::ui::mouse::{map_mouse_event, MouseAction};
use atm::ui::render;
use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn make_pane(host: &str, pane_id: &str, title: &str, ansi: &str) -> TrackedPane {
    let now = Utc::now();
    TrackedPane {
        key: PaneKey::new(host, pane_id),
        raw: RawPane {
            pane_id: pane_id.to_string(),
            session_name: "work".to_string(),
            window_index: 0,
            window_name: title.to_string(),
            pane_index: 0,
            pane_pid: 1234,
            pane_current_command: "claude".to_string(),
            pane_current_path: "/home/dev/repos/myrepo".to_string(),
            pane_title: title.to_string(),
            pane_width: 120,
            pane_height: 40,
            atm_launched: true,
            captured_ansi: Some(ansi.to_string()),
            ..RawPane::default()
        },
        agent: AgentKind::Claude,
        state: AgentState::Working {
            detail: Some(title.to_string()),
        },
        source: DetectionSource::HookOption,
        reason: "test".to_string(),
        tokens: None,
        state_since: now,
        unacked_done: false,
        last_seen: now,
    }
}

fn make_two_pane_snapshot() -> DashboardSnapshot {
    let long_a = (1..=40)
        .map(|i| format!("PINNED_LINE_{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let long_b = (1..=40)
        .map(|i| format!("ACTIVE_LINE_{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    DashboardSnapshot {
        hosts: vec![HostInfo {
            name: "local".to_string(),
            ssh_target: None,
            is_local: true,
            auto_detected: false,
            health: HostHealth::Connected,
            tmux_version: None,
            agent_count: 2,
            last_ok: Some(Utc::now()),
        }],
        panes: vec![
            make_pane("local", "%1", "Backend Worker", &long_a),
            make_pane("local", "%2", "Frontend Worker", &long_b),
        ],
        unmanaged_agents: vec![],
        worktree_conflicts: vec![],
        pr_statuses: vec![],
        updated_at: Utc::now(),
    }
}

#[test]
fn probe_script_supports_extra_deep_capture_panes_without_breaking_single_pane() {
    let extra = vec!["%2".to_string(), "%9".to_string()];
    let script = build_probe_script(
        "__SENTINEL__",
        &ProbeOptions {
            tmux_bin: None,
            tmux_socket: None,
            known_pane_ids: &["%1".to_string()],
            deep_capture_pane: Some("%1"),
            extra_deep_capture_panes: &extra,
            deep_capture_lines: 1500,
        },
    );
    assert!(script.contains("KNOWN_PANES=' %1 %2 %9 '"));
    assert!(script.contains("DEEP_PANE_ID='%1'"));
    assert!(script.contains("EXTRA_DEEP_PANES=' %2 %9 '"));
    assert!(script.contains("ALL_DEEP_PANES"));
    assert!(script.contains("DEEP_ALT_ROWS"));
    assert!(script.contains("printf '%s HISTORY %s\\n' \"$S\" \"$ALT_PANE_ID\""));
}

struct MultiWatchMockTransport {
    name: String,
    deep_batches: std::sync::Mutex<Vec<Vec<String>>>,
}

#[async_trait]
impl HostTransport for MultiWatchMockTransport {
    fn host_name(&self) -> &str {
        &self.name
    }

    fn is_local(&self) -> bool {
        self.name == "local"
    }

    async fn probe(
        &self,
        _capture_panes: &[String],
        deep_capture: Option<(&str, u32)>,
    ) -> Result<HostProbeResult> {
        let batch = deep_capture
            .map(|(id, _)| vec![id.to_string()])
            .unwrap_or_default();
        self.deep_batches.lock().unwrap().push(batch);
        Ok(HostProbeResult {
            host: self.name.clone(),
            tmux_version: None,
            panes: vec![RawPane {
                pane_id: "%1".to_string(),
                session_name: "work".to_string(),
                pane_current_command: "claude".to_string(),
                hook_state: Some("done".to_string()),
                hook_agent: Some("claude".to_string()),
                ..RawPane::default()
            }],
            unmanaged_agents: vec![],
            probed_at: Utc::now(),
        })
    }

    async fn probe_multi(
        &self,
        _capture_panes: &[String],
        deep_panes: &[String],
        _deep_lines: u32,
    ) -> Result<HostProbeResult> {
        self.deep_batches.lock().unwrap().push(deep_panes.to_vec());
        Ok(HostProbeResult {
            host: self.name.clone(),
            tmux_version: None,
            panes: vec![RawPane {
                pane_id: "%1".to_string(),
                session_name: "work".to_string(),
                pane_current_command: "claude".to_string(),
                hook_state: Some("done".to_string()),
                hook_agent: Some("claude".to_string()),
                ..RawPane::default()
            }],
            unmanaged_agents: vec![],
            probed_at: Utc::now(),
        })
    }

    async fn exec_tmux(&self, _args: &[&str], _stdin_data: Option<&[u8]>) -> Result<String> {
        Ok(String::new())
    }

    async fn upload_file(&self, _remote_path: &str, _bytes: &[u8]) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn supervisor_set_watched_panes_tracks_multiple_panes_and_broadcasts_events() {
    let config = Config {
        auto_detect_ssh: false,
        preview_scrollback_lines: 1200,
        ..Config::default()
    };
    let transport = Arc::new(MultiWatchMockTransport {
        name: "local".to_string(),
        deep_batches: std::sync::Mutex::new(Vec::new()),
    });

    let handle = Supervisor::spawn_with_transports(
        config,
        vec![InitialHost {
            transport: Arc::clone(&transport) as Arc<dyn HostTransport>,
            ssh_target: None,
            auto_detected: false,
            poll_interval: Duration::from_secs(60),
        }],
    );

    let _extra_sub = handle.subscribe_events();

    let mut watched = HashSet::new();
    watched.insert(PaneKey::new("local", "%1"));
    watched.insert(PaneKey::new("local", "%2"));
    handle.set_watched_panes(watched);

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let saw_both = transport.deep_batches.lock().unwrap().iter().any(|batch| {
                batch.contains(&"%1".to_string()) && batch.contains(&"%2".to_string())
            });
            if saw_both {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("host worker should deep-capture both watched panes together");

    handle.shutdown();
}

#[test]
fn pinned_split_keymap_and_ctrl_hjkl_invariant() {
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Roster,
            key(KeyCode::Char('p'), KeyModifiers::NONE)
        ),
        UiCommand::TogglePinPane
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::Preview,
            key(KeyCode::Char('P'), KeyModifiers::SHIFT)
        ),
        UiCommand::TogglePinnedFocus
    );
    assert_eq!(
        map_key_event_for_context(
            InputMode::Browse,
            FocusedPane::PinnedPreview,
            key(KeyCode::Char('j'), KeyModifiers::NONE)
        ),
        UiCommand::ScrollPreviewDown(1)
    );

    for ch in ['h', 'j', 'k', 'l', 'H', 'J', 'K', 'L'] {
        assert_eq!(
            map_key_event_for_context(
                InputMode::Browse,
                FocusedPane::PinnedPreview,
                key(KeyCode::Char(ch), KeyModifiers::CONTROL)
            ),
            UiCommand::None,
            "Ctrl+{ch} must never bind when FocusedPane::PinnedPreview"
        );
    }
}

#[test]
fn app_pin_unpin_independent_scroll_and_render_split_preview() {
    let mut app = AppState::new();
    let snap = make_two_pane_snapshot();
    app.update_snapshot(snap.clone());
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%1")));

    // Pin %1, then select %2 -> split preview active with independent scroll states.
    assert!(app.toggle_pin_selected());
    assert_eq!(app.pinned_pane_key, Some(PaneKey::new("local", "%1")));

    app.select_next();
    assert_eq!(app.selected_key, Some(PaneKey::new("local", "%2")));
    assert!(app.is_pinned_split_active());

    let watched = app.watched_pane_keys();
    assert!(watched.contains(&PaneKey::new("local", "%1")));
    assert!(watched.contains(&PaneKey::new("local", "%2")));

    // Render wide (side-by-side) and narrow (stacked) layouts.
    let mut wide_term = Terminal::new(TestBackend::new(150, 32)).expect("wide term");
    wide_term
        .draw(|f| render::draw(f, &mut app, Instant::now()))
        .expect("render wide split");
    let wide_buf = wide_term.backend().buffer();
    let mut wide_text = String::new();
    for y in 0..wide_buf.area.height {
        for x in 0..wide_buf.area.width {
            wide_text.push_str(wide_buf[(x, y)].symbol());
        }
        wide_text.push('\n');
    }
    assert!(
        wide_text.contains("[PIN]"),
        "missing [PIN] badge:\n{wide_text}"
    );
    assert!(
        wide_text.contains("PINNED_LINE_"),
        "missing pinned pane content:\n{wide_text}"
    );
    assert!(
        wide_text.contains("ACTIVE_LINE_"),
        "missing active pane content:\n{wide_text}"
    );

    // Scroll pinned pane independently via FocusedPane::PinnedPreview and mouse wheel.
    assert!(app.toggle_pinned_focus());
    assert_eq!(app.focus, FocusedPane::PinnedPreview);
    app.scroll_active_preview_up(5);
    assert!(app.pinned_preview_scroll.is_some());
    assert!(app.preview_scroll.is_none());

    // Mouse wheel over pinned preview area scrolls pinned pane independently.
    let pinned_rect = app
        .layout
        .pinned_preview_area
        .expect("pinned rect recorded");
    let wheel_action = map_mouse_event(
        &mut app,
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: pinned_rect.x + 1,
            row: pinned_rect.y + 1,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert_eq!(wheel_action, MouseAction::Redraw);
    assert!(app.preview_scroll.is_none());

    // Render narrow (stacked) layout cleanly.
    let mut narrow_term = Terminal::new(TestBackend::new(84, 30)).expect("narrow term");
    narrow_term
        .draw(|f| render::draw(f, &mut app, Instant::now()))
        .expect("render narrow stacked split");

    // When pinned pane exits snapshot, pinned state auto-clears cleanly.
    let mut snap_without_pinned = snap;
    snap_without_pinned.panes.retain(|p| p.key.pane_id != "%1");
    app.update_snapshot(snap_without_pinned);
    assert!(app.pinned_pane_key.is_none());
    assert_eq!(app.focus, FocusedPane::Preview);
}
