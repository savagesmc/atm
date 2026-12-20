#!/usr/bin/env python3
"""Test-only PID 1 supervisor for remote SSH E2E containers.

Installs the ephemeral test SSH public key for `testuser`, starts `sshd`,
and exposes a private-network TCP control socket on port 2222 so fault-injection
tests can cleanly stop and restart `sshd` without Docker socket access.
"""

from __future__ import annotations

import os
import pwd
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

CONTROL_PORT = int(os.environ.get("ATM_SSH_CONTROL_PORT", "2222"))
SHARED_PUBKEY = Path(os.environ.get("ATM_SHARED_PUBKEY", "/ssh-keys/id_ed25519.pub"))
TEST_USER = os.environ.get("ATM_TEST_USER", "testuser")


class SshdManager:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._proc: subprocess.Popen[bytes] | None = None

    def start(self) -> None:
        with self._lock:
            if self._proc is not None and self._proc.poll() is None:
                return
            Path("/run/sshd").mkdir(parents=True, exist_ok=True)
            self._proc = subprocess.Popen(["/usr/sbin/sshd", "-D", "-e"])

    def stop(self) -> None:
        with self._lock:
            if self._proc is not None and self._proc.poll() is None:
                self._proc.terminate()
                try:
                    self._proc.wait(timeout=3.0)
                except subprocess.TimeoutExpired:
                    self._proc.kill()
                    self._proc.wait(timeout=2.0)
            self._proc = None
            # Also sever any forked per-connection sshd session processes so active
            # ControlMaster connections drop immediately during fault tests.
            subprocess.run(["pkill", "-9", "-x", "sshd"], check=False)
            subprocess.run(["pkill", "-9", "-f", "sshd-session"], check=False)

    def is_running(self) -> bool:
        with self._lock:
            return self._proc is not None and self._proc.poll() is None


def install_authorized_key() -> None:
    deadline = time.monotonic() + 30.0
    while not SHARED_PUBKEY.is_file():
        if time.monotonic() > deadline:
            raise RuntimeError(f"Timed out waiting for shared SSH pubkey at {SHARED_PUBKEY}")
        time.sleep(0.1)

    pw = pwd.getpwnam(TEST_USER)
    ssh_dir = Path(pw.pw_dir) / ".ssh"
    ssh_dir.mkdir(parents=True, exist_ok=True)
    os.chown(ssh_dir, pw.pw_uid, pw.pw_gid)
    os.chmod(ssh_dir, 0o700)

    auth_keys = ssh_dir / "authorized_keys"
    shutil.copyfile(SHARED_PUBKEY, auth_keys)
    os.chown(auth_keys, pw.pw_uid, pw.pw_gid)
    os.chmod(auth_keys, 0o600)


def ensure_sample_git_repo() -> None:
    pw = pwd.getpwnam(TEST_USER)
    repo_dir = Path(pw.pw_dir) / "projects" / "demo-repo"
    if (repo_dir / ".git").is_dir():
        return
    repo_dir.mkdir(parents=True, exist_ok=True)
    env = {
        "HOME": pw.pw_dir,
        "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
        "GIT_AUTHOR_NAME": "ATM E2E",
        "GIT_AUTHOR_EMAIL": "e2e@example.com",
        "GIT_COMMITTER_NAME": "ATM E2E",
        "GIT_COMMITTER_EMAIL": "e2e@example.com",
    }
    subprocess.run(["git", "init", "-b", "main"], cwd=repo_dir, env=env, check=True)
    (repo_dir / "README.md").write_text("# Remote Demo Repo\n", encoding="utf-8")
    subprocess.run(["git", "add", "README.md"], cwd=repo_dir, env=env, check=True)
    subprocess.run(["git", "commit", "-m", "initial commit"], cwd=repo_dir, env=env, check=True)
    subprocess.run(
        ["chown", "-R", f"{pw.pw_uid}:{pw.pw_gid}", str(Path(pw.pw_dir) / "projects")],
        check=True,
    )


def wait_port_22(expect_open: bool, timeout: float = 5.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        is_open = False
        try:
            with socket.create_connection(("127.0.0.1", 22), timeout=0.25):
                is_open = True
        except OSError:
            is_open = False
        if is_open == expect_open:
            return True
        time.sleep(0.1)
    return False


def serve_control(mgr: SshdManager, stop_event: threading.Event) -> None:
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("0.0.0.0", CONTROL_PORT))
    srv.listen(8)
    srv.settimeout(0.5)

    try:
        while not stop_event.is_set():
            try:
                conn, _addr = srv.accept()
            except socket.timeout:
                continue
            with conn:
                conn.settimeout(2.0)
                try:
                    raw = conn.recv(1024).decode("utf-8", errors="replace").strip().upper()
                except OSError:
                    continue
                if raw == "STOP_SSHD":
                    mgr.stop()
                    wait_port_22(expect_open=False, timeout=4.0)
                    conn.sendall(b"OK STOPPED\n")
                elif raw == "START_SSHD":
                    mgr.start()
                    wait_port_22(expect_open=True, timeout=5.0)
                    conn.sendall(b"OK STARTED\n")
                elif raw == "STATUS":
                    reply = b"RUNNING\n" if mgr.is_running() else b"STOPPED\n"
                    conn.sendall(reply)
                else:
                    conn.sendall(b"ERR UNKNOWN\n")
    finally:
        srv.close()


def main() -> int:
    # Ensure host keys exist (required on Fedora where sshd does not pre-generate them).
    subprocess.run(["ssh-keygen", "-A"], check=True)
    install_authorized_key()
    ensure_sample_git_repo()

    mgr = SshdManager()
    mgr.start()
    wait_port_22(expect_open=True, timeout=5.0)

    stop_event = threading.Event()

    def _handle_signal(_signum: int, _frame: object) -> None:
        stop_event.set()

    signal.signal(signal.SIGTERM, _handle_signal)
    signal.signal(signal.SIGINT, _handle_signal)

    try:
        serve_control(mgr, stop_event)
    finally:
        mgr.stop()
    return 0


if __name__ == "__main__":
    sys.exit(main())
