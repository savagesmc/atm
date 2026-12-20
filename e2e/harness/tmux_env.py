"""Isolated local and remote SSH tmux managers for spawning simulated agents."""

from __future__ import annotations

import json
import os
import shlex
import shutil
import subprocess
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable


@dataclass(frozen=True)
class SpawnedAgent:
    host: str
    agent: str
    session: str
    window: str
    pane_id: str
    transcript_path: str


def _parse_jsonl(raw: str) -> list[dict[str, Any]]:
    records: list[dict[str, Any]] = []
    for line in raw.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            records.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return records


class LocalTmuxEnv:
    """Manages an isolated local tmux server via TMUX_TMPDIR."""

    def __init__(self, tmp_path: Path, sim_bin_dir: Path) -> None:
        self.root = tmp_path
        # Keep TMUX_TMPDIR short to stay well under macOS's 104-byte sun_path limit.
        self.tmux_tmpdir = Path(tempfile.mkdtemp(prefix="atmt-", dir="/tmp"))
        self.transcripts_dir = tmp_path / "transcripts"
        self.transcripts_dir.mkdir(parents=True, exist_ok=True)
        self.sim_bin_dir = sim_bin_dir
        self._counter = 0

    def env(self, extra: dict[str, str] | None = None) -> dict[str, str]:
        env = dict(os.environ)
        env.pop("TMUX", None)
        env.pop("TMUX_PANE", None)
        env["TMUX_TMPDIR"] = str(self.tmux_tmpdir)
        env["PATH"] = f"{self.sim_bin_dir}:{env.get('PATH', '')}"
        if extra:
            env.update(extra)
        return env

    def run_tmux(self, *args: str, check: bool = True) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["tmux", *args],
            env=self.env(),
            text=True,
            capture_output=True,
            check=check,
        )

    def spawn_agent(
        self,
        agent: str,
        *,
        session: str | None = None,
        window: str | None = None,
        initial_state: str = "idle",
        use_hooks: bool = False,
        use_osc94: bool = False,
        work_duration: float = 0.5,
        alt_screen: bool = False,
        tag: str = "",
        cwd: Path | None = None,
        history_file: Path | None = None,
    ) -> SpawnedAgent:
        self._counter += 1
        session_name = session or f"e2e_{agent}_{self._counter}"
        window_name = window or agent
        transcript = self.transcripts_dir / f"{session_name}_{self._counter}.jsonl"
        sim_cmd = self._build_sim_command(
            agent=agent,
            initial_state=initial_state,
            transcript=str(transcript),
            use_hooks=use_hooks,
            use_osc94=use_osc94,
            work_duration=work_duration,
            alt_screen=alt_screen,
            tag=tag,
            history_file=str(history_file) if history_file else None,
        )
        # Run under a parent shell without `exec` so tmux/ps observe the agent as a
        # descendant process of the pane shell, matching interactive terminal usage.
        shell_cmd = f"sh -c {shlex.quote(sim_cmd + '; true')}"
        work_dir = str(cwd or self.root)

        has_sess = self.run_tmux("has-session", "-t", session_name, check=False)
        if has_sess.returncode == 0:
            res = self.run_tmux(
                "new-window",
                "-d",
                "-P",
                "-F",
                "#{pane_id}",
                "-t",
                session_name,
                "-n",
                window_name,
                "-c",
                work_dir,
                shell_cmd,
            )
        else:
            res = self.run_tmux(
                "new-session",
                "-d",
                "-P",
                "-F",
                "#{pane_id}",
                "-s",
                session_name,
                "-n",
                window_name,
                "-c",
                work_dir,
                "-x",
                "120",
                "-y",
                "20",
                shell_cmd,
            )
        pane_id = res.stdout.strip()
        assert pane_id.startswith("%"), f"unexpected pane id: {pane_id!r}"
        return SpawnedAgent(
            host="local",
            agent=agent,
            session=session_name,
            window=window_name,
            pane_id=pane_id,
            transcript_path=str(transcript),
        )

    def _build_sim_command(
        self,
        *,
        agent: str,
        initial_state: str,
        transcript: str,
        use_hooks: bool,
        use_osc94: bool,
        work_duration: float,
        alt_screen: bool,
        tag: str,
        history_file: str | None = None,
    ) -> str:
        agent_bin = str(self.sim_bin_dir / agent)
        argv = [
            agent_bin,
            "--state",
            initial_state,
            "--transcript",
            transcript,
            "--work-duration",
            str(work_duration),
        ]
        if use_hooks:
            argv.append("--hooks")
        if use_osc94:
            argv.append("--osc94")
        if alt_screen:
            argv.append("--alt-screen")
        if tag:
            argv.extend(["--tag", tag])
        if history_file:
            argv.extend(["--history-file", history_file])
        return " ".join(shlex.quote(part) for part in argv)

    def read_transcript(self, spawned: SpawnedAgent) -> list[dict[str, Any]]:
        path = Path(spawned.transcript_path)
        if not path.is_file():
            return []
        return _parse_jsonl(path.read_text(encoding="utf-8"))

    def wait_for_transcript(
        self,
        spawned: SpawnedAgent,
        predicate: Callable[[list[dict[str, Any]]], bool],
        *,
        timeout: float = 10.0,
        description: str = "transcript event",
    ) -> list[dict[str, Any]]:
        deadline = time.monotonic() + timeout
        events: list[dict[str, Any]] = []
        while time.monotonic() < deadline:
            events = self.read_transcript(spawned)
            if predicate(events):
                return events
            time.sleep(0.1)
        raise AssertionError(
            f"Timed out waiting for {description} on {spawned.host}:{spawned.pane_id}.\n"
            f"Transcript events: {events}"
        )

    def capture_pane(self, pane_id: str) -> str:
        return self.run_tmux("capture-pane", "-p", "-t", pane_id).stdout

    def list_sessions(self) -> list[str]:
        res = self.run_tmux("list-sessions", "-F", "#{session_name}", check=False)
        if res.returncode != 0:
            return []
        return [line.strip() for line in res.stdout.splitlines() if line.strip()]

    def cleanup(self) -> None:
        self.run_tmux("kill-server", check=False)
        shutil.rmtree(self.tmux_tmpdir, ignore_errors=True)


