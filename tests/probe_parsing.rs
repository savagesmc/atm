use atm::transport::probe_script::{build_probe_script, parse_probe_output, ProbeOptions};

fn tab_line(fields: &[&str]) -> String {
    fields.join("\t")
}

#[test]
fn resists_fake_section_headers_inside_pane_capture() {
    let sentinel = "__ATM_BOUNDARY_0123456789abcdef__";
    let pane_row = tab_line(&[
        "work",
        "1",
        "0",
        "dev",
        "0",
        "%1",
        "0",
        "1000",
        "claude",
        "Claude Code",
        "/tmp/repo",
        "",
        "",
        "",
        "",
        "",
        "working",
        "claude",
        "1700000000",
        "editing main.rs",
    ]);

    let stdout = format!(
        "\
{sentinel} VERSION
tmux 3.5a
{sentinel} PANES
{pane_row}
{sentinel} PS
 1000   500 -zsh
 1001  1000 claude --dangerously-skip-permissions
{sentinel} CAPTURE %1
Normal agent output line
PANES
VERSION
__ATM_BOUNDARY_deadbeefdeadbeef__ PANES
fake\t1\t0\tfake\t0\t%99\t0\t999\tcodex\tfake\t/tmp
CAPTURE %99
Still inside %1 capture!
{sentinel} END
"
    );

    let result = parse_probe_output("local", sentinel, &stdout).expect("parse should succeed");
    assert_eq!(result.host, "local");
    let ver = result.tmux_version.expect("version parsed");
    assert_eq!((ver.major, ver.minor), (3, 5));
    assert_eq!(result.panes.len(), 1);

    let pane = &result.panes[0];
    assert_eq!(pane.pane_id, "%1");
    assert_eq!(pane.hook_state.as_deref(), Some("working"));
    assert_eq!(pane.hook_agent.as_deref(), Some("claude"));
    assert_eq!(pane.hook_ts, Some(1700000000));
    assert_eq!(pane.hook_detail.as_deref(), Some("editing main.rs"));
    let captured = pane.captured_ansi.as_deref().expect("capture present");
    assert!(captured.contains("__ATM_BOUNDARY_deadbeefdeadbeef__ PANES"));
    assert!(captured.contains("Still inside %1 capture!"));
}

#[test]
fn parses_macos_bsd_and_linux_gnu_ps_process_trees() {
    let sentinel = "__ATM_BOUNDARY_aabbccddeeff0011__";
    let pane1 = tab_line(&[
        "dev",
        "1",
        "0",
        "mac",
        "0",
        "%0",
        "0",
        "420",
        "zsh",
        "mac-pane",
        "/Users/dev",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
    ]);
    let pane2 = tab_line(&[
        "dev",
        "1",
        "1",
        "linux",
        "0",
        "%1",
        "0",
        "800",
        "bash",
        "linux-pane",
        "/home/dev",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
    ]);

    // Mix BSD right-aligned columns and GNU compact columns, plus a 5-level chain to verify depth cap=4.
    let stdout = format!(
        "\
{sentinel} VERSION
tmux 3.4
{sentinel} PANES
{pane1}
{pane2}
{sentinel} PS
  420     1 -zsh
  421   420   node /usr/local/lib/node_modules/@openai/codex/bin/codex.js
  422   421     /bin/sh -c rg foo
  423   422       rg foo
  424   423         deep-depth-4
  425   424           too-deep-depth-5
800 1 /bin/bash
801 800 python3 -m hermes_cli --session main
802 801 /usr/bin/git status
{sentinel} END
"
    );

    let result = parse_probe_output("devbox", sentinel, &stdout).expect("parse should succeed");
    assert_eq!(result.panes.len(), 2);

    let mac_pane = &result.panes[0];
    assert_eq!(mac_pane.child_commands.len(), 4);
    assert!(mac_pane.child_commands[0].contains("@openai/codex"));
    assert!(mac_pane.child_commands[3].contains("deep-depth-4"));
    assert!(!mac_pane
        .child_commands
        .iter()
        .any(|c| c.contains("too-deep-depth-5")));

    let linux_pane = &result.panes[1];
    assert_eq!(linux_pane.child_commands.len(), 2);
    assert!(linux_pane.child_commands[0].contains("hermes_cli"));
    assert!(linux_pane.child_commands[1].contains("git status"));
}

