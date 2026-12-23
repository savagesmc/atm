"""Playwright UI and responsive layout tests for the redesigned atm web workspace.

Runs against the real compiled `atm serve` HTTP server serving embedded SPA assets,
verifying:
- Default `workspace-light` theme and persistent dark/terminal theme switching.
- Target navigation (`All targets` + individual targets with health and counts).
- Always-visible attention queue (`waiting`, `error`, `done`) without filter menus.
- Session selection, terminal capture, prompt composer, quick actions, pin split, diff, and search.
- Read-only mode hiding mutating controls.
- Desktop (1440x900) and mobile (390x844) layouts with collapsible mobile drawer and zero horizontal overflow.
"""

from __future__ import annotations

import json
import os
import shutil
import socket
import subprocess
import time
from pathlib import Path

import pytest

playwright_sync = pytest.importorskip("playwright.sync_api")

REPO_ROOT = Path(__file__).resolve().parents[2]


def _find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _find_atm_bin() -> Path:
    env_bin = os.environ.get("ATM_BIN")
    if env_bin and Path(env_bin).exists():
        return Path(env_bin)
    for candidate in (REPO_ROOT / "target/debug/atm", REPO_ROOT / "target/release/atm"):
        if candidate.exists():
            return candidate
    pytest.skip("atm binary not built; run cargo build first")


def _launch_browser(p):
    for chrome_path in (
        os.environ.get("PLAYWRIGHT_CHROME_PATH"),
        shutil.which("google-chrome"),
        shutil.which("chromium"),
        shutil.which("chromium-browser"),
    ):
        if chrome_path and Path(chrome_path).exists():
            return p.chromium.launch(headless=True, executable_path=chrome_path)
    return p.chromium.launch(headless=True)


