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
    assert_eq!(pane.custom_name, None);
    let captured = pane.captured_ansi.as_deref().expect("capture present");
    assert!(captured.contains("__ATM_BOUNDARY_deadbeefdeadbeef__ PANES"));
    assert!(captured.contains("Still inside %1 capture!"));
}

#[test]
fn parses_custom_atm_name_from_pane_row() {
    let sentinel = "__ATM_NAME_TEST__";
    let pane_row = tab_line(&[
        "work",
        "1",
        "0",
        "API Refactor",
        "0",
        "%4",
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
        "",
        "",
        "",
        "",
        "",
        "0",
        "120",
        "40",
        "1",
        "API Refactor",
    ]);
    let stdout = format!(
        "{sentinel} VERSION\ntmux 3.5a\n{sentinel} PANES\n{pane_row}\n{sentinel} PS\n{sentinel} END\n"
    );
    let result = parse_probe_output("local", sentinel, &stdout).expect("parse custom name");
    assert_eq!(result.panes.len(), 1);
    assert_eq!(result.panes[0].custom_name.as_deref(), Some("API Refactor"));
    assert!(result.panes[0].atm_launched);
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
    assert!(script_path.contains("run_tmux -u list-panes -a -F \"$FMT\""));
    assert!(script_path.contains("run_tmux -u capture-pane -e -p -J"));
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
            ..ProbeOptions::default()
        },
    );
    assert!(script_2000.contains("KNOWN_PANES=' %1 %7 '"));
    assert!(script_2000.contains("DEEP_PANE_ID='%7'"));
    assert!(script_2000.contains("DEEP_START='-2000'"));
    assert!(script_2000.contains(
        "if [ -n \"$ALL_DEEP_PANES\" ] && case \"$ALL_DEEP_PANES\" in *\" $PANE_ID \"*) true ;; *) false ;; esac; then"
    ));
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
            ..ProbeOptions::default()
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
            ..ProbeOptions::default()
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

