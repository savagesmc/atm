#!/usr/bin/env python3
"""Deterministic interactive coding-agent TUI simulator for atm E2E tests.

Invoked via agent-named shims (claude, codex, opencode, pi, hermes, agy, or
my-agent-cli) so tmux and ps see realistic agent process command lines.
Reads raw keystrokes and bracketed pastes from the pane TTY, renders
agent-authentic screens, optionally updates @atm_* tmux hooks, and appends
structured JSONL events to ATM_SIM_TRANSCRIPT for test assertions.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import select
import signal
import subprocess
import sys
import termios
import time
import tty
from pathlib import Path
from typing import Any

BRACKET_PASTE_START = b"\x1b[200~"
BRACKET_PASTE_END = b"\x1b[201~"
UPLOAD_PATH_RE = re.compile(r"/tmp/atm-uploads/[^\s'\"`]+")


AGENT_PROFILES: dict[str, dict[str, Any]] = {
    "claude": {
        "title": "Claude Code",
        "idle": ["❯ ", "? for shortcuts"],
        "working": ["⠋ Thinking... (esc to interrupt)"],
        "permission": [
            "Bash(rm -rf ./tmp-build)",
            "Do you want to proceed? [y/N]",
        ],
        "question": [
            "Enter your choice:",
            "  1. Run unit tests",
            "  2. Run integration tests",
            "  3. Skip tests",
        ],
        "error": ["API Error: rate limit exceeded"],
        "tokens": "ctx 42% (84k/200k)",
    },
    "codex": {
        "title": "OpenAI Codex",
        "idle": ["› ", "Ask Codex anything"],
        "working": ["⠋ Working... (esc to interrupt)"],
        "permission": [
            "Command: cargo test",
            "Run this command? [y/N]",
        ],
        "question": [
            "Select an option:",
            "  1. Apply patch",
            "  2. Edit manually",
        ],
        "error": ["OpenAI API error: stream disconnected"],
        "tokens": "ctx 35% (70k/200k)",
    },
    "opencode": {
        "title": "OpenCode",
        "idle": ["❯ ", "Ask anything · ctrl+p commands"],
        "working": ["⠋ Generating... (esc interrupt)"],
        "permission": [
            "Permission required: write file src/app.rs",
            "Allow once? [y/N]",
        ],
        "question": [
            "Select an option:",
            "  1. Continue",
            "  2. Abort",
        ],
        "error": ["Provider error: request failed"],
        "tokens": "ctx 51% (102k/200k)",
    },
    "pi": {
        "title": "Pi Coding Agent",
        "idle": ["pi> "],
        "working": ["⠋ Running tool... (esc to abort)"],
        "permission": [
            "Approve tool execution: shell?",
            "Allow tool [y/N]",
        ],
        "question": [
            "Choose an option:",
            "  1. Option A",
            "  2. Option B",
        ],
        "error": ["API error: rate limit"],
        "tokens": "ctx 28% (56k/200k)",
    },
    "hermes": {
        "title": "Hermes Agent",
        "idle": ["hermes> "],
        "working": ["⠋ Calling tool..."],
        "permission": [
            "Authorize tool call: deploy",
            "Approve? [y/N]",
        ],
        "question": [
            "Select an option:",
            "  1. Local",
            "  2. Remote",
        ],
        "error": ["APIError: upstream timeout"],
        "tokens": "ctx 60% (120k/200k)",
    },
    "agy": {
        "title": "Antigravity CLI",
        "idle": ["agy> ", "? for shortcuts"],
        "working": ["⠋ Generating...", "esc to cancel"],
        "permission": [
            "Requesting permission for",
            "cargo test --all-targets",
            "Run this command?",
            "> 1. Yes, run command",
            "  2. No",
        ],
        "question": [
            "Select an option (↑/↓ navigate):",
            "  1. Proceed",
            "  2. Cancel",
        ],
        "error": ["Quota exceeded"],
        "tokens": "ctx 18% (180k/1M)",
    },
    "my-agent-cli": {
        "title": "Custom Agent",
        "idle": ["custom> "],
        "working": ["Thinking..."],
        "permission": ["Approve? [y/N]"],
        "question": ["Approve? [y/N]"],
        "error": ["Error: failed"],
        "tokens": "ctx 10%",
    },
}


def detect_agent_name(argv0: str, explicit: str | None) -> str:
    if explicit:
        return explicit
    base = Path(argv0).name.lower()
    if base in AGENT_PROFILES:
        return base
    return "claude"


class AgentSimulator:
    def __init__(
        self,
        agent: str,
        initial_state: str,
        transcript_path: Path | None,
        use_hooks: bool,
        use_osc94: bool,
        work_duration: float,
        alt_screen: bool,
        banner_tag: str,
        tokens_text: str | None,
        history_file: Path | None = None,
    ) -> None:
        self.agent = agent
        self.profile = AGENT_PROFILES.get(agent, AGENT_PROFILES["claude"])
        self.state = initial_state
        self.transcript_path = transcript_path
        self.use_hooks = use_hooks
        self.use_osc94 = use_osc94
        self.work_duration = work_duration
        self.alt_screen = alt_screen
        self.banner_tag = banner_tag
        self.tokens_text = tokens_text if tokens_text is not None else self.profile["tokens"]
        self.scrollback_lines: list[str] = []
        self.viewport_lines: list[str] = []
        if history_file and history_file.is_file():
            raw_hist = history_file.read_text(encoding="utf-8")
            if "---VIEWPORT---" in raw_hist:
                above, below = raw_hist.split("---VIEWPORT---", 1)
                self.scrollback_lines = above.strip("\n").splitlines()
                self.viewport_lines = below.strip("\n").splitlines()
            else:
                self.scrollback_lines = raw_hist.splitlines()

        self.input_buf = ""
        self.in_paste = False
        self.paste_buf = bytearray()
        self.last_output = f"{self.profile['title']} ready"
        self.selected_choice = 1
        self.attached_images: list[str] = []
        self.work_deadline: float | None = None
        self.running = True
        self.raw_buf = bytearray()

    def log_event(self, event_type: str, **payload: Any) -> None:
        if not self.transcript_path:
            return
        self.transcript_path.parent.mkdir(parents=True, exist_ok=True)
        record = {
            "ts": round(time.time(), 3),
            "agent": self.agent,
            "state": self.state,
            "type": event_type,
            **payload,
        }
        with self.transcript_path.open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(record) + "\n")

    def set_tmux_hook(self, hook_state: str, detail: str = "") -> None:
        if not self.use_hooks:
            return
        pane_id = os.environ.get("TMUX_PANE")
        if not pane_id:
            return
        now_ts = str(int(time.time()))
        hook_agent = "custom" if self.agent == "my-agent-cli" else self.agent
        cmds = [
            ["tmux", "set-option", "-p", "-t", pane_id, "@atm_agent", hook_agent],
            ["tmux", "set-option", "-p", "-t", pane_id, "@atm_state", hook_state],
            ["tmux", "set-option", "-p", "-t", pane_id, "@atm_ts", now_ts],
            ["tmux", "set-option", "-p", "-t", pane_id, "@atm_detail", detail],
        ]
        for cmd in cmds:
            subprocess.run(
                cmd,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )

    def emit_osc94(self, code: int, progress: int = 50) -> None:
        if not self.use_osc94:
            return
        if code == 0:
            sys.stdout.write("\x1b]9;4;0;0\x07")
        else:
            sys.stdout.write(f"\x1b]9;4;{code};{progress}\x07")
        sys.stdout.flush()

    def transition(self, new_state: str, detail: str = "") -> None:
        self.state = new_state
        if new_state == "working":
            self.work_deadline = time.monotonic() + self.work_duration
            self.set_tmux_hook("working", detail or "processing request")
            self.emit_osc94(1, 50)
        elif new_state == "waiting_permission":
            self.work_deadline = None
            self.set_tmux_hook("permission", detail or "permission required")
            self.emit_osc94(4, 0)
        elif new_state == "waiting_question":
            self.work_deadline = None
            self.set_tmux_hook("question", detail or "question pending")
            self.emit_osc94(4, 0)
        elif new_state == "error":
            self.work_deadline = None
            self.set_tmux_hook("error", detail or "error occurred")
            self.emit_osc94(2, 0)
        elif new_state == "done":
            self.work_deadline = None
            self.set_tmux_hook("done", detail or "turn complete")
            self.emit_osc94(0, 0)
        else:
            self.work_deadline = None
            self.set_tmux_hook("idle", detail or "ready")
            self.emit_osc94(0, 0)

        self.log_event("state", detail=detail)
        self.render()

    def render(self) -> None:
        lines: list[str] = []
        tag = f" [{self.banner_tag}]" if self.banner_tag else ""
        lines.append(f"\x1b[1;36m{self.profile['title']}{tag}\x1b[0m")
        lines.append(f"\x1b[32m{self.last_output}\x1b[0m")
        if self.viewport_lines:
            lines.append("")
            lines.extend(self.viewport_lines)
        if self.attached_images:
            lines.append(f"Attached images: {len(self.attached_images)}")
        lines.append("")

        if self.state == "working":
            lines.extend(self.profile["working"])
        elif self.state == "waiting_permission":
            lines.extend(self.profile["permission"])
        elif self.state == "waiting_question":
            for idx, line in enumerate(self.profile["question"]):
                if idx == self.selected_choice:
                    lines.append(f"\x1b[7m{line}\x1b[0m")
                else:
                    lines.append(line)
        elif self.state == "error":
            lines.extend(self.profile["error"])
        else:
            idle_lines = list(self.profile["idle"])
            if idle_lines:
                idle_lines[0] = f"{idle_lines[0]}{self.input_buf}"
            lines.extend(idle_lines)

        if self.tokens_text:
            lines.append(self.tokens_text)

        # Clear screen and move cursor home so tmux capture-pane stays crisp.
        sys.stdout.write("\x1b[2J\x1b[H" + "\r\n".join(lines) + "\r\n")
        sys.stdout.flush()

    def inspect_uploaded_paths(self, text: str) -> list[dict[str, Any]]:
        found: list[dict[str, Any]] = []
        for match in UPLOAD_PATH_RE.findall(text):
            p = Path(match)
            info: dict[str, Any] = {"path": match, "exists": p.is_file()}
            if p.is_file():
                data = p.read_bytes()
                info["size"] = len(data)
                info["sha256"] = hashlib.sha256(data).hexdigest()
            found.append(info)
        return found

    def handle_submitted_line(self, raw_text: str) -> None:
        text = raw_text.strip()
        if not text:
            return

        if text.startswith("/image "):
            img_path = text[len("/image ") :].strip()
            self.attached_images.append(img_path)
            uploads = self.inspect_uploaded_paths(img_path)
            self.log_event("image_cmd", path=img_path, uploads=uploads)
            self.last_output = f"Queued image: {Path(img_path).name}"
            self.render()
            return

        uploads = self.inspect_uploaded_paths(text)
        self.log_event(
            "prompt",
            text=text,
            uploads=uploads,
            queued_images=list(self.attached_images),
        )
        self.attached_images.clear()

        if text == "TRIGGER_PERMISSION":
            self.last_output = "Tool requires approval"
            self.transition("waiting_permission", "approval requested")
            return
        if text == "TRIGGER_QUESTION":
            self.last_output = "Waiting for user choice"
            self.selected_choice = 1
            self.transition("waiting_question", "choice requested")
            return
        if text == "TRIGGER_ERROR":
            self.last_output = "Encountered upstream failure"
            self.transition("error", "simulated error")
            return
        if text == "TRIGGER_EXIT":
            self.last_output = "Exiting agent"
            self.log_event("exit", reason="trigger")
            self.running = False
            return

        self.last_output = f"Completed: {text}"
        self.transition("working", f"handling: {text[:40]}")

    def handle_key_event(self, key: str) -> None:
        self.log_event("key", key=key)

        if self.state == "waiting_permission":
            if key in ("y", "Y", "Enter", "1"):
                self.last_output = f"Approved ({key})"
                self.log_event("decision", decision="approved", key=key)
                self.transition("working", "running approved action")
            elif key in ("n", "N", "Escape", "2"):
                self.last_output = f"Denied ({key})"
                self.log_event("decision", decision="denied", key=key)
                self.transition("idle", "denied")
            elif key == "Ctrl+C":
                self.last_output = "Interrupted permission prompt"
                self.log_event("decision", decision="interrupted", key=key)
                self.transition("idle", "interrupted")
            return

        if self.state == "waiting_question":
            max_choice = max(1, len(self.profile["question"]) - 1)
            if key in ("Down", "Tab"):
                self.selected_choice = (self.selected_choice % max_choice) + 1
                self.render()
            elif key in ("Up", "BackTab"):
                self.selected_choice = ((self.selected_choice - 2) % max_choice) + 1
                self.render()
            elif key == "Enter":
                self.last_output = f"Selected option {self.selected_choice}"
                self.log_event("choice", choice=self.selected_choice)
                self.transition("idle", f"chose {self.selected_choice}")
            elif len(key) == 1 and "1" <= key <= "9":
                self.selected_choice = int(key)
                self.last_output = f"Selected option {self.selected_choice}"
                self.log_event("choice", choice=self.selected_choice)
                self.transition("idle", f"chose {self.selected_choice}")
            elif key in ("Escape", "Ctrl+C"):
                self.last_output = "Cancelled question"
                self.transition("idle", "cancelled")
            return

        if self.state == "working":
            if key in ("Escape", "Ctrl+C"):
                self.last_output = "Interrupted active turn"
                self.transition("idle", "interrupted")
            return

        # Idle / done / error composer input
        if key == "Enter":
            submitted = self.input_buf
            self.input_buf = ""
            self.handle_submitted_line(submitted)
        elif key == "Backspace":
            self.input_buf = self.input_buf[:-1]
            self.render()
        elif key == "Ctrl+C":
            self.input_buf = ""
            self.last_output = "Cleared input (Ctrl+C)"
            self.render()
        elif len(key) == 1 and key.isprintable():
            self.input_buf += key
            self.render()

    def process_raw_bytes(self, data: bytes) -> None:
        self.raw_buf.extend(data)
        while self.raw_buf:
            if self.in_paste:
                end_idx = self.raw_buf.find(BRACKET_PASTE_END)
                if end_idx == -1:
                    # Keep up to len(END)-1 bytes in case the marker straddles reads.
                    safe = max(0, len(self.raw_buf) - len(BRACKET_PASTE_END))
                    if safe > 0:
                        self.paste_buf.extend(self.raw_buf[:safe])
                        del self.raw_buf[:safe]
                    return
                self.paste_buf.extend(self.raw_buf[:end_idx])
                del self.raw_buf[: end_idx + len(BRACKET_PASTE_END)]
                self.in_paste = False
                pasted = self.paste_buf.decode("utf-8", errors="replace")
                self.paste_buf.clear()
                self.log_event("paste", text=pasted)
                # Normalize internal newlines to spaces inside single-line buffer display
                self.input_buf += pasted.replace("\r\n", "\n").replace("\r", "\n")
                self.render()
                continue

            if self.raw_buf.startswith(BRACKET_PASTE_START):
                del self.raw_buf[: len(BRACKET_PASTE_START)]
                self.in_paste = True
                continue

            if self.raw_buf[0] == 0x1B:
                if len(self.raw_buf) == 1:
                    self.raw_buf.clear()
                    self.handle_key_event("Escape")
                    continue
                if self.raw_buf.startswith(b"\x1b[A"):
                    del self.raw_buf[:3]
                    self.handle_key_event("Up")
                    continue
                if self.raw_buf.startswith(b"\x1b[B"):
                    del self.raw_buf[:3]
                    self.handle_key_event("Down")
                    continue
                if self.raw_buf.startswith(b"\x1b[C"):
                    del self.raw_buf[:3]
                    self.handle_key_event("Right")
                    continue
                if self.raw_buf.startswith(b"\x1b[D"):
                    del self.raw_buf[:3]
                    self.handle_key_event("Left")
                    continue
                if self.raw_buf.startswith(b"\x1b[Z"):
                    del self.raw_buf[:3]
                    self.handle_key_event("BackTab")
                    continue
                if len(self.raw_buf) < len(BRACKET_PASTE_START) and BRACKET_PASTE_START.startswith(
                    bytes(self.raw_buf)
                ):
                    return
                del self.raw_buf[:1]
                self.handle_key_event("Escape")
                continue

            byte = self.raw_buf[0]
            del self.raw_buf[:1]
            if byte in (0x0D, 0x0A):
                self.handle_key_event("Enter")
            elif byte == 0x03:
                self.handle_key_event("Ctrl+C")
            elif byte == 0x09:
                self.handle_key_event("Tab")
            elif byte in (0x7F, 0x08):
                self.handle_key_event("Backspace")
            elif 0x20 <= byte <= 0x7E:
                self.handle_key_event(chr(byte))
            else:
                # Decode multi-byte UTF-8 if needed; ignore other control bytes.
                pass

    def run(self) -> int:
        fd = sys.stdin.fileno()
        is_tty = os.isatty(fd)
        old_settings = termios.tcgetattr(fd) if is_tty else None

        def handle_sigterm(_signum: int, _frame: Any) -> None:
            self.running = False

        signal.signal(signal.SIGTERM, handle_sigterm)

        try:
            if is_tty:
                tty.setraw(fd)
            if self.alt_screen:
                sys.stdout.write("\x1b[?1049h")
            # Enable bracketed paste so tmux paste-buffer -p wraps pasted payloads.
            sys.stdout.write("\x1b[?2004h")
            if self.scrollback_lines:
                # Emit initial scrollback lines + padding so lines push into tmux history.
                sys.stdout.write("\r\n".join(self.scrollback_lines) + "\r\n" * 24)
            sys.stdout.flush()

            self.transition(self.state, "started")

            while self.running:
                now = time.monotonic()
                if self.work_deadline is not None and now >= self.work_deadline:
                    self.work_deadline = None
                    if self.use_hooks:
                        self.transition("done", "work finished")
                    else:
                        self.transition("idle", "work finished")

                timeout = 0.05
                ready, _, _ = select.select([fd], [], [], timeout)
                if ready:
                    chunk = os.read(fd, 4096)
                    if not chunk:
                        break
                    self.process_raw_bytes(chunk)
        finally:
            sys.stdout.write("\x1b[?2004l")
            if self.alt_screen:
                sys.stdout.write("\x1b[?1049l")
            sys.stdout.flush()
            if old_settings is not None:
                termios.tcsetattr(fd, termios.TCSADRAIN, old_settings)
        return 0


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Interactive coding-agent TUI simulator")
    parser.add_argument("--agent", default=os.environ.get("ATM_SIM_AGENT"))
    parser.add_argument(
        "--state",
        default=os.environ.get("ATM_SIM_INITIAL_STATE", "idle"),
        choices=["idle", "working", "waiting_permission", "waiting_question", "error", "done"],
    )
    parser.add_argument("--transcript", default=os.environ.get("ATM_SIM_TRANSCRIPT"))
    parser.add_argument(
        "--hooks",
        action="store_true",
        default=os.environ.get("ATM_SIM_USE_HOOKS") == "1",
    )
    parser.add_argument(
        "--osc94",
        action="store_true",
        default=os.environ.get("ATM_SIM_USE_OSC94") == "1",
    )
    parser.add_argument(
        "--work-duration",
        type=float,
        default=float(os.environ.get("ATM_SIM_WORK_DURATION", "0.6")),
    )
    parser.add_argument(
        "--alt-screen",
        action="store_true",
        default=os.environ.get("ATM_SIM_ALT_SCREEN") == "1",
    )
    parser.add_argument("--tag", default=os.environ.get("ATM_SIM_TAG", ""))
    parser.add_argument("--tokens", default=os.environ.get("ATM_SIM_TOKENS"))
    parser.add_argument("--history-file", default=os.environ.get("ATM_SIM_HISTORY_FILE"))
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    agent = detect_agent_name(sys.argv[0], args.agent)
    transcript = Path(args.transcript) if args.transcript else None
    history_file = Path(args.history_file) if args.history_file else None
    sim = AgentSimulator(
        agent=agent,
        initial_state=args.state,
        transcript_path=transcript,
        use_hooks=args.hooks,
        use_osc94=args.osc94,
        work_duration=args.work_duration,
        alt_screen=args.alt_screen,
        banner_tag=args.tag,
        tokens_text=args.tokens,
        history_file=history_file,
    )
    return sim.run()


if __name__ == "__main__":
    raise SystemExit(main())
