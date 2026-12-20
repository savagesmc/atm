"""End-to-end Windows tests for atm.exe (ConPTY TUI, CLI, hooks, and Windows OpenSSH)."""

from __future__ import annotations

import hashlib
import json
import os
import sys
import time

import pytest

from conftest import TINY_PNG_BYTES, WindowsTestEnv
from harness.ssh_control import send_sshd_control, wait_for_tcp
from harness.tmux_env import RemoteTmuxEnv

pytestmark = [
    pytest.mark.windows,
    pytest.mark.skipif(sys.platform != "win32", reason="Windows-only E2E test suite"),
]


def _write_windows_multi_host_config(
    windows_env: WindowsTestEnv,
    remote_ubuntu: RemoteTmuxEnv,
    remote_fedora: RemoteTmuxEnv,
) -> None:
    windows_env.write_fast_config(
        f"""
[[hosts]]
name = "ubuntu"
ssh_target = "{remote_ubuntu.ssh_target}"
poll_interval_ms = 350

[[hosts]]
name = "fedora"
ssh_target = "{remote_fedora.ssh_target}"
poll_interval_ms = 350
"""
    )


def test_windows_cli_init_and_empty_local_probe(windows_env: WindowsTestEnv) -> None:
    ver = windows_env.run_cli("--version", use_config=False)
    assert ver.returncode == 0
    assert "atm" in ver.stdout.lower()

    target = windows_env.root / "fresh-win-config.toml"
    init_res = windows_env.run_cli("--config", str(target), "init", use_config=False)
    assert init_res.returncode == 0
    assert target.is_file()

    again = windows_env.run_cli(
        "--config", str(target), "init", use_config=False, check=False
    )
    assert again.returncode != 0

    forced = windows_env.run_cli(
        "--config", str(target), "init", "--force", use_config=False
    )
    assert forced.returncode == 0

    # Windows has no local tmux server; `atm list --json` must succeed with an empty list.
    listed = windows_env.run_cli("list", "--json")
    assert json.loads(listed.stdout) == []


def test_windows_local_hooks_install_idempotent_and_uninstall(
    windows_env: WindowsTestEnv,
) -> None:
    # On Windows, `dirs::home_dir()` queries Win32 SHGetKnownFolderPath(FOLDERID_Profile)
    # rather than USERPROFILE/HOME env vars, so exercise the active profile cleanly and
    # restore pre-existing files on teardown.
    from pathlib import Path

    profile_home = Path.home()
    claude_dir = profile_home / ".claude"
    claude_settings = claude_dir / "settings.json"
    opencode_plugin = profile_home / ".config" / "opencode" / "plugins" / "atm-status.js"

    orig_claude = (
        claude_settings.read_text(encoding="utf-8") if claude_settings.is_file() else None
    )
    existing_backups = set(claude_dir.glob("settings.json.bak.*")) if claude_dir.is_dir() else set()

    try:
        claude_dir.mkdir(parents=True, exist_ok=True)
        claude_settings.write_text(
            json.dumps({"theme": "dark", "keepKey": True}, indent=2) + "\n",
            encoding="utf-8",
        )

        dry = windows_env.run_cli(
            "install-hooks", "--agent", "claude", "--agent", "opencode", "--dry-run"
        )
        assert dry.returncode == 0
        assert json.loads(claude_settings.read_text(encoding="utf-8")) == {
            "theme": "dark",
            "keepKey": True,
        }

        inst = windows_env.run_cli(
            "install-hooks", "--agent", "claude", "--agent", "opencode"
        )
        assert inst.returncode == 0
        merged = json.loads(claude_settings.read_text(encoding="utf-8"))
        assert merged["keepKey"] is True
        assert "hooks" in merged
        assert opencode_plugin.is_file()

        second = windows_env.run_cli(
            "install-hooks", "--agent", "claude", "--agent", "opencode"
        )
        assert second.returncode == 0
        assert "unchanged" in second.stdout.lower()

        uninst = windows_env.run_cli(
            "uninstall-hooks", "--agent", "claude", "--agent", "opencode"
        )
        assert uninst.returncode == 0
        restored = json.loads(claude_settings.read_text(encoding="utf-8"))
        assert restored["keepKey"] is True
        assert not opencode_plugin.exists()
    finally:
        if orig_claude is not None:
            claude_settings.write_text(orig_claude, encoding="utf-8")
        elif claude_settings.is_file():
            claude_settings.unlink()
        if claude_dir.is_dir():
            for bak in set(claude_dir.glob("settings.json.bak.*")) - existing_backups:
                bak.unlink(missing_ok=True)


