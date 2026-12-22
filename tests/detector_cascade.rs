use chrono::{Duration, TimeZone, Utc};

use atm::config::Config;
use atm::detector::{detect_pane, identify_agent};
use atm::model::{
    AgentKind, AgentMetadata, AgentState, DetectionSource, HostProbeResult, PaneKey, RawPane,
    WaitKind,
};
use atm::state::{StateEvent, StateTracker};

fn base_pane(cmd: &str) -> RawPane {
    RawPane {
        session_name: "work".to_string(),
        session_attached: true,
        window_index: 0,
        window_name: "agent".to_string(),
        window_bell_flag: false,
        pane_id: "%1".to_string(),
        pane_index: 0,
        pane_pid: 1000,
        pane_current_command: cmd.to_string(),
        pane_title: String::new(),
        pane_current_path: "/tmp/project".to_string(),
        ..RawPane::default()
    }
}

#[test]
fn detects_all_six_agents_across_states() {
    let cfg = Config::default();
    let now = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();

    // 1. Claude
    let mut claude = base_pane("claude");
    claude.captured_ansi = Some("\x1b[33m⠋ Thinking...\x1b[0m\nEsc to interrupt".into());
    let d = detect_pane(&claude, &cfg, now).expect("claude working");
    assert_eq!(d.agent, AgentKind::Claude);
    assert!(d.state.is_working());

    claude.captured_ansi =
        Some("Run Bash(cargo test)?\nDo you want to proceed?\n1. Allow once".into());
    let d = detect_pane(&claude, &cfg, now).expect("claude waiting");
    assert!(matches!(
        d.state,
        AgentState::Waiting {
            kind: WaitKind::Permission,
            ..
        }
    ));

    claude.captured_ansi = Some("API Error: 529 overloaded_error".into());
    let d = detect_pane(&claude, &cfg, now).expect("claude error");
    assert!(d.state.is_error());

    claude.captured_ansi = Some("All tests passed.\n❯ ".into());
    let d = detect_pane(&claude, &cfg, now).expect("claude idle");
    assert!(d.state.is_idle());

    // 2. Codex
    let mut codex = base_pane("node");
    codex.child_commands = vec!["node /usr/local/lib/node_modules/@openai/codex/bin/codex".into()];
    codex.captured_ansi = Some("⠙ Working on refactor\nEsc to interrupt".into());
    let d = detect_pane(&codex, &cfg, now).expect("codex working");
    assert_eq!(d.agent, AgentKind::Codex);
    assert!(d.state.is_working());

    codex.captured_ansi = Some("Run this command? [y/n]".into());
    let d = detect_pane(&codex, &cfg, now).expect("codex waiting");
    assert!(d.state.is_waiting());

    codex.captured_ansi = Some("OpenAI API error: rate_limit_exceeded".into());
    let d = detect_pane(&codex, &cfg, now).expect("codex error");
    assert!(d.state.is_error());

    codex.captured_ansi = Some("Ask Codex anything\n› ".into());
    let d = detect_pane(&codex, &cfg, now).expect("codex idle");
    assert!(d.state.is_idle());

    // 3. OpenCode
    let mut opencode = base_pane("opencode");
    opencode.captured_ansi = Some("⠹ Generating response... esc interrupt".into());
    let d = detect_pane(&opencode, &cfg, now).expect("opencode working");
    assert_eq!(d.agent, AgentKind::OpenCode);
    assert!(d.state.is_working());

    opencode.captured_ansi =
        Some("Permission required: edit src/main.rs\nAllow once / Allow always".into());
    let d = detect_pane(&opencode, &cfg, now).expect("opencode waiting");
    assert!(d.state.is_waiting());

    opencode.captured_ansi = Some("Provider error: 500 internal server error".into());
    let d = detect_pane(&opencode, &cfg, now).expect("opencode error");
    assert!(d.state.is_error());

    opencode.captured_ansi = Some("Ask anything\n❯ ".into());
    let d = detect_pane(&opencode, &cfg, now).expect("opencode idle");
    assert!(d.state.is_idle());

    // 4. Pi
    let mut pi = base_pane("pi");
    pi.captured_ansi = Some("⠸ Running tool read_file\nEsc to abort".into());
    let d = detect_pane(&pi, &cfg, now).expect("pi working");
    assert_eq!(d.agent, AgentKind::Pi);
    assert!(d.state.is_working());

    pi.captured_ansi = Some("Allow tool bash? [y/N]".into());
    let d = detect_pane(&pi, &cfg, now).expect("pi waiting");
    assert!(d.state.is_waiting());

    pi.captured_ansi = Some("API error: unauthorized".into());
    let d = detect_pane(&pi, &cfg, now).expect("pi error");
    assert!(d.state.is_error());

    pi.captured_ansi = Some("Done.\npi> ".into());
    let d = detect_pane(&pi, &cfg, now).expect("pi idle");
    assert!(d.state.is_idle());

    // 5. Hermes
    let mut hermes = base_pane("python3");
    hermes.child_commands = vec!["python3 -m hermes_cli".into()];
    hermes.captured_ansi = Some("⠼ Calling tool delegate_task...".into());
    let d = detect_pane(&hermes, &cfg, now).expect("hermes working");
    assert_eq!(d.agent, AgentKind::Hermes);
    assert!(d.state.is_working());

    hermes.captured_ansi = Some("Confirm execution of shell command [y/N]".into());
    let d = detect_pane(&hermes, &cfg, now).expect("hermes waiting");
    assert!(d.state.is_waiting());

    hermes.captured_ansi = Some("Traceback (most recent call last):\nAPIError: timeout".into());
    let d = detect_pane(&hermes, &cfg, now).expect("hermes error");
    assert!(d.state.is_error());

    hermes.captured_ansi = Some("Completed.\nhermes> ".into());
    let d = detect_pane(&hermes, &cfg, now).expect("hermes idle");
    assert!(d.state.is_idle());

    // 6. Agy
    let mut agy = base_pane("agy");
    agy.captured_ansi = Some("⠴ Generating plan...\nEsc to interrupt".into());
    let d = detect_pane(&agy, &cfg, now).expect("agy working");
    assert_eq!(d.agent, AgentKind::Agy);
    assert!(d.state.is_working());

    agy.captured_ansi = Some("Confirm action: write file? [y/N]".into());
    let d = detect_pane(&agy, &cfg, now).expect("agy waiting");
    assert!(d.state.is_waiting());

    agy.captured_ansi = Some("Quota exceeded for model".into());
    let d = detect_pane(&agy, &cfg, now).expect("agy error");
    assert!(d.state.is_error());

    agy.captured_ansi = Some("Ready.\nagy> ".into());
    let d = detect_pane(&agy, &cfg, now).expect("agy idle");
    assert!(d.state.is_idle());
}