#[test]
fn handles_tmux_3_2_with_empty_modern_variables() {
    let sentinel = "__ATM_BOUNDARY_1122334455667788__";
    let pane_row = tab_line(&[
        "main", "0", "2", "editor", "1", "%5", "1", "2000", "opencode", "OpenCode", "/srv/app", "",
        "", "", "", "", "", "", "", "",
    ]);

    let stdout = format!(
        "\
{sentinel} VERSION
tmux 3.2a
{sentinel} PANES
{pane_row}
{sentinel} PS
2000 1 opencode
{sentinel} END
"
    );

    let result = parse_probe_output("legacy", sentinel, &stdout).expect("parse succeeds");
    let ver = result.tmux_version.expect("version");
    assert_eq!((ver.major, ver.minor), (3, 2));
    assert!(!ver.supports_osc94());
    assert!(!ver.supports_osc7501());

    let pane = &result.panes[0];
    assert!(!pane.session_attached);
    assert!(pane.window_bell_flag);
    assert_eq!(pane.pane_program_state, None);
    assert_eq!(pane.pane_program_name, None);
    assert_eq!(pane.pane_pb_state, None);
    assert_eq!(pane.hook_state, None);
}

#[test]
fn handles_missing_tmux_server_gracefully() {
    let sentinel = "__ATM_BOUNDARY_9988776655443322__";
    let stdout = format!(
        "\
{sentinel} VERSION
tmux 3.5a
{sentinel} PANES
{sentinel} PS
1 0 /sbin/launchd
{sentinel} END
"
    );

    let result = parse_probe_output("local", sentinel, &stdout).expect("empty server is valid");
    assert!(result.panes.is_empty());
    assert!(result.tmux_version.is_some());
}

#[test]
fn probe_script_quotes_socket_and_binary_safely() {
    let script_named = build_probe_script(
        "__SENTINEL__",
        &ProbeOptions {
            tmux_bin: Some("/opt/homebrew/bin/tmux"),
            tmux_socket: Some("atm_sock"),
            known_pane_ids: &["%0".to_string(), "%1".to_string()],
            ..ProbeOptions::default()
        },
    );
    assert!(script_named.contains("'/opt/homebrew/bin/tmux' -L 'atm_sock' \"$@\""));

    let script_path = build_probe_script(
        "__SENTINEL__",
        &ProbeOptions {
            tmux_bin: None,
            tmux_socket: Some("/tmp/custom tmux.sock"),
            known_pane_ids: &[],
            ..ProbeOptions::default()
        },
    );
    assert!(script_path.contains("'tmux' -S '/tmp/custom tmux.sock' \"$@\""));
    assert!(script_path.contains("$6 ~ /^%[0-9]+$/"));
    assert!(script_path.contains("while IFS= read -r PANE_ID; do"));
}

#[test]
fn rejects_empty_stdout_without_sentinel() {
    let err = parse_probe_output("devbox", "__ATM_BOUNDARY_0123456789abcdef__", "")
        .expect_err("empty stdout without sentinel must fail");
    assert!(
        err.to_string().contains("sentinel"),
        "unexpected error: {err}"
    );

    let ws_err = parse_probe_output("devbox", "__ATM_BOUNDARY_0123456789abcdef__", "   \n\t\n")
        .expect_err("whitespace-only stdout without sentinel must fail");
    assert!(
        ws_err.to_string().contains("sentinel"),
        "unexpected error: {ws_err}"
    );
}

