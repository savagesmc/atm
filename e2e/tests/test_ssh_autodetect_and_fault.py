"""E2E tests for active SSH auto-detection and SSH disconnect/recovery fault injection."""

from __future__ import annotations

import os
import shutil
import time

import pytest

from conftest import IsolatedTestEnv
from harness.ssh_control import InteractiveSshClient, send_sshd_control, wait_for_tcp
from harness.tmux_env import RemoteTmuxEnv


@pytest.mark.docker
@pytest.mark.ssh
def test_auto_detect_ssh_discovers_active_interactive_session(
    local_env: IsolatedTestEnv, remote_ubuntu: RemoteTmuxEnv
) -> None:
    # Enable auto_detect_ssh with zero statically configured [[hosts]].
    local_env.write_config(
        """
poll_interval_ms = 250
remote_poll_interval_ms = 300
working_hysteresis_ms = 400
auto_detect_ssh = true

[notifications]
enabled = false
backend = "none"
""".strip()
        + "\n"
    )

    remote_ubuntu.spawn_agent(
        "claude",
        session="auto_discovered",
        initial_state="waiting_permission",
        tag="AUTO_SSH_FOUND",
    )

    with InteractiveSshClient(remote_ubuntu.ssh_target):
        # Allow ssh process to connect so `ps` shows the active interactive client.
        time.sleep(0.6)
        with local_env.spawn_tui(cols=150, rows=42) as tui:
            # Auto-detected host shows `[auto]` in header and surfaces its remote pane.
            tui.wait_for_text("[auto]", timeout=15.0)
            tui.wait_for_text("auto_discovered", timeout=15.0)
            tui.wait_for_text("AUTO_SSH_FOUND", timeout=12.0)

            tui.send_key("q")
            assert tui.wait_exit(timeout=5.0) == 0


@pytest.mark.docker
@pytest.mark.ssh
@pytest.mark.fault
def test_ssh_fault_injection_offline_and_recovery(
    local_env: IsolatedTestEnv, remote_fedora: RemoteTmuxEnv
) -> None:
    local_env.write_fast_local_config(
        f"""
[[hosts]]
name = "fedora"
ssh_target = "{remote_fedora.ssh_target}"
poll_interval_ms = 300
"""
    )

    remote_fedora.spawn_agent(
        "codex",
        session="fed_resilient",
        initial_state="waiting_permission",
        tag="RESILIENT_AGENT",
    )

    fedora_host = remote_fedora.ssh_target
    try:
        with local_env.spawn_tui(cols=150, rows=42) as tui:
            # 1. Confirm host starts healthy and agent is visible.
            tui.wait_for_text("fed_resilient", timeout=15.0)
            tui.wait_for_text("RESILIENT_AGENT", timeout=12.0)

            # 2. Fault injection: stop sshd on remote-fedora and remove stale ControlMaster sockets.
            reply = send_sshd_control(fedora_host, "STOP_SSHD")
            assert "STOPPED" in reply
            wait_for_tcp(fedora_host, 22, expect_open=False, timeout=8.0)

            # Remove any lingering local control sockets so the probe immediately hits the closed port.
            ctrl_dir = f"/tmp/atm-ssh-{os.getuid()}"
            if os.path.isdir(ctrl_dir):
                shutil.rmtree(ctrl_dir, ignore_errors=True)

            # 3. Verify atm marks fedora [offline].
            tui.wait_for_text("fedora [offline]", timeout=15.0)

            # 4. Recovery: restart sshd on remote-fedora and press `r` to reset backoff immediately.
            reply = send_sshd_control(fedora_host, "START_SSHD")
            assert "STARTED" in reply
            wait_for_tcp(fedora_host, 22, expect_open=True, timeout=8.0)

            tui.send_key("r")
            tui.wait_until(
                lambda screen: "fedora [offline]" not in screen and "fed_resilient" in screen,
                timeout=15.0,
                description="fedora recovery from offline state",
            )

            tui.send_key("q")
            assert tui.wait_exit(timeout=5.0) == 0
    finally:
        # Always guarantee sshd is restarted even if assertions fail mid-test.
        try:
            send_sshd_control(fedora_host, "START_SSHD")
            wait_for_tcp(fedora_host, 22, expect_open=True, timeout=8.0)
        except Exception:
            pass