#[test]
fn enforces_four_tier_precedence_cascade() {
    let cfg = Config::default();
    let now = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();

    // All 4 tiers present -> Tier 1 (OSC 7501) wins.
    let mut pane = base_pane("claude");
    pane.pane_program_state = Some("done".into());
    pane.pane_program_name = Some("claude".into());
    pane.pane_program_message = Some("build succeeded".into());
    pane.hook_state = Some("working".into());
    pane.hook_ts = Some(now.timestamp());
    pane.pane_pb_state = Some("2".into());
    pane.captured_ansi = Some("Do you want to proceed?".into());

    let d1 = detect_pane(&pane, &cfg, now).expect("osc7501 wins");
    assert_eq!(d1.source, DetectionSource::Osc7501);
    assert!(d1.state.is_done());
    assert_eq!(d1.state.detail(), Some("build succeeded"));

    // Remove OSC 7501 -> Tier 2 (Hook) wins over OSC 9;4 and Heuristic.
    pane.pane_program_state = None;
    let d2 = detect_pane(&pane, &cfg, now).expect("hook wins");
    assert_eq!(d2.source, DetectionSource::HookOption);
    assert!(d2.state.is_working());

    // Remove Hook -> Tier 3 (OSC 9;4) wins over Heuristic.
    pane.hook_state = None;
    let d3 = detect_pane(&pane, &cfg, now).expect("osc94 wins");
    assert_eq!(d3.source, DetectionSource::Osc94);
    assert!(d3.state.is_error());

    // Clear OSC 9;4 ("0") -> Tier 4 (Heuristic) wins.
    pane.pane_pb_state = Some("0".into());
    let d4 = detect_pane(&pane, &cfg, now).expect("heuristic wins");
    assert_eq!(d4.source, DetectionSource::Heuristic);
    assert!(d4.state.is_waiting());
}

#[test]
fn retires_stale_hooks_by_age_and_by_contradicting_pane_content() {
    let cfg = Config::default(); // hook_stale_secs = 900
    let now = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();

    // 1. Stale by timestamp (> 900s old) -> falls through to heuristic.
    let mut pane = base_pane("claude");
    pane.hook_state = Some("working".into());
    pane.hook_ts = Some(now.timestamp() - 1200);
    pane.captured_ansi = Some("❯ ".into());

    let d = detect_pane(&pane, &cfg, now).expect("stale hook ignored");
    assert_eq!(d.source, DetectionSource::Heuristic);
    assert!(d.state.is_idle());

    // 2. Fresh hook saying waiting, but pane clearly shows active spinner -> retired to Working.
    pane.hook_state = Some("waiting".into());
    pane.hook_ts = Some(now.timestamp() - 5);
    pane.captured_ansi = Some("⠋ Thinking...\nEsc to interrupt".into());

    let d = detect_pane(&pane, &cfg, now).expect("stale waiting hook retired by spinner");
    assert_eq!(d.source, DetectionSource::Heuristic);
    assert!(d.state.is_working());

    // 3. Fresh hook saying waiting, and pane clearly shows idle prompt -> retired to Idle.
    pane.captured_ansi = Some("Finished!\n❯ ".into());
    let d = detect_pane(&pane, &cfg, now).expect("stale waiting hook retired by idle prompt");
    assert_eq!(d.source, DetectionSource::Heuristic);
    assert!(d.state.is_idle());

    // 4. Fresh hook saying waiting with no captured output -> hook is trusted.
    pane.captured_ansi = None;
    let d = detect_pane(&pane, &cfg, now).expect("fresh hook trusted without capture");
    assert_eq!(d.source, DetectionSource::HookOption);
    assert!(d.state.is_waiting());
}

#[test]
fn hysteresis_prevents_flicker_and_settles_working_to_done() {
    let cfg = Config::default(); // working_hysteresis_ms = 2500
    let mut tracker = StateTracker::new(cfg.working_hysteresis_ms);
    let t0 = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();
    let key = PaneKey::new("local", "%1");

    // Tick 0: Working via heuristic.
    let mut working_pane = base_pane("claude");
    working_pane.captured_ansi = Some("⠋ Thinking...\nEsc to interrupt".into());
    let det0 = detect_pane(&working_pane, &cfg, t0).unwrap();
    let probe0 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![working_pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t0,
    };
    let ev0 = tracker.update_host(&probe0, vec![(working_pane.clone(), det0)]);
    assert!(ev0.is_empty());
    assert!(tracker.get(&key).unwrap().state.is_working());

    // Tick 1 (+1000ms): Briefly looks Idle (between tool calls) -> held in Working!
    let t1 = t0 + Duration::milliseconds(1000);
    let mut idle_pane = base_pane("claude");
    idle_pane.captured_ansi = Some("Step 1 done.\n❯ ".into());
    let det1 = detect_pane(&idle_pane, &cfg, t1).unwrap();
    let probe1 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![idle_pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t1,
    };
    let ev1 = tracker.update_host(&probe1, vec![(idle_pane.clone(), det1)]);
    assert!(ev1.is_empty());
    assert!(tracker.get(&key).unwrap().state.is_working());

    // Tick 2 (+2000ms): Flickers back to Working -> quiet timer resets, never became Done!
    let t2 = t0 + Duration::milliseconds(2000);
    let det2 = detect_pane(&working_pane, &cfg, t2).unwrap();
    let probe2 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![working_pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t2,
    };
    let ev2 = tracker.update_host(&probe2, vec![(working_pane.clone(), det2)]);
    assert!(ev2.is_empty());
    assert!(tracker.get(&key).unwrap().state.is_working());

    // Tick 3 (+3000ms): Idle begins.
    let t3 = t0 + Duration::milliseconds(3000);
    let det3 = detect_pane(&idle_pane, &cfg, t3).unwrap();
    let probe3 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![idle_pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t3,
    };
    let ev3 = tracker.update_host(&probe3, vec![(idle_pane.clone(), det3)]);
    assert!(ev3.is_empty());
    assert!(tracker.get(&key).unwrap().state.is_working());

    // Tick 4 (+5000ms, 2000ms quiet < 2500ms): still Working.
    let t4 = t0 + Duration::milliseconds(5000);
    let det4 = detect_pane(&idle_pane, &cfg, t4).unwrap();
    let probe4 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![idle_pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t4,
    };
    let ev4 = tracker.update_host(&probe4, vec![(idle_pane.clone(), det4)]);
    assert!(ev4.is_empty());
    assert!(tracker.get(&key).unwrap().state.is_working());

    // Tick 5 (+5600ms, 2600ms quiet >= 2500ms): settles to Done + emits BecameDone!
    let t5 = t0 + Duration::milliseconds(5600);
    let det5 = detect_pane(&idle_pane, &cfg, t5).unwrap();
    let probe5 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![idle_pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t5,
    };
    let ev5 = tracker.update_host(&probe5, vec![(idle_pane, det5)]);
    assert_eq!(ev5.len(), 1);
    assert!(matches!(ev5[0], StateEvent::BecameDone { .. }));
    let tracked = tracker.get(&key).unwrap();
    assert!(tracked.state.is_done());
    assert!(tracked.unacked_done);

    // Acknowledge clears unacked_done and moves Done -> Idle.
    tracker.acknowledge(&key);
    let tracked_after = tracker.get(&key).unwrap();
    assert!(tracked_after.state.is_idle());
    assert!(!tracked_after.unacked_done);
}

#[test]
fn push_signal_done_emits_immediately_without_hysteresis() {
    let cfg = Config::default();
    let mut tracker = StateTracker::new(cfg.working_hysteresis_ms);
    let t0 = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();
    let key = PaneKey::new("local", "%2");

    let mut pane = base_pane("claude");
    pane.pane_id = "%2".into();
    pane.hook_state = Some("working".into());
    pane.hook_ts = Some(t0.timestamp());

    let det0 = detect_pane(&pane, &cfg, t0).unwrap();
    let probe0 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t0,
    };
    tracker.update_host(&probe0, vec![(pane.clone(), det0)]);

    // Only 100ms later, Hook emits Done -> immediate BecameDone!
    let t1 = t0 + Duration::milliseconds(100);
    pane.hook_state = Some("done".into());
    pane.hook_ts = Some(t1.timestamp());
    pane.hook_detail = Some("hook complete".into());

    let det1 = detect_pane(&pane, &cfg, t1).unwrap();
    let probe1 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t1,
    };
    let events = tracker.update_host(&probe1, vec![(pane, det1)]);
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], StateEvent::BecameDone { .. }));
    assert!(tracker.get(&key).unwrap().unacked_done);
}