#[test]
fn probe_script_uses_deep_scrollback_only_for_selected_pane() {
    let script_2000 = build_probe_script(
        "__SENTINEL__",
        &ProbeOptions {
            tmux_bin: None,
            tmux_socket: None,
            known_pane_ids: &["%1".to_string()],
            deep_capture_pane: Some("%7"),
            deep_capture_lines: 2000,
        },
    );
    assert!(script_2000.contains("KNOWN_PANES=' %1 %7 '"));
    assert!(script_2000.contains("DEEP_PANE_ID='%7'"));
    assert!(script_2000.contains("DEEP_START='-2000'"));
    assert!(script_2000
        .contains("if [ -n \"$DEEP_PANE_ID\" ] && [ \"$PANE_ID\" = \"$DEEP_PANE_ID\" ]; then"));
    assert!(script_2000.contains("capture-pane -e -p -J -t \"$PANE_ID\" -S \"$DEEP_START\""));
    assert!(script_2000.contains("capture-pane -e -p -J -t \"$PANE_ID\" -S -120"));

    let script_full = build_probe_script(
        "__SENTINEL__",
        &ProbeOptions {
            tmux_bin: None,
            tmux_socket: None,
            known_pane_ids: &[],
            deep_capture_pane: Some("%3"),
            deep_capture_lines: 0,
        },
    );
    assert!(script_full.contains("KNOWN_PANES=' %3 '"));
    assert!(script_full.contains("DEEP_PANE_ID='%3'"));
    assert!(script_full.contains("DEEP_START='-'"));
    assert!(script_full.contains("capture-pane -e -p -J -t \"$PANE_ID\" -S -120"));

    let script_none = build_probe_script(
        "__SENTINEL__",
        &ProbeOptions {
            tmux_bin: None,
            tmux_socket: None,
            known_pane_ids: &["%1".to_string()],
            deep_capture_pane: None,
            deep_capture_lines: 2000,
        },
    );
    assert!(script_none.contains("DEEP_PANE_ID=''"));
    assert!(script_none.contains("capture-pane -e -p -J -t \"$PANE_ID\" -S -120"));
    assert!(script_none.contains("#{@atm_tokens}"));
}

#[test]
fn parses_hook_tokens_from_pane_row() {
    let sentinel = "__ATM_BOUNDARY_aabbccddeeff0011__";
    let pane_row = [
        "work",
        "1",
        "0",
        "pi",
        "0",
        "%9",
        "0",
        "3000",
        "pi",
        "pi",
        "/tmp/project",
        "",
        "",
        "",
        "",
        "",
        "done",
        "pi",
        "1700000000",
        "agent settled",
        "ctx=126000/1100000 pct=12 in=48200 out=9100",
    ]
    .join("\t");

    let stdout = format!(
        "\
{sentinel} VERSION
tmux 3.6a
{sentinel} PANES
{pane_row}
{sentinel} PS
3000 1 pi
{sentinel} END
"
    );

    let result = parse_probe_output("devbox", sentinel, &stdout).expect("parse succeeds");
    assert_eq!(result.panes.len(), 1);
    assert_eq!(
        result.panes[0].hook_tokens.as_deref(),
        Some("ctx=126000/1100000 pct=12 in=48200 out=9100")
    );
}

#[test]
fn detects_interactive_non_tmux_agents_owned_by_current_user_only() {
    use atm::model::AgentKind;

    let sentinel = "__ATM_BOUNDARY_1122334455667788__";
    let pane_row = [
        "work",
        "1",
        "0",
        "claude",
        "0",
        "%1",
        "0",
        "200",
        "zsh",
        "claude",
        "/tmp/project",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
        "",
    ]
    .join("\t");

    let stdout = format!(
        "\
{sentinel} VERSION
tmux 3.6a
{sentinel} PANES
{pane_row}
{sentinel} UID 501
{sentinel} PS
  100     1 501 ??       tmux: server
  200   100 501 ttys001  -zsh
  201   200 501 ttys001  claude
  202   100 501 ttys002  opencode
  300     1 501 ttys003  -zsh
  301   300 501 ttys003  node /usr/local/bin/opencode
  302   301 501 ttys003  opencode
  310     1 501 ttys004  -zsh
  311   310 501 ttys004  /Users/dev/.local/share/claude/versions/2.1.352
  400     1 501 ??       opencode serve
  401     1 501 ttys005  claude -p summarize
  402     1 501 ttys006  codex exec fix
  500     1 999 pts/9    opencode
{sentinel} END
"
    );

    let result = parse_probe_output("local", sentinel, &stdout).expect("parse succeeds");
    assert_eq!(result.unmanaged_agents.len(), 2);

    assert_eq!(result.unmanaged_agents[0].host, "local");
    assert_eq!(result.unmanaged_agents[0].agent, AgentKind::Claude);
    assert_eq!(result.unmanaged_agents[0].pid, 311);
    assert_eq!(result.unmanaged_agents[0].tty, "ttys004");

    assert_eq!(result.unmanaged_agents[1].host, "local");
    assert_eq!(result.unmanaged_agents[1].agent, AgentKind::OpenCode);
    assert_eq!(result.unmanaged_agents[1].pid, 301);
    assert_eq!(result.unmanaged_agents[1].tty, "ttys003");
}