def test_windows_conpty_tui_browse_toggles_and_clean_exit(
    windows_env: WindowsTestEnv,
) -> None:
    with windows_env.spawn_tui(cols=140, rows=40) as tui:
        tui.wait_for_text("Preview", timeout=10.0)

        tui.send_key("w")
        tui.wait_for_text("[wrap:off]", timeout=5.0)
        tui.send_key("w")

        tui.send_key("m")
        tui.wait_for_text("[mouse:off]", timeout=5.0)
        tui.send_key("m")

        tui.send_key("t")
        tui.wait_for_text("Theme:", timeout=5.0)

        tui.send_key("?")
        tui.wait_for_text("Open Prompt Composer", timeout=5.0)
        tui.send_key("Escape")

        tui.resize(110, 32)
        time.sleep(0.25)

        tui.send_key("q")
        assert tui.wait_exit(timeout=5.0) == 0


@pytest.mark.ssh
def test_windows_ssh_multi_host_list_explain_and_remote_hooks(
    windows_env: WindowsTestEnv,
    remote_ubuntu: RemoteTmuxEnv,
    remote_fedora: RemoteTmuxEnv,
) -> None:
    _write_windows_multi_host_config(windows_env, remote_ubuntu, remote_fedora)

    ubu_claude = remote_ubuntu.spawn_agent(
        "claude",
        session="win_ubu_claude",
        initial_state="waiting_permission",
        tag="WIN_UBU_CLAUDE",
    )
    fed_codex = remote_fedora.spawn_agent(
        "codex",
        session="win_fed_codex",
        initial_state="working",
        work_duration=30.0,
        tag="WIN_FED_CODEX",
    )

    expected = {
        ("ubuntu", ubu_claude.pane_id): ("claude", "waiting(permission)"),
        ("fedora", fed_codex.pane_id): ("codex", "working"),
    }

    deadline = time.monotonic() + 20.0
    rows: list[dict] = []
    while time.monotonic() < deadline:
        res = windows_env.run_cli("list", "--json")
        rows = json.loads(res.stdout)
        found = {(r["host"], r["pane_id"]): (r["agent"], r["state"]) for r in rows}
        if all(found.get(k) == v for k, v in expected.items()):
            break
        time.sleep(0.3)
    else:
        raise AssertionError(f"Windows ssh.exe did not detect remote panes: {rows}")

    exp = windows_env.run_cli("explain", "ubuntu", ubu_claude.pane_id)
    assert "Host: ubuntu" in exp.stdout
    assert "WIN_UBU_CLAUDE" in exp.stdout

    # Verify remote install-hooks & uninstall-hooks from Windows OpenSSH.
    remote_ubuntu.ssh_run("rm -rf ~/.claude ~/.config/opencode")
    inst = windows_env.run_cli(
        "install-hooks", "--host", "ubuntu", "--agent", "claude", "--agent", "opencode"
    )
    assert inst.returncode == 0
    check = remote_ubuntu.ssh_run(
        "test -f ~/.claude/settings.json && test -f ~/.config/opencode/plugins/atm-status.js && echo OK"
    )
    assert check.stdout.strip() == "OK"

    uninst = windows_env.run_cli(
        "uninstall-hooks", "--host", "ubuntu", "--agent", "claude", "--agent", "opencode"
    )
    assert uninst.returncode == 0