#[test]
fn resists_false_positive_process_names() {
    let custom = &[];

    for benign in [
        "python", "python3", "pip", "pip3", "ping", "vim", "nvim", "git", "2.1.11",
    ] {
        let pane = base_pane(benign);
        assert_eq!(
            identify_agent(&pane, custom),
            None,
            "command '{benign}' must not be misidentified as an agent"
        );
    }

    // Non-wrapper commands referencing agent names in arguments must not match.
    let mut vim_claude = base_pane("vim");
    vim_claude.child_commands = vec!["vim /Users/me/projects/claude".into()];
    assert_eq!(identify_agent(&vim_claude, custom), None);

    let mut git_pi = base_pane("git");
    git_pi.child_commands = vec!["git commit -m pi".into()];
    assert_eq!(identify_agent(&git_pi, custom), None);

    // Semver command WITH Claude title corroboration DOES identify Claude.
    let mut claude_semver = base_pane("2.1.11");
    claude_semver.pane_title = "✳ Claude Code".into();
    assert_eq!(
        identify_agent(&claude_semver, custom),
        Some(AgentKind::Claude)
    );

    // Wrapped node running pi binary path DOES identify Pi.
    let mut node_pi = base_pane("node");
    node_pi.child_commands = vec!["node /usr/local/bin/pi".into()];
    assert_eq!(identify_agent(&node_pi, custom), Some(AgentKind::Pi));
}

#[test]
fn bare_shell_with_stale_hook_or_program_name_is_not_identified_as_agent() {
    let cfg = Config::default();
    let now = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();

    for shell in [
        "zsh", "-zsh", "/bin/zsh", "bash", "-bash", "sh", "fish", "nu", "pwsh",
    ] {
        let mut pane = base_pane(shell);
        pane.hook_agent = Some("claude".into());
        pane.hook_state = Some("done".into());
        pane.hook_ts = Some(now.timestamp());
        pane.pane_program_name = Some("claude".into());
        pane.pane_program_state = Some("done".into());

        assert!(
            atm::detector::is_bare_shell(&pane),
            "expected '{shell}' with no children to be classified as bare shell"
        );
        assert_eq!(
            identify_agent(&pane, &cfg.custom_agents),
            None,
            "bare shell '{shell}' must ignore stale hook_agent / pane_program_name"
        );
        assert!(
            detect_pane(&pane, &cfg, now).is_none(),
            "detect_pane must return None for bare shell '{shell}'"
        );
    }

    // Stale hook_ts (> hook_stale_secs) on a non-shell non-agent process is also ignored.
    let mut stale_hook_pane = base_pane("sleep");
    stale_hook_pane.hook_agent = Some("claude".into());
    stale_hook_pane.hook_state = Some("done".into());
    stale_hook_pane.hook_ts = Some(now.timestamp() - 1200);
    assert!(
        detect_pane(&stale_hook_pane, &cfg, now).is_none(),
        "stale hook_agent past hook_stale_secs must be ignored"
    );
}

#[test]
fn acknowledging_hook_done_stays_idle_across_identical_polls_and_retriggers_on_new_hook_ts() {
    let cfg = Config::default();
    let mut tracker = StateTracker::new(cfg.working_hysteresis_ms);
    let t0 = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();
    let key = PaneKey::new("local", "%7");

    let mut pane = base_pane("claude");
    pane.pane_id = "%7".into();
    pane.hook_agent = Some("claude".into());
    pane.hook_state = Some("done".into());
    pane.hook_ts = Some(t0.timestamp());
    pane.hook_detail = Some("turn 1 complete".into());

    // Initial poll: Done -> emits BecameDone.
    let det0 = detect_pane(&pane, &cfg, t0).expect("detected");
    let probe0 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t0,
    };
    let ev0 = tracker.update_host(&probe0, vec![(pane.clone(), det0)]);
    assert_eq!(ev0.len(), 1);
    assert!(matches!(ev0[0], StateEvent::BecameDone { .. }));
    assert!(tracker.get(&key).unwrap().state.is_done());
    assert!(tracker.get(&key).unwrap().unacked_done);

    // User acknowledges the Done pane -> transitions to Idle.
    tracker.acknowledge(&key);
    assert!(tracker.get(&key).unwrap().state.is_idle());
    assert!(!tracker.get(&key).unwrap().unacked_done);

    // Subsequent identical polls keep Idle and do NOT re-emit BecameDone.
    for offset_secs in [1, 2, 5] {
        let t = t0 + Duration::seconds(offset_secs);
        let det = detect_pane(&pane, &cfg, t).expect("detected");
        let probe = HostProbeResult {
            host: "local".into(),
            tmux_version: None,
            panes: vec![pane.clone()],
            unmanaged_agents: Vec::new(),
            probed_at: t,
        };
        let ev = tracker.update_host(&probe, vec![(pane.clone(), det)]);
        assert!(
            ev.is_empty(),
            "identical post-ack poll at +{offset_secs}s must not emit events: {ev:?}"
        );
        let tracked = tracker.get(&key).unwrap();
        assert!(
            tracked.state.is_idle(),
            "acknowledged hook Done must stay Idle across identical polls"
        );
        assert!(!tracked.unacked_done);
    }

    // A newer hook_ts for Done arrives -> emits BecameDone again!
    let t_new = t0 + Duration::seconds(10);
    pane.hook_ts = Some(t_new.timestamp());
    let det_new = detect_pane(&pane, &cfg, t_new).expect("detected");
    let probe_new = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![pane.clone()],
        unmanaged_agents: Vec::new(),
        probed_at: t_new,
    };
    let ev_new = tracker.update_host(&probe_new, vec![(pane, det_new)]);
    assert_eq!(ev_new.len(), 1);
    assert!(matches!(ev_new[0], StateEvent::BecameDone { .. }));
    let tracked_new = tracker.get(&key).unwrap();
    assert!(tracked_new.state.is_done());
    assert!(tracked_new.unacked_done);
}

#[test]
fn idle_claude_with_auto_compact_footer_and_prose_keywords_is_not_working() {
    let cfg = Config::default();
    let now = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();

    let mut claude = base_pane("claude");
    claude.pane_title = "✳ Claude Code".into();
    claude.captured_ansi = Some(
        [
            "I finished reading the config and editing src/main.rs.",
            "After searching for edge cases, the compact layout works.",
            "Note: Error: example messages are handled gracefully.",
            "Press Esc to cancel any modal dialog.",
            "✻ Worked for 42s",
            "────────────────────────────────────────────────────────",
            "❯ ",
            "────────────────────────────────────────────────────────",
            "  ? for shortcuts · Context left until auto-compact: 82%",
        ]
        .join("\n"),
    );

    let d = detect_pane(&claude, &cfg, now).expect("claude detected");
    assert_eq!(d.agent, AgentKind::Claude);
    assert!(
        d.state.is_idle(),
        "idle claude session must not report working/error/waiting, got: {:?} ({})",
        d.state,
        d.reason
    );

    // Active Claude with `esc to interrupt` above the composer box still detects Working.
    claude.captured_ansi = Some(
        [
            "✻ Crunching… (esc to interrupt · 12s)",
            "────────────────────────────────────────────────────────",
            "❯ ",
            "────────────────────────────────────────────────────────",
            "  ? for shortcuts · Context left until auto-compact: 82%",
        ]
        .join("\n"),
    );
    let d_work = detect_pane(&claude, &cfg, now).expect("claude working");
    assert!(
        d_work.state.is_working(),
        "active claude with esc to interrupt must detect working, got: {:?}",
        d_work.state
    );

    // Active Claude with Braille spinner in pane title detects Working even with idle-looking tail.
    claude.pane_title = "⠂ Claude Code".into();
    claude.captured_ansi = Some("❯ \n? for shortcuts".into());
    let d_title = detect_pane(&claude, &cfg, now).expect("claude working via title");
    assert!(d_title.state.is_working());

    // Active Claude compacting conversation detects Working.
    claude.pane_title = "✳ Claude Code".into();
    claude.captured_ansi = Some("Compacting conversation...\n❯ ".into());
    let d_compact = detect_pane(&claude, &cfg, now).expect("claude compacting");
    assert!(d_compact.state.is_working());
}

