#!/usr/bin/env python3
"""Reproducible interactive demo recorder for atm (Agentic Tmux Manager).

Drives atm inside a live PTY backed by pyte against isolated simulated agents
(local isolated tmux or multi-host Docker Compose SSH remotes), captures true-color
terminal cell frames, renders crisp PNG frames with pixel-aligned box drawing,
a floating keycap overlay for non-typing commands, and window chrome, and encodes
an optimized animated GIF (plus optional MP4 / cast).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from PIL import Image, ImageDraw, ImageFont

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT))

from e2e.harness.pty_driver import AtmPtySession  # noqa: E402
from e2e.harness.tmux_env import LocalTmuxEnv, RemoteTmuxEnv  # noqa: E402

# Default Tokyo Night base colors for terminal defaults & chrome.
DEFAULT_FG = (192, 202, 245)
DEFAULT_BG = (26, 27, 38)
CHROME_BG = (22, 22, 30)
CHROME_BORDER = (59, 66, 97)
OUTER_BG = (15, 16, 24)
CAPTION_FG = (192, 202, 245)
CAPTION_ACCENT = (122, 162, 247)

# Floating keycap HUD palette (high contrast across all themes).
HUD_BG = (24, 27, 42)
HUD_BORDER = (122, 162, 247)
HUD_SHADOW = (8, 9, 15)
KEYCAP_BG = (48, 56, 86)
KEYCAP_TOP_EDGE = (86, 102, 150)
KEYCAP_BOTTOM_EDGE = (18, 21, 34)
KEYCAP_FG = (240, 205, 118)
HUD_LABEL_FG = (220, 228, 250)

NAMED_COLORS: dict[str, tuple[int, int, int]] = {
    "black": (21, 22, 30),
    "red": (247, 118, 142),
    "green": (158, 206, 106),
    "brown": (224, 175, 104),
    "yellow": (224, 175, 104),
    "blue": (122, 162, 247),
    "magenta": (187, 154, 247),
    "cyan": (125, 207, 255),
    "white": (169, 177, 214),
    "brightblack": (65, 72, 104),
    "brightred": (255, 138, 160),
    "brightgreen": (178, 224, 126),
    "brightbrown": (240, 195, 124),
    "brightyellow": (240, 195, 124),
    "brightblue": (142, 182, 255),
    "brightmagenta": (207, 174, 255),
    "brightcyan": (145, 222, 255),
    "brightwhite": (224, 232, 255),
}


def _xterm_256_palette() -> list[tuple[int, int, int]]:
    base16 = [
        NAMED_COLORS["black"],
        NAMED_COLORS["red"],
        NAMED_COLORS["green"],
        NAMED_COLORS["yellow"],
        NAMED_COLORS["blue"],
        NAMED_COLORS["magenta"],
        NAMED_COLORS["cyan"],
        NAMED_COLORS["white"],
        NAMED_COLORS["brightblack"],
        NAMED_COLORS["brightred"],
        NAMED_COLORS["brightgreen"],
        NAMED_COLORS["brightyellow"],
        NAMED_COLORS["brightblue"],
        NAMED_COLORS["brightmagenta"],
        NAMED_COLORS["brightcyan"],
        NAMED_COLORS["brightwhite"],
    ]
    cube_levels = [0, 95, 135, 175, 215, 255]
    cube = [(r, g, b) for r in cube_levels for g in cube_levels for b in cube_levels]
    gray = [(8 + i * 10, 8 + i * 10, 8 + i * 10) for i in range(24)]
    return base16 + cube + gray


XTERM_256 = _xterm_256_palette()


def resolve_color(color: Any, *, is_fg: bool, bold: bool = False) -> tuple[int, int, int]:
    default = DEFAULT_FG if is_fg else DEFAULT_BG
    if not color or color == "default":
        return default
    if isinstance(color, str):
        low = color.lower()
        if low in NAMED_COLORS:
            if bold and is_fg and not low.startswith("bright"):
                bright = f"bright{low}"
                if bright in NAMED_COLORS:
                    return NAMED_COLORS[bright]
            return NAMED_COLORS[low]
        hex_str = low.lstrip("#")
        if len(hex_str) == 6:
            try:
                return (
                    int(hex_str[0:2], 16),
                    int(hex_str[2:4], 16),
                    int(hex_str[4:6], 16),
                )
            except ValueError:
                return default
        if low.isdigit():
            idx = int(low)
            if 0 <= idx < 256:
                return XTERM_256[idx]
    if isinstance(color, int) and 0 <= color < 256:
        return XTERM_256[color]
    return default


def find_mono_fonts(
    font_size: int,
) -> tuple[
    ImageFont.FreeTypeFont,
    ImageFont.FreeTypeFont,
    ImageFont.FreeTypeFont,
    ImageFont.FreeTypeFont,
]:
    """Locate crisp monospace regular, bold, UI, and keycap fonts on macOS or Linux."""
    candidates: list[tuple[str, int, str, int]] = [
        ("/System/Library/Fonts/Menlo.ttc", 0, "/System/Library/Fonts/Menlo.ttc", 1),
        ("/System/Library/Fonts/SFNSMono.ttf", 0, "/System/Library/Fonts/SFNSMono.ttf", 0),
        (
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            0,
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
            0,
        ),
        (
            "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
            0,
            "/usr/share/fonts/truetype/liberation/LiberationMono-Bold.ttf",
            0,
        ),
    ]
    for reg_path, reg_idx, bold_path, bold_idx in candidates:
        if Path(reg_path).is_file():
            regular = ImageFont.truetype(reg_path, font_size, index=reg_idx)
            b_path = bold_path if Path(bold_path).is_file() else reg_path
            b_idx = bold_idx if Path(bold_path).is_file() else reg_idx
            bold = ImageFont.truetype(b_path, font_size, index=b_idx)
            ui_font = ImageFont.truetype(reg_path, max(12, font_size - 1), index=reg_idx)
            key_font = ImageFont.truetype(b_path, font_size + 2, index=b_idx)
            return regular, bold, ui_font, key_font
    raise RuntimeError("No monospace TrueType font found (expected Menlo or DejaVu Sans Mono).")


BOX_DRAWING: dict[str, tuple[int, int, int, int, bool]] = {
    "─": (1, 1, 0, 0, False),
    "━": (2, 2, 0, 0, False),
    "│": (0, 0, 1, 1, False),
    "┃": (0, 0, 2, 2, False),
    "┌": (0, 1, 0, 1, False),
    "┐": (1, 0, 0, 1, False),
    "└": (0, 1, 1, 0, False),
    "┘": (1, 0, 1, 0, False),
    "╭": (0, 1, 0, 1, True),
    "╮": (1, 0, 0, 1, True),
    "╰": (0, 1, 1, 0, True),
    "╯": (1, 0, 1, 0, True),
    "├": (0, 1, 1, 1, False),
    "┤": (1, 0, 1, 1, False),
    "┬": (1, 1, 0, 1, False),
    "┴": (1, 1, 1, 0, False),
    "┼": (1, 1, 1, 1, False),
    "╞": (0, 1, 1, 1, False),
    "╡": (1, 0, 1, 1, False),
}


def draw_box_char(
    draw: ImageDraw.ImageDraw,
    ch: str,
    x: int,
    y: int,
    cw: int,
    ch_h: int,
    fg: tuple[int, int, int],
) -> bool:
    spec = BOX_DRAWING.get(ch)
    if spec is None:
        if ch == "█":
            draw.rectangle((x, y, x + cw - 1, y + ch_h - 1), fill=fg)
            return True
        if ch == "▀":
            draw.rectangle((x, y, x + cw - 1, y + ch_h // 2 - 1), fill=fg)
            return True
        if ch == "▄":
            draw.rectangle((x, y + ch_h // 2, x + cw - 1, y + ch_h - 1), fill=fg)
            return True
        if ch == "▌":
            draw.rectangle((x, y, x + cw // 2 - 1, y + ch_h - 1), fill=fg)
            return True
        if ch == "▎" or ch == "▏":
            draw.rectangle((x, y, x + max(1, cw // 4), y + ch_h - 1), fill=fg)
            return True
        if "\u2800" <= ch <= "\u28ff":
            code = ord(ch) - 0x2800
            dot_coords = [
                (0.28, 0.20),
                (0.28, 0.42),
                (0.28, 0.64),
                (0.72, 0.20),
                (0.72, 0.42),
                (0.72, 0.64),
                (0.28, 0.84),
                (0.72, 0.84),
            ]
            r = max(1, cw // 7)
            for bit, (fx, fy) in enumerate(dot_coords):
                if code & (1 << bit):
                    dx = int(x + cw * fx)
                    dy = int(y + ch_h * fy)
                    draw.ellipse((dx - r, dy - r, dx + r, dy + r), fill=fg)
            return True
        return False

    left, right, up, down, _rounded = spec
    cx = x + cw // 2
    cy = y + ch_h // 2
    if left:
        draw.line((x, cy, cx, cy), fill=fg, width=left)
    if right:
        draw.line((cx, cy, x + cw - 1, cy), fill=fg, width=right)
    if up:
        draw.line((cx, y, cx, cy), fill=fg, width=up)
    if down:
        draw.line((cx, cy, cx, y + ch_h - 1), fill=fg, width=down)
    return True


@dataclass(frozen=True)
class KeyOverlay:
    key: str
    action: str
    pos: str = "bottom"  # "bottom" or "top"


@dataclass
class RecordedFrame:
    timestamp: float
    rows: int
    cols: int
    cells: list[list[tuple[str, tuple[int, int, int], tuple[int, int, int], bool, bool]]]
    caption: str
    key_overlay: KeyOverlay | None
    digest: str


class TerminalRenderer:
    """Renders captured pyte cell grids into crisp PNG frames with window chrome & keycap HUD."""

    def __init__(self, cols: int, rows: int, font_size: int = 14) -> None:
        self.cols = cols
        self.rows = rows
        self.reg_font, self.bold_font, self.ui_font, self.key_font = find_mono_fonts(font_size)

        self.cell_w = max(8, int(round(self.reg_font.getlength("M"))))
        ascent, descent = self.reg_font.getmetrics()
        self.cell_h = max(14, ascent + descent + 3)
        self.y_offset = 1

        self.outer_pad = 16
        self.inner_pad_x = 12
        self.inner_pad_y = 8
        self.titlebar_h = 34
        self.footer_h = 32

        self.term_w = self.cols * self.cell_w
        self.term_h = self.rows * self.cell_h
        self.win_w = self.term_w + self.inner_pad_x * 2
        self.win_h = self.titlebar_h + self.term_h + self.inner_pad_y * 2 + self.footer_h
        self.img_w = (self.win_w + self.outer_pad * 2 + 1) // 2 * 2
        self.img_h = (self.win_h + self.outer_pad * 2 + 1) // 2 * 2

    def _draw_key_overlay(
        self,
        draw: ImageDraw.ImageDraw,
        overlay: KeyOverlay,
        origin_x: int,
        origin_y: int,
    ) -> None:
        key_text = overlay.key
        action_text = overlay.action

        key_w = int(round(self.key_font.getlength(key_text)))
        key_pad_x = 12
        key_box_w = max(34, key_w + key_pad_x * 2)
        key_box_h = 30

        label_w = int(round(self.bold_font.getlength(action_text))) if action_text else 0
        gap = 12 if action_text else 0
        card_pad_x = 12
        card_pad_y = 9
        card_w = card_pad_x * 2 + key_box_w + gap + label_w
        card_h = card_pad_y * 2 + key_box_h

        # Right-align inside the terminal viewport with clean breathing margin.
        margin_right = 20
        x1 = origin_x + self.term_w - margin_right
        x0 = x1 - card_w
        if overlay.pos == "top":
            # Positioned cleanly in upper-right below the preview header border.
            y0 = origin_y + int(self.cell_h * 3.4)
        else:
            # Positioned cleanly above the preview footer & bottom status bar.
            y0 = origin_y + self.term_h - int(self.cell_h * 2.6) - card_h
        y1 = y0 + card_h

        # Soft drop shadow
        draw.rounded_rectangle(
            (x0 + 3, y0 + 4, x1 + 3, y1 + 4),
            radius=9,
            fill=HUD_SHADOW,
        )
        # Main HUD card
        draw.rounded_rectangle(
            (x0, y0, x1, y1),
            radius=9,
            fill=HUD_BG,
            outline=HUD_BORDER,
            width=2,
        )

        # 3D raised keycap inside card
        kx0 = x0 + card_pad_x
        ky0 = y0 + card_pad_y
        kx1 = kx0 + key_box_w
        ky1 = ky0 + key_box_h
        # Bottom bevel (3D thickness)
        draw.rounded_rectangle(
            (kx0, ky0 + 2, kx1, ky1 + 2),
            radius=6,
            fill=KEYCAP_BOTTOM_EDGE,
        )
        # Keycap face
        draw.rounded_rectangle(
            (kx0, ky0, kx1, ky1),
            radius=6,
            fill=KEYCAP_BG,
            outline=KEYCAP_TOP_EDGE,
            width=1,
        )
        # Centered keycap glyph
        k_ascent, k_descent = self.key_font.getmetrics()
        k_text_h = k_ascent + k_descent
        draw.text(
            (kx0 + (key_box_w - key_w) / 2, ky0 + (key_box_h - k_text_h) / 2),
            key_text,
            font=self.key_font,
            fill=KEYCAP_FG,
        )

        # Action description text
        if action_text:
            l_ascent, l_descent = self.bold_font.getmetrics()
            l_text_h = l_ascent + l_descent
            draw.text(
                (kx1 + gap, y0 + (card_h - l_text_h) / 2),
                action_text,
                font=self.bold_font,
                fill=HUD_LABEL_FG,
            )

    def render(self, frame: RecordedFrame, title: str = "atm — Agentic Tmux Manager") -> Image.Image:
        img = Image.new("RGB", (self.img_w, self.img_h), OUTER_BG)
        draw = ImageDraw.Draw(img)

        wx0 = self.outer_pad
        wy0 = self.outer_pad
        wx1 = wx0 + self.win_w - 1
        wy1 = wy0 + self.win_h - 1

        draw.rounded_rectangle(
            (wx0, wy0, wx1, wy1),
            radius=10,
            fill=DEFAULT_BG,
            outline=CHROME_BORDER,
            width=1,
        )

        # Title bar
        draw.rounded_rectangle(
            (wx0 + 1, wy0 + 1, wx1 - 1, wy0 + self.titlebar_h),
            radius=9,
            fill=CHROME_BG,
        )
        draw.rectangle(
            (wx0 + 1, wy0 + self.titlebar_h - 8, wx1 - 1, wy0 + self.titlebar_h),
            fill=CHROME_BG,
        )
        draw.line(
            (wx0 + 1, wy0 + self.titlebar_h, wx1 - 1, wy0 + self.titlebar_h),
            fill=CHROME_BORDER,
            width=1,
        )

        dot_y = wy0 + self.titlebar_h // 2
        for idx, dot_color in enumerate([(247, 118, 142), (224, 175, 104), (158, 206, 106)]):
            cx = wx0 + 18 + idx * 18
            draw.ellipse((cx - 5, dot_y - 5, cx + 5, dot_y + 5), fill=dot_color)

        title_w = self.ui_font.getlength(title)
        draw.text(
            (wx0 + (self.win_w - title_w) / 2, wy0 + (self.titlebar_h - self.cell_h) / 2 + 2),
            title,
            font=self.ui_font,
            fill=(169, 177, 214),
        )

        # Terminal cell grid
        origin_x = wx0 + self.inner_pad_x
        origin_y = wy0 + self.titlebar_h + self.inner_pad_y
        cw = self.cell_w
        ch_h = self.cell_h

        for r, row_cells in enumerate(frame.cells):
            py = origin_y + r * ch_h
            run_start = 0
            while run_start < len(row_cells):
                bg = row_cells[run_start][2]
                run_end = run_start + 1
                while run_end < len(row_cells) and row_cells[run_end][2] == bg:
                    run_end += 1
                if bg != DEFAULT_BG:
                    draw.rectangle(
                        (
                            origin_x + run_start * cw,
                            py,
                            origin_x + run_end * cw - 1,
                            py + ch_h - 1,
                        ),
                        fill=bg,
                    )
                run_start = run_end

            for c, (char, fg, _bg, is_bold, is_underline) in enumerate(row_cells):
                if not char or char == " ":
                    if is_underline:
                        px = origin_x + c * cw
                        draw.line((px, py + ch_h - 2, px + cw - 1, py + ch_h - 2), fill=fg, width=1)
                    continue
                px = origin_x + c * cw
                if draw_box_char(draw, char, px, py, cw, ch_h, fg):
                    continue
                font = self.bold_font if is_bold else self.reg_font
                draw.text((px, py + self.y_offset), char, font=font, fill=fg)
                if is_underline:
                    draw.line((px, py + ch_h - 2, px + cw - 1, py + ch_h - 2), fill=fg, width=1)

        # Floating keypress overlay (only rendered for command/navigation keypresses)
        if frame.key_overlay is not None:
            self._draw_key_overlay(draw, frame.key_overlay, origin_x, origin_y)

        # Bottom scene caption bar inside window chrome
        bar_y0 = wy1 - self.footer_h
        draw.line((wx0 + 1, bar_y0, wx1 - 1, bar_y0), fill=CHROME_BORDER, width=1)
        draw.rectangle((wx0 + 1, bar_y0 + 1, wx1 - 1, wy1 - 8), fill=CHROME_BG)
        draw.rounded_rectangle((wx0 + 1, bar_y0 + 1, wx1 - 1, wy1 - 1), radius=9, fill=CHROME_BG)
        draw.rectangle((wx0 + 1, bar_y0 + 1, wx1 - 1, bar_y0 + 10), fill=CHROME_BG)

        if frame.caption:
            draw.text(
                (wx0 + 16, bar_y0 + 7),
                "DEMO",
                font=self.bold_font,
                fill=CAPTION_ACCENT,
            )
            draw.text(
                (wx0 + 64, bar_y0 + 7),
                frame.caption,
                font=self.ui_font,
                fill=CAPTION_FG,
            )

        return img


def snapshot_screen(
    session: AtmPtySession,
    caption: str,
    key_overlay: KeyOverlay | None,
    t0: float,
) -> RecordedFrame:
    with session._lock:  # noqa: SLF001 - intentional internal lock for atomic cell snapshot
        scr = session._screen  # noqa: SLF001
        rows = scr.lines
        cols = scr.columns
        cells: list[list[tuple[str, tuple[int, int, int], tuple[int, int, int], bool, bool]]] = []
        hasher = hashlib.sha256()
        hasher.update(caption.encode("utf-8"))
        if key_overlay is not None:
            hasher.update(
                f"|{key_overlay.key}|{key_overlay.action}|{key_overlay.pos}".encode("utf-8")
            )
        for y in range(rows):
            line = scr.buffer[y]
            row_out: list[tuple[str, tuple[int, int, int], tuple[int, int, int], bool, bool]] = []
            for x in range(cols):
                ch = line[x]
                data = ch.data if ch.data else " "
                is_bold = bool(ch.bold)
                is_rev = bool(ch.reverse)
                is_ul = bool(ch.underscore)
                fg = resolve_color(ch.fg, is_fg=True, bold=is_bold)
                bg = resolve_color(ch.bg, is_fg=False, bold=False)
                if is_rev:
                    fg, bg = bg, fg
                row_out.append((data, fg, bg, is_bold, is_ul))
                hasher.update(
                    f"{data}{fg[0]:02x}{fg[1]:02x}{fg[2]:02x}{bg[0]:02x}{bg[1]:02x}{bg[2]:02x}{int(is_bold)}".encode(
                        "utf-8", errors="ignore"
                    )
                )
            cells.append(row_out)
    return RecordedFrame(
        timestamp=time.monotonic() - t0,
        rows=rows,
        cols=cols,
        cells=cells,
        caption=caption,
        key_overlay=key_overlay,
        digest=hasher.hexdigest(),
    )


class DemoRecorder:
    """Drives the PTY session while sampling visual frames & keycap overlays."""

    def __init__(self, session: AtmPtySession, fps: float = 10.0) -> None:
        self.session = session
        self.interval = 1.0 / fps
        self.t0 = time.monotonic()
        self.frames: list[RecordedFrame] = []
        self.cast_events: list[tuple[float, str]] = []
        self._last_raw_len = 0
        self.caption = ""
        self.key_overlay: KeyOverlay | None = None

    def _drain_cast(self) -> None:
        raw = self.session.raw_output()
        if len(raw) > self._last_raw_len:
            delta = raw[self._last_raw_len :].decode("utf-8", errors="replace")
            self._last_raw_len = len(raw)
            self.cast_events.append((round(time.monotonic() - self.t0, 4), delta))

    def capture(self) -> None:
        self._drain_cast()
        frame = snapshot_screen(self.session, self.caption, self.key_overlay, self.t0)
        if not self.frames or frame.digest != self.frames[-1].digest:
            self.frames.append(frame)

    def hold(
        self,
        seconds: float,
        *,
        caption: str | None = None,
        clear_key: bool = False,
    ) -> None:
        if caption is not None:
            self.caption = caption
        if clear_key:
            self.key_overlay = None
        end = time.monotonic() + seconds
        self.capture()
        while time.monotonic() < end:
            time.sleep(min(self.interval, max(0.01, end - time.monotonic())))
            self.capture()

    def press(
        self,
        key: str,
        *,
        label: str | None = None,
        action: str = "",
        pos: str = "bottom",
        pause: float = 0.85,
        key_hold: float | None = None,
        wait_text: str | None = None,
    ) -> None:
        """Send a command/navigation keypress and display its floating keycap overlay."""
        self.key_overlay = KeyOverlay(key=label or key, action=action, pos=pos)
        self.session.send_key(key)
        if wait_text is not None:
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                if wait_text in self.session.screen_text():
                    break
                time.sleep(0.05)
        show_dur = pause if key_hold is None else min(pause, key_hold)
        self.hold(show_dur)
        rem = pause - show_dur
        if rem > 0.05:
            self.key_overlay = None
            self.hold(rem)

    def type_text(self, text: str, *, delay: float = 0.055) -> None:
        """Type free text with the keypress overlay hidden."""
        self.key_overlay = None
        for ch in text:
            self.session.send_text(ch)
            self.hold(delay)


def write_agent_histories(hist_dir: Path) -> dict[str, Path]:
    """Generate realistic ANSI-colored conversation histories and scrollback for demo agents."""
    hist_dir.mkdir(parents=True, exist_ok=True)

    agy_path = hist_dir / "agy.txt"
    agy_path.write_text(
        "\n".join(
            [
                "\x1b[1;34m> Review src/rate_limit.rs and add burst capacity support\x1b[0m",
                "",
                "\x1b[2m• Thought for 11.4s — analyzing sliding window and token bucket invariants\x1b[0m",
                "\x1b[33m• Explored\x1b[0m 3 files (src/rate_limit.rs, src/auth.rs, Cargo.toml)",
                "\x1b[33m• Ran\x1b[0m cargo test --lib rate_limit",
                "  running 4 tests",
                "  test rate_limit::tests::allows_within_window ... \x1b[32mok\x1b[0m",
                "  test rate_limit::tests::blocks_over_limit ... \x1b[32mok\x1b[0m",
                "  test rate_limit::tests::resets_after_window ... \x1b[32mok\x1b[0m",
                "  test rate_limit::tests::rejects_zero_quota ... \x1b[32mok\x1b[0m",
                "",
                "\x1b[1;37mDesign notes:\x1b[0m",
                "  1. Add `burst_capacity: u32` field to `RateLimiter` for short traffic spikes.",
                "  2. Keep `allow()` allocation-free so hot middleware paths stay < 25ns.",
                "  3. Expose `window_secs()` getter for structured Prometheus metrics.",
                "  4. Harden `verify_token()` in `src/auth.rs` to trim whitespace and check length.",
                "",
                "\x1b[33m• Edited\x1b[0m src/rate_limit.rs (+9 -4)",
                "\x1b[33m• Edited\x1b[0m src/auth.rs (+6 -3)",
                "\x1b[33m• Ran\x1b[0m cargo clippy --all-targets -- -D warnings",
                "  \x1b[32mFinished\x1b[0m `dev` profile — 0 warnings",
                "---VIEWPORT---",
                "\x1b[1;37mSummary of changes:\x1b[0m",
                "  • Added \x1b[36mburst_capacity\x1b[0m handling in \x1b[33msrc/rate_limit.rs\x1b[0m",
                "  • Hardened Bearer token validation in \x1b[33msrc/auth.rs\x1b[0m",
                "  • All 12 unit tests and clippy checks pass cleanly",
                "",
                "\x1b[2mNext: add targeted edge-case tests for burst saturation.\x1b[0m",
            ]
        )
        + "\n",
        encoding="utf-8",
    )

    claude_path = hist_dir / "claude.txt"
    claude_path.write_text(
        "\n".join(
            [
                "\x1b[1;34m> Clean stale build artifacts and verify token validation tests\x1b[0m",
                "\x1b[33m• Read\x1b[0m src/auth.rs (24 lines)",
                "\x1b[33m• Checked\x1b[0m ./tmp-build (38 stale cache files)",
                "---VIEWPORT---",
                "\x1b[2m• Analyzed auth middleware and found stale ./tmp-build cache.\x1b[0m",
                "\x1b[2m• Requesting approval before removing temporary build directory.\x1b[0m",
            ]
        )
        + "\n",
        encoding="utf-8",
    )

    opencode_path = hist_dir / "opencode.txt"
    opencode_path.write_text(
        "\n".join(
            [
                "\x1b[1;34m> Benchmark sliding window vs token bucket throughput\x1b[0m",
                "\x1b[33m• Running\x1b[0m criterion micro-benchmarks",
                "---VIEWPORT---",
                "\x1b[2m• Profiling RateLimiter::allow under 10k concurrent keys\x1b[0m",
                "  p50 latency: \x1b[32m18ns\x1b[0m   p99 latency: \x1b[32m41ns\x1b[0m",
            ]
        )
        + "\n",
        encoding="utf-8",
    )

    hermes_path = hist_dir / "hermes.txt"
    hermes_path.write_text(
        "\n".join(
            [
                "\x1b[1;34m> Validate staging Kubernetes rollout manifests\x1b[0m",
                "\x1b[33m• Checked\x1b[0m 3 deployment manifests — zero schema warnings",
                "---VIEWPORT---",
                "\x1b[2m• Manifests verified for api-service v0.4.0.\x1b[0m",
                "\x1b[2m• Waiting for deployment target selection:\x1b[0m",
            ]
        )
        + "\n",
        encoding="utf-8",
    )

    return {
        "agy": agy_path,
        "claude": claude_path,
        "opencode": opencode_path,
        "hermes": hermes_path,
    }


def init_demo_git_repo(repo_dir: Path) -> None:
    """Create a realistic Rust demo repository with clean diffs for Git Diff review."""
    repo_dir.mkdir(parents=True, exist_ok=True)
    src_dir = repo_dir / "src"
    src_dir.mkdir(exist_ok=True)

    (repo_dir / "Cargo.toml").write_text(
        '[package]\nname = "api-service"\nversion = "0.4.0"\nedition = "2021"\n',
        encoding="utf-8",
    )
    (src_dir / "rate_limit.rs").write_text(
        """pub struct RateLimiter {
    max_req: u32,
    window_secs: u64,
}