#[cfg(unix)]
#[test]
fn probe_script_reads_opencode_sqlite_db_readonly_and_parses_section() {
    use std::fs;
    use std::io::Write;
    use std::process::{Command, Stdio};
    use tempfile::TempDir;

    let temp = TempDir::new().expect("tempdir");
    let xdg_data = temp.path().join("xdg_data");
    let oc_dir = xdg_data.join("opencode");
    fs::create_dir_all(&oc_dir).expect("mkdir opencode");
    let db_path = oc_dir.join("opencode.db");
    let main_db_path = oc_dir.join("opencode-main.db");
    let repo_dir = "/tmp/demo-opencode-repo";

    // Seed an older opencode.db AND a newer channel opencode-main.db matching OpenCode's schema.
    let seed_py = r#"
import json, sqlite3, sys
old_db, main_db, repo = sys.argv[1], sys.argv[2], sys.argv[3]
schema = """
CREATE TABLE session (
    id TEXT PRIMARY KEY,
    parent_id TEXT,
    directory TEXT NOT NULL,
    time_updated INTEGER NOT NULL,
    tokens_input INTEGER DEFAULT 0 NOT NULL,
    tokens_output INTEGER DEFAULT 0 NOT NULL,
    tokens_cache_read INTEGER DEFAULT 0 NOT NULL
);
CREATE TABLE message (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    time_created INTEGER NOT NULL,
    data TEXT NOT NULL
);
"""
con_old = sqlite3.connect(old_db)
con_old.executescript(schema)
con_old.execute("INSERT INTO session VALUES ('ses_old', NULL, ?, 1000, 100, 10, 50)", (repo,))
con_old.commit()
con_old.close()

con = sqlite3.connect(main_db)
con.executescript(schema)
# Newer top-level session in channel DB (expected winner across both DBs)
con.execute("INSERT INTO session VALUES ('ses_new', NULL, ?, 2000, 1843296, 38289, 21876203)", (repo,))
# Even newer subagent session (parent_id IS NOT NULL -> must be ignored)
con.execute("INSERT INTO session VALUES ('ses_sub', 'ses_new', ?, 3000, 999, 99, 99)", (repo,))
msg_data = json.dumps({
    "role": "assistant",
    "tokens": {"total": 204826, "input": 5530, "output": 155, "reasoning": 0, "cache": {"write": 0, "read": 199141}}
})
con.execute("INSERT INTO message VALUES ('msg_1', 'ses_new', 2001, ?)", (msg_data,))
con.commit()
con.close()
"#;
    let seed_status = Command::new("python3")
        .arg("-c")
        .arg(seed_py)
        .arg(&db_path)
        .arg(&main_db_path)
        .arg(repo_dir)
        .status()
        .expect("run python3 seed");
    assert!(seed_status.success(), "failed to seed opencode.db");

    // Stub tmux returning one OpenCode pane in `repo_dir`.
    let fake_bin = temp.path().join("bin");
    fs::create_dir_all(&fake_bin).expect("mkdir fake bin");
    let fake_tmux = fake_bin.join("tmux");
    let pane_row = format!(
        "proj\t1\t0\topencode\t0\t%5\t0\t999\topencode\topencode\t{repo_dir}\t\t\t\t\t\t\t\t\t\t"
    );
    fs::write(
        &fake_tmux,
        format!(
            "#!/bin/sh\n[ \"$1\" = \"-u\" ] && shift\ncase \"$1\" in\n  -V) echo 'tmux 3.6a' ;;\n  list-panes) printf '%s\\n' '{pane_row}' ;;\n  capture-pane) printf '❯ \\n' ;;\nesac\n"
        ),
    )
    .expect("write fake tmux");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755))
            .expect("chmod fake tmux");
    }

    let sentinel = "__ATM_BOUNDARY_ocdb1234__";
    let script = build_probe_script(
        sentinel,
        &ProbeOptions {
            tmux_bin: Some(fake_tmux.to_str().expect("tmux path")),
            ..ProbeOptions::default()
        },
    );

    let mut child = Command::new("sh")
        .arg("-s")
        .env("XDG_DATA_HOME", &xdg_data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn probe sh");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write probe script");
    let out = child.wait_with_output().expect("wait probe sh");
    assert!(
        out.status.success(),
        "probe script failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout = String::from_utf8(out.stdout).expect("utf-8 stdout");
    let parsed = parse_probe_output("devbox", sentinel, &stdout).expect("parse probe output");
    assert_eq!(parsed.panes.len(), 1);
    let oc_meta = parsed.panes[0]
        .metadata_for(&atm::model::AgentKind::OpenCode)
        .expect("opencode metadata");
    assert_eq!(
        oc_meta.tokens.as_deref(),
        Some("ctx=204826 in=1843296 out=38289 cache=21876203")
    );
}