#[test]
fn idle_agents_ignore_prose_keywords_above_prompt() {
    let cfg = Config::default();
    let now = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();

    let prose = [
        "Finished thinking about the design and working through the fix.",
        "I am no longer running or generating or searching or streaming.",
        "Also done delegating and executing; Vec<String> and </div> compile.",
        "Fixed the old Error: foo and Failed: bar cases. Esc to cancel works.",
    ]
    .join("\n");

    let cases: Vec<(&str, Vec<&str>, &str, AgentKind)> = vec![
        ("agy", vec![], "agy> ", AgentKind::Agy),
        (
            "node",
            vec!["node /usr/local/bin/codex"],
            "› ",
            AgentKind::Codex,
        ),
        (
            "opencode",
            vec![],
            "❯ \nctrl+p commands",
            AgentKind::OpenCode,
        ),
        ("pi", vec![], "pi> ", AgentKind::Pi),
        (
            "python3",
            vec!["python3 -m hermes_cli"],
            "❯ Ask anything, or type / for commands…\n────────────────────────────────────────\n ☤ model-name · ~40K/128K · [████░░░░░░] ~31% · ◎ 80% · ◷ 12.3s · ⏲ 2m · ~/project",
            AgentKind::Hermes,
        ),
    ];

    for (cmd, children, prompt_footer, expected_agent) in cases {
        let mut pane = base_pane(cmd);
        pane.child_commands = children.into_iter().map(String::from).collect();
        pane.captured_ansi = Some(format!(
            "{prose}\n\
             Summary line 1\n\
             Summary line 2\n\
             Summary line 3\n\
             Summary line 4\n\
             Summary line 5\n\
             {prompt_footer}"
        ));

        let d = detect_pane(&pane, &cfg, now).expect("agent detected");
        assert_eq!(d.agent, expected_agent);
        assert!(
            d.state.is_idle(),
            "{expected_agent} with completed prose must be Idle, got: {:?} ({})",
            d.state,
            d.reason
        );
    }
}

#[test]
fn pi_detects_working_and_idle_above_expanded_bottom_widgets() {
    let cfg = Config::default();
    let now = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();

    let widget_footer = [
        "────────────────────────────────────────────────────",
        "diagnostics  ●12E !4W",
        "suppressed: 3",
        "  ● module_a.py 2E  ● module_b.py 1E",
        "⚠ background check still running",
        "  ● L10 Lint: warning one",
        "  ● L20 Lint: warning two",
        "└─ click to collapse",
        "↳ Ok continue",
    ]
    .join("\n");

    let mut pi = base_pane("pi");
    pi.captured_ansi = Some(format!(
        "Model | think:med | dir example | ⎇ main | ◫ 40k/1M\n\
         ── ⠋ Working ───────────────────────────────────────\n\
         >\n\
         {widget_footer}"
    ));

    let d_work = detect_pane(&pi, &cfg, now).expect("pi working detected");
    assert_eq!(d_work.agent, AgentKind::Pi);
    assert!(
        d_work.state.is_working(),
        "pi with spinner above bottom widget must detect Working, got: {:?} ({})",
        d_work.state,
        d_work.reason
    );

    // Once the spinner line disappears, the same widget footer must report Idle.
    pi.captured_ansi = Some(format!(
        "Completed refactoring.\n\
         Model | think:med | dir example | ⎇ main | ◫ 40k/1M\n\
         ────────────────────────────────────────────────────\n\
         >\n\
         {widget_footer}"
    ));

    let d_idle = detect_pane(&pi, &cfg, now).expect("pi idle detected");
    assert!(
        d_idle.state.is_idle(),
        "pi without spinner above bottom widget must detect Idle, got: {:?} ({})",
        d_idle.state,
        d_idle.reason
    );
}

