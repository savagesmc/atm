"""Multi-host E2E tests across local + Ubuntu SSH + Fedora SSH containers."""

from __future__ import annotations

import hashlib
import json
import os
import stat
import time

import pytest

from conftest import TINY_PNG_BYTES, IsolatedTestEnv
from harness.tmux_env import RemoteTmuxEnv


def _write_multi_host_config(
    local_env: IsolatedTestEnv,
    remote_ubuntu: RemoteTmuxEnv,
    remote_fedora: RemoteTmuxEnv,
) -> None:
    local_env.write_fast_local_config(
        f"""
[[hosts]]
name = "ubuntu"
ssh_target = "{remote_ubuntu.ssh_target}"
poll_interval_ms = 300

[[hosts]]
name = "fedora"
ssh_target = "{remote_fedora.ssh_target}"
poll_interval_ms = 300
"""
    )


@pytest.mark.docker
@pytest.mark.ssh
def test_multi_host_cli_list_explain_and_control_socket_isolation(
    local_env: IsolatedTestEnv,
    remote_ubuntu: RemoteTmuxEnv,
    remote_fedora: RemoteTmuxEnv,
) -> None:
    _write_multi_host_config(local_env, remote_ubuntu, remote_fedora)

    loc_claude = local_env.tmux.spawn_agent(
        "claude", session="loc_claude", initial_state="waiting_permission", tag="LOC_CLAUDE"
    )
    ubu_codex = remote_ubuntu.spawn_agent(
        "codex",
        session="ubu_codex",
        initial_state="working",
        work_duration=30.0,
        tag="UBU_CODEX",
    )
    ubu_opencode = remote_ubuntu.spawn_agent(
        "opencode",
        session="ubu_opc",
        initial_state="error",
        tag="UBU_OPC",
    )
    fed_hermes = remote_fedora.spawn_agent(
        "hermes",
        session="fed_hermes",
        initial_state="waiting_permission",
        use_hooks=True,
        tag="FED_HERMES",
    )
    fed_agy = remote_fedora.spawn_agent(
        "agy",
        session="fed_agy",
        initial_state="idle",
        tag="FED_AGY",
    )

    expected = {
        ("local", loc_claude.pane_id): ("claude", "waiting(permission)"),
        ("ubuntu", ubu_codex.pane_id): ("codex", "working"),
        ("ubuntu", ubu_opencode.pane_id): ("opencode", "error"),
        ("fedora", fed_hermes.pane_id): ("hermes", "waiting(permission)"),
        ("fedora", fed_agy.pane_id): ("agy", "idle"),
    }

    deadline = time.monotonic() + 15.0
    rows: list[dict] = []
    while time.monotonic() < deadline:
        res = local_env.run_cli("list", "--json")
        rows = json.loads(res.stdout)
        found = {(r["host"], r["pane_id"]): (r["agent"], r["state"]) for r in rows}
        if all(found.get(k) == v for k, v in expected.items()):
            break
        time.sleep(0.25)
    else:
        raise AssertionError(f"Expected all 5 multi-host agents, got: {rows}")

    # Verify hook source on Fedora Hermes and explain over SSH for both remote hosts.
    fed_row = next(
        r for r in rows if r["host"] == "fedora" and r["pane_id"] == fed_hermes.pane_id
    )
    assert fed_row["source"] == "hook"

    exp_ubu = local_env.run_cli("explain", "ubuntu", ubu_codex.pane_id)
    assert "Host: ubuntu" in exp_ubu.stdout
    assert "UBU_CODEX" in exp_ubu.stdout

    exp_fed = local_env.run_cli("explain", "fedora", fed_hermes.pane_id)
    assert "Host: fedora" in exp_fed.stdout
    assert "FED_HERMES" in exp_fed.stdout

    # Verify isolated ControlMaster socket directory exists with strict 0700 mode.
    ctrl_dir = f"/tmp/atm-ssh-{os.getuid()}"
    assert os.path.isdir(ctrl_dir), f"expected SSH control dir at {ctrl_dir}"
    mode = stat.S_IMODE(os.stat(ctrl_dir).st_mode)
    assert mode == 0o700, f"expected 0700 permissions on {ctrl_dir}, got {oct(mode)}"