impl RateLimiter {
    pub fn new(max_req: u32, secs: u64) -> Self {
        Self { max_req, window_secs: secs }
    }

    pub fn allow(&self, count: u32) -> bool {
        count < self.max_req
    }
}
""",
        encoding="utf-8",
    )
    (src_dir / "auth.rs").write_text(
        """pub fn verify(hdr: &str) -> Result<&str, &str> {
    let tok = hdr
        .strip_prefix("Bearer ")
        .ok_or("missing prefix")?;
    if tok.is_empty() {
        return Err("empty token");
    }
    Ok(tok)
}
""",
        encoding="utf-8",
    )

    git_env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "Demo Developer",
        "GIT_AUTHOR_EMAIL": "dev@example.com",
        "GIT_COMMITTER_NAME": "Demo Developer",
        "GIT_COMMITTER_EMAIL": "dev@example.com",
    }

    def git(*args: str) -> None:
        subprocess.run(
            ["git", *args],
            cwd=str(repo_dir),
            env=git_env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=True,
        )

    git("init", "-b", "main")
    git("add", ".")
    git("commit", "-m", "initial commit")
    git("checkout", "-b", "feat/token-bucket")

    (src_dir / "rate_limit.rs").write_text(
        """pub struct RateLimiter {
    max_req: u32,
    burst_cap: u32,
    window_secs: u64,
}