#[test]
fn parses_footer_tokens_across_agents_and_merges_with_hook_tokens() {
    let cfg = Config::default();
    let now = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();

    // 1. Pi status bar above expanded bottom widget
    let mut pi = base_pane("pi");
    pi.captured_ansi = Some(
        [
            "Model | think:med | dir example | ⎇ main | ◫ 126k/1.1M (12.0%) AC | cache in: 347M",
            "────────────────────────────────────────",
            ">",
            "────────────────────────────────────────",
            "diagnostics ●2E !1W",
            "  ● a.py 1E",
            "  ● b.py 1E",
            "└─ click to collapse",
        ]
        .join("\n"),
    );
    let d_pi = detect_pane(&pi, &cfg, now).expect("pi detected");
    let pi_tok = d_pi.tokens.expect("pi tokens");
    assert_eq!(pi_tok.context_used, Some(126_000));
    assert_eq!(pi_tok.context_limit, Some(1_100_000));
    assert_eq!(pi_tok.effective_context_percent(), Some(12));
    assert_eq!(pi_tok.cache_read_tokens, Some(347_000_000));
    assert_eq!(pi_tok.format_compact_badge().as_deref(), Some("ctx 12%"));
    assert_eq!(
        pi_tok.format_full_summary().as_deref(),
        Some("ctx 12% (126k/1.1M)")
    );

    // 2. Hermes footer (must not misread `↑ 94 t/s` throughput as input tokens)
    let mut hermes = base_pane("python3");
    hermes.child_commands = vec!["python3 -m hermes_cli".into()];
    hermes.captured_ansi = Some(
        [
            "❯ Ask anything, or type / for commands…",
            "────────────────────────────────────────",
            " ☤ model-a · ~58.5K/131.1K · [████░░░░░░] ~45% · ◎ 81.4% · ◷ 26.1s · ↑ 94 t/s · ~/project",
        ]
        .join("\n"),
    );
    let d_hermes = detect_pane(&hermes, &cfg, now).expect("hermes detected");
    let h_tok = d_hermes.tokens.expect("hermes tokens");
    assert_eq!(h_tok.context_used, Some(58_500));
    assert_eq!(h_tok.context_limit, Some(131_100));
    assert_eq!(h_tok.effective_context_percent(), Some(45));
    assert_eq!(h_tok.input_tokens, None);
    assert_eq!(h_tok.output_tokens, None);

    // 3. OpenCode footer
    let mut opencode = base_pane("opencode");
    opencode.captured_ansi = Some("❯ \n  323.8K (31%)  ctrl+p commands".into());
    let d_oc = detect_pane(&opencode, &cfg, now).expect("opencode detected");
    let oc_tok = d_oc.tokens.expect("opencode tokens");
    assert_eq!(oc_tok.context_used, Some(323_800));
    assert_eq!(oc_tok.effective_context_percent(), Some(31));
    assert_eq!(
        oc_tok.format_full_summary().as_deref(),
        Some("ctx 31% (324k)")
    );

    // 4. Claude remaining-percent footer + Tier-1 @atm_tokens merge
    let mut claude = base_pane("claude");
    claude.captured_ansi =
        Some("❯ \n  ? for shortcuts · Context left until auto-compact: 78%".into());
    claude.hook_state = Some("done".into());
    claude.hook_ts = Some(now.timestamp());
    claude.hook_tokens = Some("ctx=45000 in=48200 out=9100".into());
    let d_claude = detect_pane(&claude, &cfg, now).expect("claude detected");
    let c_tok = d_claude.tokens.expect("claude merged tokens");
    assert_eq!(c_tok.context_used, Some(45_000));
    assert_eq!(c_tok.effective_context_percent(), Some(22));
    assert_eq!(c_tok.input_tokens, Some(48_200));
    assert_eq!(c_tok.output_tokens, Some(9_100));
    assert_eq!(
        c_tok.format_full_summary().as_deref(),
        Some("ctx 22% (45k) · in 48.2k · out 9.1k")
    );

    // Idle session past hook_stale_secs still retains @atm_tokens for the same agent.
    claude.hook_agent = Some("claude".into());
    claude.hook_ts = Some(now.timestamp() - 3600);
    let d_idle_long = detect_pane(&claude, &cfg, now).expect("claude long idle");
    let long_tok = d_idle_long.tokens.expect("persistent hook tokens");
    assert_eq!(long_tok.effective_context_percent(), Some(22));
    assert_eq!(long_tok.input_tokens, Some(48_200));
    assert_eq!(long_tok.output_tokens, Some(9_100));

    // A different agent running in the same pane ignores mismatched @atm_agent/@atm_tokens.
    let mut swapped = base_pane("python3");
    swapped.child_commands = vec!["python3 -m hermes_cli".into()];
    swapped.hook_agent = Some("claude".into());
    swapped.hook_ts = Some(now.timestamp() - 3600);
    swapped.hook_tokens = Some("ctx=45000 in=48200 out=9100".into());
    swapped.captured_ansi = Some("hermes> ".into());
    let d_swapped = detect_pane(&swapped, &cfg, now).expect("swapped hermes");
    assert_eq!(d_swapped.agent, AgentKind::Hermes);
    assert_eq!(d_swapped.tokens, None);

    // 5. Codex remaining-percent footer
    let mut codex = base_pane("node");
    codex.child_commands = vec!["node /usr/local/bin/codex".into()];
    codex.captured_ansi = Some("› \n85% context left".into());
    let d_codex = detect_pane(&codex, &cfg, now).expect("codex detected");
    assert_eq!(
        d_codex
            .tokens
            .as_ref()
            .and_then(|t| t.effective_context_percent()),
        Some(15)
    );

    // 6. Dates and bare fractions in prose must not false-match as token usage.
    let mut plain = base_pane("claude");
    plain.captured_ansi = Some("Reviewed 3/5 files on 12/18.\n❯ ".into());
    let d_plain = detect_pane(&plain, &cfg, now).expect("claude plain");
    assert_eq!(d_plain.tokens, None);

    // 7. AgentMetadata merges live footer context with read-only on-disk in/out totals,
    // falls back to metadata context when footer is obscured, and never leaks across agents.
    let mut oc_merged = base_pane("opencode");
    oc_merged.captured_ansi = Some("❯ \n  521.2K (50%)  ctrl+p commands".into());
    oc_merged.agent_metadata.push(AgentMetadata {
        agent: "opencode".into(),
        tokens: Some("ctx=204826 in=1843296 out=38289 cache=21876203".into()),
        model: Some("gpt-5.6".into()),
        ..AgentMetadata::default()
    });
    let d_oc_merged = detect_pane(&oc_merged, &cfg, now).expect("opencode merged");
    let oc_m_tok = d_oc_merged.tokens.expect("opencode merged tokens");
    assert_eq!(oc_m_tok.context_used, Some(521_200));
    assert_eq!(oc_m_tok.effective_context_percent(), Some(50));
    assert_eq!(oc_m_tok.input_tokens, Some(1_843_296));
    assert_eq!(oc_m_tok.output_tokens, Some(38_289));
    assert_eq!(
        oc_m_tok.format_full_summary().as_deref(),
        Some("ctx 50% (521k) · in 1.8M · out 38.3k")
    );

    // Permission modal obscures footer -> AgentMetadata provides ctx/in/out cleanly.
    oc_merged.captured_ansi = Some("Permission required: edit src/main.rs\nAllow once".into());
    let d_oc_modal = detect_pane(&oc_merged, &cfg, now).expect("opencode modal");
    let oc_modal_tok = d_oc_modal.tokens.expect("opencode db fallback tokens");
    assert_eq!(oc_modal_tok.context_used, Some(204_826));
    assert_eq!(oc_modal_tok.input_tokens, Some(1_843_296));
    assert_eq!(oc_modal_tok.output_tokens, Some(38_289));
    assert_eq!(
        oc_modal_tok.format_full_summary().as_deref(),
        Some("ctx 205k · in 1.8M · out 38.3k")
    );

    // A Claude pane sharing the same directory ignores opencode metadata and uses claude metadata.
    let mut claude_same_dir = base_pane("claude");
    claude_same_dir.captured_ansi = Some("❯ ".into());
    claude_same_dir.agent_metadata.push(AgentMetadata {
        agent: "opencode".into(),
        tokens: Some("ctx=204826 in=1843296 out=38289 cache=21876203".into()),
        ..AgentMetadata::default()
    });
    let d_claude_dir = detect_pane(&claude_same_dir, &cfg, now).expect("claude same dir");
    assert_eq!(d_claude_dir.tokens, None);

    claude_same_dir.agent_metadata.push(AgentMetadata {
        agent: "claude".into(),
        tokens: Some("ctx=57843 in=11952 out=766 cache=45891".into()),
        model: Some("claude-opus-5-5".into()),
        ..AgentMetadata::default()
    });
    let d_claude_meta = detect_pane(&claude_same_dir, &cfg, now).expect("claude meta");
    let cl_tok = d_claude_meta.tokens.expect("claude tokens");
    assert_eq!(cl_tok.context_used, Some(57_843));
    assert_eq!(cl_tok.input_tokens, Some(11_952));
    assert_eq!(cl_tok.output_tokens, Some(766));

    // Hermes merges live footer ctx % with read-only state.db in/out totals.
    let mut hermes_merged = base_pane("python3.14");
    hermes_merged.child_commands =
        vec!["/Users/demo/.hermes/tools/python-3.14/bin/python3 -I -c 'hermes'".into()];
    hermes_merged.captured_ansi =
        Some("❯ Ask anything\n ☤ local · ~59K/131.1K · [████░░░░░░] ~45% · ↑ 65 t/s".into());
    hermes_merged.agent_metadata.push(AgentMetadata {
        agent: "hermes".into(),
        tokens: Some("ctx=56101 in=391602 out=58207 cache=1119593".into()),
        model: Some("demo-model".into()),
        ..AgentMetadata::default()
    });
    let d_hermes = detect_pane(&hermes_merged, &cfg, now).expect("hermes merged");
    let h_tok = d_hermes.tokens.expect("hermes tokens");
    assert_eq!(h_tok.effective_context_percent(), Some(45));
    assert_eq!(h_tok.input_tokens, Some(391_602));
    assert_eq!(h_tok.output_tokens, Some(58_207));
    assert_eq!(
        h_tok.format_full_summary().as_deref(),
        Some("ctx 45% (59k/131k) · in 392k · out 58.2k")
    );
}