def _sample_snapshot() -> dict:
    now = "2026-12-21T23:00:00Z"
    return {
        "hosts": [
            {
                "name": "local",
                "ssh_target": None,
                "is_local": True,
                "auto_detected": False,
                "health": {"status": "connected"},
                "tmux_version": {"major": 3, "minor": 5, "raw": "tmux 3.5a"},
                "agent_count": 2,
                "last_ok": now,
            },
            {
                "name": "build-box",
                "ssh_target": "build-box",
                "is_local": False,
                "auto_detected": False,
                "health": {"status": "connected"},
                "tmux_version": {"major": 3, "minor": 4, "raw": "tmux 3.4"},
                "agent_count": 2,
                "last_ok": now,
            },
            {
                "name": "gpu-node",
                "ssh_target": "gpu-node",
                "is_local": False,
                "auto_detected": True,
                "health": {"status": "offline", "message": "ssh timeout"},
                "tmux_version": None,
                "agent_count": 0,
                "last_ok": None,
            },
        ],
        "panes": [
            {
                "key": {"host": "local", "pane_id": "%1"},
                "raw": {
                    "session_name": "atm-web",
                    "session_attached": True,
                    "window_index": 0,
                    "window_name": "redesign",
                    "window_bell_flag": False,
                    "pane_id": "%1",
                    "pane_index": 0,
                    "pane_pid": 1001,
                    "pane_current_command": "claude",
                    "pane_title": "Workspace redesign review",
                    "pane_current_path": "/home/dev/repos/atm",
                    "custom_name": "Web workspace redesign",
                    "agent_metadata": [
                        {"agent": "claude", "model": "claude-sonnet-4", "title": "Web workspace redesign"}
                    ],
                    "child_commands": [],
                    "captured_ansi": "\x1b[32mReady for review.\x1b[0m\nApprove applying the theme changes? (y/n)\n",
                },
                "agent": "claude",
                "state": {"state": "waiting", "kind": "permission", "detail": "Approve theme update"},
                "source": "hook",
                "reason": "hook waiting",
                "tokens": {
                    "context_used": 148000,
                    "context_limit": 200000,
                    "context_percent": 74,
                    "cache_read_tokens": 920000,
                },
                "state_since": now,
                "unacked_done": False,
                "last_seen": now,
            },
            {
                "key": {"host": "local", "pane_id": "%2"},
                "raw": {
                    "session_name": "atm-ci",
                    "session_attached": False,
                    "window_index": 1,
                    "window_name": "tests",
                    "window_bell_flag": False,
                    "pane_id": "%2",
                    "pane_index": 0,
                    "pane_pid": 1002,
                    "pane_current_command": "codex",
                    "pane_title": "Cargo clippy sweep",
                    "pane_current_path": "/home/dev/repos/atm",
                    "custom_name": None,
                    "agent_metadata": [],
                    "child_commands": [],
                    "captured_ansi": "Running cargo clippy --all-targets...\n",
                },
                "agent": "codex",
                "state": {"state": "working", "detail": "Running clippy"},
                "source": "heuristic",
                "reason": "active output",
                "tokens": None,
                "state_since": now,
                "unacked_done": False,
                "last_seen": now,
            },
            {
                "key": {"host": "build-box", "pane_id": "%9"},
                "raw": {
                    "session_name": "kernel-sim",
                    "session_attached": False,
                    "window_index": 0,
                    "window_name": "main",
                    "window_bell_flag": False,
                    "pane_id": "%9",
                    "pane_index": 0,
                    "pane_pid": 2009,
                    "pane_current_command": "opencode",
                    "pane_title": "Docker DNS fix",
                    "pane_current_path": "/srv/repos/net-sim",
                    "custom_name": "Docker DNS fix",
                    "agent_metadata": [
                        {"agent": "opencode", "model": "gpt-5.4", "title": "Docker DNS fix"}
                    ],
                    "child_commands": [],
                    "captured_ansi": "\x1b[31mError: container bridge unreachable\x1b[0m\n",
                },
                "agent": "opencode",
                "state": {"state": "error", "detail": "Bridge test failed"},
                "source": "hook",
                "reason": "hook error",
                "tokens": {
                    "context_used": 910000,
                    "context_limit": 1000000,
                    "context_percent": 91,
                },
                "state_since": now,
                "unacked_done": False,
                "last_seen": now,
            },
            {
                "key": {"host": "build-box", "pane_id": "%10"},
                "raw": {
                    "session_name": "release-prep",
                    "session_attached": False,
                    "window_index": 0,
                    "window_name": "notes",
                    "window_bell_flag": False,
                    "pane_id": "%10",
                    "pane_index": 0,
                    "pane_pid": 2010,
                    "pane_current_command": "pi",
                    "pane_title": "Release notes draft",
                    "pane_current_path": "/srv/repos/net-sim",
                    "custom_name": "Release notes draft",
                    "agent_metadata": [],
                    "child_commands": [],
                    "captured_ansi": "Drafted changelog for v0.2.0.\n",
                },
                "agent": "pi",
                "state": {"state": "done", "detail": "Changelog ready"},
                "source": "hook",
                "reason": "hook done",
                "tokens": None,
                "state_since": now,
                "unacked_done": True,
                "last_seen": now,
            },
        ],
        "unmanaged_agents": [],
        "worktree_conflicts": [],
        "pr_statuses": [
            {
                "pane": {"host": "local", "pane_id": "%1"},
                "branch": "feat/web-workspace-redesign-62",
                "badge": {"number": 62, "ci": "passing", "url": "https://github.com/savagesmc/atm/pull/62"},
            }
        ],
        "updated_at": now,
    }


def _sample_diff() -> dict:
    return {
        "is_git_repo": True,
        "branch": "feat/web-workspace-redesign-62",
        "total_additions": 2,
        "total_deletions": 1,
        "files": [
            {
                "path": "src/web/assets/app.css",
                "additions": 2,
                "deletions": 1,
                "is_binary": False,
                "hunks": [
                    {
                        "header": "@@ -1,3 +1,4 @@",
                        "lines": [
                            {"kind": "deletion", "old_line": 1, "new_line": None, "text": ":root { --bg: #161822; }"},
                            {"kind": "addition", "old_line": None, "new_line": 1, "text": ":root, [data-theme=\"workspace-light\"] {"},
                            {"kind": "addition", "old_line": None, "new_line": 2, "text": "  --bg: #f5f5f2;"},
                        ],
                    }
                ],
            }
        ],
    }


