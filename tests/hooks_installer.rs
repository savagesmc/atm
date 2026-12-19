use std::fs;
#[cfg(unix)]
use std::io::Write;
use std::path::Path;
#[cfg(unix)]
use std::process::{Command, Stdio};

use atm::config::{Config, HostConfig};
use atm::detector::detect_pane;
use atm::hooks::templates::{
    clear_hook_command, hook_command, is_atm_managed_standalone, merge_hermes_yaml,
    merge_json_hooks, opencode_plugin_source, pi_extension_source, HERMES_BEGIN_MARKER,
    HERMES_END_MARKER, HOOK_COMMAND_MARKER, STANDALONE_FILE_MARKER,
};
use atm::hooks::{
    apply_local_hooks_in_home, resolve_remote_transport, HookActionKind, HookAgent, InstallOptions,
};
#[cfg(unix)]
use atm::hooks::{
    build_remote_read_script, build_remote_write_script, parse_remote_read_output,
    plan_remote_actions,
};
use atm::model::{AgentKind, AgentState, DetectionSource, RawPane, WaitKind};
use chrono::Utc;
use serde_json::Value;
use tempfile::TempDir;

fn count_occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

fn find_backups_in_dir(dir: &Path, base_name: &str) -> Vec<String> {
    let prefix = format!("{base_name}.bak.");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) {
            found.push(name);
        }
    }
    found.sort();
    found
}