#[test]
fn ignores_atm_self_pane_probe_scripts_and_inline_script_arguments() {
    let cfg = Config::default();
    let now = Utc.with_ymd_and_hms(2026, 1, 15, 12, 0, 0).unwrap();

    // atm's own tmux pane running a probe script mentioning pi-coding-agent must NEVER self-detect.
    let mut atm_pane = base_pane("atm");
    atm_pane.child_commands = vec![
        "atm".into(),
        "sh -c S='__ATM_BOUNDARY_deadbeef__'\nelif re.search(r\"pi-coding-agent\",joined): pass"
            .into(),
        "python3 -c 'import re; re.search(r\"pi-coding-agent\", \"\")'".into(),
    ];
    assert_eq!(identify_agent(&atm_pane, &cfg.custom_agents), None);
    assert_eq!(detect_pane(&atm_pane, &cfg, now), None);

    // Even a shell pane running grep/rg/sh/python3 -c/node -e mentioning package IDs must not match.
    for cmd in [
        "sh -c S='__ATM_BOUNDARY_1234__' echo pi-coding-agent",
        "rg pi-coding-agent src/",
        "python3 -c 'print(\"pi-coding-agent @anthropic-ai/claude-code\")'",
        "node -e 'console.log(\"@openai/codex\")'",
    ] {
        let mut p = base_pane("zsh");
        p.child_commands = vec![cmd.into()];
        assert_eq!(
            identify_agent(&p, &cfg.custom_agents),
            None,
            "should not false-match command: {cmd}"
        );
    }

    // Real runtime-wrapped agent invocations still match cleanly (including Hermes's -I -c launcher).
    let mut real_pi = base_pane("zsh");
    real_pi.child_commands =
        vec!["node /usr/local/lib/node_modules/@mariozechner/pi-coding-agent/dist/cli.js".into()];
    assert_eq!(
        identify_agent(&real_pi, &cfg.custom_agents),
        Some(AgentKind::Pi)
    );

    let mut real_hermes = base_pane("python3.14");
    real_hermes.child_commands = vec![
        "/Users/demo/.hermes/tools/python-3.14/bin/python3 -I -c 'from hermes_cli.main import main'"
            .into(),
    ];
    assert_eq!(
        identify_agent(&real_hermes, &cfg.custom_agents),
        Some(AgentKind::Hermes)
    );
}

#[test]
fn agy_heuristic_detects_active_turn_checklist_and_background_tasks_without_hooks() {
    let cfg = Config::default();
    let now = Utc::now();

    // 1. Active foreground agy turn with checklist pushing the spinner above the last 5 lines.
    let mut fg_pane = base_pane("agy");
    fg_pane.captured_ansi = Some(
        "● Ran (cargo test)\n\
         ⣻  1/4 steps · Running command... 12s\n\
           ⎿  ● Step one\n\
              ○ Step two\n\
              ○ Step three\n\
              ○ Step four\n\
         ────────────────────────────────────────\n\
         >\n\
         ────────────────────────────────────────\n\
         esc to cancel          auto · Gemini Neon · high\n"
            .into(),
    );
    let fg_det = detect_pane(&fg_pane, &cfg, now).expect("agy detected");
    assert_eq!(fg_det.agent, AgentKind::Agy);
    assert_eq!(fg_det.source, DetectionSource::Heuristic);
    assert!(
        matches!(
            &fg_det.state,
            AgentState::Working { detail: Some(d) } if d.contains("Running command...")
        ),
        "expected Working with spinner detail, got {:?}",
        fg_det.state
    );

    // 2. Remote agy waiting on an active background task shown below the prompt box.
    let mut bg_pane = base_pane("agy");
    bg_pane.captured_ansi = Some(
        "Phase 6 is running now; waiting for completion.\n\
         ────────────────────────────────────────\n\
         >\n\
         ────────────────────────────────────────\n\
           ● [11:09:54] .venv/bin/python -m demo.worker --workers 16 running\n\
         ────────────────────────────────────────\n\
         ? for shortcuts   accept-edits · Gemini Neon · high · 1 task(s) · /tasks\n"
            .into(),
    );
    let bg_det = detect_pane(&bg_pane, &cfg, now).expect("agy detected");
    assert_eq!(bg_det.source, DetectionSource::Heuristic);
    assert!(
        matches!(
            &bg_det.state,
            AgentState::Working { detail: Some(d) } if d.contains("demo.worker")
        ),
        "expected Working for background task, got {:?}",
        bg_det.state
    );

    // 3. Footer-only active task count still detects Working.
    let mut count_pane = base_pane("agy");
    count_pane.captured_ansi = Some(
        "────────────────────────────────────────\n\
         >\n\
         ────────────────────────────────────────\n\
         ? for shortcuts   auto · Gemini Neon · high · 2 task(s) · /tasks\n"
            .into(),
    );
    let count_det = detect_pane(&count_pane, &cfg, now).expect("agy detected");
    assert!(
        count_det.state.is_working(),
        "expected Working for active task count footer, got {:?}",
        count_det.state
    );

    // 4. Idle agy with '? for shortcuts' stays Idle even if prose right above mentions spinners or 'running...'.
    let mut idle_pane = base_pane("agy");
    idle_pane.captured_ansi = Some(
        "Fixed spinner ⣻ detection and running... status heuristics.\n\
         ────────────────────────────────────────\n\
         >\n\
         ────────────────────────────────────────\n\
         ? for shortcuts          auto · Gemini Neon · high\n"
            .into(),
    );
    let idle_det = detect_pane(&idle_pane, &cfg, now).expect("agy detected");
    assert!(
        idle_det.state.is_idle(),
        "expected Idle for idle agy with prose keywords, got {:?}",
        idle_det.state
    );
}