#[cfg(unix)]
#[test]
fn probe_script_collects_readonly_claude_and_hermes_agent_metadata() {
    use std::fs;
    use std::io::Write;
    use std::process::{Command, Stdio};
    use tempfile::TempDir;

    let temp = TempDir::new().expect("tempdir");
    let fake_home = temp.path().join("home");
    let claude_repo = "/tmp/demo_claude_repo";
    let hermes_repo = "/tmp/demo_hermes_repo";

    // 1. Seed Claude sessions/<pid>.json mapped to exact tmux pane %2 + two JSONL transcripts
    // (making the non-matching transcript newer to prove exact %pane_id binding wins).
    let claude_sessions = fake_home.join(".claude/sessions");
    let claude_proj = fake_home.join(".claude/projects/-tmp-demo-claude-repo");
    fs::create_dir_all(&claude_sessions).expect("mkdir claude sessions");
    fs::create_dir_all(&claude_proj).expect("mkdir claude proj");
    fs::write(
        claude_sessions.join("942001.json"),
        format!(
            "{{\"pid\":942001,\"sessionId\":\"ses-exact\",\"cwd\":\"{claude_repo}\",\"tmux\":\"work:@0.%2\",\"status\":\"idle\",\"name\":\"Auth refactor\",\"updatedAt\":9000}}"
        ),
    )
    .expect("write session json");
    fs::write(
        claude_proj.join("ses-exact.jsonl"),
        concat!(
            "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"Audit auth\"}}\n",
            "{\"type\":\"assistant\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":10,\"cache_creation_input_tokens\":1000,\"cache_read_input_tokens\":2000,\"output_tokens\":50},\"content\":[{\"type\":\"text\",\"text\":\"Streaming...\"}]}}\n",
            "{\"type\":\"assistant\",\"message\":{\"id\":\"msg_1\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":10,\"cache_creation_input_tokens\":1000,\"cache_read_input_tokens\":2000,\"output_tokens\":150},\"content\":[{\"type\":\"text\",\"text\":\"Audit complete.\"}]}}\n",
            "{\"type\":\"assistant\",\"message\":{\"id\":\"msg_2\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":5,\"cache_creation_input_tokens\":500,\"cache_read_input_tokens\":3000,\"output_tokens\":80},\"content\":[{\"type\":\"text\",\"text\":\"All green.\"}]}}\n"
        ),
    )
    .expect("write exact claude jsonl");
    fs::write(
        claude_proj.join("ses-other-newer.jsonl"),
        "{\"type\":\"assistant\",\"message\":{\"id\":\"msg_other\",\"model\":\"claude-sonnet\",\"usage\":{\"input_tokens\":99999,\"output_tokens\":99999},\"content\":[{\"type\":\"text\",\"text\":\"Wrong session.\"}]}}\n",
    )
    .expect("write newer decoy claude jsonl");

    // 2. Seed Hermes state.db with an ended session and an active session for hermes_repo.
    let hermes_dir = fake_home.join(".hermes");
    fs::create_dir_all(&hermes_dir).expect("mkdir hermes");
    let hermes_db = hermes_dir.join("state.db");
    let seed_hermes = r#"
import json, sqlite3, sys
db, repo = sys.argv[1], sys.argv[2]
con = sqlite3.connect(db)
con.executescript("""
CREATE TABLE sessions (
  id TEXT PRIMARY KEY,
  cwd TEXT,
  model TEXT,
  title TEXT,
  started_at REAL,
  ended_at REAL,
  last_activity_at REAL,
  input_tokens INTEGER,
  output_tokens INTEGER,
  cache_read_tokens INTEGER,
  prompt_cache_clock TEXT
);
""")
con.execute(
  "INSERT INTO sessions VALUES ('h-old', ?, 'old-model', 'Old', 100.0, 200.0, 200.0, 999, 999, 0, NULL)",
  (repo,),
)
con.execute(
  "INSERT INTO sessions VALUES ('h-live', ?, 'qwen-ultra', 'Debug pipeline', 150.0, NULL, 180.0, 391602, 58207, 1119593, ?)",
  (repo, json.dumps({"read_tokens": 56101})),
)
con.commit()
con.close()
"#;
    assert!(Command::new("python3")
        .arg("-c")
        .arg(seed_hermes)
        .arg(&hermes_db)
        .arg(hermes_repo)
        .status()
        .expect("seed hermes")
        .success());

    let fake_bin = temp.path().join("bin_meta");
    fs::create_dir_all(&fake_bin).expect("mkdir bin");
    let fake_tmux = fake_bin.join("tmux");
    let claude_row = format!(
        "work\t1\t0\tclaude\t0\t%2\t0\t942001\t2.1.352\t✳ Auth refactor\t{claude_repo}\t\t\t\t\t\t\t\t\t\t\t1"
    );
    let hermes_row = format!(
        "work\t1\t1\thermes\t0\t%3\t0\t943001\thermes\tHermes\t{hermes_repo}\t\t\t\t\t\t\t\t\t\t\t0"
    );
    fs::write(
        &fake_tmux,
        format!(
            "#!/bin/sh\n[ \"$1\" = \"-u\" ] && shift\ncase \"$1\" in\n  -V) echo 'tmux 3.6a' ;;\n  list-panes) printf '%s\\n%s\\n' '{claude_row}' '{hermes_row}' ;;\n  capture-pane) printf 'live viewport\\n' ;;\nesac\n"
        ),
    )
    .expect("write fake tmux");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).expect("chmod tmux");
    }

    let sentinel = "__ATM_BOUNDARY_meta777__";
    let script = build_probe_script(
        sentinel,
        &ProbeOptions {
            tmux_bin: Some(fake_tmux.to_str().expect("tmux path")),
            deep_capture_pane: Some("%2"),
            deep_capture_lines: 2000,
            ..ProbeOptions::default()
        },
    );
    let mut child = Command::new("sh")
        .arg("-s")
        .env("HOME", &fake_home)
        .env("XDG_DATA_HOME", fake_home.join(".local/share"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sh");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write script");
    let out = child.wait_with_output().expect("wait sh");
    assert!(out.status.success());

    let parsed = parse_probe_output("local", sentinel, &String::from_utf8(out.stdout).unwrap())
        .expect("parse");
    assert_eq!(parsed.panes.len(), 2);

    // Claude pane %2 matched exact ses-exact (NOT the decoy newer jsonl), deduplicated msg_1!
    let cl_pane = parsed.panes.iter().find(|p| p.pane_id == "%2").unwrap();
    let cl_meta = cl_pane
        .metadata_for(&atm::model::AgentKind::Claude)
        .expect("claude metadata");
    assert_eq!(cl_meta.session_id.as_deref(), Some("ses-exact"));
    assert_eq!(cl_meta.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(cl_meta.session_status.as_deref(), Some("idle"));
    assert_eq!(cl_meta.title.as_deref(), Some("Auth refactor"));
    // msg_1 final: in=10+1000=1010, out=150, cache=2000; msg_2: in=5+500=505, out=80, cache=3000, ctx=3505
    assert_eq!(
        cl_meta.tokens.as_deref(),
        Some("ctx=3505 in=1515 out=230 cache=5000")
    );
    // Exact %2 history also selected ses-exact over decoy newer file.
    let cl_hist = cl_pane.history_text.as_deref().expect("claude history");
    assert!(cl_hist.contains("❯ Audit auth"), "got: {cl_hist}");
    assert!(cl_hist.contains("All green."), "got: {cl_hist}");
    assert!(!cl_hist.contains("Wrong session"), "got: {cl_hist}");

    // Hermes pane %3 matched active session h-live (preferring ended_at IS NULL over h-old).
    let h_pane = parsed.panes.iter().find(|p| p.pane_id == "%3").unwrap();
    let h_meta = h_pane
        .metadata_for(&atm::model::AgentKind::Hermes)
        .expect("hermes metadata");
    assert_eq!(h_meta.session_id.as_deref(), Some("h-live"));
    assert_eq!(h_meta.model.as_deref(), Some("qwen-ultra"));
    assert_eq!(h_meta.title.as_deref(), Some("Debug pipeline"));
    assert_eq!(
        h_meta.tokens.as_deref(),
        Some("ctx=56101 in=391602 out=58207 cache=1119593")
    );
}

#[cfg(unix)]
#[test]
fn probe_script_extracts_readonly_history_for_selected_alt_screen_panes() {
    use std::fs;
    use std::io::Write;
    use std::process::{Command, Stdio};
    use tempfile::TempDir;

    let temp = TempDir::new().expect("tempdir");
    let fake_home = temp.path().join("home");
    let xdg_data = fake_home.join(".local/share");
    let repo_dir = "/tmp/demo_alt_repo";

    // 1. Seed OpenCode DB with user + assistant + tool parts
    let oc_dir = xdg_data.join("opencode");
    fs::create_dir_all(&oc_dir).expect("mkdir opencode");
    let oc_db = oc_dir.join("opencode-main.db");
    let seed_oc = r#"
import json, sqlite3, sys
db, repo = sys.argv[1], sys.argv[2]
con = sqlite3.connect(db)
con.executescript("""
CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL, time_updated INTEGER NOT NULL, tokens_input INTEGER DEFAULT 0, tokens_output INTEGER DEFAULT 0, tokens_cache_read INTEGER DEFAULT 0);
CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, time_created INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT NOT NULL, session_id TEXT NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);
""")
con.execute("INSERT INTO session VALUES ('ses_oc1', NULL, ?, 2000, 1000, 200, 500)", (repo,))
con.execute("INSERT INTO message VALUES ('m1', 'ses_oc1', 100, ?)", (json.dumps({"role": "user"}),))
con.execute("INSERT INTO part VALUES ('p1', 'm1', 'ses_oc1', 100, 100, ?)", (json.dumps({"type": "text", "text": "Fix the build"}),))
con.execute("INSERT INTO message VALUES ('m2', 'ses_oc1', 101, ?)", (json.dumps({"role": "assistant"}),))
con.execute("INSERT INTO part VALUES ('p2', 'm2', 'ses_oc1', 101, 101, ?)", (json.dumps({"type": "tool", "tool": "read", "state": {"title": "src/main.rs"}}),))
con.execute("INSERT INTO part VALUES ('p3', 'm2', 'ses_oc1', 102, 102, ?)", (json.dumps({"type": "text", "text": "Build is fixed now."}),))
con.commit()
con.close()
"#;
    assert!(Command::new("python3")
        .arg("-c")
        .arg(seed_oc)
        .arg(&oc_db)
        .arg(repo_dir)
        .status()
        .expect("seed oc")
        .success());

    // 2. Seed Claude project JSONL
    let claude_proj = fake_home.join(".claude/projects/-tmp-demo-alt-repo");
    fs::create_dir_all(&claude_proj).expect("mkdir claude");
    fs::write(
        claude_proj.join("abc123.jsonl"),
        concat!(
            "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"Check tests\"}}\n",
            "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{\"command\":\"cargo test\"}},{\"type\":\"text\",\"text\":\"All Claude tests passed.\"}]}}\n"
        ),
    )
    .expect("write claude jsonl");

    // 3. Seed Pi session JSONL
    let pi_proj = fake_home.join(".pi/agent/sessions/--tmp-demo_alt_repo--");
    fs::create_dir_all(&pi_proj).expect("mkdir pi");
    fs::write(
        pi_proj.join("2026-session-pi1.jsonl"),
        concat!(
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Refactor parser\"}]}}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"toolCall\",\"name\":\"edit\",\"arguments\":{\"path\":\"src/lib.rs\"}},{\"type\":\"text\",\"text\":\"Parser refactored cleanly.\"}]}}\n"
        ),
    )
    .expect("write pi jsonl");

    // 4. Codex rollout JSONL under ~/.codex/sessions/2026/12/23/
    let codex_dir = fake_home.join(".codex/sessions/2026/12/23");
    fs::create_dir_all(&codex_dir).expect("mkdir codex sessions");
    fs::write(
        codex_dir.join("rollout-2026-12-23T09-00-00-cdx-1.jsonl"),
        format!(
            concat!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"cdx-1\",\"cwd\":\"{}\"}}}}\n",
                "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"<environment_context>hidden</environment_context>\"}}]}}}}\n",
                "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"Analyze stock tickers\"}}}}\n",
                "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"Analyze stock tickers\"}}]}}}}\n",
                "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call\",\"name\":\"exec_command\",\"arguments\":\"{{\\\"cmd\\\":\\\"python3 backtest.py\\\"}}\"}}}}\n",
                "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"exec_command_begin\",\"command\":[\"bash\",\"-lc\",\"python3 backtest.py\"]}}}}\n",
                "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"agent_message\",\"message\":\"Backtest finished with Sharpe 1.8.\"}}}}\n",
                "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"Backtest finished with Sharpe 1.8.\"}}]}}}}\n"
            ),
            repo_dir
        ),
    )
    .expect("write codex jsonl");

    let run_case = |pane_id: &str, cmd: &str, alt: &str| {
        let fake_bin = temp.path().join(format!("bin_{cmd}_{alt}"));
        fs::create_dir_all(&fake_bin).expect("mkdir bin");
        let fake_tmux = fake_bin.join("tmux");
        let pane_row = format!(
            "proj\t1\t0\t{cmd}\t0\t{pane_id}\t0\t999\t{cmd}\t{cmd}\t{repo_dir}\t\t\t\t\t\t\t\t\t\t\t{alt}"
        );
        fs::write(
            &fake_tmux,
            format!(
                "#!/bin/sh\n[ \"$1\" = \"-u\" ] && shift\ncase \"$1\" in\n  -V) echo 'tmux 3.6a' ;;\n  list-panes) printf '%s\\n' '{pane_row}' ;;\n  capture-pane) printf 'args:%s\\nlive viewport line\\n' \"$*\" ;;\nesac\n"
            ),
        )
        .expect("write tmux");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).expect("chmod tmux");
        }

        let sentinel = "__ATM_BOUNDARY_hist9999__";
        let script = build_probe_script(
            sentinel,
            &ProbeOptions {
                tmux_bin: Some(fake_tmux.to_str().expect("tmux path")),
                deep_capture_pane: Some(pane_id),
                deep_capture_lines: 2000,
                ..ProbeOptions::default()
            },
        );
        let mut child = Command::new("sh")
            .arg("-s")
            .env("HOME", &fake_home)
            .env("XDG_DATA_HOME", &xdg_data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sh");
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(script.as_bytes())
            .expect("write script");
        let out = child.wait_with_output().expect("wait sh");
        assert!(out.status.success());
        parse_probe_output("local", sentinel, &String::from_utf8(out.stdout).unwrap())
            .expect("parse")
    };

    // OpenCode alt=1 -> history extracted from opencode-main.db and capture uses -S 0 (no stale shell history)
    let oc_res = run_case("%1", "opencode", "1");
    assert!(oc_res.panes[0].pane_alternate_on);
    assert!(oc_res.panes[0]
        .captured_ansi
        .as_deref()
        .unwrap_or("")
        .contains("-S 0"));
    let oc_hist = oc_res.panes[0]
        .history_text
        .as_deref()
        .expect("opencode history");
    assert!(oc_hist.contains("❯ Fix the build"), "got: {oc_hist}");
    assert!(oc_hist.contains("● read(src/main.rs)"), "got: {oc_hist}");
    assert!(oc_hist.contains("Build is fixed now."), "got: {oc_hist}");

    // Claude alt=1 -> history extracted from ~/.claude/projects/
    let cl_res = run_case("%2", "claude", "1");
    assert!(cl_res.panes[0].pane_alternate_on);
    let cl_hist = cl_res.panes[0]
        .history_text
        .as_deref()
        .expect("claude history");
    assert!(cl_hist.contains("❯ Check tests"), "got: {cl_hist}");
    assert!(cl_hist.contains("● Bash(cargo test)"), "got: {cl_hist}");
    assert!(
        cl_hist.contains("All Claude tests passed."),
        "got: {cl_hist}"
    );

    // Pi alt=1 -> history extracted from ~/.pi/agent/sessions/
    let pi_res = run_case("%3", "pi", "1");
    assert!(pi_res.panes[0].pane_alternate_on);
    let pi_hist = pi_res.panes[0].history_text.as_deref().expect("pi history");
    assert!(pi_hist.contains("❯ Refactor parser"), "got: {pi_hist}");
    assert!(pi_hist.contains("● edit(src/lib.rs)"), "got: {pi_hist}");
    assert!(
        pi_hist.contains("Parser refactored cleanly."),
        "got: {pi_hist}"
    );

    // Codex alt=1 -> history extracted from ~/.codex/sessions/ with deduplication & harness filtering
    let cdx_res = run_case("%5", "codex", "1");
    assert!(cdx_res.panes[0].pane_alternate_on);
    assert!(cdx_res.panes[0]
        .captured_ansi
        .as_deref()
        .unwrap_or("")
        .contains("-S 0"));
    let cdx_hist = cdx_res.panes[0]
        .history_text
        .as_deref()
        .expect("codex history");
    assert!(
        cdx_hist.contains("❯ Analyze stock tickers"),
        "got: {cdx_hist}"
    );
    assert_eq!(
        cdx_hist.matches("Analyze stock tickers").count(),
        1,
        "user prompt should not duplicate across event_msg + response_item: {cdx_hist}"
    );
    assert!(
        !cdx_hist.contains("<environment_context>"),
        "harness context should be filtered out: {cdx_hist}"
    );
    assert!(
        cdx_hist.contains("● exec_command(python3 backtest.py)"),
        "got: {cdx_hist}"
    );
    assert!(
        cdx_hist.contains("Backtest finished with Sharpe 1.8."),
        "got: {cdx_hist}"
    );
    assert_eq!(
        cdx_hist
            .matches("Backtest finished with Sharpe 1.8.")
            .count(),
        1,
        "assistant reply should not duplicate across event_msg + response_item: {cdx_hist}"
    );

    // Normal screen (alt=0) does NOT emit synthetic HISTORY (uses tmux native -S -2000 scrollback).
    let normal_res = run_case("%4", "claude", "0");
    assert!(!normal_res.panes[0].pane_alternate_on);
    assert_eq!(normal_res.panes[0].history_text, None);
    assert!(normal_res.panes[0]
        .captured_ansi
        .as_deref()
        .unwrap_or("")
        .contains("-S -2000"));
}

