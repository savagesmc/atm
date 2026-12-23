"""End-to-end real-PTY TUI tests for atm against multiple live local agent sessions."""

from __future__ import annotations

import os
import signal
import time

import pytest

from conftest import IsolatedTestEnv


@pytest.mark.local
def test_tui_multi_agent_navigation_quick_action_and_composer(
    local_env: IsolatedTestEnv,
) -> None:
    # Spawn 3 concurrent agent sessions with distinct urgency states:
    # 1. claude waiting for permission (highest urgency -> sorted first)
    # 2. codex waiting on interactive question
    # 3. hermes idle, ready for prompt + image attachment
    claude = local_env.tmux.spawn_agent(
        "claude",
        session="sess_claude",
        initial_state="waiting_permission",
        work_duration=0.4,
        tag="CLAUDE_PERM",
    )
    codex = local_env.tmux.spawn_agent(
        "codex",
        session="sess_codex",
        initial_state="waiting_question",
        tag="CODEX_Q",
    )
    hermes = local_env.tmux.spawn_agent(
        "hermes",
        session="sess_hermes",
        initial_state="idle",
        work_duration=0.4,
        tag="HERMES_IDLE",
    )

    png_path = local_env.make_test_png("diagram.png")

    with local_env.spawn_tui(cols=140, rows=40) as tui:
        # All three sessions appear in the roster and preview shows the highest-urgency waiting pane.
        tui.wait_for_text("sess_claude", timeout=10.0)
        tui.wait_for_text("sess_codex", timeout=10.0)
        tui.wait_for_text("sess_hermes", timeout=10.0)
        tui.wait_for_text("[WAIT]", timeout=10.0)

        # Ensure claude (permission) is selected, open Quick-Action (`a`), and approve with `y`.
        tui.wait_for_text("CLAUDE_PERM", timeout=8.0)
        tui.send_key("a")
        tui.wait_for_text("Quick Action ->", timeout=5.0)
        tui.send_key("y")

        # Verify simulator received `y`, approved, worked, and settled to Done -> preview shows Approved.
        local_env.tmux.wait_for_transcript(
            claude,
            lambda evs: any(
                e.get("type") == "decision" and e.get("decision") == "approved"
                for e in evs
            ),
            description="claude approval decision",
        )
        tui.wait_for_text("Approved (y)", timeout=8.0)

        # Jump to next attention pane (`Tab`) -> should land on codex question dialog.
        tui.send_key("Tab")
        tui.wait_for_text("CODEX_Q", timeout=8.0)

        # Open Quick-Action (`a`), navigate Down (keeps bar open!), then confirm with Enter.
        tui.send_key("a")
        tui.wait_for_text("Quick Action ->", timeout=5.0)
        tui.send_key("Down")
        time.sleep(0.2)
        assert "Quick Action ->" in tui.screen_text(), "Down must keep Quick-Action bar open"
        tui.send_key("Enter")

        local_env.tmux.wait_for_transcript(
            codex,
            lambda evs: any(
                e.get("type") == "choice" and e.get("choice") == 2 for e in evs
            ),
            description="codex choice 2",
        )

        # Navigate down to hermes, open Composer (`i`), bracket-paste an image path + prompt, submit.
        for _ in range(4):
            if "HERMES_IDLE" in tui.screen_text():
                break
            tui.send_key("j")
            time.sleep(0.15)
        tui.wait_for_text("HERMES_IDLE", timeout=6.0)

        tui.send_key("i")
        tui.wait_for_text("Send prompt to local:", timeout=5.0)
        tui.send_bracketed_paste(str(png_path))
        tui.wait_for_text("diagram.png", timeout=5.0)
        tui.send_text("Inspect this screenshot please")
        tui.send_key("Enter")

        # Confirm hermes received the staged /tmp/atm-uploads PNG and prompt text.
        events = local_env.tmux.wait_for_transcript(
            hermes,
            lambda evs: any(
                e.get("type") == "prompt"
                and "Inspect this screenshot please" in e.get("text", "")
                for e in evs
            ),
            description="hermes prompt with uploaded image",
        )
        prompt_ev = next(
            e
            for e in events
            if e.get("type") == "prompt"
            and "Inspect this screenshot please" in e.get("text", "")
        )
        uploads = prompt_ev.get("uploads", [])
        assert len(uploads) == 1, f"expected 1 staged image upload, got {uploads}"
        assert uploads[0]["exists"] is True
        assert uploads[0]["size"] > 0

        # Test UI toggles: wrap (`w`), mouse (`m`), theme (`t`), help (`?`), resize, clean quit (`q`).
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
        time.sleep(0.2)
        tui.send_key("q")
        assert tui.wait_exit(timeout=5.0) == 0