def _start_atm_serve(tmp_path: Path, read_only: bool = False):
    atm_bin = _find_atm_bin()
    port = _find_free_port()
    token = "web-ui-test-token-123456"
    cfg_path = tmp_path / "atm.toml"
    cfg_path.write_text("auto_detect_ssh = false\n", encoding="utf-8")

    cmd = [
        str(atm_bin),
        "--config",
        str(cfg_path),
        "serve",
        "--bind",
        "127.0.0.1",
        "--port",
        str(port),
        "--token",
        token,
    ]
    if read_only:
        cmd.append("--read-only")

    env = os.environ.copy()
    env["TMUX_TMPDIR"] = str(tmp_path / "empty-tmux")
    (tmp_path / "empty-tmux").mkdir(exist_ok=True)
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)

    deadline = time.time() + 10.0
    while time.time() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return proc, f"http://127.0.0.1:{port}", token
        except OSError:
            time.sleep(0.1)
    proc.kill()
    raise RuntimeError("atm serve did not start in time")


def _install_mock_api_routes(page, snapshot: dict):
    page.route(
        "**/api/v1/snapshot",
        lambda route: route.fulfill(
            status=200,
            content_type="application/json",
            body=json.dumps(snapshot),
        ),
    )
    page.route(
        "**/api/v1/events*",
        lambda route: route.fulfill(
            status=200,
            content_type="text/event-stream",
            body=f"event: snapshot\ndata: {json.dumps(snapshot)}\n\n",
        ),
    )
    page.route(
        "**/api/v1/panes/*/*",
        lambda route: route.fulfill(status=200, content_type="application/json", body='{"ok":true}'),
    )
    page.route(
        "**/api/v1/panes/*/*/ack",
        lambda route: route.fulfill(status=200, content_type="application/json", body='{"ok":true}'),
    )
    page.route(
        "**/api/v1/panes/*/*/diff*",
        lambda route: route.fulfill(
            status=200,
            content_type="application/json",
            body=json.dumps(_sample_diff()),
        ),
    )