#[cfg(unix)]
#[test]
fn probe_script_discovers_tmux_from_fallback_path_when_ssh_path_is_minimal() {
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    let temp = tempfile::tempdir().expect("tempdir");
    let local_bin = temp.path().join(".local/bin");
    fs::create_dir_all(&local_bin).expect("mkdir .local/bin");
    let fake_tmux = local_bin.join("atm-fake-tmux-bin");
    let pane_row =
        "work\t1\t0\topencode\t0\t%7\t0\t4242\tzsh\topencode\t/tmp/demo\t\t\t\t\t\t\t\t\t\t\t0";
    fs::write(
        &fake_tmux,
        format!(
            "#!/bin/sh\n[ \"$1\" = \"-u\" ] && shift\ncase \"$1\" in\n  -V) echo 'tmux 3.8a' ;;\n  list-panes) printf '%s\\n' '{pane_row}' ;;\n  capture-pane) printf 'opencode ready\\n' ;;\nesac\n"
        ),
    )
    .expect("write fake tmux");
    fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).expect("chmod tmux");

    let sentinel = "__ATM_BOUNDARY_fallbackpath__";
    let script = build_probe_script(
        sentinel,
        &ProbeOptions {
            tmux_bin: Some("atm-fake-tmux-bin"),
            ..ProbeOptions::default()
        },
    );
    assert!(script.contains("/opt/homebrew/bin"));
    assert!(script.contains("/usr/local/bin"));

    // Simulate remote macOS non-interactive sshd with minimal PATH=/usr/bin:/bin.
    let mut child = Command::new("sh")
        .arg("-s")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", temp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sh");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write script");
    let out = child.wait_with_output().expect("wait sh");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed = parse_probe_output(
        "remote-mac",
        sentinel,
        &String::from_utf8(out.stdout).unwrap(),
    )
    .expect("parse probe output");
    assert_eq!(
        parsed.tmux_version.as_ref().map(|v| v.raw.as_str()),
        Some("tmux 3.8a")
    );
    assert_eq!(parsed.panes.len(), 1);
    assert_eq!(parsed.panes[0].pane_id, "%7");
}

