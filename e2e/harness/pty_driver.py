"""Cross-platform PTY + pyte virtual terminal driver for interactive atm TUI tests.

Uses POSIX pty/termios on Unix (Linux/macOS) and Windows ConPTY via `pywinpty`
on Windows so the same screen assertions work identically across targets.
"""

from __future__ import annotations

import errno
import os
import re
import signal
import subprocess
import sys
import threading
import time
from typing import Any, Callable

import pyte

IS_WINDOWS = sys.platform == "win32"

if not IS_WINDOWS:
    import fcntl
    import pty
    import select
    import struct
    import termios

SPECIAL_KEYS: dict[str, bytes] = {
    "Enter": b"\r",
    "Escape": b"\x1b",
    "Tab": b"\t",
    "BackTab": b"\x1b[Z",
    "Backspace": b"\x7f",
    "Delete": b"\x1b[3~",
    "Up": b"\x1b[A",
    "Down": b"\x1b[B",
    "Right": b"\x1b[C",
    "Left": b"\x1b[D",
    "Home": b"\x1b[H",
    "End": b"\x1b[F",
    "PageUp": b"\x1b[5~",
    "PageDown": b"\x1b[6~",
    "Ctrl+C": b"\x03",
    "Ctrl+S": b"\x13",
    "Ctrl+U": b"\x15",
    "Ctrl+V": b"\x16",
    "Ctrl+W": b"\x17",
    "Ctrl+X": b"\x18",
    "Ctrl+B": b"\x02",
    "Ctrl+F": b"\x06",
    "Ctrl+D": b"\x04",
}


def _set_unix_winsize(fd: int, cols: int, rows: int) -> None:
    winsize = struct.pack("HHHH", rows, cols, 0, 0)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, winsize)


class _CompatScreen(pyte.Screen):
    """pyte.Screen subclass that accepts private CSI DSR queries (e.g. tmux's CSI ?6n)."""

    def report_device_status(self, mode: int, private: bool = False, **_kwargs: object) -> None:
        if mode == 6:
            prefix = "?" if private else ""
            self.write_process_input(
                f"\x1b[{prefix}{self.cursor.y + 1};{self.cursor.x + 1}R"
            )
        elif mode == 5:
            self.write_process_input("\x1b[0n")