@pytest.mark.local
def test_tui_launch_wizard_creates_git_worktree_and_syncs_detached_size(
    local_env: IsolatedTestEnv,
) -> None:
    repo = local_env.init_git_repo("demo-app", branch="main")

    with local_env.spawn_tui(cols=140, rows=40, cwd=repo) as tui:
        tui.wait_for_text("Preview", timeout=8.0)

        # Step 1/5: Open Launch New Agent wizard (`N`), confirm `local` host.
        tui.send_key("N")
        tui.wait_for_text("Launch New Agent (1/5)", timeout=6.0)
        tui.send_key("Enter")

        # Step 2/5: Wait for installed agent discovery, pick first agent (Claude Code).
        tui.wait_for_text("Launch New Agent (2/5)", timeout=8.0)
        tui.wait_for_text("Claude Code", timeout=8.0)
        tui.send_key("Enter")

        # Step 3/5: Directory — type path to our test git repo and confirm.
        tui.wait_for_text("Launch New Agent (3/5)", timeout=6.0)
        tui.send_key("Ctrl+U")
        tui.send_text(str(repo))
        tui.send_key("Enter")

        # Step 4/5: Git Options — first option is Create git worktree + new branch.
        tui.wait_for_text("Launch New Agent (4/5)", timeout=8.0)
        tui.wait_for_text("Create git worktree", timeout=6.0)
        tui.send_key("Enter")

        # Branch Name step: enter a feature branch name.
        tui.send_key("Ctrl+U")
        tui.send_text("feat/e2e-wizard")
        tui.send_key("Enter")

        # Step 5/5: Tmux Target — confirm default new detached session.
        tui.wait_for_text("Launch New Agent (5/5)", timeout=6.0)
        tui.send_key("Enter")

        # Wait for toast + newly launched agent pane to appear in roster.
        tui.wait_for_text("Launched claude on local", timeout=12.0)

        # Verify sibling git worktree was created on disk.
        expected_wt = repo.parent / "demo-app-feat-e2e-wizard"
        assert expected_wt.is_dir(), f"expected worktree at {expected_wt}"

        # Verify the newly launched detached tmux pane is tagged with @atm_launched=1.
        pane_info = local_env.tmux.run_tmux(
            "list-panes", "-a", "-F", "#{pane_id} #{@atm_launched} #{pane_width}x#{pane_height}"
        ).stdout.strip()
        assert " 1 " in pane_info, f"expected @atm_launched=1 pane, got: {pane_info!r}"

        # Trigger a terminal resize and verify atm resizes the detached launched pane.
        before_dims = pane_info.splitlines()[0].split()[-1]
        tui.resize(100, 30)
        deadline = time.monotonic() + 6.0
        after_dims = before_dims
        while time.monotonic() < deadline:
            cur = local_env.tmux.run_tmux(
                "list-panes", "-a", "-F", "#{pane_width}x#{pane_height}"
            ).stdout.strip()
            if cur and cur != before_dims:
                after_dims = cur
                break
            time.sleep(0.2)
        assert after_dims != before_dims, (
            f"expected detached @atm_launched pane to resize after SIGWINCH (stayed {before_dims})"
        )

        tui.send_key("q")
        assert tui.wait_exit(timeout=5.0) == 0