#[test]
fn agy_command_permission_dialog_overrides_working_hook_and_heuristic_cancel_footer() {
    let cfg = Config::default();
    let now = Utc::now();

    let permission_screen = "\
Command
────────────────────────────────────────────────────────────────────────
Requesting permission for:
  .venv/bin/python -m pytest -q tests/test_example.py --tb=short

Run this command?
> 1. Yes, run command
  2. Yes, and always allow in this conversation for commands that start with
     '.venv/bin/python -m pytest -q tests/test_example.py --tb=short'
  3. Yes, and always allow for commands that start with '.venv/bin/python -m pytest -q
     tests/test_example.py --tb=short' (Persist to settings.json)
  4. No, cancel

↑/↓ Navigate · tab Amend · ctrl+g edit/expand command
esc to cancel
                                              accept-edits · Gemini Neon · high
";

    // 1. With active PreInvocation `@atm_state=working` hook installed ([HOOK]).
    let mut hooked = base_pane("agy");
    hooked.hook_agent = Some("agy".into());
    hooked.hook_state = Some("working".into());
    hooked.hook_ts = Some(now.timestamp());
    hooked.hook_detail = Some("invocation started".into());
    hooked.captured_ansi = Some(permission_screen.into());

    let hooked_det = detect_pane(&hooked, &cfg, now).expect("agy detected");
    assert_eq!(hooked_det.agent, AgentKind::Agy);
    assert!(
        matches!(
            &hooked_det.state,
            AgentState::Waiting {
                kind: WaitKind::Permission,
                detail: Some(d),
            } if d.contains("pytest -q tests/test_example.py")
        ),
        "expected Waiting(Permission) overriding working hook, got {:?}",
        hooked_det.state
    );

    // 2. Without hooks ([HEUR]) — must not fall through to `esc to cancel` Working.
    let mut unhooked = base_pane("agy");
    unhooked.captured_ansi = Some(permission_screen.into());
    let unhooked_det = detect_pane(&unhooked, &cfg, now).expect("agy detected");
    assert!(
        matches!(
            &unhooked_det.state,
            AgentState::Waiting {
                kind: WaitKind::Permission,
                ..
            }
        ),
        "expected Waiting(Permission) in heuristic mode, got {:?}",
        unhooked_det.state
    );

    // 3. Interactive choice prompt (`↑/↓ Navigate`) with active working hook -> Waiting(Question).
    let mut question = base_pane("agy");
    question.hook_agent = Some("agy".into());
    question.hook_state = Some("working".into());
    question.hook_ts = Some(now.timestamp());
    question.captured_ansi = Some(
        "Which deployment target?\n\
         > 1. staging\n\
           2. production\n\
         ↑/↓ Navigate · Enter Select\n\
         esc to cancel\n"
            .into(),
    );
    let q_det = detect_pane(&question, &cfg, now).expect("agy question detected");
    assert!(
        matches!(
            &q_det.state,
            AgentState::Waiting {
                kind: WaitKind::Question,
                ..
            }
        ),
        "expected Waiting(Question), got {:?}",
        q_det.state
    );

    // 4. Idle agy pane mentioning permission wording in prose above `>` stays Idle.
    let mut idle = base_pane("agy");
    idle.captured_ansi = Some(
        "Fixed detection for 'Requesting permission for:' and 'Run this command?'.\n\
         ────────────────────────────────────────\n\
         >\n\
         ────────────────────────────────────────\n\
         ? for shortcuts          auto · Gemini Neon · high\n"
            .into(),
    );
    let idle_det = detect_pane(&idle, &cfg, now).expect("idle agy detected");
    assert!(
        idle_det.state.is_idle(),
        "expected Idle when ? for shortcuts is shown, got {:?}",
        idle_det.state
    );
}

#[test]
fn osc94_accepts_tmux_3_8_named_progress_bar_states() {
    let cfg = Config::default();
    let now = Utc::now();

    for (raw, check) in [
        ("normal", "working"),
        ("error", "error"),
        ("indeterminate", "working"),
        ("paused", "waiting"),
    ] {
        let mut pane = base_pane("codex");
        pane.pane_pb_state = Some(raw.to_string());
        let det = detect_pane(&pane, &cfg, now).expect("detected");
        assert_eq!(det.source, DetectionSource::Osc94);
        assert_eq!(det.state.label(), check);
    }

    // "hidden" falls through to heuristics.
    let mut hidden = base_pane("codex");
    hidden.pane_pb_state = Some("hidden".to_string());
    hidden.captured_ansi = Some("› ".to_string());
    let det = detect_pane(&hidden, &cfg, now).expect("detected");
    assert_eq!(det.source, DetectionSource::Heuristic);
    assert!(det.state.is_idle());
}