class RemoteTmuxEnv:
    """Manages tmux sessions and simulated agents on a remote SSH test host."""

    def __init__(self, host_name: str, ssh_target: str, remote_tmp_dir: str = "/tmp/atm-e2e") -> None:
        self.host_name = host_name
        self.ssh_target = ssh_target
        self.remote_tmp_dir = remote_tmp_dir
        self._counter = 0

    def ssh_run(self, script: str, *, check: bool = True) -> subprocess.CompletedProcess[str]:
        # Send UTF-8 bytes with LF endings so Windows text-mode CRLF translation
        # does not break POSIX `sh -s` on Linux remotes (`set -eu\r` -> exit 2).
        lf_script = script.replace("\r\n", "\n").encode("utf-8")
        proc = subprocess.run(
            [
                "ssh",
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=5",
                self.ssh_target,
                "sh",
                "-s",
            ],
            input=lf_script,
            capture_output=True,
            check=False,
        )
        completed = subprocess.CompletedProcess(
            args=proc.args,
            returncode=proc.returncode,
            stdout=proc.stdout.decode("utf-8", errors="replace"),
            stderr=proc.stderr.decode("utf-8", errors="replace"),
        )
        if check and completed.returncode != 0:
            raise subprocess.CalledProcessError(
                completed.returncode,
                completed.args,
                output=completed.stdout,
                stderr=completed.stderr,
            )
        return completed

    def reset(self) -> None:
        self.ssh_run(
            f"tmux kill-server 2>/dev/null || true; "
            f"rm -rf {shlex.quote(self.remote_tmp_dir)}; "
            f"mkdir -p {shlex.quote(self.remote_tmp_dir)}/transcripts",
            check=False,
        )

    def spawn_agent(
        self,
        agent: str,
        *,
        session: str | None = None,
        window: str | None = None,
        initial_state: str = "idle",
        use_hooks: bool = False,
        work_duration: float = 0.5,
        tag: str = "",
        cwd: str = "/home/testuser/projects/demo-repo",
    ) -> SpawnedAgent:
        self._counter += 1
        session_name = session or f"rem_{agent}_{self._counter}"
        window_name = window or agent
        transcript = f"{self.remote_tmp_dir}/transcripts/{session_name}_{self._counter}.jsonl"
        sim_args = [
            f"/usr/local/bin/{agent}",
            "--state",
            initial_state,
            "--transcript",
            transcript,
            "--work-duration",
            str(work_duration),
        ]
        if use_hooks:
            sim_args.append("--hooks")
        if tag:
            sim_args.extend(["--tag", tag])
        sim_cmd = " ".join(shlex.quote(a) for a in sim_args)
        shell_cmd = f"sh -c {shlex.quote(sim_cmd + '; true')}"

        script = f"""
set -eu
mkdir -p {shlex.quote(self.remote_tmp_dir)}/transcripts {shlex.quote(cwd)}
if tmux has-session -t {shlex.quote(session_name)} 2>/dev/null; then
  tmux new-window -d -P -F '#{{pane_id}}' -t {shlex.quote(session_name)} -n {shlex.quote(window_name)} -c {shlex.quote(cwd)} {shlex.quote(shell_cmd)}
else
  tmux new-session -d -P -F '#{{pane_id}}' -s {shlex.quote(session_name)} -n {shlex.quote(window_name)} -c {shlex.quote(cwd)} -x 120 -y 20 {shlex.quote(shell_cmd)}
fi
"""
        res = self.ssh_run(script)
        pane_id = res.stdout.strip()
        assert pane_id.startswith("%"), f"unexpected remote pane id on {self.host_name}: {pane_id!r}"
        return SpawnedAgent(
            host=self.host_name,
            agent=agent,
            session=session_name,
            window=window_name,
            pane_id=pane_id,
            transcript_path=transcript,
        )

    def read_transcript(self, spawned: SpawnedAgent) -> list[dict[str, Any]]:
        res = self.ssh_run(
            f"cat {shlex.quote(spawned.transcript_path)} 2>/dev/null || true",
            check=False,
        )
        return _parse_jsonl(res.stdout)

    def wait_for_transcript(
        self,
        spawned: SpawnedAgent,
        predicate: Callable[[list[dict[str, Any]]], bool],
        *,
        timeout: float = 12.0,
        description: str = "remote transcript event",
    ) -> list[dict[str, Any]]:
        deadline = time.monotonic() + timeout
        events: list[dict[str, Any]] = []
        while time.monotonic() < deadline:
            events = self.read_transcript(spawned)
            if predicate(events):
                return events
            time.sleep(0.15)
        raise AssertionError(
            f"Timed out waiting for {description} on {spawned.host}:{spawned.pane_id}.\n"
            f"Transcript events: {events}"
        )

    def cleanup(self) -> None:
        self.ssh_run("tmux kill-server 2>/dev/null || true", check=False)