@pytest.mark.docker
@pytest.mark.ssh
def test_tui_remote_quick_action_and_multi_image_upload_over_ssh(
    local_env: IsolatedTestEnv,
    remote_ubuntu: RemoteTmuxEnv,
    remote_fedora: RemoteTmuxEnv,
) -> None:
    _write_multi_host_config(local_env, remote_ubuntu, remote_fedora)

    ubu_claude = remote_ubuntu.spawn_agent(
        "claude",
        session="ubu_perm",
        initial_state="waiting_permission",
        work_duration=0.4,
        tag="REMOTE_UBU_PERM",
    )
    fed_hermes = remote_fedora.spawn_agent(
        "hermes",
        session="fed_img",
        initial_state="idle",
        work_duration=0.4,
        tag="REMOTE_FED_IMG",
    )

    img1 = local_env.make_test_png("first.png")
    img2 = local_env.make_test_png("second.png")
    expected_sha = hashlib.sha256(TINY_PNG_BYTES).hexdigest()

    with local_env.spawn_tui(cols=150, rows=42) as tui:
        tui.wait_for_text("ubu_perm", timeout=15.0)
        tui.wait_for_text("fed_img", timeout=15.0)
        # Jump directly to the waiting ubuntu pane via Tab (attention jump).
        if "REMOTE_UBU_PERM" not in tui.screen_text():
            tui.send_key("Tab")
        tui.wait_for_text("REMOTE_UBU_PERM", timeout=10.0)

        # Send Quick-Action `y` over SSH to Ubuntu Claude.
        tui.send_key("a")
        tui.wait_for_text("Quick Action ->", timeout=5.0)
        tui.send_key("y")

        remote_ubuntu.wait_for_transcript(
            ubu_claude,
            lambda evs: any(
                e.get("type") == "decision" and e.get("decision") == "approved"
                for e in evs
            ),
            description="remote ubuntu claude approval",
        )
        tui.wait_for_text("Approved (y)", timeout=10.0)

        # Navigate to Fedora Hermes and send TWO images + prompt to exercise
        # Hermes MultiImageSlashCommand + remote SSH stdin upload.
        for _ in range(4):
            if "REMOTE_FED_IMG" in tui.screen_text():
                break
            tui.send_key("j")
            time.sleep(0.2)
        tui.wait_for_text("REMOTE_FED_IMG", timeout=8.0)

        tui.send_key("i")
        tui.wait_for_text("Send prompt to fedora:", timeout=5.0)
        tui.send_bracketed_paste(str(img1))
        tui.wait_for_text("first.png", timeout=5.0)
        tui.send_bracketed_paste(str(img2))
        tui.wait_for_text("second.png", timeout=5.0)
        tui.send_text("Compare both remote uploads")
        tui.send_key("Enter")

        events = remote_fedora.wait_for_transcript(
            fed_hermes,
            lambda evs: any(
                e.get("type") == "prompt"
                and "Compare both remote uploads" in e.get("text", "")
                for e in evs
            ),
            timeout=15.0,
            description="remote fedora hermes multi-image prompt",
        )

        image_cmds = [e for e in events if e.get("type") == "image_cmd"]
        assert len(image_cmds) == 2, f"expected 2 /image commands on hermes, got {image_cmds}"
        for cmd_ev in image_cmds:
            uploads = cmd_ev.get("uploads", [])
            assert len(uploads) == 1
            assert uploads[0]["exists"] is True
            assert uploads[0]["sha256"] == expected_sha

        tui.send_key("q")
        assert tui.wait_exit(timeout=5.0) == 0


@pytest.mark.docker
@pytest.mark.ssh
def test_tui_remote_launch_wizard_creates_git_worktree_on_ubuntu(
    local_env: IsolatedTestEnv,
    remote_ubuntu: RemoteTmuxEnv,
    remote_fedora: RemoteTmuxEnv,
) -> None:
    _write_multi_host_config(local_env, remote_ubuntu, remote_fedora)

    # Clean any stale worktree from earlier runs.
    remote_ubuntu.ssh_run(
        "rm -rf /home/testuser/projects/demo-repo-feat-remote-e2e && "
        "git -C /home/testuser/projects/demo-repo worktree prune && "
        "git -C /home/testuser/projects/demo-repo branch -D feat/remote-e2e 2>/dev/null || true"
    )

    with local_env.spawn_tui(cols=150, rows=42) as tui:
        tui.wait_for_text("ubuntu", timeout=15.0)

        # Open Launch Wizard (`N`), move to `ubuntu` (hosts sort: local, fedora, ubuntu), confirm.
        tui.send_key("N")
        tui.wait_for_text("Launch New Agent (1/5)", timeout=6.0)
        for _ in range(4):
            if any("▸" in line and "ubuntu" in line for line in tui.screen_lines()):
                break
            tui.send_key("Down")
            time.sleep(0.1)
        tui.send_key("Enter")

        # Wait for remote agent discovery on ubuntu, select Claude Code.
        tui.wait_for_text("Launch New Agent (2/5)", timeout=12.0)
        tui.wait_for_text("Claude Code", timeout=10.0)
        tui.send_key("Enter")

        # Enter remote repo directory.
        tui.wait_for_text("Launch New Agent (3/5)", timeout=6.0)
        tui.send_key("Ctrl+U")
        tui.send_text("/home/testuser/projects/demo-repo")
        tui.send_key("Enter")

        # Select Create git worktree + new branch.
        tui.wait_for_text("Launch New Agent (4/5)", timeout=10.0)
        tui.wait_for_text("Create git worktree", timeout=8.0)
        tui.send_key("Enter")

        tui.send_key("Ctrl+U")
        tui.send_text("feat/remote-e2e")
        tui.send_key("Enter")

        # Confirm default tmux session placement.
        tui.wait_for_text("Launch New Agent (5/5)", timeout=8.0)
        tui.send_key("Enter")

        tui.wait_for_text("Launched claude on ubuntu", timeout=15.0)

        # Confirm remote git worktree and @atm_launched=1 pane exist on ubuntu.
        check = remote_ubuntu.ssh_run(
            "test -d /home/testuser/projects/demo-repo-feat-remote-e2e && "
            "tmux list-panes -a -F '#{pane_id} #{@atm_launched}'"
        )
        assert " 1" in check.stdout, f"expected @atm_launched=1 on ubuntu, got {check.stdout!r}"

        tui.send_key("q")
        assert tui.wait_exit(timeout=5.0) == 0
