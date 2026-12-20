"""End-to-end tests for atm install-hooks and uninstall-hooks locally and over SSH."""

from __future__ import annotations

import json
import shlex
from pathlib import Path

import pytest

from conftest import IsolatedTestEnv
from harness.tmux_env import RemoteTmuxEnv


@pytest.mark.local
def test_local_install_hooks_dry_run_install_idempotent_and_uninstall(
    local_env: IsolatedTestEnv,
) -> None:
    # Seed pre-existing user config to verify non-destructive merge and backup creation.
    claude_dir = local_env.home_dir / ".claude"
    claude_dir.mkdir(parents=True, exist_ok=True)
    claude_settings = claude_dir / "settings.json"
    claude_settings.write_text(
        json.dumps({"theme": "dark", "customKey": "preserve-me"}, indent=2) + "\n",
        encoding="utf-8",
    )

    # Always isolate HOME for local hook installation, including inside Docker.
    home_override = {"HOME": str(local_env.home_dir)}

    # 1. Dry-run must preview without modifying files.
    dry = local_env.run_cli("install-hooks", "--all", "--dry-run", extra_env=home_override)
    assert dry.returncode == 0
    assert json.loads(claude_settings.read_text(encoding="utf-8")) == {
        "theme": "dark",
        "customKey": "preserve-me",
    }

    # 2. Install hooks for all 6 agents.
    inst = local_env.run_cli("install-hooks", "--all", extra_env=home_override)
    assert inst.returncode == 0

    merged = json.loads(claude_settings.read_text(encoding="utf-8"))
    assert merged["customKey"] == "preserve-me"
    assert "hooks" in merged
    assert "UserPromptSubmit" in merged["hooks"]
    backups = list(claude_dir.glob("settings.json.bak.*"))
    assert len(backups) == 1, f"expected timestamped backup, found {backups}"

    opencode_plugin = local_env.home_dir / ".config" / "opencode" / "plugins" / "atm-status.js"
    pi_ext = local_env.home_dir / ".pi" / "agent" / "extensions" / "atm-status.ts"
    hermes_cfg = local_env.home_dir / ".hermes" / "config.yaml"
    codex_hooks = local_env.home_dir / ".codex" / "hooks.json"
    agy_hooks = local_env.home_dir / ".gemini" / "config" / "hooks.json"

    for p in (opencode_plugin, pi_ext, hermes_cfg, codex_hooks, agy_hooks):
        assert p.is_file(), f"expected installed hook file at {p}"

    # 3. Re-running install-hooks must be idempotent (unchanged).
    second = local_env.run_cli("install-hooks", "--all", extra_env=home_override)
    assert second.returncode == 0
    assert "unchanged" in second.stdout.lower()

    # 4. Uninstall hooks must remove managed plugins and restore user JSON settings.
    uninst = local_env.run_cli("uninstall-hooks", "--all", extra_env=home_override)
    assert uninst.returncode == 0

    restored = json.loads(claude_settings.read_text(encoding="utf-8"))
    assert restored["customKey"] == "preserve-me"
    assert not opencode_plugin.exists()
    assert not pi_ext.exists()


@pytest.mark.docker
@pytest.mark.ssh
def test_remote_install_and_uninstall_hooks_over_ssh(
    local_env: IsolatedTestEnv, remote_ubuntu: RemoteTmuxEnv
) -> None:
    local_env.write_fast_local_config(
        f"""
[[hosts]]
name = "ubuntu"
ssh_target = "{remote_ubuntu.ssh_target}"
poll_interval_ms = 300
"""
    )

    # Clean remote hook dirs before testing.
    remote_ubuntu.ssh_run(
        "rm -rf ~/.claude ~/.codex ~/.config/opencode ~/.pi ~/.hermes ~/.gemini"
    )

    # Install hooks remotely for claude + opencode.
    inst = local_env.run_cli(
        "install-hooks", "--host", "ubuntu", "--agent", "claude", "--agent", "opencode"
    )
    assert inst.returncode == 0

    check_files = remote_ubuntu.ssh_run(
        "test -f ~/.claude/settings.json && test -f ~/.config/opencode/plugins/atm-status.js && echo OK"
    )
    assert check_files.stdout.strip() == "OK"

    # Uninstall remotely and confirm managed plugin was removed.
    uninst = local_env.run_cli(
        "uninstall-hooks", "--host", "ubuntu", "--agent", "claude", "--agent", "opencode"
    )
    assert uninst.returncode == 0

    gone = remote_ubuntu.ssh_run(
        "test ! -e ~/.config/opencode/plugins/atm-status.js && echo REMOVED"
    )
    assert gone.stdout.strip() == "REMOVED"