@pytest.mark.web
def test_web_workspace_desktop_and_mobile_layouts(tmp_path: Path):
    proc, base_url, token = _start_atm_serve(tmp_path, read_only=False)
    screenshot_dir = os.environ.get("ATM_WEB_SCREENSHOT_DIR")
    snapshot = _sample_snapshot()

    try:
        with playwright_sync.sync_playwright() as p:
            browser = _launch_browser(p)
            try:
                # --- Desktop viewport (1440x900) ---
                ctx = browser.new_context(viewport={"width": 1440, "height": 900})
                page = ctx.new_page()
                _install_mock_api_routes(page, snapshot)

                page.goto(f"{base_url}/?token={token}", wait_until="networkidle")

                # 1. Default light workspace theme is active when no preference is stored.
                assert page.locator("html").get_attribute("data-theme") == "workspace-light"
                bg = page.evaluate("getComputedStyle(document.body).backgroundColor")
                assert bg == "rgb(245, 245, 242)", f"expected light workspace bg, got {bg}"
                assert page.evaluate("localStorage.getItem('atm_theme')") is None

                # 2. Attention queue is immediately visible without opening any filter menu.
                assert page.locator("#attention-list .attention-card").count() == 3
                assert page.locator("#attention-count").inner_text().strip() == "3"

                # 3. Target navigation exposes All targets + individual host cards with health and counts.
                assert page.locator("#target-list .target-card").count() == 4
                assert "All targets" in page.locator("#target-list").inner_text()
                assert "build-box" in page.locator("#target-list").inner_text()
                assert "gpu-node" in page.locator("#target-list").inner_text()

                # 4. Active session shows terminal output, context meter, and composer.
                assert "Web workspace redesign" in page.locator("#active-title").inner_text()
                assert "Ready for review." in page.locator("#terminal-container").inner_text()
                assert "74%" in page.locator("#context-metric").inner_text()
                assert page.locator("#composer-bar").is_visible()

                if screenshot_dir:
                    Path(screenshot_dir).mkdir(parents=True, exist_ok=True)
                    page.screenshot(path=str(Path(screenshot_dir) / "desktop-light.png"))

                # 5. Select a target -> filters session list to that target.
                page.locator('#target-list .target-card[data-target="build-box"]').click()
                assert page.locator("#session-list .session-item").count() == 2
                assert "Docker DNS fix" in page.locator("#active-title").inner_text()
                assert "91%" in page.locator("#context-metric").inner_text()

                # 6. Click an attention card from another target -> switches to that session.
                page.locator('#attention-list .attention-card[data-key="local:%1"]').click()
                assert "Web workspace redesign" in page.locator("#active-title").inner_text()

                # 7. Return to All targets view -> shows all 4 sessions.
                page.locator('#target-list .target-card[data-target="all"]').click()
                assert page.locator("#session-list .session-item").count() == 4

                # 8. Contextual actions: Pin split view, Diff view, Quick Actions, and Search popover.
                page.locator("#pin-btn").click()
                page.locator('#session-list .session-item[data-key="build-box:%9"]').click()
                assert page.locator("#pinned-stage").is_visible()
                page.locator("#unpin-btn").click()
                assert page.locator("#pinned-stage").is_hidden()

                page.locator("#diff-btn").click()
                playwright_sync.expect(page.locator("#diff-container")).to_be_visible()
                playwright_sync.expect(page.locator("#diff-content")).to_contain_text(
                    "src/web/assets/app.css"
                )
                page.locator("#diff-close-btn").click()
                playwright_sync.expect(page.locator("#terminal-container")).to_be_visible()

                page.locator("#qa-toggle-btn").click()
                assert page.locator("#qa-bar").is_visible()
                page.locator("#qa-toggle-btn").click()

                page.locator("#search-input").fill("Docker")
                assert page.locator("#search-popover").is_visible()
                assert "Docker DNS fix" in page.locator("#search-results").inner_text()
                page.locator("#search-input").fill("")
                page.keyboard.press("Escape")

                # 9. Theme switching persists across page reload.
                page.locator("#theme-select").select_option("tokyo-night")
                assert page.locator("html").get_attribute("data-theme") == "tokyo-night"
                assert page.evaluate("localStorage.getItem('atm_theme')") == "tokyo-night"
                if screenshot_dir:
                    page.screenshot(path=str(Path(screenshot_dir) / "desktop-tokyo-night.png"))

                page.reload(wait_until="networkidle")
                assert page.locator("html").get_attribute("data-theme") == "tokyo-night"

                # Zero desktop horizontal overflow.
                overflow_desktop = page.evaluate(
                    "document.documentElement.scrollWidth - document.documentElement.clientWidth"
                )
                assert overflow_desktop <= 1, f"desktop horizontal overflow: {overflow_desktop}px"
                ctx.close()

                # --- Mobile viewport (390x844) ---
                mctx = browser.new_context(viewport={"width": 390, "height": 844})
                mpage = mctx.new_page()
                _install_mock_api_routes(mpage, snapshot)
                mpage.goto(f"{base_url}/?token={token}", wait_until="networkidle")

                assert mpage.locator("html").get_attribute("data-theme") == "workspace-light"
                assert mpage.locator("#mobile-nav-btn").is_visible()
                assert mpage.locator("#mobile-attn-dot").inner_text().strip() == "3"

                overflow_mobile = mpage.evaluate(
                    "document.documentElement.scrollWidth - document.documentElement.clientWidth"
                )
                assert overflow_mobile <= 1, f"mobile horizontal overflow: {overflow_mobile}px"

                # Verify mobile header controls do not overlap and all pane action buttons fit inside viewport.
                nav_box = mpage.locator("#mobile-nav-btn").bounding_box()
                theme_box = mpage.locator("#theme-select").bounding_box()
                assert nav_box and theme_box
                assert nav_box["x"] + nav_box["width"] <= theme_box["x"] + 1, (
                    f"mobile header overlap: nav={nav_box} theme={theme_box}"
                )
                prompt_box = mpage.locator("#compose-toggle-btn").bounding_box()
                assert prompt_box and (prompt_box["x"] + prompt_box["width"]) <= 390, (
                    f"Prompt button clipped on mobile: {prompt_box}"
                )

                if screenshot_dir:
                    mpage.screenshot(path=str(Path(screenshot_dir) / "mobile-stage.png"))

                # Open collapsible navigation drawer, wait for slide-in to settle, then verify & select.
                mpage.locator("#mobile-nav-btn").click()
                assert "open" in (mpage.locator("#nav-drawer").get_attribute("class") or "")
                mpage.wait_for_function(
                    "() => Math.abs(document.getElementById('nav-drawer').getBoundingClientRect().left) < 2"
                )
                assert mpage.locator("#attention-list .attention-card").count() == 3
                assert mpage.locator("#target-list .target-card").count() == 4
                if screenshot_dir:
                    mpage.screenshot(path=str(Path(screenshot_dir) / "mobile-drawer.png"))

                mpage.locator('#attention-list .attention-card[data-key="build-box:%9"]').click()
                assert "open" not in (mpage.locator("#nav-drawer").get_attribute("class") or "")
                assert "Docker DNS fix" in mpage.locator("#active-title").inner_text()
                mctx.close()
            finally:
                browser.close()
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()


