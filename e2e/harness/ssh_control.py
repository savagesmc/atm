"""Control helpers for remote SSH test containers and fault injection."""

from __future__ import annotations

import os
import socket
import subprocess
import sys
import time

if sys.platform != "win32":
    import pty


def send_sshd_control(host: str, command: str, *, port: int = 2222, timeout: float = 5.0) -> str:
    """Send a control command (STOP_SSHD | START_SSHD | STATUS) to a test SSH container."""
    with socket.create_connection((host, port), timeout=timeout) as sock:
        sock.settimeout(timeout)
        sock.sendall((command.strip() + "\n").encode("utf-8"))
        data = sock.recv(4096)
        return data.decode("utf-8", errors="replace").strip()


def wait_for_tcp(host: str, port: int, *, expect_open: bool, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        is_open = False
        try:
            with socket.create_connection((host, port), timeout=0.5):
                is_open = True
        except OSError:
            is_open = False
        if is_open == expect_open:
            return
        time.sleep(0.15)
    state = "open" if expect_open else "closed"
    raise AssertionError(f"Timed out waiting for {host}:{port} to become {state}")


class InteractiveSshClient:
    """Keeps a live interactive `ssh <target>` process running in a PTY for auto-detection tests."""

    def __init__(self, target: str) -> None:
        self.target = target
        self._master_fd, slave_fd = pty.openpty()
        try:
            # No -N / -T / ControlMaster=yes so atm's auto_detect_ssh recognizes it as interactive.
            self._proc = subprocess.Popen(
                ["ssh", target],
                stdin=slave_fd,
                stdout=slave_fd,
                stderr=slave_fd,
                close_fds=True,
                start_new_session=True,
            )
        finally:
            os.close(slave_fd)

    def stop(self) -> None:
        if self._proc.poll() is None:
            self._proc.terminate()
            try:
                self._proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                self._proc.kill()
                self._proc.wait(timeout=2.0)
        try:
            os.close(self._master_fd)
        except OSError:
            pass

    def __enter__(self) -> InteractiveSshClient:
        return self

    def __exit__(self, *_exc: object) -> None:
        self.stop()