@pytest.mark.ssh
def test_windows_conpty_tui_remote_quick_action_drive_path_upload_and_launch(
    windows_env: WindowsTestEnv,
    remote_ubuntu: RemoteTmuxEnv,
    remote_fedora: RemoteTmuxEnv,
) -> None:
    _write_windows_multi_host_config(windows_env, remote_ubuntu, remote_fedora)

    ubu_claude = remote_ubuntu.spawn_agent(
        "claude",
        session="win_perm",
        initial_state="waiting_permission",
        work_duration=0.4,
        tag="WIN_TUI_PERM",
    )
    fed_hermes = remote_fedora.spawn_agent(
        "hermes",
        session="win_img",
        initial_state="idle",
        work_duration=0.4,
        tag="WIN_TUI_IMG",
    )

    remote_ubuntu.ssh_run(
        "rm -rf /home/testuser/projects/demo-repo-feat-win-e2e && "
        "git -C /home/testuser/projects/demo-repo worktree prune && "
        "git -C /home/testuser/projects/demo-repo branch -D feat/win-e2e 2>/dev/null || true"
    )

    # Windows drive-letter path (e.g. C:\Users\...\win-sample.png).
    png_path = windows_env.make_test_png("win-sample.png")
    assert ":" in str(png_path), f"expected Windows drive path, got {png_path}"
    expected_sha = hashlib.sha256(TINY_PNG_BYTES).hexdigest()

    with windows_env.spawn_tui(cols=150, rows=42) as tui:
        tui.wait_for_text("win_perm", timeout=20.0)
        tui.wait_for_text("win_img", timeout=20.0)
        if "WIN_TUI_PERM" not in tui.screen_text():
            tui.send_key("Tab")
        tui.wait_for_text("WIN_TUI_PERM", timeout=12.0)

        # Quick-Action `y` from Windows ConPTY over ssh.exe to Ubuntu Claude.
        tui.send_key("a")
        tui.wait_for_text("Quick Action ->", timeout=5.0)
        tui.send_key("y")

        remote_ubuntu.wait_for_transcript(
            ubu_claude,
            lambda evs: any(
                e.get("type") == "decision" and e.get("decision") == "approved"
                for e in evs
            ),
            timeout=15.0,
            description="ubuntu claude approval from Windows",
        )

        # Navigate to Fedora Hermes and paste Windows drive-letter PNG path + prompt.
        for _ in range(4):
            if "WIN_TUI_IMG" in tui.screen_text():
                break
            tui.send_key("j")
            time.sleep(0.25)
        tui.wait_for_text("WIN_TUI_IMG", timeout=10.0)

        # Place the Windows drive-letter PNG path on the Windows clipboard and paste via Ctrl+V
        # (Windows ConPTY delivers pasted clipboard files/paths through Ctrl+V, not VT bracketed paste).
        import subprocess as _sp

        _sp.run(
            [
                "powershell.exe",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                f"Set-Clipboard -Value '{str(png_path)}'",
            ],
            check=True,
        )

        tui.send_key("i")
        tui.wait_for_text("Send prompt to fedora:", timeout=5.0)
        tui.send_key("Ctrl+V")
        try:
            tui.wait_for_text("[1: win-sample.png", timeout=10.0)
        except AssertionError as exc:
            tui.send_key("Escape")
            time.sleep(0.3)
            raise AssertionError(f"{exc}\n--- AFTER ESC (TOAST) ---\n{tui.screen_lines()[-1]}") from exc
        tui.send_text("Uploaded from Windows ConPTY")
        tui.send_key("Enter")

        events = remote_fedora.wait_for_transcript(
            fed_hermes,
            lambda evs: any(
                e.get("type") == "prompt"
                and "Uploaded from Windows ConPTY" in e.get("text", "")
                for e in evs
            ),
            timeout=20.0,
            description="fedora hermes prompt with Windows PNG upload",
        )
        prompt_ev = next(
            e
            for e in events
            if e.get("type") == "prompt"
            and "Uploaded from Windows ConPTY" in e.get("text", "")
        )
        uploads = prompt_ev.get("uploads", [])
        assert len(uploads) == 1
        assert uploads[0]["exists"] is True
        assert uploads[0]["sha256"] == expected_sha

        # Launch a new agent + git worktree on ubuntu via Launch Wizard (`N`).
        tui.send_key("N")
        tui.wait_for_text("Launch New Agent (1/5)", timeout=6.0)
        for _ in range(4):
            if any("▸" in line and "ubuntu" in line for line in tui.screen_lines()):
                break
            tui.send_key("Down")
            time.sleep(0.15)
        tui.send_key("Enter")

        tui.wait_for_text("Launch New Agent (2/5)", timeout=15.0)
        tui.wait_for_text("Claude Code", timeout=12.0)
        tui.send_key("Enter")

        tui.wait_for_text("Launch New Agent (3/5)", timeout=6.0)
        tui.send_key("Ctrl+U")
        tui.send_text("/home/testuser/projects/demo-repo")
        tui.send_key("Enter")

        tui.wait_for_text("Launch New Agent (4/5)", timeout=12.0)
        tui.wait_for_text("Create git worktree", timeout=8.0)
        tui.send_key("Enter")

        tui.send_key("Ctrl+U")
        tui.send_text("feat/win-e2e")
        tui.send_key("Enter")

        tui.wait_for_text("Launch New Agent (5/5)", timeout=8.0)
        tui.send_key("Enter")

        tui.wait_for_text("Launched claude on ubuntu", timeout=20.0)

        check = remote_ubuntu.ssh_run(
            "test -d /home/testuser/projects/demo-repo-feat-win-e2e && "
            "tmux list-panes -a -F '#{pane_id} #{@atm_launched}'"
        )
        assert " 1" in check.stdout

        tui.send_key("q")
        assert tui.wait_exit(timeout=5.0) == 0


