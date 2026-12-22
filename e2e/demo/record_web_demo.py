#!/usr/bin/env python3
"""Reproducible interactive web workspace demo recorder for atm (`atm serve` / `atm web`).

Launches the real compiled `atm serve` binary against isolated simulated coding
agents (isolated TMUX_TMPDIR + fake HOME + temporary git repository), drives the
embedded web UI in headless Chromium via Playwright with an animated cursor and
caption bar, and encodes an optimized animated GIF into docs/assets/usage.gif.
"""

from __future__ import annotations

import argparse
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

from PIL import Image, ImageDraw
from playwright.sync_api import Page, sync_playwright

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT))

from e2e.demo.record_demo import (  # noqa: E402
    CHROME_BG,
    CHROME_BORDER,
    CAPTION_ACCENT,
    CAPTION_FG,
    OUTER_BG,
    find_mono_fonts,
    init_demo_git_repo,
    resolve_atm_binary,
    set_demo_pane_meta,
    write_agent_histories,
)
from e2e.harness.tmux_env import LocalTmuxEnv  # noqa: E402

DEMO_TOKEN = "atm-web-demo-recording-token-2026"

CURSOR_HELPER_JS = """
(() => {
  if (document.getElementById('atm-demo-cursor')) return;
  const style = document.createElement('style');
  style.textContent = `
    #atm-demo-cursor {
      position: fixed;
      top: 0;
      left: 0;
      width: 18px;
      height: 18px;
      border-radius: 50%;
      background: rgba(63, 122, 44, 0.22);
      border: 2px solid #3f7a2c;
      box-shadow: 0 2px 8px rgba(0,0,0,0.28);
      pointer-events: none;
      z-index: 999999;
      transform: translate(-100px, -100px);
      transition: transform 220ms cubic-bezier(0.22, 1, 0.36, 1), background 120ms ease;
    }
    #atm-demo-cursor.clicking {
      background: rgba(63, 122, 44, 0.55);
      box-shadow: 0 0 0 6px rgba(63, 122, 44, 0.22);
    }
    [data-theme]:not([data-theme="workspace-light"]) #atm-demo-cursor {
      border-color: #7aa2f7;
      background: rgba(122, 162, 247, 0.25);
    }
    [data-theme]:not([data-theme="workspace-light"]) #atm-demo-cursor.clicking {
      background: rgba(122, 162, 247, 0.55);
      box-shadow: 0 0 0 6px rgba(122, 162, 247, 0.25);
    }
  `;
  document.head.appendChild(style);
  const dot = document.createElement('div');
  dot.id = 'atm-demo-cursor';
  document.body.appendChild(dot);
  window.__moveDemoCursor = (x, y, clicking) => {
    dot.style.transform = `translate(${x - 9}px, ${y - 9}px)`;
    dot.classList.toggle('clicking', Boolean(clicking));
  };
})();
"""