#[test]
fn done_outcome_summary_extracts_tests_files_and_final_line() {
    use atm::detector::extract_done_outcome_summary;

    // 1. Both diff stat and cargo test summary combine cleanly.
    let lines: Vec<String> = [
        "Updated authentication middleware.",
        " 4 files changed, 120 insertions(+), 15 deletions(-)",
        "test result: ok. 57 passed; 0 failed; 0 ignored",
        "────────────────────────────────────────",
        "❯ ",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(
        extract_done_outcome_summary(&lines).as_deref(),
        Some("4 files (+120/-15), 57 passed")
    );

    // 2. Pytest failure summary.
    let pytest_lines: Vec<String> = [
        "=== short test summary info ===",
        "======== 13 passed, 2 failed in 4.12s ========",
        "❯ ",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(
        extract_done_outcome_summary(&pytest_lines).as_deref(),
        Some("13 passed, 2 failed")
    );

    // 3. Jest / Vitest summary.
    let jest_lines: Vec<String> = [
        "Test Files  3 passed (3)",
        "Tests       14 passed (14)",
        "› ",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(
        extract_done_outcome_summary(&jest_lines).as_deref(),
        Some("14 passed")
    );

    // 4. Final response sentence fallback ignoring chrome/footer/prompt lines.
    let prose_lines: Vec<String> = [
        "Checking configuration...",
        "Added rate limiting to the login endpoint and updated API docs.",
        "────────────────────────────────────────",
        "? for shortcuts   ctx 42%   $0.14",
        "❯ ",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(
        extract_done_outcome_summary(&prose_lines).as_deref(),
        Some("Added rate limiting to the login endpoint and updated API docs.")
    );

    // 5. Pure chrome returns None.
    let chrome_only: Vec<String> = ["────────────────────", "? for shortcuts", "❯ "]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(extract_done_outcome_summary(&chrome_only), None);
}

#[test]
fn done_detection_and_hysteresis_enrich_generic_detail_with_outcome_summary() {
    let cfg = Config::default();
    let t0 = Utc.with_ymd_and_hms(2026, 2, 1, 10, 0, 0).unwrap();

    // 1. Hook DONE with generic detail gets enriched from captured ANSI.
    let mut hooked = base_pane("claude");
    hooked.hook_state = Some("done".to_string());
    hooked.hook_detail = Some("turn complete".to_string());
    hooked.hook_ts = Some(t0.timestamp());
    hooked.captured_ansi = Some(
        " 2 files changed, 34 insertions(+), 4 deletions(-)\ntest result: ok. 12 passed; 0 failed\n❯ "
            .to_string(),
    );
    let det = detect_pane(&hooked, &cfg, t0).expect("hooked done");
    assert!(det.state.is_done());
    assert_eq!(det.state.detail(), Some("2 files (+34/-4), 12 passed"));

    // 2. Explicit non-generic hook detail is preserved untouched.
    let mut explicit = base_pane("claude");
    explicit.hook_state = Some("done".to_string());
    explicit.hook_detail = Some("Deployed release v2.4".to_string());
    explicit.hook_ts = Some(t0.timestamp());
    explicit.captured_ansi = Some("test result: ok. 5 passed; 0 failed\n❯ ".to_string());
    let det2 = detect_pane(&explicit, &cfg, t0).expect("explicit done");
    assert_eq!(det2.state.detail(), Some("Deployed release v2.4"));

    // 3. Heuristic Working -> Idle hysteresis settles into Done with extracted summary.
    let mut tracker = StateTracker::new(2000);
    let mut working = base_pane("claude");
    working.captured_ansi = Some("⠋ Running cargo test...\nEsc to interrupt".to_string());
    let d_work = detect_pane(&working, &cfg, t0).expect("working");
    let p0 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![working.clone()],
        unmanaged_agents: vec![],
        probed_at: t0,
    };
    tracker.update_host(&p0, vec![(working, d_work)]);

    let mut settled = base_pane("claude");
    settled.captured_ansi =
        Some("Refactored parser cleanly.\ntest result: ok. 28 passed; 0 failed\n❯ ".to_string());
    let t1 = t0 + Duration::milliseconds(500);
    let d_idle1 = detect_pane(&settled, &cfg, t1).expect("idle 1");
    let p1 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![settled.clone()],
        unmanaged_agents: vec![],
        probed_at: t1,
    };
    tracker.update_host(&p1, vec![(settled.clone(), d_idle1)]);

    let t2 = t1 + Duration::milliseconds(2500);
    let d_idle2 = detect_pane(&settled, &cfg, t2).expect("idle 2");
    let p2 = HostProbeResult {
        host: "local".into(),
        tmux_version: None,
        panes: vec![settled.clone()],
        unmanaged_agents: vec![],
        probed_at: t2,
    };
    let events = tracker.update_host(&p2, vec![(settled, d_idle2)]);
    assert!(events.iter().any(|e| matches!(
        e,
        StateEvent::BecameDone {
            detail: Some(d),
            ..
        } if d == "28 passed"
    )));
    let tracked = tracker.get(&PaneKey::new("local", "%1")).expect("tracked");
    assert!(tracked.state.is_done());
    assert_eq!(tracked.state.detail(), Some("28 passed"));
}

#[test]
fn detects_gemini_aider_and_amazonq_across_all_states_and_tokens() {
    let cfg = Config::default();
    let t0 = Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap();

    // 1. Gemini CLI (node wrapper + direct binary)
    let mut gemini = base_pane("node");
    gemini.child_commands =
        vec!["node /usr/local/lib/node_modules/@google/gemini-cli/dist/index.js".into()];
    gemini.captured_ansi = Some("⠋ Thinking...\nEsc to cancel".into());
    let d = detect_pane(&gemini, &cfg, t0).expect("gemini working");
    assert_eq!(d.agent, AgentKind::Gemini);
    assert!(d.state.is_working());

    gemini.captured_ansi =
        Some("Allow execution of: run_shell_command?\n1. Yes, allow once".into());
    let d = detect_pane(&gemini, &cfg, t0).expect("gemini waiting permission");
    assert!(matches!(
        d.state,
        AgentState::Waiting {
            kind: WaitKind::Permission,
            ..
        }
    ));

    gemini.captured_ansi = Some("Set GEMINI_API_KEY or Login with Google".into());
    let d = detect_pane(&gemini, &cfg, t0).expect("gemini waiting auth");
    assert!(matches!(
        d.state,
        AgentState::Waiting {
            kind: WaitKind::Auth,
            ..
        }
    ));

    gemini.captured_ansi = Some("Gemini API error: RESOURCE_EXHAUSTED (429)".into());
    let d = detect_pane(&gemini, &cfg, t0).expect("gemini error");
    assert!(d.state.is_error());

    gemini.captured_ansi = Some("Updated README.\n✦ Type your message or @path/to/file\n> ".into());
    let d = detect_pane(&gemini, &cfg, t0).expect("gemini idle");
    assert!(d.state.is_idle());

    // 2. Aider (python wrapper + token footer)
    let mut aider = base_pane("python3");
    aider.child_commands = vec!["python3 -m aider --model sonnet".into()];
    aider.captured_ansi = Some("⠙ Waiting for claude-3-7-sonnet...\nCtrl-C to interrupt".into());
    let d = detect_pane(&aider, &cfg, t0).expect("aider working");
    assert_eq!(d.agent, AgentKind::Aider);
    assert!(d.state.is_working());

    aider.captured_ansi = Some("Run shell command? (Y)es/(N)o [Yes]:".into());
    let d = detect_pane(&aider, &cfg, t0).expect("aider waiting");
    assert!(matches!(
        d.state,
        AgentState::Waiting {
            kind: WaitKind::Permission,
            ..
        }
    ));

    aider.captured_ansi = Some("litellm.RateLimitError: quota exceeded".into());
    let d = detect_pane(&aider, &cfg, t0).expect("aider error");
    assert!(d.state.is_error());

    aider.captured_ansi =
        Some("Tokens: 4.2k sent, 1.1k received. Cost: $0.03 message\ncode> ".into());
    let d = detect_pane(&aider, &cfg, t0).expect("aider idle");
    assert!(d.state.is_idle());
    let tokens = d.tokens.expect("aider footer tokens parsed");
    assert_eq!(tokens.input_tokens, Some(4_200));
    assert_eq!(tokens.output_tokens, Some(1_100));

    // 3. Amazon Q Developer CLI (`q chat`)
    let mut amazonq = base_pane("q");
    amazonq.child_commands = vec!["q chat".into()];
    amazonq.captured_ansi = Some("⠹ Thinking...\nCtrl+C to cancel".into());
    let d = detect_pane(&amazonq, &cfg, t0).expect("amazonq working");
    assert_eq!(d.agent, AgentKind::AmazonQ);
    assert!(d.state.is_working());

    amazonq.captured_ansi = Some("Allow this action? [y/n/t]:".into());
    let d = detect_pane(&amazonq, &cfg, t0).expect("amazonq waiting");
    assert!(matches!(
        d.state,
        AgentState::Waiting {
            kind: WaitKind::Permission,
            ..
        }
    ));

    amazonq.captured_ansi = Some("ThrottlingException: rate limit exceeded".into());
    let d = detect_pane(&amazonq, &cfg, t0).expect("amazonq error");
    assert!(d.state.is_error());

    amazonq.captured_ansi = Some("Done updating stack.\n> ".into());
    let d = detect_pane(&amazonq, &cfg, t0).expect("amazonq idle");
    assert!(d.state.is_idle());

    // 4. Verify Done transition via StateTracker hysteresis for Gemini CLI.
    let mut tracker = StateTracker::new(1000);
    let mut g_work = base_pane("gemini");
    g_work.captured_ansi = Some("⠋ Thinking...\nEsc to cancel".into());
    let dw = detect_pane(&g_work, &cfg, t0).expect("g_work");
    tracker.update_host(
        &HostProbeResult {
            host: "local".into(),
            tmux_version: None,
            panes: vec![g_work.clone()],
            unmanaged_agents: vec![],
            probed_at: t0,
        },
        vec![(g_work, dw)],
    );

    let mut g_idle = base_pane("gemini");
    g_idle.captured_ansi = Some("test result: ok. 9 passed; 0 failed\n> ".into());
    let t1 = t0 + Duration::milliseconds(200);
    let di1 = detect_pane(&g_idle, &cfg, t1).expect("g_idle 1");
    tracker.update_host(
        &HostProbeResult {
            host: "local".into(),
            tmux_version: None,
            panes: vec![g_idle.clone()],
            unmanaged_agents: vec![],
            probed_at: t1,
        },
        vec![(g_idle.clone(), di1)],
    );
    let t2 = t1 + Duration::milliseconds(1500);
    let di2 = detect_pane(&g_idle, &cfg, t2).expect("g_idle 2");
    let events = tracker.update_host(
        &HostProbeResult {
            host: "local".into(),
            tmux_version: None,
            panes: vec![g_idle.clone()],
            unmanaged_agents: vec![],
            probed_at: t2,
        },
        vec![(g_idle, di2)],
    );
    assert!(events.iter().any(|e| matches!(
        e,
        StateEvent::BecameDone {
            agent: AgentKind::Gemini,
            ..
        }
    )));

    // 5. Launch specs register all 3 new built-in plugins.
    let specs = atm::agents::registered_launch_specs();
    assert!(specs.iter().any(|(k, _)| *k == AgentKind::Gemini));
    assert!(specs.iter().any(|(k, _)| *k == AgentKind::Aider));
    assert!(specs.iter().any(|(k, _)| *k == AgentKind::AmazonQ));
}