class AtmPtySession:
    """Runs atm (or another terminal command) inside a live PTY/ConPTY backed by pyte."""

    def __init__(
        self,
        cmd: list[str],
        *,
        env: dict[str, str],
        cwd: str | None = None,
        cols: int = 140,
        rows: int = 40,
    ) -> None:
        self.cmd = cmd
        self.cols = cols
        self.rows = rows
        self._lock = threading.Lock()
        self._screen = _CompatScreen(cols, rows)
        self._stream = pyte.ByteStream(self._screen)
        self._raw_chunks: list[bytes] = []
        self._stop_reader = threading.Event()
        self._master_fd: int | None = None
        self._proc: subprocess.Popen[bytes] | None = None
        self._win_pty: Any = None

        child_env = dict(env)
        child_env["TERM"] = "xterm-256color"
        child_env["COLORTERM"] = "truecolor"

        if IS_WINDOWS:
            self._start_windows(cmd, child_env, cwd, cols, rows)
        else:
            self._start_unix(cmd, child_env, cwd, cols, rows)

        self._reader = threading.Thread(target=self._read_loop, daemon=True)
        self._reader.start()

    def _start_unix(
        self,
        cmd: list[str],
        child_env: dict[str, str],
        cwd: str | None,
        cols: int,
        rows: int,
    ) -> None:
        master_fd, slave_fd = pty.openpty()
        _set_unix_winsize(slave_fd, cols, rows)
        self._master_fd = master_fd

        def _reply_to_pty(data: str) -> None:
            if self._master_fd is None:
                return
            try:
                os.write(self._master_fd, data.encode("utf-8"))
            except OSError:
                pass

        self._screen.write_process_input = _reply_to_pty

        try:
            self._proc = subprocess.Popen(
                cmd,
                stdin=slave_fd,
                stdout=slave_fd,
                stderr=slave_fd,
                cwd=cwd,
                env=child_env,
                close_fds=True,
                start_new_session=True,
            )
        finally:
            os.close(slave_fd)

    def _start_windows(
        self,
        cmd: list[str],
        child_env: dict[str, str],
        cwd: str | None,
        cols: int,
        rows: int,
    ) -> None:
        from winpty import PtyProcess  # type: ignore[import-not-found]

        self._win_pty = PtyProcess.spawn(
            cmd,
            cwd=cwd,
            env=child_env,
            dimensions=(rows, cols),
        )

        def _reply_to_conpty(data: str) -> None:
            if self._win_pty is None:
                return
            try:
                self._win_pty.write(data)
            except Exception:
                pass

        self._screen.write_process_input = _reply_to_conpty

    def _read_loop(self) -> None:
        if IS_WINDOWS:
            self._read_loop_windows()
        else:
            self._read_loop_unix()

    def _read_loop_unix(self) -> None:
        fd = self._master_fd
        if fd is None:
            return
        while not self._stop_reader.is_set():
            try:
                ready, _, _ = select.select([fd], [], [], 0.05)
            except (OSError, ValueError):
                break
            if not ready:
                continue
            try:
                data = os.read(fd, 8192)
            except OSError as exc:
                if exc.errno == errno.EIO:
                    break
                break
            if not data:
                break
            with self._lock:
                self._raw_chunks.append(data)
                self._stream.feed(data)

    def _read_loop_windows(self) -> None:
        assert self._win_pty is not None
        while not self._stop_reader.is_set():
            try:
                text = self._win_pty.read(4096)
            except EOFError:
                break
            except Exception:
                if not self._win_pty.isalive():
                    break
                time.sleep(0.03)
                continue
            if not text:
                if not self._win_pty.isalive():
                    break
                time.sleep(0.02)
                continue
            data = text.encode("utf-8", errors="replace") if isinstance(text, str) else text
            with self._lock:
                self._raw_chunks.append(data)
                self._stream.feed(data)

    def _poll_exit(self) -> int | None:
        if IS_WINDOWS:
            if self._win_pty is None:
                return 0
            if self._win_pty.isalive():
                return None
            return self._win_pty.exitstatus if self._win_pty.exitstatus is not None else 0
        assert self._proc is not None
        return self._proc.poll()

    def screen_lines(self) -> list[str]:
        with self._lock:
            return [line.rstrip() for line in self._screen.display]

    def screen_text(self) -> str:
        return "\n".join(self.screen_lines())

    def raw_output(self) -> bytes:
        with self._lock:
            return b"".join(self._raw_chunks)

    def send_raw(self, data: bytes) -> None:
        if IS_WINDOWS:
            assert self._win_pty is not None
            self._win_pty.write(data.decode("utf-8", errors="replace"))
        else:
            assert self._master_fd is not None
            os.write(self._master_fd, data)

    def send_text(self, text: str) -> None:
        self.send_raw(text.encode("utf-8"))

    def send_key(self, key: str) -> None:
        payload = SPECIAL_KEYS.get(key)
        if payload is not None:
            self.send_raw(payload)
        else:
            self.send_text(key)

    def send_bracketed_paste(self, text: str) -> None:
        payload = b"\x1b[200~" + text.encode("utf-8") + b"\x1b[201~"
        self.send_raw(payload)

    def resize(self, cols: int, rows: int) -> None:
        self.cols = cols
        self.rows = rows
        with self._lock:
            self._screen.resize(rows, cols)
        if IS_WINDOWS:
            if self._win_pty is not None and self._win_pty.isalive():
                self._win_pty.setwinsize(rows, cols)
        else:
            assert self._master_fd is not None
            _set_unix_winsize(self._master_fd, cols, rows)
            if self._proc is not None and self._proc.poll() is None:
                try:
                    os.killpg(os.getpgid(self._proc.pid), signal.SIGWINCH)
                except ProcessLookupError:
                    pass

    def wait_until(
        self,
        predicate: Callable[[str], bool],
        *,
        timeout: float = 10.0,
        interval: float = 0.08,
        description: str = "condition",
    ) -> str:
        deadline = time.monotonic() + timeout
        last_screen = ""
        while time.monotonic() < deadline:
            last_screen = self.screen_text()
            if predicate(last_screen):
                return last_screen
            rc = self._poll_exit()
            if rc is not None:
                time.sleep(0.1)
                last_screen = self.screen_text()
                if predicate(last_screen):
                    return last_screen
                raise AssertionError(
                    f"Process exited early (rc={rc}) while waiting for {description}.\n"
                    f"--- SCREEN ---\n{last_screen}\n--- END SCREEN ---"
                )
            time.sleep(interval)
        raise AssertionError(
            f"Timed out after {timeout:.1f}s waiting for {description}.\n"
            f"--- SCREEN ---\n{last_screen}\n--- END SCREEN ---"
        )

    def wait_for_text(self, needle: str, *, timeout: float = 10.0) -> str:
        return self.wait_until(
            lambda screen: needle in screen,
            timeout=timeout,
            description=f"text {needle!r}",
        )

    def wait_for_regex(self, pattern: str, *, timeout: float = 10.0) -> str:
        compiled = re.compile(pattern, re.MULTILINE)
        return self.wait_until(
            lambda screen: compiled.search(screen) is not None,
            timeout=timeout,
            description=f"regex {pattern!r}",
        )

    def wait_exit(self, *, timeout: float = 5.0) -> int:
        if IS_WINDOWS:
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                rc = self._poll_exit()
                if rc is not None:
                    return rc
                time.sleep(0.05)
            raise subprocess.TimeoutExpired(self.cmd, timeout)
        assert self._proc is not None
        return self._proc.wait(timeout=timeout)

    def close(self) -> int:
        try:
            if IS_WINDOWS:
                if self._win_pty is not None:
                    if self._win_pty.isalive():
                        try:
                            self.send_key("Ctrl+C")
                        except Exception:
                            pass
                        try:
                            self.wait_exit(timeout=2.0)
                        except subprocess.TimeoutExpired:
                            self._win_pty.terminate(force=True)
                    rc = self._poll_exit()
                    return rc if rc is not None else -1
                return 0

            assert self._proc is not None
            if self._proc.poll() is None:
                try:
                    self.send_key("Ctrl+C")
                except OSError:
                    pass
                try:
                    self._proc.wait(timeout=2.0)
                except subprocess.TimeoutExpired:
                    self._proc.terminate()
                    try:
                        self._proc.wait(timeout=2.0)
                    except subprocess.TimeoutExpired:
                        self._proc.kill()
                        self._proc.wait(timeout=2.0)
            return self._proc.returncode if self._proc.returncode is not None else -1
        finally:
            self._stop_reader.set()
            if self._master_fd is not None:
                try:
                    os.close(self._master_fd)
                except OSError:
                    pass
                self._master_fd = None
            self._reader.join(timeout=1.0)

    def __enter__(self) -> AtmPtySession:
        return self

    def __exit__(self, *_exc: object) -> None:
        self.close()