def find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def wait_for_port(port: int, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return
        except OSError:
            time.sleep(0.08)
    raise RuntimeError(f"atm serve did not bind to 127.0.0.1:{port} within {timeout}s")


def launch_chromium(playwright):
    candidates = [
        os.environ.get("PLAYWRIGHT_CHROME_PATH"),
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        shutil.which("google-chrome"),
        shutil.which("chromium"),
        shutil.which("chromium-browser"),
    ]
    for path in candidates:
        if path and Path(path).is_file():
            return playwright.chromium.launch(headless=True, executable_path=path)
    return playwright.chromium.launch(headless=True)


@dataclass
class WebFrame:
    png_path: Path
    duration: float
    caption: str


class WebDemoRecorder:
    """Captures framed Playwright screenshots with clean pacing and click highlights."""

    def __init__(self, page: Page, tmp_dir: Path, width: int, height: int) -> None:
        self.page = page
        self.tmp_dir = tmp_dir
        self.width = width
        self.height = height
        self.frames: list[WebFrame] = []
        self.caption = ""
        self._idx = 0
        self._reg_font, self._bold_font, self._ui_font, _ = find_mono_fonts(14)

    def _frame_image(self, raw_path: Path, out_path: Path, caption: str) -> None:
        shot = Image.open(raw_path).convert("RGB")
        pad = 12
        title_h = 30
        footer_h = 32
        win_w = shot.width
        win_h = title_h + shot.height + footer_h
        img_w = (win_w + pad * 2 + 1) // 2 * 2
        img_h = (win_h + pad * 2 + 1) // 2 * 2

        canvas = Image.new("RGB", (img_w, img_h), OUTER_BG)
        draw = ImageDraw.Draw(canvas)
        wx0, wy0 = pad, pad
        wx1, wy1 = wx0 + win_w - 1, wy0 + win_h - 1

        draw.rounded_rectangle(
            (wx0 - 1, wy0 - 1, wx1 + 1, wy1 + 1),
            radius=10,
            fill=CHROME_BG,
            outline=CHROME_BORDER,
            width=1,
        )

        # Top bar with traffic lights + address pill
        dot_y = wy0 + title_h // 2
        for idx, color in enumerate([(247, 118, 142), (224, 175, 104), (158, 206, 106)]):
            cx = wx0 + 16 + idx * 17
            draw.ellipse((cx - 4.5, dot_y - 4.5, cx + 4.5, dot_y + 4.5), fill=color)

        addr = "http://127.0.0.1:7878 — atm serve"
        addr_w = self._ui_font.getlength(addr)
        draw.text(
            (wx0 + (win_w - addr_w) / 2, wy0 + 7),
            addr,
            font=self._ui_font,
            fill=(169, 177, 214),
        )
        draw.line((wx0, wy0 + title_h, wx1, wy0 + title_h), fill=CHROME_BORDER, width=1)

        # Browser viewport screenshot
        canvas.paste(shot, (wx0, wy0 + title_h))

        # Bottom DEMO caption strip
        bar_y0 = wy0 + title_h + shot.height
        draw.line((wx0, bar_y0, wx1, bar_y0), fill=CHROME_BORDER, width=1)
        draw.rectangle((wx0, bar_y0 + 1, wx1, wy1), fill=CHROME_BG)
        if caption:
            draw.text((wx0 + 16, bar_y0 + 7), "WEB DEMO", font=self._bold_font, fill=CAPTION_ACCENT)
            draw.text((wx0 + 100, bar_y0 + 7), caption, font=self._ui_font, fill=CAPTION_FG)

        canvas.save(out_path, format="PNG")

    def snap(self, duration: float, caption: str | None = None) -> None:
        if caption is not None:
            self.caption = caption
        self._idx += 1
        raw_path = self.tmp_dir / f"raw_{self._idx:05d}.png"
        framed_path = self.tmp_dir / f"frame_{self._idx:05d}.png"
        self.page.screenshot(path=str(raw_path), type="png")
        self._frame_image(raw_path, framed_path, self.caption)
        raw_path.unlink(missing_ok=True)
        self.frames.append(WebFrame(png_path=framed_path, duration=duration, caption=self.caption))

    def wait_and_snap(self, seconds: float, *, caption: str | None = None, samples: int = 1) -> None:
        if caption is not None:
            self.caption = caption
        if samples <= 1:
            time.sleep(seconds)
            self.snap(seconds)
            return
        step = seconds / samples
        for _ in range(samples):
            time.sleep(step)
            self.snap(step)

    def move_and_click(
        self,
        selector: str,
        *,
        pre_pause: float = 0.45,
        post_pause: float = 1.4,
        wait_selector: str | None = None,
        samples_after: int = 1,
    ) -> None:
        loc = self.page.locator(selector).first
        loc.wait_for(state="visible", timeout=10000)
        box = loc.bounding_box()
        if box:
            cx = box["x"] + box["width"] / 2
            cy = box["y"] + box["height"] / 2
            self.page.evaluate("([x, y]) => window.__moveDemoCursor?.(x, y, false)", [cx, cy])
            time.sleep(0.26)
            self.snap(pre_pause)
            self.page.evaluate("([x, y]) => window.__moveDemoCursor?.(x, y, true)", [cx, cy])
            self.snap(0.18)
            loc.click()
            self.page.evaluate("([x, y]) => window.__moveDemoCursor?.(x, y, false)", [cx, cy])
        else:
            loc.click()

        if wait_selector:
            self.page.locator(wait_selector).first.wait_for(state="visible", timeout=10000)
        self.wait_and_snap(post_pause, samples=samples_after)

    def hide_cursor(self) -> None:
        self.page.evaluate("() => window.__moveDemoCursor?.(-100, -100, false)")


def encode_web_media(
    frames: list[WebFrame],
    *,
    gif_path: Path,
    mp4_path: Path | None,
    keyframes_dir: Path | None,
    tmp_dir: Path,
) -> None:
    if not frames:
        raise RuntimeError("No web demo frames captured.")

    concat_lines: list[str] = []
    for frame in frames:
        concat_lines.append(f"file '{frame.png_path.as_posix()}'")
        concat_lines.append(f"duration {max(0.08, frame.duration):.4f}")
    concat_lines.append(f"file '{frames[-1].png_path.as_posix()}'")

    concat_file = tmp_dir / "frames.txt"
    concat_file.write_text("\n".join(concat_lines) + "\n", encoding="utf-8")

    if keyframes_dir is not None:
        keyframes_dir.mkdir(parents=True, exist_ok=True)
        step = max(1, (len(frames) - 1) // 9)
        sample_indices = sorted(set(list(range(0, len(frames), step)) + [len(frames) - 1]))
        for idx in sample_indices:
            shutil.copy2(frames[idx].png_path, keyframes_dir / f"web_keyframe_{idx:05d}.png")

    gif_path.parent.mkdir(parents=True, exist_ok=True)
    palette_path = tmp_dir / "palette.png"

    subprocess.run(
        [
            "ffmpeg",
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
            str(concat_file),
            "-vf",
            "fps=10,scale=1080:-1:flags=lanczos,palettegen=max_colors=192:stats_mode=diff",
            str(palette_path),
        ],
        check=True,
    )

    subprocess.run(
        [
            "ffmpeg",
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
            str(concat_file),
            "-i",
            str(palette_path),
            "-lavfi",
            "fps=10,scale=1080:-1:flags=lanczos [x]; [x][1:v] paletteuse=dither=sierra2_4a:diff_mode=rectangle",
            "-loop",
            "0",
            str(gif_path),
        ],
        check=True,
    )

    if mp4_path is not None:
        mp4_path.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            [
                "ffmpeg",
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "concat",
                "-safe",
                "0",
                "-i",
                str(concat_file),
                "-vf",
                "fps=24,format=yuv420p",
                "-c:v",
                "libx264",
                "-crf",
                "20",
                "-movflags",
                "+faststart",
                str(mp4_path),
            ],
            check=True,
        )


def run_web_demo(args: argparse.Namespace) -> int:
    atm_bin = resolve_atm_binary(args.atm_bin)
    work_dir = Path(tempfile.mkdtemp(prefix="atm-web-demo-", dir="/tmp")).resolve()
    sim_bin_dir = work_dir / "sim-bin"
    fake_home = work_dir / "home"
    repos_dir = fake_home / "repos"
    demo_repo = repos_dir / "api-service"
    web_repo = repos_dir / "web-ui"
    infra_repo = repos_dir / "infra"
    frames_dir = work_dir / "frames"
    frames_dir.mkdir(parents=True, exist_ok=True)

    local_tmux: LocalTmuxEnv | None = None
    server_proc: subprocess.Popen[bytes] | None = None

    try:
        web_repo.mkdir(parents=True, exist_ok=True)
        infra_repo.mkdir(parents=True, exist_ok=True)

        subprocess.run(
            [
                "sh",
                str(REPO_ROOT / "e2e" / "sim" / "install_shims.sh"),
                str(sim_bin_dir),
                str(REPO_ROOT / "e2e" / "sim" / "agent_sim.py"),
            ],
            check=True,
        )
        init_demo_git_repo(demo_repo)
        histories = write_agent_histories(work_dir / "histories")

        local_tmux = LocalTmuxEnv(work_dir, sim_bin_dir)

        claude = local_tmux.spawn_agent(
            "claude",
            session="api-service",
            window="auth-fix",
            initial_state="waiting_permission",
            use_hooks=True,
            work_duration=1.4,
            tag="feat/token-bucket",
            cwd=demo_repo,
            history_file=histories["claude"],
        )
        hermes = local_tmux.spawn_agent(
            "hermes",
            session="infra",
            window="deploy-checks",
            initial_state="waiting_question",
            use_hooks=True,
            work_duration=1.4,
            tag="staging",
            cwd=infra_repo,
            history_file=histories["hermes"],
        )
        agy = local_tmux.spawn_agent(
            "agy",
            session="web-ui",
            window="diff-panel",
            initial_state="done",
            use_hooks=True,
            work_duration=1.4,
            tag="feat/token-bucket",
            cwd=demo_repo,
            history_file=histories["agy"],
        )
        opencode = local_tmux.spawn_agent(
            "opencode",
            session="api-service",
            window="rate-limiter",
            initial_state="working",
            use_hooks=True,
            work_duration=180.0,
            tag="feat/token-bucket",
            cwd=demo_repo,
            history_file=histories["opencode"],
        )

        time.sleep(0.6)
        set_demo_pane_meta(
            local_tmux,
            claude.pane_id,
            tokens_spec="ctx=84000/200000 pct=42 in=18400 out=3400",
            detail="Bash(rm -rf ./tmp-build)",
            name="auth-fix",
        )
        set_demo_pane_meta(
            local_tmux,
            hermes.pane_id,
            tokens_spec="ctx=56000/200000 pct=28 in=12000 out=2100",
            detail="choose deploy target",
            name="deploy-checks",
        )
        set_demo_pane_meta(
            local_tmux,
            agy.pane_id,
            tokens_spec="ctx=180000/1000000 pct=18 in=24500 out=5100",
            detail="12 tests passing",
            name="diff-panel",
        )
        set_demo_pane_meta(
            local_tmux,
            opencode.pane_id,
            tokens_spec="ctx=102000/200000 pct=51 in=42100 out=8200",
            detail="profiling burst bucket",
            name="rate-limiter",
        )

        config_path = work_dir / "config.toml"
        config_path.write_text(
            """poll_interval_ms = 250
remote_poll_interval_ms = 400
working_hysteresis_ms = 1200
hook_stale_secs = 900
preview_scrollback_lines = 500
theme = "tokyo-night"
preview_colors = "adapt"
auto_detect_ssh = false
warn_unmanaged_agents = false
check_for_updates = false

[notifications]
enabled = false
backend = "none"
""",
            encoding="utf-8",
        )

        port = find_free_port()
        env = local_tmux.env(
            {
                "HOME": str(fake_home),
                "ATM_NO_UPDATE_CHECK": "1",
                "XDG_CACHE_HOME": str(work_dir / "cache"),
                "XDG_CONFIG_HOME": str(work_dir / "config"),
            }
        )

        server_proc = subprocess.Popen(
            [
                str(atm_bin),
                "--config",
                str(config_path),
                "serve",
                "--bind",
                "127.0.0.1",
                "--port",
                str(port),
                "--token",
                DEMO_TOKEN,
            ],
            env=env,
            cwd=str(demo_repo),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        wait_for_port(port)

        with sync_playwright() as p:
            browser = launch_chromium(p)
            context = browser.new_context(
                viewport={"width": args.width, "height": args.height},
                device_scale_factor=1,
            )
            page = context.new_page()
            page.goto(f"http://127.0.0.1:{port}/?token={DEMO_TOKEN}", wait_until="networkidle")
            page.locator("#conn-pill.live").wait_for(timeout=10000)
            page.locator('.session-item:has-text("auth-fix")').wait_for(timeout=10000)
            page.locator('.session-item:has-text("diff-panel")').wait_for(timeout=10000)
            page.evaluate(CURSOR_HELPER_JS)
            time.sleep(0.5)

            rec = WebDemoRecorder(page, frames_dir, args.width, args.height)

            # 1. Overview of redesigned Workspace Light web UI
            rec.snap(2.8, "atm serve — calm Workspace Light UI with priority attention queue")

            # 2. Approve waiting permission prompt inline (Actions -> y Yes)
            rec.caption = "Approve waiting permission prompts inline with Quick Actions"
            rec.move_and_click("#qa-toggle-btn", pre_pause=0.5, post_pause=1.5, wait_selector="#qa-bar:not(.hidden)")
            rec.move_and_click('.qa-key[data-key="yes"]', pre_pause=0.55, post_pause=2.6, samples_after=4)

            # 3. Answer interactive agent menu from Needs Attention queue
            rec.caption = "Jump straight to interactive questions from Needs attention"
            rec.move_and_click('.attention-card:has-text("deploy-checks")', pre_pause=0.55, post_pause=1.4)
            rec.move_and_click('.qa-key[data-key="down"]', pre_pause=0.45, post_pause=1.2)
            rec.move_and_click('.qa-key[data-key="enter"]', pre_pause=0.45, post_pause=1.8, samples_after=2)
            rec.move_and_click("#qa-toggle-btn", pre_pause=0.35, post_pause=0.6)

            # 4. Select session and send prompt inline via Prompt Composer
            rec.caption = "Send follow-up prompts inline (with clipboard or drag-and-drop images)"
            rec.move_and_click('.session-item:has-text("diff-panel")', pre_pause=0.5, post_pause=1.2)
            rec.move_and_click("#composer-input", pre_pause=0.4, post_pause=0.4)
            rec.hide_cursor()
            prompt_text = "Add unit tests for burst capacity edge cases"
            # Type in crisp readable chunks so GIF stays compact yet visibly animated.
            for idx in range(0, len(prompt_text), 4):
                page.keyboard.type(prompt_text[idx : idx + 4], delay=10)
                rec.snap(0.14)
            rec.snap(0.9)
            rec.move_and_click("#composer-send-btn", pre_pause=0.45, post_pause=2.6, samples_after=4)

            # 5. Side-by-side Pinned Split Preview
            rec.caption = "Pin a session for side-by-side split monitoring of two live agents"
            rec.move_and_click("#pin-btn", pre_pause=0.45, post_pause=0.8)
            rec.move_and_click('.session-item:has-text("rate-limiter")', pre_pause=0.5, post_pause=3.0, wait_selector="#pinned-stage:not(.hidden)")
            rec.move_and_click("#unpin-btn", pre_pause=0.45, post_pause=0.9)

            # 6. In-browser Unified & Side-by-Side Git Diff
            rec.caption = "Review Unified & Side-by-Side Git Diffs right in the browser"
            rec.move_and_click('.session-item:has-text("diff-panel")', pre_pause=0.45, post_pause=0.9)
            rec.move_and_click("#diff-btn", pre_pause=0.45, post_pause=2.6, wait_selector=".diff-file-header")
            rec.move_and_click("#diff-layout-btn", pre_pause=0.5, post_pause=3.2, wait_selector=".diff-split-row")
            rec.move_and_click("#diff-close-btn", pre_pause=0.45, post_pause=0.9)

            # 7. Launch New Session Wizard
            rec.caption = "Launch new local or remote sessions with git worktrees"
            rec.move_and_click("#launch-btn", pre_pause=0.45, post_pause=1.5, wait_selector="#launch-modal:not(.hidden)")
            rec.move_and_click("#launch-inspect-dir-btn", pre_pause=0.45, post_pause=2.2)
            rec.move_and_click("#launch-cancel-btn", pre_pause=0.45, post_pause=0.9)

            # 8. Built-in Dark & Terminal Themes
            rec.caption = "Switch seamlessly between Workspace Light and 7 dark/terminal themes"
            rec.hide_cursor()
            page.select_option("#theme-select", "tokyo-night")
            rec.wait_and_snap(2.2)
            page.select_option("#theme-select", "catppuccin-mocha")
            rec.wait_and_snap(2.2)
            page.select_option("#theme-select", "workspace-light")
            rec.wait_and_snap(2.0)

            browser.close()

        encode_web_media(
            rec.frames,
            gif_path=Path(args.gif),
            mp4_path=Path(args.mp4) if args.mp4 else None,
            keyframes_dir=Path(args.keyframes_dir) if args.keyframes_dir else None,
            tmp_dir=frames_dir,
        )

        total_dur = sum(f.duration for f in rec.frames)
        gif_kb = Path(args.gif).stat().st_size / 1024.0
        print(f"Recorded {len(rec.frames)} web demo frames ({total_dur:.1f}s) -> {args.gif} ({gif_kb:.0f} KiB)")
        return 0
    finally:
        if server_proc is not None:
            server_proc.terminate()
            try:
                server_proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                server_proc.kill()
                server_proc.wait(timeout=2.0)
        if local_tmux is not None:
            local_tmux.cleanup()
        shutil.rmtree(work_dir, ignore_errors=True)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Record an automated interactive demo of atm serve / atm web.")
    parser.add_argument(
        "--gif",
        default=str(REPO_ROOT / "docs" / "assets" / "usage.gif"),
        help="Output path for the animated web workspace GIF.",
    )
    parser.add_argument("--mp4", default=None, help="Optional output path for an H.264 MP4 video.")
    parser.add_argument("--keyframes-dir", default=None, help="Optional directory to save sample PNG keyframes.")
    parser.add_argument("--atm-bin", default=None, help="Path to atm binary (defaults to target/release/atm).")
    parser.add_argument("--width", type=int, default=1360, help="Browser viewport width.")
    parser.add_argument("--height", type=int, default=820, help="Browser viewport height.")
    return parser.parse_args()


if __name__ == "__main__":
    raise SystemExit(run_web_demo(parse_args()))