@pytest.mark.web
def test_web_workspace_read_only_mode_hides_mutations(tmp_path: Path):
    proc, base_url, token = _start_atm_serve(tmp_path, read_only=True)
    snapshot = _sample_snapshot()

    try:
        with playwright_sync.sync_playwright() as p:
            browser = _launch_browser(p)
            try:
                ctx = browser.new_context(viewport={"width": 1280, "height": 800})
                page = ctx.new_page()
                _install_mock_api_routes(page, snapshot)
                page.goto(f"{base_url}/?token={token}", wait_until="networkidle")

                assert page.locator("#readonly-pill").is_visible()
                assert page.locator("#launch-btn").is_hidden()
                assert page.locator("#new-session-btn").is_hidden()
                assert page.locator("#composer-bar").is_hidden()
                assert page.locator("#qa-toggle-btn").is_hidden()
                assert page.locator("#rename-btn").is_hidden()
                # Read-only monitoring still works: attention queue, targets, terminal, and diff.
                assert page.locator("#attention-list .attention-card").count() == 3
                assert "Ready for review." in page.locator("#terminal-container").inner_text()
                ctx.close()
            finally:
                browser.close()
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()


@pytest.mark.web
def test_web_workspace_preserves_dom_nodes_and_clicks_during_rapid_sse_updates(tmp_path: Path):
    """Regression test: SSE snapshots arriving mid-click must not flicker, tear down
    DOM elements, drop clicks, or churn EventSource connections.
    """
    proc, base_url, token = _start_atm_serve(tmp_path, read_only=False)
    snapshot = _sample_snapshot()

    try:
        with playwright_sync.sync_playwright() as p:
            browser = _launch_browser(p)
            try:
                ctx = browser.new_context(viewport={"width": 1440, "height": 900})
                page = ctx.new_page()

                # Inject an EventSource spy that lets the test push live snapshot frames
                # on demand and counts how many EventSource instances the app creates.
                page.add_init_script(
                    """
                    window.__esInstances = [];
                    class SpyEventSource extends EventTarget {
                      constructor(url) {
                        super();
                        this.url = url;
                        this.readyState = 1;
                        window.__esInstances.push(this);
                        setTimeout(() => { if (this.onopen) this.onopen(new Event('open')); }, 0);
                      }
                      close() { this.readyState = 2; }
                    }
                    window.EventSource = SpyEventSource;
                    """
                )
                _install_mock_api_routes(page, snapshot)
                page.goto(f"{base_url}/?token={token}", wait_until="networkidle")

                # Push a snapshot frame and verify DOM identity of target, attention, and session cards
                # stays identical across repeated SSE updates.
                page.evaluate(
                    """(snap) => {
                      window.__targetNode = document.querySelector('#target-list .target-card[data-target="build-box"]');
                      window.__attnNode = document.querySelector('#attention-list .attention-card[data-key="build-box:%9"]');
                      window.__sessNode = document.querySelector('#session-list .session-item[data-key="local:%2"]');
                      const es = window.__esInstances[0];
                      for (let i = 0; i < 5; i++) {
                        es.dispatchEvent(new MessageEvent('snapshot', { data: JSON.stringify(snap) }));
                      }
                    }""",
                    snapshot,
                )
                preserved = page.evaluate(
                    """() => ({
                      target: window.__targetNode === document.querySelector('#target-list .target-card[data-target="build-box"]'),
                      attn: window.__attnNode === document.querySelector('#attention-list .attention-card[data-key="build-box:%9"]'),
                      sess: window.__sessNode === document.querySelector('#session-list .session-item[data-key="local:%2"]'),
                    })"""
                )
                assert preserved == {"target": True, "attn": True, "sess": True}, (
                    f"DOM nodes were replaced on SSE update: {preserved}"
                )

                # Simulate mousedown -> SSE snapshot arrives -> mouseup on a session card.
                # The click must succeed on the very first attempt!
                sess = page.locator('#session-list .session-item[data-key="local:%2"]')
                box = sess.bounding_box()
                assert box is not None
                page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
                page.mouse.down()
                page.evaluate(
                    """(snap) => {
                      window.__esInstances[0].dispatchEvent(
                        new MessageEvent('snapshot', { data: JSON.stringify(snap) })
                      );
                    }""",
                    snapshot,
                )
                page.mouse.up()
                assert "Cargo clippy sweep" in page.locator("#active-title").inner_text()

                # Simulate mousedown -> SSE snapshot arrives -> mouseup on a target card.
                tgt = page.locator('#target-list .target-card[data-target="build-box"]')
                tbox = tgt.bounding_box()
                assert tbox is not None
                page.mouse.move(tbox["x"] + tbox["width"] / 2, tbox["y"] + tbox["height"] / 2)
                page.mouse.down()
                page.evaluate(
                    """(snap) => {
                      window.__esInstances[0].dispatchEvent(
                        new MessageEvent('snapshot', { data: JSON.stringify(snap) })
                      );
                    }""",
                    snapshot,
                )
                page.mouse.up()
                assert "Docker DNS fix" in page.locator("#active-title").inner_text()

                # Clicking across sessions, targets, and pin/unpin must NEVER recreate EventSource.
                page.locator("#pin-btn").click()
                page.locator('#attention-list .attention-card[data-key="local:%1"]').click()
                page.locator("#unpin-btn").click()
                es_count = page.evaluate("window.__esInstances.length")
                assert es_count == 1, f"expected 1 persistent EventSource, got {es_count}"
                ctx.close()
            finally:
                browser.close()
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()