#[cfg(unix)]
fn run_posix_script_with_home(home: &Path, script: &str) -> String {
    let mut child = Command::new("sh")
        .arg("-s")
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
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

    let output = child.wait_with_output().expect("wait sh");
    assert!(
        output.status.success(),
        "sh script failed: status={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("utf-8 stdout")
}

#[test]
fn claude_codex_agy_json_round_trip_merge_idempotent_and_uninstall() {
    let cases = [
        (
            HookAgent::Claude,
            vec![
                "UserPromptSubmit",
                "PermissionRequest",
                "Stop",
                "StopFailure",
                "SessionEnd",
            ],
        ),
        (
            HookAgent::Codex,
            vec![
                "UserPromptSubmit",
                "PermissionRequest",
                "Stop",
                "Interrupt",
                "SessionEnd",
            ],
        ),
    ];

    for (agent, expected_events) in cases {
        // 1. Fresh install
        let fresh = merge_json_hooks(None, agent, false)
            .expect("fresh install")
            .expect("fresh output");
        let fresh_json: Value = serde_json::from_str(&fresh).expect("valid fresh json");
        let hooks_obj = fresh_json["hooks"].as_object().expect("hooks object");
        for ev in &expected_events {
            assert!(
                hooks_obj.contains_key(*ev),
                "{agent}: missing expected event {ev}"
            );
        }
        assert_eq!(
            count_occurrences(&fresh, HOOK_COMMAND_MARKER),
            expected_events.len(),
            "{agent}: expected one atm-hook per event"
        );

        // Fresh idempotency
        assert!(
            merge_json_hooks(Some(&fresh), agent, false)
                .expect("fresh re-install")
                .is_none(),
            "{agent}: fresh re-install must be unchanged"
        );

        // 2. Merge into existing file with unrelated settings and existing user hooks
        let existing = serde_json::json!({
            "theme": "solarized",
            "permissions": {
                "allow": ["Read"]
            },
            "hooks": {
                "Stop": [
                    {
                        "matcher": "custom",
                        "hooks": [
                            {
                                "type": "command",
                                "command": "echo user-stop-hook"
                            }
                        ]
                    }
                ],
                "Notification": [
                    {
                        "hooks": [
                            {
                                "type": "command",
                                "command": "notify-send done"
                            }
                        ]
                    }
                ]
            }
        });
        let existing_str = format!(
            "{}\n",
            serde_json::to_string_pretty(&existing).expect("serialize existing")
        );

        let merged = merge_json_hooks(Some(&existing_str), agent, false)
            .expect("merge into existing")
            .expect("merged output");
        let merged_json: Value = serde_json::from_str(&merged).expect("valid merged json");

        assert_eq!(merged_json["theme"], "solarized");
        assert_eq!(merged_json["permissions"]["allow"][0], "Read");
        assert_eq!(
            merged_json["hooks"]["Notification"][0]["hooks"][0]["command"],
            "notify-send done"
        );

        let stop_entries = merged_json["hooks"]["Stop"].as_array().expect("Stop array");
        assert_eq!(stop_entries.len(), 2, "{agent}: user + atm Stop entries");
        assert_eq!(
            stop_entries[0]["hooks"][0]["command"], "echo user-stop-hook",
            "{agent}: user Stop hook must be preserved"
        );
        assert!(
            stop_entries[1]["hooks"][0]["command"]
                .as_str()
                .expect("atm Stop cmd")
                .contains(HOOK_COMMAND_MARKER),
            "{agent}: atm Stop hook appended"
        );

        // 3. Idempotent re-install
        let second = merge_json_hooks(Some(&merged), agent, false).expect("second install");
        assert!(
            second.is_none(),
            "{agent}: second install must return None (Unchanged)"
        );

        // 4. Uninstall cleanly restores original user hooks and removes all atm hooks
        let uninstalled = merge_json_hooks(Some(&merged), agent, true)
            .expect("uninstall")
            .expect("uninstall output");
        assert!(
            !uninstalled.contains(HOOK_COMMAND_MARKER),
            "{agent}: uninstall must remove all atm-hook entries"
        );
        let restored_json: Value =
            serde_json::from_str(&uninstalled).expect("valid uninstalled json");
        assert_eq!(
            restored_json, existing,
            "{agent}: uninstall must exactly restore original user config"
        );

        // 5. Idempotent re-uninstall
        assert!(
            merge_json_hooks(Some(&uninstalled), agent, true)
                .expect("second uninstall")
                .is_none(),
            "{agent}: second uninstall must be Unchanged"
        );
    }

    // Agy uses top-level named hooks with flat handler arrays for PreInvocation/Stop.
    let existing_agy = serde_json::json!({
        "user-reminder": {
            "PreInvocation": [
                {
                    "type": "command",
                    "command": "./scripts/reminder.sh"
                }
            ]
        },
        "hooks": {
            "Stop": [
                {
                    "hooks": [
                        {
                            "type": "command",
                            "command": "echo legacy # atm-hook"
                        }
                    ]
                }
            ]
        }
    });
    let existing_agy_str = format!(
        "{}\n",
        serde_json::to_string_pretty(&existing_agy).expect("serialize agy")
    );
    let merged_agy = merge_json_hooks(Some(&existing_agy_str), HookAgent::Agy, false)
        .expect("merge agy")
        .expect("merged agy output");
    let merged_agy_json: Value = serde_json::from_str(&merged_agy).expect("valid agy json");

    assert_eq!(
        merged_agy_json["user-reminder"]["PreInvocation"][0]["command"], "./scripts/reminder.sh",
        "existing named agy hook must be preserved"
    );
    assert!(
        merged_agy_json.get("hooks").is_none(),
        "legacy Claude-style 'hooks' wrapper must be migrated away"
    );
    let atm_hook = merged_agy_json["atm-status"]
        .as_object()
        .expect("atm-status named hook object");
    assert_eq!(atm_hook["PreInvocation"][0]["type"], "command");
    assert!(atm_hook["PreInvocation"][0]["command"]
        .as_str()
        .expect("agy cmd")
        .contains("printf '{}\\n'"));
    assert_eq!(atm_hook["Stop"][0]["type"], "command");

    // Idempotent re-install
    assert!(
        merge_json_hooks(Some(&merged_agy), HookAgent::Agy, false)
            .expect("second agy install")
            .is_none(),
        "agy re-install must be unchanged"
    );

    // Uninstall removes atm-status and preserves user-reminder
    let uninstalled_agy = merge_json_hooks(Some(&merged_agy), HookAgent::Agy, true)
        .expect("agy uninstall")
        .expect("uninstalled agy output");
    let restored_agy: Value = serde_json::from_str(&uninstalled_agy).expect("valid restored agy");
    assert!(restored_agy.get("atm-status").is_none());
    assert_eq!(
        restored_agy["user-reminder"]["PreInvocation"][0]["command"],
        "./scripts/reminder.sh"
    );
}

#[test]
fn agy_hooks_explicitly_omit_pre_tool_use() {
    let rendered = merge_json_hooks(None, HookAgent::Agy, false)
        .expect("agy hooks")
        .expect("agy output");
    let parsed: Value = serde_json::from_str(&rendered).expect("valid json");
    let hooks = parsed["atm-status"]
        .as_object()
        .expect("atm-status named hook object");

    assert!(hooks.contains_key("PreInvocation"));
    assert!(hooks.contains_key("Stop"));
    assert!(
        !hooks.contains_key("PreToolUse"),
        "agy must never install a PreToolUse hook"
    );
    assert_eq!(hooks.len(), 2);
}

#[test]
fn hermes_yaml_fresh_merge_comments_colliding_key_idempotent_and_uninstall() {
    // 1. Fresh install
    let fresh = merge_hermes_yaml(None, false)
        .expect("fresh hermes")
        .expect("fresh output");
    assert!(fresh.contains("hooks:\n"));
    assert!(fresh.contains(HERMES_BEGIN_MARKER));
    assert!(fresh.contains(HERMES_END_MARKER));
    for event in [
        "pre_llm_call",
        "pre_approval_request",
        "on_human_input_request",
        "on_human_input_resolved",
        "on_session_prompt_settled",
        "agent_loop_stopped",
        "api_request_error",
        "on_session_end",
    ] {
        assert!(
            fresh.contains(&format!("{event}:")),
            "missing event {event}"
        );
    }
    assert_eq!(count_occurrences(&fresh, HOOK_COMMAND_MARKER), 8);
    assert!(
        merge_hermes_yaml(Some(&fresh), false)
            .expect("fresh re-install")
            .is_none(),
        "fresh hermes re-install must be unchanged"
    );

    // 2. Existing file without hooks section, preserving comments and formatting
    let without_hooks = "# User Hermes configuration\nmodel: claude-sonnet\n# Keep this comment\ntemperature: 0.2\n";
    let installed_no_hooks = merge_hermes_yaml(Some(without_hooks), false)
        .expect("install without hooks")
        .expect("updated yaml");
    assert!(installed_no_hooks.starts_with(without_hooks));
    assert!(installed_no_hooks.contains(HERMES_BEGIN_MARKER));
    assert!(
        merge_hermes_yaml(Some(&installed_no_hooks), false)
            .expect("reinstall without hooks")
            .is_none(),
        "reinstall must be idempotent"
    );
    let uninstalled_no_hooks = merge_hermes_yaml(Some(&installed_no_hooks), true)
        .expect("uninstall without hooks")
        .expect("restored yaml");
    assert_eq!(
        uninstalled_no_hooks, without_hooks,
        "uninstall must restore original YAML byte-for-byte"
    );

    // 3. Existing file WITH hooks section, comments, another hook, AND a colliding event key
    let with_existing_hooks = concat!(
        "# Hermes config header\n",
        "model: gpt-5\n",
        "\n",
        "hooks:\n",
        "  # User custom hooks\n",
        "  custom_event:\n",
        "    - 'echo custom'\n",
        "  pre_llm_call:\n",
        "    - 'echo user-pre-llm'\n",
        "\n",
        "# Trailing section\n",
        "logging:\n",
        "  level: info\n",
    );

    let merged = merge_hermes_yaml(Some(with_existing_hooks), false)
        .expect("merge into existing hooks")
        .expect("merged yaml");
    assert!(merged.contains("# Hermes config header"));
    assert!(merged.contains("# User custom hooks"));
    assert!(merged.contains("custom_event:\n    - 'echo custom'"));
    assert!(merged.contains("echo user-pre-llm"));
    assert!(merged.contains("# Trailing section\nlogging:\n  level: info\n"));
    assert_eq!(
        count_occurrences(&merged, "  pre_llm_call:"),
        1,
        "must not emit duplicate pre_llm_call YAML key"
    );
    assert_eq!(
        count_occurrences(&merged, HOOK_COMMAND_MARKER),
        8,
        "all 8 hermes hook commands must be present"
    );

    // Idempotent re-install
    assert!(
        merge_hermes_yaml(Some(&merged), false)
            .expect("idempotent hermes merge")
            .is_none(),
        "second merge must be unchanged"
    );

    // Uninstall restores original byte-for-byte
    let restored = merge_hermes_yaml(Some(&merged), true)
        .expect("uninstall hermes")
        .expect("restored yaml");
    assert_eq!(
        restored, with_existing_hooks,
        "uninstall must preserve user hooks, comments, and formatting verbatim"
    );
    assert!(merge_hermes_yaml(Some(&restored), true)
        .expect("second uninstall")
        .is_none());
}

#[test]
fn standalone_pi_and_opencode_templates_have_marker_and_safe_spawn_sync() {
    let pi_src = pi_extension_source();
    assert!(pi_src.starts_with(STANDALONE_FILE_MARKER));
    assert!(is_atm_managed_standalone(pi_src));
    assert!(pi_src.contains("spawnSync("));
    assert!(pi_src.contains("process.env.TMUX_PANE"));
    for ev in [
        "agent_start",
        "agent_settled",
        "ui_prompt_start",
        "ui_prompt_end",
        "session_shutdown",
    ] {
        assert!(pi_src.contains(ev), "pi extension missing {ev}");
    }

    let oc_src = opencode_plugin_source();
    assert!(oc_src.starts_with(STANDALONE_FILE_MARKER));
    assert!(is_atm_managed_standalone(oc_src));
    assert!(oc_src.contains("spawnSync("));
    assert!(oc_src.contains("process.env.TMUX_PANE"));
    assert!(oc_src.contains("clearAtmState"));
    assert!(oc_src.contains(r#"process.once("exit""#));
    assert!(oc_src.contains(r#"/[\t\r\n]+/g"#));
    for ev in [
        "session.status",
        "session.error",
        "permission.asked",
        "session.deleted",
        "server.instance.disposed",
    ] {
        assert!(oc_src.contains(ev), "opencode plugin missing {ev}");
    }
}

#[test]
fn local_install_dry_run_backups_idempotency_and_uninstall_for_all_six_agents() {
    let temp = TempDir::new().expect("tempdir");
    let home = temp.path();

    // Seed pre-existing user files for claude and hermes to verify backups & preservation.
    let claude_path = home.join(HookAgent::Claude.relative_target_path());
    fs::create_dir_all(claude_path.parent().expect("claude dir")).expect("mkdir claude");
    let initial_claude = "{\n  \"theme\": \"dark\",\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"echo keep-me\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";
    fs::write(&claude_path, initial_claude).expect("write initial claude");

    let hermes_path = home.join(HookAgent::Hermes.relative_target_path());
    fs::create_dir_all(hermes_path.parent().expect("hermes dir")).expect("mkdir hermes");
    let initial_hermes = "# keep comment\nmodel: test\n";
    fs::write(&hermes_path, initial_hermes).expect("write initial hermes");

    // 1. Auto-detect without --all only targets detected agents (claude & hermes).
    let auto_dry_opts = InstallOptions {
        agents: Vec::new(),
        host: None,
        dry_run: true,
        uninstall: false,
        all: false,
    };
    let auto_dry = apply_local_hooks_in_home(home, &auto_dry_opts).expect("auto dry run");
    assert_eq!(auto_dry.len(), 6);
    for summary in &auto_dry {
        match summary.agent {
            HookAgent::Claude | HookAgent::Hermes => {
                assert_eq!(summary.action, HookActionKind::Update);
                assert!(summary.preview.is_some());
            }
            _ => {
                assert_eq!(summary.action, HookActionKind::SkipNotInstalled);
            }
        }
    }

    // 2. Dry-run with --all makes ZERO filesystem writes (no new dirs, no backups, no edits).
    let all_dry_opts = InstallOptions {
        agents: Vec::new(),
        host: None,
        dry_run: true,
        uninstall: false,
        all: true,
    };
    let dry_summaries = apply_local_hooks_in_home(home, &all_dry_opts).expect("all dry run");
    assert_eq!(dry_summaries.len(), 6);
    assert_eq!(
        fs::read_to_string(&claude_path).expect("read claude"),
        initial_claude
    );
    assert_eq!(
        fs::read_to_string(&hermes_path).expect("read hermes"),
        initial_hermes
    );
    assert!(find_backups_in_dir(claude_path.parent().unwrap(), "settings.json").is_empty());
    assert!(!home.join(HookAgent::Codex.relative_target_path()).exists());
    assert!(!home.join(HookAgent::Pi.relative_target_path()).exists());
    assert!(!home
        .join(HookAgent::OpenCode.relative_target_path())
        .exists());
    assert!(!home.join(HookAgent::Agy.relative_target_path()).exists());

    // 3. Real install with --all writes all 6 agents and creates backups for pre-existing files.
    let all_install_opts = InstallOptions {
        agents: Vec::new(),
        host: None,
        dry_run: false,
        uninstall: false,
        all: true,
    };
    let install_summaries =
        apply_local_hooks_in_home(home, &all_install_opts).expect("install all");
    assert_eq!(install_summaries.len(), 6);
    for summary in &install_summaries {
        match summary.agent {
            HookAgent::Claude | HookAgent::Hermes => {
                assert_eq!(summary.action, HookActionKind::Update);
                let bak = summary
                    .backup_path
                    .as_deref()
                    .expect("backup created for pre-existing file");
                assert!(Path::new(bak).exists(), "backup file must exist on disk");
            }
            _ => {
                assert_eq!(summary.action, HookActionKind::Create);
                assert!(summary.backup_path.is_none());
            }
        }
        assert!(
            home.join(summary.agent.relative_target_path()).exists(),
            "target file must exist for {}",
            summary.agent
        );
    }

    // Verify original contents were backed up faithfully.
    let claude_backups = find_backups_in_dir(claude_path.parent().unwrap(), "settings.json");
    assert_eq!(claude_backups.len(), 1);
    assert_eq!(
        fs::read_to_string(claude_path.parent().unwrap().join(&claude_backups[0]))
            .expect("read claude backup"),
        initial_claude
    );

    // 4. Second install is 100% idempotent (all Unchanged, zero new backups).
    let second_summaries =
        apply_local_hooks_in_home(home, &all_install_opts).expect("second install");
    for summary in &second_summaries {
        assert_eq!(
            summary.action,
            HookActionKind::Unchanged,
            "second install must be Unchanged for {}",
            summary.agent
        );
        assert!(summary.backup_path.is_none());
    }
    assert_eq!(
        find_backups_in_dir(claude_path.parent().unwrap(), "settings.json").len(),
        1,
        "idempotent re-install must not create extra backups"
    );

    // 5. Uninstall removes atm entries and standalone files, preserving user hooks.
    let uninstall_opts = InstallOptions {
        agents: Vec::new(),
        host: None,
        dry_run: false,
        uninstall: true,
        all: true,
    };
    let uninstall_summaries =
        apply_local_hooks_in_home(home, &uninstall_opts).expect("uninstall all");
    for summary in &uninstall_summaries {
        assert_eq!(
            summary.action,
            HookActionKind::Remove,
            "uninstall should remove hooks for {}",
            summary.agent
        );
    }

    assert!(!home.join(HookAgent::Pi.relative_target_path()).exists());
    assert!(
        !home.join(".pi/agent/extensions").exists(),
        "empty pi extensions dir must be pruned on uninstall"
    );
    assert!(!home
        .join(HookAgent::OpenCode.relative_target_path())
        .exists());
    assert!(
        !home.join(".config/opencode/plugins").exists(),
        "empty opencode plugins dir must be pruned on uninstall"
    );
    assert!(
        !home.join(HookAgent::Codex.relative_target_path()).exists(),
        "atm-only codex hooks.json must be removed on uninstall"
    );
    assert!(
        !home.join(HookAgent::Agy.relative_target_path()).exists(),
        "atm-only agy hooks.json must be removed on uninstall"
    );
    assert_eq!(
        fs::read_to_string(&hermes_path).expect("read restored hermes"),
        initial_hermes
    );
    let restored_claude: Value =
        serde_json::from_str(&fs::read_to_string(&claude_path).expect("read restored claude"))
            .expect("parse restored claude");
    let expected_claude: Value = serde_json::from_str(initial_claude).expect("parse initial");
    assert_eq!(restored_claude, expected_claude);

    // 6. Second uninstall is 100% idempotent.
    let second_uninstall =
        apply_local_hooks_in_home(home, &uninstall_opts).expect("second uninstall");
    for summary in &second_uninstall {
        assert_eq!(
            summary.action,
            HookActionKind::Unchanged,
            "second uninstall must be Unchanged for {}",
            summary.agent
        );
    }
}

#[test]
fn uninstall_refuses_to_delete_unmanaged_pi_and_opencode_files() {
    let temp = TempDir::new().expect("tempdir");
    let home = temp.path();

    let pi_path = home.join(HookAgent::Pi.relative_target_path());
    fs::create_dir_all(pi_path.parent().unwrap()).expect("mkdir pi");
    let user_pi = "// custom user extension\nexport default function() {}\n";
    fs::write(&pi_path, user_pi).expect("write user pi");

    let oc_path = home.join(HookAgent::OpenCode.relative_target_path());
    fs::create_dir_all(oc_path.parent().unwrap()).expect("mkdir opencode");
    let user_oc = "// custom opencode plugin\nexport default async function() { return {}; }\n";
    fs::write(&oc_path, user_oc).expect("write user opencode");

    let opts = InstallOptions {
        agents: vec![HookAgent::Pi, HookAgent::OpenCode],
        host: None,
        dry_run: false,
        uninstall: true,
        all: false,
    };

    let summaries = apply_local_hooks_in_home(home, &opts).expect("uninstall unmanaged");
    assert_eq!(summaries.len(), 2);
    for summary in &summaries {
        assert_eq!(summary.action, HookActionKind::Unchanged);
        assert!(
            summary
                .note
                .as_deref()
                .is_some_and(|n| n.contains(STANDALONE_FILE_MARKER)),
            "expected note explaining missing marker, got {:?}",
            summary.note
        );
    }

    assert_eq!(fs::read_to_string(&pi_path).expect("pi preserved"), user_pi);
    assert_eq!(
        fs::read_to_string(&oc_path).expect("opencode preserved"),
        user_oc
    );
}

#[cfg(unix)]
#[test]
fn remote_read_and_write_scripts_execute_cleanly_in_posix_sh() {
    let temp = TempDir::new().expect("tempdir");
    let remote_home = temp.path();

    // Seed an existing remote claude settings file to test backup + merge over remote shell.
    let claude_path = remote_home.join(HookAgent::Claude.relative_target_path());
    fs::create_dir_all(claude_path.parent().unwrap()).expect("mkdir remote claude");
    let initial_claude = "{\n  \"model\": \"opus\",\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"echo remote-user-hook\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";
    fs::write(&claude_path, initial_claude).expect("write initial remote claude");

    let agents = HookAgent::all();
    let sentinel = "__ATM_TEST_REMOTE_HOOKS__";

    // Round-trip 1: read remote files via POSIX sh
    let read_script = build_remote_read_script(sentinel, agents);
    let read_out = run_posix_script_with_home(remote_home, &read_script);
    let snapshot = parse_remote_read_output(sentinel, &read_out).expect("parse remote snapshot");

    assert_eq!(snapshot.remote_home, remote_home.display().to_string());
    assert!(snapshot.agents[&HookAgent::Claude].detected);
    assert_eq!(
        snapshot.agents[&HookAgent::Claude].existing.as_deref(),
        Some(initial_claude)
    );
    assert!(!snapshot.agents[&HookAgent::Pi].detected);
    assert!(snapshot.agents[&HookAgent::Pi].existing.is_none());

    // Compute plans locally in Rust (with all=true)
    let ts = 1_700_000_123;
    let (summaries, mutations) =
        plan_remote_actions(&snapshot, agents, true, false, false, ts).expect("plan remote");
    assert_eq!(summaries.len(), 6);
    assert_eq!(mutations.len(), 6);

    // Round-trip 2: execute generated base64 write script via POSIX sh
    let write_script = build_remote_write_script(&mutations, ts);
    let _ = run_posix_script_with_home(remote_home, &write_script);

    // Verify backup and merged content on "remote" filesystem
    let bak = remote_home.join(".claude/settings.json.bak.1700000123");
    assert!(bak.exists(), "remote backup must exist");
    assert_eq!(fs::read_to_string(&bak).expect("read bak"), initial_claude);

    let merged_claude = fs::read_to_string(&claude_path).expect("read merged remote claude");
    assert!(merged_claude.contains("echo remote-user-hook"));
    assert!(merged_claude.contains(HOOK_COMMAND_MARKER));
    assert!(remote_home
        .join(HookAgent::Pi.relative_target_path())
        .exists());
    assert!(remote_home
        .join(HookAgent::Hermes.relative_target_path())
        .exists());

    // Round-trip 3: re-read & verify 100% idempotent (zero mutations)
    let read_out_2 = run_posix_script_with_home(remote_home, &read_script);
    let snapshot_2 = parse_remote_read_output(sentinel, &read_out_2).expect("parse snapshot 2");
    let (summaries_2, mutations_2) =
        plan_remote_actions(&snapshot_2, agents, true, false, false, ts + 10)
            .expect("plan remote 2");
    assert!(mutations_2.is_empty(), "second remote run must be no-op");
    assert!(summaries_2
        .iter()
        .all(|s| s.action == HookActionKind::Unchanged));

    // Seed a user extension alongside pi's atm-status.ts and a stale .bak in opencode/plugins
    // to verify non-empty user dirs are preserved while empty plugins/ dirs are removed cleanly.
    let user_pi_ext = remote_home.join(".pi/agent/extensions/user-lens.ts");
    fs::write(&user_pi_ext, "// user extension\n").expect("write user pi ext");
    let stale_oc_bak = remote_home.join(".config/opencode/plugins/atm-status.js.bak.999");
    fs::write(&stale_oc_bak, "// stale backup\n").expect("write stale opencode bak");

    // Round-trip 4: remote uninstall restores claude, removes pi/opencode, and prunes empty plugins dir
    let (uninstall_summaries, uninstall_mutations) =
        plan_remote_actions(&snapshot_2, agents, true, true, false, ts + 20)
            .expect("plan remote uninstall");
    assert!(uninstall_summaries
        .iter()
        .all(|s| s.action == HookActionKind::Remove));
    let uninstall_script = build_remote_write_script(&uninstall_mutations, ts + 20);
    let _ = run_posix_script_with_home(remote_home, &uninstall_script);

    assert!(!remote_home
        .join(HookAgent::Pi.relative_target_path())
        .exists());
    assert!(
        user_pi_ext.exists(),
        "user pi extension must remain untouched when uninstalling atm-status.ts"
    );
    assert!(!remote_home
        .join(HookAgent::OpenCode.relative_target_path())
        .exists());
    assert!(
        !remote_home.join(".config/opencode/plugins").exists(),
        "empty opencode plugins dir (including stale .bak files) must be removed on remote uninstall"
    );
    assert!(
        !remote_home
            .join(HookAgent::Codex.relative_target_path())
            .exists(),
        "atm-only remote codex hooks.json must be removed on uninstall"
    );
    assert!(
        !remote_home
            .join(HookAgent::Agy.relative_target_path())
            .exists(),
        "atm-only remote agy hooks.json must be removed on uninstall"
    );
    let restored_claude: Value =
        serde_json::from_str(&fs::read_to_string(&claude_path).expect("read restored"))
            .expect("parse restored");
    let expected_claude: Value = serde_json::from_str(initial_claude).expect("parse initial");
    assert_eq!(restored_claude, expected_claude);
}

#[test]
fn hook_command_payloads_and_detector_state_parsing_align() {
    let set_cmd = hook_command(
        HookAgent::Claude,
        "waiting:permission",
        "permission requested",
    );
    assert!(set_cmd.contains(r#"[ -n "${TMUX_PANE:-}" ]"#));
    assert!(set_cmd.contains("@atm_agent \"claude\""));
    assert!(set_cmd.contains("@atm_state \"waiting:permission\""));
    assert!(set_cmd.contains("@atm_ts \"$(date +%s)\""));
    assert!(set_cmd.contains("@atm_detail \"permission requested\""));
    assert!(set_cmd.ends_with(HOOK_COMMAND_MARKER));

    let clear_cmd = clear_hook_command();
    assert!(clear_cmd.contains("set-option -pu -t \"$TMUX_PANE\" @atm_agent"));
    assert!(clear_cmd.contains("@atm_state"));
    assert!(clear_cmd.contains("@atm_ts"));
    assert!(clear_cmd.contains("@atm_detail"));
    assert!(clear_cmd.contains("@atm_tokens"));
    assert!(clear_cmd.ends_with(HOOK_COMMAND_MARKER));

    let pi_src = pi_extension_source();
    assert!(pi_src.contains("turn_end"));
    assert!(pi_src.contains("getContextUsage"));
    assert!(pi_src.contains("@atm_tokens"));

    let oc_src = opencode_plugin_source();
    assert!(oc_src.contains("message.updated"));
    assert!(oc_src.contains("@atm_tokens"));

    let claude_json = merge_json_hooks(None, HookAgent::Claude, false)
        .expect("claude hooks")
        .expect("claude json");
    assert!(claude_json.contains("transcript_path"));
    assert!(claude_json.contains("@atm_tokens"));

    let agy_json = merge_json_hooks(None, HookAgent::Agy, false)
        .expect("agy hooks")
        .expect("agy json");
    assert!(agy_json.contains("transcriptPath"));
    assert!(agy_json.contains("@atm_tokens"));

    // End-to-end execution check for Agy Stop hook: verifies `{}` stdout and exact @atm_tokens wire.
    #[cfg(unix)]
    {
        let parsed_agy: Value = serde_json::from_str(&agy_json).expect("valid agy json");
        let agy_stop_cmd = parsed_agy["atm-status"]["Stop"][0]["command"]
            .as_str()
            .expect("agy stop cmd");
        let temp = TempDir::new().expect("tempdir");
        let transcript_path = temp.path().join("transcript.jsonl");
        fs::write(
        &transcript_path,
        concat!(
            "{\"type\":\"PLANNER_RESPONSE\",\"input_tokens\":10000,\"output_tokens\":1200,\"cache_read_tokens\":0}\n",
            "{\"type\":\"PLANNER_RESPONSE\",\"input_tokens\":2500,\"output_tokens\":800,\"cache_read_tokens\":12000}\n"
        ),
    )
    .expect("write transcript");

        let fake_bin = temp.path().join("bin");
        fs::create_dir_all(&fake_bin).expect("mkdir fake bin");
        let tmux_log = temp.path().join("tmux.log");
        let fake_tmux = fake_bin.join("tmux");
        fs::write(
            &fake_tmux,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n",
                tmux_log.display()
            ),
        )
        .expect("write fake tmux");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake_tmux, fs::Permissions::from_mode(0o755))
                .expect("chmod fake tmux");
        }

        let path_env = format!(
            "{}:{}",
            fake_bin.display(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string())
        );
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(agy_stop_cmd)
            .env("TMUX_PANE", "%0")
            .env("PATH", path_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn agy stop hook");
        let stdin_json = serde_json::json!({ "transcriptPath": transcript_path }).to_string();
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(stdin_json.as_bytes())
            .expect("write hook stdin");
        let out = child.wait_with_output().expect("wait agy stop hook");
        assert!(out.status.success(), "agy stop hook failed");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "{}",
            "agy stop hook must output valid empty JSON object"
        );
        let logged = fs::read_to_string(&tmux_log).expect("read tmux log");
        assert!(
            logged.contains("@atm_tokens ctx=14500 in=12500 out=2000 cache=12000"),
            "expected exact @atm_tokens wire in tmux calls, got:\n{logged}"
        );

        // Also verify fallback via artifactDirectoryPath/.system_generated/logs/transcript.jsonl
        // when transcriptPath is missing or points to a non-existent file.
        let art_dir = temp.path().join("brain_dir");
        let logs_dir = art_dir.join(".system_generated").join("logs");
        fs::create_dir_all(&logs_dir).expect("mkdir logs");
        fs::write(
        logs_dir.join("transcript.jsonl"),
        "{\"type\":\"PLANNER_RESPONSE\",\"input_tokens\":3000,\"output_tokens\":500,\"cache_read_tokens\":20000}\n",
    )
    .expect("write fallback transcript");
        fs::write(&tmux_log, "").expect("clear log");

        let mut child2 = Command::new("sh")
            .arg("-c")
            .arg(agy_stop_cmd)
            .env("TMUX_PANE", "%0")
            .env("PATH", format!("{}:/usr/bin:/bin", fake_bin.display()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn agy stop fallback");
        let stdin_json2 = serde_json::json!({
            "transcriptPath": temp.path().join("missing.jsonl"),
            "artifactDirectoryPath": art_dir,
        })
        .to_string();
        child2
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(stdin_json2.as_bytes())
            .expect("write fallback stdin");
        let out2 = child2.wait_with_output().expect("wait fallback");
        assert!(out2.status.success());
        assert_eq!(String::from_utf8_lossy(&out2.stdout).trim(), "{}");
        let logged2 = fs::read_to_string(&tmux_log).expect("read fallback tmux log");
        assert!(
            logged2.contains("@atm_tokens ctx=23000 in=3000 out=500 cache=20000"),
            "expected artifactDirectoryPath fallback to populate @atm_tokens, got:\n{logged2}"
        );
    }

    let now = Utc::now();
    let cfg = Config::default();

    let perm_pane = RawPane {
        pane_id: "%1".to_string(),
        hook_agent: Some("claude".to_string()),
        hook_state: Some("waiting:permission".to_string()),
        hook_ts: Some(now.timestamp()),
        hook_detail: Some("permission requested".to_string()),
        ..Default::default()
    };
    let det_perm = detect_pane(&perm_pane, &cfg, now).expect("detected permission state");
    assert_eq!(det_perm.agent, AgentKind::Claude);
    assert_eq!(det_perm.source, DetectionSource::HookOption);
    assert_eq!(
        det_perm.state,
        AgentState::Waiting {
            kind: WaitKind::Permission,
            detail: Some("permission requested".to_string()),
        }
    );

    let question_pane = RawPane {
        pane_id: "%2".to_string(),
        hook_agent: Some("pi".to_string()),
        hook_state: Some("waiting:question".to_string()),
        hook_ts: Some(now.timestamp()),
        hook_detail: Some("waiting for user input".to_string()),
        ..Default::default()
    };
    let det_q = detect_pane(&question_pane, &cfg, now).expect("detected question state");
    assert_eq!(det_q.agent, AgentKind::Pi);
    assert_eq!(
        det_q.state,
        AgentState::Waiting {
            kind: WaitKind::Question,
            detail: Some("waiting for user input".to_string()),
        }
    );
}

#[test]
fn resolve_remote_transport_matches_config_name_ssh_target_or_adhoc() {
    let config = Config {
        hosts: vec![HostConfig {
            name: "devbox".to_string(),
            ssh_target: "alice@devbox.internal".to_string(),
            tmux_bin: Some("/opt/bin/tmux".to_string()),
            tmux_socket: Some("dev".to_string()),
            poll_interval_ms: None,
            enabled: true,
        }],
        ..Default::default()
    };

    let by_name = resolve_remote_transport(&config, "devbox").expect("by name");
    assert_eq!(by_name.ssh_target(), "alice@devbox.internal");

    let by_target =
        resolve_remote_transport(&config, "alice@devbox.internal").expect("by ssh_target");
    assert_eq!(by_target.ssh_target(), "alice@devbox.internal");

    let adhoc = resolve_remote_transport(&config, "bob@gpu-01").expect("adhoc");
    assert_eq!(adhoc.ssh_target(), "bob@gpu-01");

    assert!(resolve_remote_transport(&config, "   ").is_err());
}

#[cfg(unix)]
#[test]
fn remote_write_script_handles_read_only_target_file_and_cleans_temp() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new().expect("tempdir");
    let remote_home = temp.path();

    let claude_path = remote_home.join(HookAgent::Claude.relative_target_path());
    fs::create_dir_all(claude_path.parent().unwrap()).expect("mkdir claude");
    fs::write(&claude_path, "{}\n").expect("write initial");
    fs::set_permissions(&claude_path, fs::Permissions::from_mode(0o444)).expect("chmod 0444");

    let mutations = vec![atm::hooks::RemoteMutation::Write {
        relative_path: HookAgent::Claude.relative_target_path(),
        content: "{\"updated\": true}\n".to_string(),
    }];
    let script = build_remote_write_script(&mutations, 1_700_000_555);
    let _ = run_posix_script_with_home(remote_home, &script);

    assert_eq!(
        fs::read_to_string(&claude_path).expect("read updated"),
        "{\"updated\": true}\n"
    );
    let mode = fs::metadata(&claude_path)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        mode, 0o444,
        "original read-only permissions should be preserved"
    );

    // Restore writable permissions so TempDir cleanup always succeeds cleanly.
    fs::set_permissions(&claude_path, fs::Permissions::from_mode(0o644)).expect("chmod 0644");
    let bak = remote_home.join(".claude/settings.json.bak.1700000555");
    assert!(bak.exists());
    fs::set_permissions(&bak, fs::Permissions::from_mode(0o644)).expect("chmod bak 0644");

    // Ensure no temp files remain.
    for entry in fs::read_dir(claude_path.parent().unwrap()).expect("readdir") {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.contains(".atm-tmp."),
            "temp file should be cleaned up: {name}"
        );
    }
}