@pytest.mark.local
def test_tui_local_jump_switches_tmux_client_when_inside_tmux(
    local_env: IsolatedTestEnv,
) -> None:
    target = local_env.tmux.spawn_agent(
        "claude",
        session="jump_target",
        window="work",
        initial_state="waiting_permission",
        tag="JUMP_DEST",
    )

    # Start a second tmux session that hosts atm itself, then attach a PTY client to it
    # so `$TMUX` is legitimately set inside atm and `switch-client` has a live client.
    atm_cmd = f"{local_env.atm_bin} --config {local_env.config_path}"
    local_env.tmux.run_tmux(
        "new-session",
        "-d",
        "-s",
        "atm_host",
        "-n",
        "dash",
        "-x",
        "140",
        "-y",
        "40",
        atm_cmd,
    )

    with local_env.tmux.env() and _attach_tmux_pty(local_env, "atm_host") as client_pty:
        client_pty.wait_for_text("jump_target", timeout=10.0)
        client_pty.wait_for_text("JUMP_DEST", timeout=10.0)

        # Press `g` in atm to jump the attached tmux client to `jump_target`.
        client_pty.send_key("g")

        deadline = time.monotonic() + 8.0
        active_session = ""
        while time.monotonic() < deadline:
            out = local_env.tmux.run_tmux(
                "list-clients", "-F", "#{session_name}:#{pane_id}", check=False
            ).stdout.strip()
            if f"jump_target:{target.pane_id}" in out:
                active_session = out
                break
            time.sleep(0.15)
        assert f"jump_target:{target.pane_id}" in active_session, (
            f"expected tmux client to jump to jump_target:{target.pane_id}, clients={active_session!r}"
        )


def _pid_is_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def _wait_for_pid_exit(pid: int, timeout: float = 3.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if not _pid_is_alive(pid):
            return True
        time.sleep(0.1)
    return not _pid_is_alive(pid)


@pytest.mark.local
def test_tui_exits_when_host_tmux_session_is_killed(
    local_env: IsolatedTestEnv,
) -> None:
    """Closing the hosting tmux session/PTY must not orphan atm spinning on EOF."""
    local_env.tmux.spawn_agent(
        "claude",
        session="bg_agent",
        window="work",
        initial_state="idle",
        tag="BG_AGENT",
    )

    atm_cmd = f"{local_env.atm_bin} --config {local_env.config_path}"
    atm_pid = int(
        local_env.tmux.run_tmux(
            "new-session",
            "-d",
            "-P",
            "-F",
            "#{pane_pid}",
            "-s",
            "atm_host",
            "-n",
            "dash",
            "-x",
            "140",
            "-y",
            "40",
            atm_cmd,
        ).stdout.strip()
    )

    try:
        with _attach_tmux_pty(local_env, "atm_host") as client_pty:
            client_pty.wait_for_text("bg_agent", timeout=10.0)
            # Killing the hosting tmux session revokes atm's PTY and delivers SIGHUP
            # without sending q/Ctrl+C to atm.
            local_env.tmux.run_tmux("kill-session", "-t", "atm_host")

        assert _wait_for_pid_exit(atm_pid, timeout=3.0), (
            f"atm pid {atm_pid} stayed alive after hosting tmux session was killed"
        )
    finally:
        if _pid_is_alive(atm_pid):
            try:
                os.kill(atm_pid, signal.SIGKILL)
            except ProcessLookupError:
                pass


def _attach_tmux_pty(local_env: IsolatedTestEnv, session_name: str):
    from harness.pty_driver import AtmPtySession

    return AtmPtySession(
        ["tmux", "attach-session", "-t", session_name],
        env=local_env.base_env(),
        cwd=str(local_env.root),
        cols=140,
        rows=40,
    )