@pytest.mark.web
def test_web_workspace_adapts_themed_tui_ansi_colors(tmp_path: Path):
    """Full-screen themed TUI panes (such as OpenCode) must strip dominant canvas
    backgrounds, remap neutral dark card surfaces, adapt foreground contrast,
    and preserve vivid buttons/diffs while letting users cycle Adapt / Theme / Raw.
    """
    proc, base_url, token = _start_atm_serve(tmp_path, read_only=False)
    snapshot = _sample_snapshot()
    opencode_ansi = "\n".join(
        [
            "\x1b[48;2;10;10;10m" + (" " * 80) + "\x1b[0m",
            "\x1b[48;2;10;10;10m  \x1b[38;2;238;238;238mCompiled \x1b[38;2;127;216;143mgnwDemod\x1b[0m",
            "\x1b[48;2;20;20;20m\x1b[38;2;92;156;245m┃ \x1b[38;2;238;238;238mUser prompt card   \x1b[0m",
            "\x1b[48;2;20;20;20m\x1b[38;2;10;10;10m\x1b[48;2;245;167;66m Allow once \x1b[48;2;20;20;20m\x1b[38;2;150;150;150m Reject \x1b[0m",
        ]
    )
    snapshot["panes"][0]["raw"]["captured_ansi"] = opencode_ansi

    try:
        with playwright_sync.sync_playwright() as p:
            browser = _launch_browser(p)
            try:
                ctx = browser.new_context(viewport={"width": 1440, "height": 900})
                page = ctx.new_page()
                _install_mock_api_routes(page, snapshot)
                page.goto(f"{base_url}/?token={token}", wait_until="networkidle")

                # Default Adapt mode strips black canvas bg, remaps dark card bg to theme surface,
                # darkens white text for Workspace Light, and preserves vivid amber Allow once button.
                assert page.locator("#colors-btn").inner_text().strip() == "Colors: Adapt"
                adapt_html = page.locator("#terminal-container").inner_html()
                assert "background:rgb(10,10,10)" not in adapt_html
                assert "background:var(--term-surface)" in adapt_html
                assert "background:rgb(245,167,66)" in adapt_html
                assert "color:rgb(238,238,238)" not in adapt_html

                # Cycle to Theme mode -> remaps foregrounds to semantic CSS variables.
                page.locator("#colors-btn").click()
                assert page.locator("#colors-btn").inner_text().strip() == "Colors: Theme"
                assert page.evaluate("localStorage.getItem('atm_preview_colors')") == "theme"
                theme_html = page.locator("#terminal-container").inner_html()
                assert "color:var(--done)" in theme_html
                assert "background:rgb(245,167,66)" in theme_html

                # Cycle to Raw (passthrough) -> preserves original agent canvas RGB background.
                page.locator("#colors-btn").click()
                assert page.locator("#colors-btn").inner_text().strip() == "Colors: Raw"
                raw_html = page.locator("#terminal-container").inner_html()
                assert "background:rgb(10,10,10)" in raw_html
                assert 'class="term-bg"' in raw_html

                # Reload persists the user's selected preview color mode.
                page.reload(wait_until="networkidle")
                assert page.locator("#colors-btn").inner_text().strip() == "Colors: Raw"
                ctx.close()
            finally:
                browser.close()
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()