#[cfg(unix)]
#[test]
fn probe_script_hash_gates_unchanged_deep_capture_and_restores_from_cache() {
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    use atm::transport::probe_script::{
        build_probe_script_with_cache, parse_probe_output_with_cache, ProbeCaptureCache,
    };

    let temp = tempfile::tempdir().expect("tempdir");
    let local_bin = temp.path().join(".local/bin");
    fs::create_dir_all(&local_bin).expect("mkdir .local/bin");
    let capture_file = temp.path().join("capture.txt");
    let initial_body = "line 1\nUNIQUE_DEEP_SCROLLBACK_PAYLOAD_ALPHA\nline 3\n";
    fs::write(&capture_file, initial_body).expect("write initial capture");

    let fake_tmux = local_bin.join("atm-fake-tmux-cache");
    let pane_row =
        "work\t1\t0\tclaude\t0\t%9\t0\t5151\tzsh\tclaude\t/tmp/demo\t\t\t\t\t\t\t\t\t\t\t0";
    fs::write(
        &fake_tmux,
        format!(
            "#!/bin/sh\n[ \"$1\" = \"-u\" ] && shift\ncase \"$1\" in\n  -V) echo 'tmux 3.8a' ;;\n  list-panes) printf '%s\\n' '{pane_row}' ;;\n  capture-pane) cat '{}' ;;\nesac\n",
            capture_file.display()
        ),
    )
    .expect("write fake tmux");
    fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755)).expect("chmod tmux");

    let run_probe = |sentinel: &str,
                     deep_pane: Option<&str>,
                     cache: &mut ProbeCaptureCache|
     -> (String, atm::model::HostProbeResult) {
        let script = build_probe_script_with_cache(
            sentinel,
            &ProbeOptions {
                tmux_bin: Some("atm-fake-tmux-cache"),
                known_pane_ids: &["%9".to_string()],
                deep_capture_pane: deep_pane,
                deep_capture_lines: 2000,
                ..ProbeOptions::default()
            },
            Some(cache),
        );
        let mut child = Command::new("sh")
            .arg("-s")
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", temp.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sh");
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(script.as_bytes())
            .expect("write script");
        let out = child.wait_with_output().expect("wait sh");
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
        let parsed = parse_probe_output_with_cache("remote-box", sentinel, &stdout, Some(cache))
            .expect("parse cached probe");
        (stdout, parsed)
    };

    let mut cache = ProbeCaptureCache::default();

    // 1. Cold cache: emits CAPTURE_CK + full body and populates cache.
    let (stdout1, parsed1) = run_probe("__ATM_CK_1__", Some("%9"), &mut cache);
    assert!(stdout1.contains("__ATM_CK_1__ CAPTURE_CK %9 "));
    assert!(stdout1.contains("UNIQUE_DEEP_SCROLLBACK_PAYLOAD_ALPHA"));
    assert_eq!(
        parsed1.panes[0].captured_ansi.as_deref(),
        Some("line 1\nUNIQUE_DEEP_SCROLLBACK_PAYLOAD_ALPHA\nline 3")
    );
    assert!(cache.captures.contains_key("%9"));

    // 2. Warm cache with unchanged pane: emits CAPTURE_UNCHANGED without retransmitting body,
    //    and restores identical captured_ansi from cache.
    let (stdout2, parsed2) = run_probe("__ATM_CK_2__", Some("%9"), &mut cache);
    assert!(
        stdout2.contains("__ATM_CK_2__ CAPTURE_UNCHANGED %9 "),
        "expected CAPTURE_UNCHANGED in stdout:\n{stdout2}"
    );
    assert!(
        !stdout2.contains("UNIQUE_DEEP_SCROLLBACK_PAYLOAD_ALPHA"),
        "unchanged payload should not be retransmitted over SSH"
    );
    assert_eq!(
        parsed2.panes[0].captured_ansi,
        parsed1.panes[0].captured_ansi
    );

    // 3. Content changes: emits CAPTURE_CK with new payload and updates cache.
    fs::write(&capture_file, "line 1\nUPDATED_PAYLOAD_BETA\nline 3\n").expect("update capture");
    let (stdout3, parsed3) = run_probe("__ATM_CK_3__", Some("%9"), &mut cache);
    assert!(stdout3.contains("__ATM_CK_3__ CAPTURE_CK %9 "));
    assert!(stdout3.contains("UPDATED_PAYLOAD_BETA"));
    assert_eq!(
        parsed3.panes[0].captured_ansi.as_deref(),
        Some("line 1\nUPDATED_PAYLOAD_BETA\nline 3")
    );

    // 4. Deselected (shallow capture): evicts cached deep capture so re-selecting later fetches fresh.
    let (stdout4, _) = run_probe("__ATM_CK_4__", None, &mut cache);
    assert!(stdout4.contains("__ATM_CK_4__ CAPTURE %9"));
    assert!(!cache.captures.contains_key("%9"));
}