impl RateLimiter {
    pub fn new(max_req: u32, burst: u32) -> Self {
        Self {
            max_req,
            burst_cap: burst,
            window_secs: 60,
        }
    }

    pub fn allow(&self, n: u32, burst: u32) -> bool {
        n < self.max_req || burst < self.burst_cap
    }
}
""",
        encoding="utf-8",
    )
    (src_dir / "auth.rs").write_text(
        """pub fn verify(hdr: &str) -> Result<&str, &str> {
    let tok = hdr
        .trim()
        .strip_prefix("Bearer ")
        .ok_or("missing prefix")?;
    if tok.len() < 16 {
        return Err("token too short");
    }
    Ok(tok)
}
""",
        encoding="utf-8",
    )


def set_demo_pane_meta(
    local_tmux: LocalTmuxEnv,
    pane_id: str,
    *,
    tokens_spec: str,
    detail: str | None = None,
    name: str | None = None,
) -> None:
    local_tmux.run_tmux("set-option", "-p", "-t", pane_id, "@atm_tokens", tokens_spec, check=False)
    if detail is not None:
        local_tmux.run_tmux("set-option", "-p", "-t", pane_id, "@atm_detail", detail, check=False)
    if name is not None:
        local_tmux.run_tmux("set-option", "-p", "-t", pane_id, "@atm_name", name, check=False)


def encode_media(
    frames: list[RecordedFrame],
    renderer: TerminalRenderer,
    *,
    gif_path: Path,
    mp4_path: Path | None,
    keyframes_dir: Path | None,
    total_duration: float,
) -> None:
    if not frames:
        raise RuntimeError("No frames captured.")

    with tempfile.TemporaryDirectory(prefix="atm-demo-frames-") as tmp:
        tmp_dir = Path(tmp)
        concat_lines: list[str] = []

        for idx, frame in enumerate(frames):
            png_path = tmp_dir / f"frame_{idx:05d}.png"
            img = renderer.render(frame)
            img.save(png_path, format="PNG")

            if idx + 1 < len(frames):
                dur = max(0.06, frames[idx + 1].timestamp - frame.timestamp)
            else:
                dur = max(1.6, total_duration - frame.timestamp)
            concat_lines.append(f"file '{png_path.as_posix()}'")
            concat_lines.append(f"duration {dur:.4f}")

        last_png = tmp_dir / f"frame_{len(frames) - 1:05d}.png"
        concat_lines.append(f"file '{last_png.as_posix()}'")

        concat_file = tmp_dir / "frames.txt"
        concat_file.write_text("\n".join(concat_lines) + "\n", encoding="utf-8")

        if keyframes_dir is not None:
            keyframes_dir.mkdir(parents=True, exist_ok=True)
            # Sample 10 evenly spaced keyframes across the recording for inspection.
            step = max(1, (len(frames) - 1) // 9)
            sample_indices = sorted(set(list(range(0, len(frames), step)) + [len(frames) - 1]))
            for k_idx in sample_indices:
                shutil.copy2(
                    tmp_dir / f"frame_{k_idx:05d}.png",
                    keyframes_dir / f"keyframe_{k_idx:05d}.png",
                )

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
                "fps=10,scale=1080:-1:flags=lanczos,palettegen=max_colors=128:stats_mode=diff",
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


def write_asciinema_cast(
    cast_path: Path,
    cols: int,
    rows: int,
    events: list[tuple[float, str]],
) -> None:
    cast_path.parent.mkdir(parents=True, exist_ok=True)
    header = {
        "version": 2,
        "width": cols,
        "height": rows,
        "timestamp": int(time.time()),
        "title": "atm — Agentic Tmux Manager",
        "env": {"TERM": "xterm-256color"},
    }
    with cast_path.open("w", encoding="utf-8") as fh:
        fh.write(json.dumps(header) + "\n")
        for ts, text in events:
            fh.write(json.dumps([ts, "o", text]) + "\n")


def resolve_atm_binary(explicit: str | None) -> Path:
    candidates = [
        Path(explicit) if explicit else None,
        Path(os.environ["ATM_BIN"]) if os.environ.get("ATM_BIN") else None,
        REPO_ROOT / "target" / "release" / "atm",
        REPO_ROOT / "target" / "debug" / "atm",
        Path(shutil.which("atm")) if shutil.which("atm") else None,
    ]
    for candidate in candidates:
        if candidate and candidate.is_file():
            return candidate
    raise FileNotFoundError(
        "Could not locate atm binary. Run `cargo build --release` or pass --atm-bin."
    )


def run_demo(args: argparse.Namespace) -> int:
    atm_bin = resolve_atm_binary(args.atm_bin)
    cols = args.cols
    rows = args.rows

    work_dir = Path(tempfile.mkdtemp(prefix="atm-demo-", dir="/tmp")).resolve()
    sim_bin_dir = work_dir / "sim-bin"
    fake_home = work_dir / "home"
    repos_dir = fake_home / "repos"
    demo_repo = repos_dir / "api-service"
    web_repo = repos_dir / "web-ui"
    infra_repo = repos_dir / "infra"
    local_tmux: LocalTmuxEnv | None = None
    remotes: list[RemoteTmuxEnv] = []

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
            work_duration=1.6,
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
            initial_state="working",
            use_hooks=True,
            work_duration=2.2,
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
            detail="running unit tests",
            name="diff-panel",
        )
        set_demo_pane_meta(
            local_tmux,
            opencode.pane_id,
            tokens_spec="ctx=102000/200000 pct=51 in=42100 out=8200",
            detail="profiling burst bucket",
            name="rate-limiter",
        )

        host_blocks = ""
        if args.docker_remotes:
            ubuntu_host = os.environ.get("ATM_E2E_UBUNTU_HOST", "remote-ubuntu")
            fedora_host = os.environ.get("ATM_E2E_FEDORA_HOST", "remote-fedora")
            rem_u = RemoteTmuxEnv("ubuntu", ubuntu_host)
            rem_f = RemoteTmuxEnv("fedora", fedora_host)
            remotes.extend([rem_u, rem_f])
            rem_u.reset()
            rem_f.reset()
            rem_u.spawn_agent(
                "codex",
                session="gpu-train",
                window="eval",
                initial_state="working",
                use_hooks=True,
                work_duration=120.0,
                tag="remote-ubuntu",
            )
            rem_f.spawn_agent(
                "hermes",
                session="staging-api",
                window="migrations",
                initial_state="idle",
                use_hooks=True,
                work_duration=2.0,
                tag="remote-fedora",
            )
            host_blocks = f"""