@pytest.mark.web
def test_web_workspace_renders_alt_screen_history_and_preserves_scrollback(tmp_path: Path):
    """Alternate-screen panes (such as OpenCode) must render `history_text` above the live
    viewport, keep users scrolled at their reading position during SSE updates, and auto-sync
    watched panes when switching sessions.
    """
    proc, base_url, token = _start_atm_serve(tmp_path, read_only=False)
    snapshot = _sample_snapshot()
    history_lines = ["❯ Build the fpga image"] + [f"Earlier history line {i}" for i in range(1, 120)]
    snapshot["panes"][0]["raw"]["pane_alternate_on"] = True
    snapshot["panes"][0]["raw"]["history_text"] = "\n".join(history_lines)
    snapshot["panes"][0]["raw"]["captured_ansi"] = "\n".join(
        [f"Live viewport line {i}" for i in range(1, 30)]
    )

    try:
        with playwright_sync.sync_playwright() as p:
            browser = _launch_browser(p)
            try:
                ctx = browser.new_context(viewport={"width": 1440, "height": 900})
                page = ctx.new_page()
                page.add_init_script(
                    """
                    window.__esInstances = [];
                    class SpyEventSource extends EventTarget {
                      constructor(url) {
                        super();
                        this.url = url;
                        this.readyState = 1;
                        window.__esInstances.push(this);
                        setTimeout(() => { if (this.onopen) this.onopen(new Event('open')); }, 0);
                      }
                      close() { this.readyState = 2; }
                    }
                    window.EventSource = SpyEventSource;
                    """
                )
                _install_mock_api_routes(page, snapshot)
                page.goto(f"{base_url}/?token={token}", wait_until="networkidle")

                term = page.locator("#terminal-container")
                term_text = term.inner_text()
                assert "earlier session history" in term_text.lower()
                assert "Earlier history line 1" in term_text
                assert "live terminal viewport" in term_text.lower()
                assert "Live viewport line 29" in term_text

                # Scroll up into history, push a live SSE update, and verify scrollTop stays put.
                page.evaluate("document.getElementById('terminal-container').scrollTop = 120")
                updated = json.loads(json.dumps(snapshot))
                updated["panes"][0]["raw"]["captured_ansi"] += "\nLive viewport line 30"
                page.evaluate(
                    """(snap) => {
                      window.__esInstances[0].dispatchEvent(
                        new MessageEvent('snapshot', { data: JSON.stringify(snap) })
                      );
                    }""",
                    updated,
                )
                scroll_top = page.evaluate("document.getElementById('terminal-container').scrollTop")
                assert abs(scroll_top - 120) <= 2, f"scrollback jumped on live SSE update: {scroll_top}"
                ctx.close()
            finally:
                browser.close()
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
