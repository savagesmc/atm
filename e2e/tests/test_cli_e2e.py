"""End-to-end tests for atm CLI subcommands (init, list, explain) against live tmux."""

from __future__ import annotations

import json
import time

import pytest

from conftest import IsolatedTestEnv


def _wait_list_json(
    local_env: IsolatedTestEnv,
    predicate,
    *,
    extra_args: tuple[str, ...] = (),
    timeout: float = 8.0,
) -> list[dict]:
    deadline = time.monotonic() + timeout
    last: list[dict] = []
    while time.monotonic() < deadline:
        res = local_env.run_cli("list", "--json", *extra_args)
        last = json.loads(res.stdout)
        if predicate(last):
            return last
        time.sleep(0.15)
    raise AssertionError(f"Timed out waiting for atm list --json condition; last={last}")


@pytest.mark.local
def test_cli_init_creates_and_protects_config(local_env: IsolatedTestEnv) -> None:
    target = local_env.root / "fresh-config.toml"
    res = local_env.run_cli("--config", str(target), "init", use_config=False)
    assert res.returncode == 0
    assert target.is_file()
    assert "poll_interval_ms" in target.read_text(encoding="utf-8")

    # Without --force, init must refuse to overwrite an existing file.
    again = local_env.run_cli(
        "--config", str(target), "init", use_config=False, check=False
    )
    assert again.returncode != 0

    forced = local_env.run_cli(
        "--config", str(target), "init", "--force", use_config=False
    )
    assert forced.returncode == 0


@pytest.mark.local
def test_cli_list_detects_all_six_agents_custom_agent_and_tokens(
    local_env: IsolatedTestEnv,
) -> None:
    local_env.write_fast_local_config(
        """
[[custom_agents]]
name = "my-custom"
process_patterns = ["my-agent-cli"]
waiting_patterns = ["Approve\\\\?", "\\\\[y/N\\\\]"]
working_patterns = ["Thinking\\\\.\\\\.\\\\."]
launch_command = "my-agent-cli"
"""
    )

    specs = [
        ("claude", "waiting_permission", "waiting(permission)"),
        ("codex", "working", "working"),
        ("opencode", "error", "error"),
        ("pi", "idle", "idle"),
        ("hermes", "working", "working"),
        ("agy", "waiting_permission", "waiting(permission)"),
        ("my-agent-cli", "waiting_permission", "waiting(input)"),
    ]
    spawned = []
    for agent, init_state, _expected in specs:
        spawned.append(
            local_env.tmux.spawn_agent(
                agent,
                initial_state=init_state,
                work_duration=30.0,
            )
        )

    # Also create a bare shell pane to confirm --all-panes behavior.
    local_env.tmux.run_tmux(
        "new-session", "-d", "-s", "plain_shell", "-n", "sh", "sh -c 'sleep 30'"
    )

    expected_by_pane = {
        s.pane_id: (
            "my-custom" if s.agent == "my-agent-cli" else s.agent,
            exp_state,
        )
        for s, (_, _, exp_state) in zip(spawned, specs)
    }

    entries = _wait_list_json(
        local_env,
        lambda rows: len(rows) >= len(specs)
        and all(
            any(
                r["pane_id"] == pid
                and r["agent"] == exp_agent
                and r["state"] == exp_state
                for r in rows
            )
            for pid, (exp_agent, exp_state) in expected_by_pane.items()
        ),
        timeout=10.0,
    )

    # Non-agent shell pane must be excluded by default.
    assert all(row["session"] != "plain_shell" for row in entries)

    # Verify footer token usage was parsed for built-in agents.
    claude_row = next(r for r in entries if r["agent"] == "claude")
    assert claude_row.get("tokens") is not None
    assert claude_row["tokens"].get("context_percent") == 42

    # --all-panes must include the bare shell pane.
    all_entries = _wait_list_json(
        local_env,
        lambda rows: any(r["session"] == "plain_shell" for r in rows),
        extra_args=("--all-panes",),
    )
    shell_row = next(r for r in all_entries if r["session"] == "plain_shell")
    assert shell_row["agent"] is None


@pytest.mark.local
def test_cli_explain_reports_detection_tier_and_captured_lines(
    local_env: IsolatedTestEnv,
) -> None:
    agent = local_env.tmux.spawn_agent(
        "claude",
        initial_state="waiting_permission",
        use_hooks=True,
        tag="EXPLAIN_CHECK",
    )

    # Wait until the simulator has rendered and written @atm_* options.
    _wait_list_json(
        local_env,
        lambda rows: any(
            r["pane_id"] == agent.pane_id and r.get("source") == "hook" for r in rows
        ),
    )

    res = local_env.run_cli("explain", "local", agent.pane_id)
    assert res.returncode == 0
    assert f"Pane: local {agent.pane_id}" in res.stdout or agent.pane_id in res.stdout
    assert "claude" in res.stdout.lower()
    assert "hook" in res.stdout.lower()
    assert "EXPLAIN_CHECK" in res.stdout


@pytest.mark.local
def test_osc94_detection_when_tmux_supports_it(
    local_env: IsolatedTestEnv, tmux_version: tuple[int, int] | None
) -> None:
    if tmux_version is None or tmux_version < (3, 7):
        pytest.skip(f"tmux >= 3.7 required for OSC 9;4 (found {tmux_version})")

    agent = local_env.tmux.spawn_agent(
        "codex",
        initial_state="working",
        use_osc94=True,
        work_duration=30.0,
    )

    entries = _wait_list_json(
        local_env,
        lambda rows: any(
            r["pane_id"] == agent.pane_id
            and r.get("source") == "osc94"
            and r.get("state") == "working"
            for r in rows
        ),
        timeout=8.0,
    )
    row = next(r for r in entries if r["pane_id"] == agent.pane_id)
    assert row["source"] == "osc94"