@pytest.mark.ssh
@pytest.mark.fault
def test_windows_ssh_fault_injection_offline_and_recovery(
    windows_env: WindowsTestEnv, remote_fedora: RemoteTmuxEnv
) -> None:
    ctrl_host = os.environ.get("ATM_E2E_FEDORA_CTRL_HOST")
    ctrl_port = int(os.environ.get("ATM_E2E_FEDORA_CTRL_PORT", "2223"))
    ssh_port = int(os.environ.get("ATM_E2E_FEDORA_SSH_PORT", "2222"))
    if not ctrl_host:
        pytest.skip("Set ATM_E2E_FEDORA_CTRL_HOST for Windows SSH fault-injection tests")

    windows_env.write_fast_config(
        f"""
[[hosts]]
name = "fedora"
ssh_target = "{remote_fedora.ssh_target}"
poll_interval_ms = 350
"""
    )

    remote_fedora.spawn_agent(
        "codex",
        session="win_fed_fault",
        initial_state="waiting_permission",
        tag="WIN_FAULT_AGENT",
    )

    try:
        with windows_env.spawn_tui(cols=150, rows=42) as tui:
            tui.wait_for_text("win_fed_fault", timeout=20.0)

            reply = send_sshd_control(ctrl_host, "STOP_SSHD", port=ctrl_port)
            assert "STOPPED" in reply
            assert send_sshd_control(ctrl_host, "STATUS", port=ctrl_port) == "STOPPED"

            tui.wait_for_text("fedora [offline]", timeout=20.0)

            reply = send_sshd_control(ctrl_host, "START_SSHD", port=ctrl_port)
            assert "STARTED" in reply
            wait_for_tcp(ctrl_host, ssh_port, expect_open=True, timeout=10.0)

            tui.send_key("r")
            tui.wait_until(
                lambda screen: "fedora [offline]" not in screen and "win_fed_fault" in screen,
                timeout=20.0,
                description="fedora recovery on Windows",
            )

            tui.send_key("q")
            assert tui.wait_exit(timeout=5.0) == 0
    finally:
        try:
            send_sshd_control(ctrl_host, "START_SSHD", port=ctrl_port)
            wait_for_tcp(ctrl_host, ssh_port, expect_open=True, timeout=10.0)
        except Exception:
            pass