[[hosts]]
name = "ubuntu"
ssh_target = "{ubuntu_host}"
poll_interval_ms = 500
enabled = true

[[hosts]]
name = "fedora"
ssh_target = "{fedora_host}"
poll_interval_ms = 500
enabled = true
"""

        config_path = work_dir / "config.toml"
        config_path.write_text(
            f"""poll_interval_ms = 250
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
{host_blocks}
""",
            encoding="utf-8",
        )

        # Isolate HOME so preview headers show ~/repos/... and Launch wizard lists only demo repos.
        env = local_tmux.env(
            {
                "HOME": str(fake_home),
                "ATM_NO_UPDATE_CHECK": "1",
                "XDG_CACHE_HOME": str(work_dir / "cache"),
                "XDG_CONFIG_HOME": str(work_dir / "config"),
            }
        )

        with AtmPtySession(
            [str(atm_bin), "--config", str(config_path)],
            env=env,
            cwd=str(demo_repo),
            cols=cols,
            rows=rows,
        ) as session:
            session.wait_for_text("auth-fix", timeout=10.0)
            session.wait_for_text("rate-limiter", timeout=10.0)
            session.wait_for_text("WAIT", timeout=10.0)
            time.sleep(0.4)

            rec = DemoRecorder(session, fps=10.0)

            # 1. Opening: watch live agent status change (WORK -> DONE) on dashboard
            rec.hold(
                3.6,
                caption="Live multi-agent dashboard — watch statuses update in real time",
                clear_key=True,
            )

            # 2. LLM Interaction #1: Jump to newly DONE agent (Tab) & send follow-up prompt (i)
            rec.caption = "Jump to attention with Tab and send a prompt inline (i)"
            rec.press("Tab", label="Tab", action="Next attention", pause=1.5)
            # If Tab landed on WAIT deploy-checks first, press Tab once more to reach DONE diff-panel.
            if "| agy |" not in session.screen_text():
                rec.press("Tab", label="Tab", action="Jump to DONE agent", pause=2.1)
            rec.press("i", action="Insert prompt", pos="top", pause=1.8)
            rec.type_text("Add unit tests for burst capacity edge cases", delay=0.055)
            rec.hold(1.3, clear_key=True)
            rec.press(
                "Enter",
                label="Enter",
                action="Send prompt",
                pos="top",
                pause=3.4,
                key_hold=1.4,
            )

            # 3. LLM Interaction #2: Tab to WAIT permission prompt & approve inline (a -> y)
            rec.caption = "Tab to waiting permission prompt and approve inline (a -> y)"
            for _ in range(4):
                if "| claude |" in session.screen_text():
                    break
                rec.press("Tab", label="Tab", action="Next attention", pause=1.6)
            rec.hold(1.2, clear_key=True)
            rec.press("a", action="Quick Actions", pos="top", pause=2.5)
            rec.press(
                "y",
                action="Approve permission",
                pos="top",
                pause=3.2,
                key_hold=1.5,
            )

            # 4. LLM Interaction #3: Tab to interactive question & pick option (a -> Down -> Enter)
            rec.caption = "Navigate interactive agent menus inline (a -> Down -> Enter)"
            for _ in range(4):
                if "| hermes |" in session.screen_text():
                    break
                rec.press("Tab", label="Tab", action="Next attention", pause=1.6)
            rec.hold(1.2, clear_key=True)
            rec.press("a", action="Quick Actions", pos="top", pause=2.2)
            rec.press("Down", label="Down", action="Next option", pos="top", pause=1.6)
            rec.press(
                "Enter",
                label="Enter",
                action="Confirm choice",
                pos="top",
                pause=2.8,
                key_hold=1.4,
            )

            # 5. Navigate Agents (h -> j/k) & Working Pane (l, scrollback, Visual yank, h, Rename)
            rec.caption = "Return to Agents (h) and navigate across agents with j / k"
            rec.press("h", action="Focus Agents pane", pause=1.4)
            rec.press("k", action="Previous agent", pause=1.35)
            rec.press("k", action="Previous agent", pause=1.35)
            rec.press("k", action="Previous agent", pause=1.35)
            # Step down to diff-panel (agy, rich scrollback & git repo ~/repos/api-service)
            for _ in range(5):
                if "| agy |" in session.screen_text():
                    break
                rec.press("j", action="Next agent", pause=1.25)
            if "| agy |" not in session.screen_text():
                raise RuntimeError("Demo failed to select agy (diff-panel) before Working-pane scene.")

            rec.caption = "Focus Working pane (l) and scroll history with Vim keys"
            rec.press("l", action="Focus Working pane", pause=1.7)
            rec.press("k", action="Scroll up", pause=0.95)
            rec.press("k", action="Scroll up", pause=0.95)
            rec.press("Ctrl+B", label="Ctrl+b", action="Page up history", pause=2.5, key_hold=1.5)
            rec.press("Ctrl+F", label="Ctrl+f", action="Page down history", pause=1.6)
            rec.press("G", action="Jump to live bottom", pause=1.5)

            rec.caption = "Select & yank lines directly from preview (V -> y)"
            rec.press("V", action="Visual Line select", pause=1.6)
            rec.press("k", action="Extend selection", pause=1.05)
            rec.press("k", action="Extend selection", pause=1.25)
            rec.press("y", action="Yank to clipboard", pause=2.3, key_hold=1.4)

            rec.caption = "Return to Agents (h) and rename sessions on the fly (,)"
            rec.press("h", action="Focus Agents pane", pause=1.35)
            rec.press(",", action="Rename agent", pos="bottom", pause=1.5)
            rec.press("Ctrl+U", label="Ctrl+u", action="Clear name", pos="bottom", pause=0.9)
            rec.type_text("burst-tests", delay=0.065)
            rec.hold(1.0, clear_key=True)
            rec.press(
                "Enter",
                label="Enter",
                action="Save name",
                pos="bottom",
                pause=2.2,
                key_hold=1.3,
            )

            # 6. Create a New Agent (Launch Wizard with Git Worktree)
            rec.caption = "Launch new local or remote agents with git worktrees (N)"
            rec.press("N", action="Launch New Agent", pos="bottom", pause=2.2)
            rec.press(
                "Enter",
                label="Enter",
                action="Select host",
                pos="bottom",
                pause=2.2,
                wait_text="claude",
            )
            rec.press("j", action="Choose agent", pos="bottom", pause=1.25)
            rec.press(
                "Enter",
                label="Enter",
                action="Select agent",
                pos="bottom",
                pause=2.4,
                wait_text="api-service",
            )
            rec.press(
                "Enter",
                label="Enter",
                action="Inspect git repo",
                pos="bottom",
                pause=3.2,
                key_hold=1.6,
                wait_text="worktree",
            )
            rec.press("Escape", label="Esc", action="Close wizard", pos="bottom", pause=1.6)

            # 7. Git Diff Review (Unified & Side-by-Side) & Built-in Themes
            rec.caption = "Review live Git Diff inline without leaving atm (D / S)"
            rec.press("D", action="Open Git Diff", pause=3.2, key_hold=1.6, wait_text="src/auth.rs")
            if "src/auth.rs" not in session.screen_text():
                raise RuntimeError("Demo failed to render Git Diff content.")
            rec.press("j", action="Scroll diff", pause=0.9)
            rec.press("j", action="Scroll diff", pause=0.9)
            rec.press("j", action="Scroll diff", pause=1.0)
            rec.press("S", action="Side-by-Side layout", pause=3.8, key_hold=1.8, wait_text="Split")
            rec.press("D", action="Return to live view", pause=1.6)

            rec.caption = "Cycle through 7 built-in color themes (t)"
            rec.press("t", action="Theme: catppuccin", pause=2.1)
            rec.press("t", action="Theme: gruvbox-dark", pause=2.1)
            rec.press("t", action="Theme: nord", pause=2.8, key_hold=1.5)

            total_duration = time.monotonic() - rec.t0
            session.send_key("q")
            time.sleep(0.15)

        renderer = TerminalRenderer(cols=cols, rows=rows, font_size=14)
        encode_media(
            rec.frames,
            renderer,
            gif_path=Path(args.gif),
            mp4_path=Path(args.mp4) if args.mp4 else None,
            keyframes_dir=Path(args.keyframes_dir) if args.keyframes_dir else None,
            total_duration=total_duration,
        )

        if args.cast:
            write_asciinema_cast(Path(args.cast), cols, rows, rec.cast_events)

        gif_size_kb = Path(args.gif).stat().st_size / 1024.0
        print(
            f"Recorded {len(rec.frames)} unique frames ({total_duration:.1f}s) -> "
            f"{args.gif} ({gif_size_kb:.0f} KiB)"
        )
        return 0
    finally:
        for rem in remotes:
            rem.cleanup()
        if local_tmux is not None:
            local_tmux.cleanup()
        shutil.rmtree(work_dir, ignore_errors=True)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Record an automated interactive demo of atm.")
    parser.add_argument(
        "--gif",
        default=str(REPO_ROOT / "docs" / "assets" / "demo.gif"),
        help="Output path for the animated GIF.",
    )
    parser.add_argument(
        "--mp4",
        default=None,
        help="Optional output path for an H.264 MP4 video.",
    )
    parser.add_argument(
        "--cast",
        default=None,
        help="Optional output path for an asciinema v2 .cast recording.",
    )
    parser.add_argument(
        "--keyframes-dir",
        default=None,
        help="Optional directory to save sample PNG keyframes for visual inspection.",
    )
    parser.add_argument(
        "--atm-bin",
        default=None,
        help="Path to the atm binary (defaults to target/release/atm).",
    )
    parser.add_argument("--cols", type=int, default=134, help="Virtual terminal width.")
    parser.add_argument("--rows", type=int, default=34, help="Virtual terminal height.")
    parser.add_argument(
        "--docker-remotes",
        action="store_true",
        help="Include remote-ubuntu and remote-fedora SSH hosts (Docker Compose mode).",
    )
    return parser.parse_args()


if __name__ == "__main__":
    raise SystemExit(run_demo(parse_args()))
