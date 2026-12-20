"""Shared pytest fixtures for local PTY and multi-host Docker E2E tests."""

from __future__ import annotations

import base64
import os
import shutil
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Iterator

import pytest

E2E_ROOT = Path(__file__).resolve().parent.parent
REPO_ROOT = E2E_ROOT.parent
if str(E2E_ROOT) not in sys.path:
    sys.path.insert(0, str(E2E_ROOT))

from harness.pty_driver import AtmPtySession  # noqa: E402
from harness.tmux_env import LocalTmuxEnv, RemoteTmuxEnv  # noqa: E402

# Valid 1x1 red PNG (67 bytes).
TINY_PNG_BYTES = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg=="
)


def _resolve_atm_bin() -> Path:
    explicit = os.environ.get("ATM_BIN")
    if explicit:
        p = Path(explicit)
        if p.is_file():
            return p
        raise RuntimeError(f"ATM_BIN={explicit!r} does not exist")

    exe = "atm.exe" if sys.platform == "win32" else "atm"
    for candidate in (
        REPO_ROOT / "target" / "release" / exe,
        REPO_ROOT / "target" / "debug" / exe,
    ):
        if candidate.is_file():
            return candidate

    found = shutil.which(exe) or shutil.which("atm")
    if found:
        return Path(found)

    raise RuntimeError(
        "Could not locate `atm` binary. Build with `cargo build` or set ATM_BIN."
    )


def _tmux_version_tuple() -> tuple[int, int] | None:
    res = subprocess.run(["tmux", "-V"], text=True, capture_output=True, check=False)
    if res.returncode != 0:
        return None
    parts = res.stdout.strip().split()
    for token in parts:
        cleaned = token.lstrip("next-").rstrip("abcdefghijklmnopqrstuvwxyz")
        if "." in cleaned:
            major_s, minor_s = cleaned.split(".", 1)
            if major_s.isdigit() and minor_s.isdigit():
                return (int(major_s), int(minor_s))
    return None


@pytest.fixture(scope="session")
def atm_bin() -> Path:
    return _resolve_atm_bin()


@pytest.fixture(scope="session")
def tmux_version() -> tuple[int, int] | None:
    return _tmux_version_tuple()


@pytest.fixture(scope="session")
def sim_bin_dir(tmp_path_factory: pytest.TempPathFactory) -> Path:
    bin_dir = tmp_path_factory.mktemp("atm_sim_bin")
    sim_py = E2E_ROOT / "sim" / "agent_sim.py"
    installer = E2E_ROOT / "sim" / "install_shims.sh"
    subprocess.run(["sh", str(installer), str(bin_dir), str(sim_py)], check=True)
    return bin_dir


@dataclass
class IsolatedTestEnv:
    atm_bin: Path
    root: Path
    home_dir: Path
    config_path: Path
    cache_dir: Path
    tmux: LocalTmuxEnv

    def base_env(self, extra: dict[str, str] | None = None) -> dict[str, str]:
        env = self.tmux.env()
        # Preserve real SSH config when running inside the Docker controller container.
        if os.environ.get("ATM_E2E_DOCKER") == "1":
            env["XDG_CONFIG_HOME"] = str(self.root / "xdg-config")
            env["XDG_CACHE_HOME"] = str(self.cache_dir)
        else:
            env["HOME"] = str(self.home_dir)
            env["XDG_CONFIG_HOME"] = str(self.root / "xdg-config")
            env["XDG_CACHE_HOME"] = str(self.cache_dir)
        env["RUST_LOG"] = "atm=debug"
        if extra:
            env.update(extra)
        return env

    def write_config(self, toml_body: str) -> Path:
        self.config_path.parent.mkdir(parents=True, exist_ok=True)
        self.config_path.write_text(toml_body, encoding="utf-8")
        return self.config_path

    def write_fast_local_config(self, extra_toml: str = "") -> Path:
        body = f"""
poll_interval_ms = 200
remote_poll_interval_ms = 300
working_hysteresis_ms = 400
hook_stale_secs = 900
auto_detect_ssh = false

[notifications]
enabled = false
backend = "none"

{extra_toml}
"""
        return self.write_config(body.strip() + "\n")

    def run_cli(
        self,
        *args: str,
        use_config: bool = True,
        check: bool = True,
        extra_env: dict[str, str] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        cmd = [str(self.atm_bin)]
        if use_config and self.config_path.is_file():
            cmd.extend(["--config", str(self.config_path)])
        cmd.extend(args)
        return subprocess.run(
            cmd,
            env=self.base_env(extra_env),
            text=True,
            capture_output=True,
            check=check,
        )

    def spawn_tui(
        self,
        *extra_args: str,
        cols: int = 140,
        rows: int = 40,
        extra_env: dict[str, str] | None = None,
        cwd: Path | None = None,
    ) -> AtmPtySession:
        cmd = [str(self.atm_bin)]
        if self.config_path.is_file():
            cmd.extend(["--config", str(self.config_path)])
        cmd.extend(extra_args)
        return AtmPtySession(
            cmd,
            env=self.base_env(extra_env),
            cwd=str(cwd or self.root),
            cols=cols,
            rows=rows,
        )

    def make_test_png(self, filename: str = "sample.png") -> Path:
        path = self.root / filename
        path.write_bytes(TINY_PNG_BYTES)
        return path

    def init_git_repo(self, name: str = "demo-repo", branch: str = "main") -> Path:
        repo = self.root / "projects" / name
        repo.mkdir(parents=True, exist_ok=True)
        git_env = self.base_env(
            {
                "GIT_AUTHOR_NAME": "ATM E2E",
                "GIT_AUTHOR_EMAIL": "e2e@example.com",
                "GIT_COMMITTER_NAME": "ATM E2E",
                "GIT_COMMITTER_EMAIL": "e2e@example.com",
                "GIT_CONFIG_GLOBAL": "/dev/null",
                "GIT_CONFIG_SYSTEM": "/dev/null",
            }
        )
        subprocess.run(["git", "init", "-b", branch], cwd=repo, env=git_env, check=True)
        (repo / "README.md").write_text("# Demo Repo\n", encoding="utf-8")
        subprocess.run(["git", "add", "README.md"], cwd=repo, env=git_env, check=True)
        subprocess.run(
            ["git", "commit", "-m", "initial commit"],
            cwd=repo,
            env=git_env,
            check=True,
        )
        return repo


@pytest.fixture
def local_env(
    tmp_path: Path, atm_bin: Path, sim_bin_dir: Path
) -> Iterator[IsolatedTestEnv]:
    if shutil.which("tmux") is None:
        pytest.skip("tmux is required for E2E tests")
    home_dir = tmp_path / "home"
    home_dir.mkdir(parents=True, exist_ok=True)
    cache_dir = tmp_path / "cache"
    cache_dir.mkdir(parents=True, exist_ok=True)
    config_path = tmp_path / "xdg-config" / "atm" / "config.toml"
    tmux_env = LocalTmuxEnv(tmp_path, sim_bin_dir)

    env = IsolatedTestEnv(
        atm_bin=atm_bin,
        root=tmp_path,
        home_dir=home_dir,
        config_path=config_path,
        cache_dir=cache_dir,
        tmux=tmux_env,
    )
    env.write_fast_local_config()
    try:
        yield env
    finally:
        tmux_env.cleanup()


def _require_remote_mode() -> None:
    if os.environ.get("ATM_E2E_DOCKER") != "1" and os.environ.get("ATM_E2E_REMOTE_ENABLED") != "1":
        pytest.skip(
            "Set ATM_E2E_DOCKER=1 (scripts/e2e.sh docker) or ATM_E2E_REMOTE_ENABLED=1 "
            "(scripts/e2e.sh windows) for multi-host SSH tests"
        )


@pytest.fixture
def remote_ubuntu() -> Iterator[RemoteTmuxEnv]:
    _require_remote_mode()
    host = os.environ.get("ATM_E2E_UBUNTU_HOST", "remote-ubuntu")
    env = RemoteTmuxEnv("ubuntu", host)
    env.reset()
    try:
        yield env
    finally:
        env.cleanup()


@pytest.fixture
def remote_fedora() -> Iterator[RemoteTmuxEnv]:
    _require_remote_mode()
    host = os.environ.get("ATM_E2E_FEDORA_HOST", "remote-fedora")
    env = RemoteTmuxEnv("fedora", host)
    env.reset()
    try:
        yield env
    finally:
        env.cleanup()


@dataclass
class WindowsTestEnv:
    atm_bin: Path
    root: Path
    home_dir: Path
    config_path: Path
    cache_dir: Path

    def base_env(self, extra: dict[str, str] | None = None) -> dict[str, str]:
        env = dict(os.environ)
        env["XDG_CONFIG_HOME"] = str(self.root / "xdg-config")
        env["XDG_CACHE_HOME"] = str(self.cache_dir)
        env["RUST_LOG"] = "atm=debug"
        if extra:
            env.update(extra)
        return env

    def write_config(self, toml_body: str) -> Path:
        self.config_path.parent.mkdir(parents=True, exist_ok=True)
        self.config_path.write_text(toml_body, encoding="utf-8")
        return self.config_path

    def write_fast_config(self, extra_toml: str = "") -> Path:
        body = f"""
poll_interval_ms = 250
remote_poll_interval_ms = 350
working_hysteresis_ms = 400
hook_stale_secs = 900
auto_detect_ssh = false

[notifications]
enabled = false
backend = "none"

{extra_toml}
"""
        return self.write_config(body.strip() + "\n")

    def run_cli(
        self,
        *args: str,
        use_config: bool = True,
        check: bool = True,
        extra_env: dict[str, str] | None = None,
    ) -> subprocess.CompletedProcess[str]:
        cmd = [str(self.atm_bin)]
        if use_config and self.config_path.is_file():
            cmd.extend(["--config", str(self.config_path)])
        cmd.extend(args)
        return subprocess.run(
            cmd,
            env=self.base_env(extra_env),
            text=True,
            capture_output=True,
            check=check,
        )

    def spawn_tui(
        self,
        *extra_args: str,
        cols: int = 140,
        rows: int = 40,
        extra_env: dict[str, str] | None = None,
        cwd: Path | None = None,
    ) -> AtmPtySession:
        cmd = [str(self.atm_bin)]
        if self.config_path.is_file():
            cmd.extend(["--config", str(self.config_path)])
        cmd.extend(extra_args)
        return AtmPtySession(
            cmd,
            env=self.base_env(extra_env),
            cwd=str(cwd or self.root),
            cols=cols,
            rows=rows,
        )

    def make_test_png(self, filename: str = "sample.png") -> Path:
        path = self.root / filename
        path.write_bytes(TINY_PNG_BYTES)
        return path


@pytest.fixture
def windows_env(tmp_path: Path, atm_bin: Path) -> WindowsTestEnv:
    if sys.platform != "win32":
        pytest.skip("Windows E2E tests run only on Windows (Vagrant VM or windows-latest CI)")
    home_dir = tmp_path / "userprofile"
    home_dir.mkdir(parents=True, exist_ok=True)
    cache_dir = tmp_path / "cache"
    cache_dir.mkdir(parents=True, exist_ok=True)
    config_path = tmp_path / "xdg-config" / "atm" / "config.toml"
    env = WindowsTestEnv(
        atm_bin=atm_bin,
        root=tmp_path,
        home_dir=home_dir,
        config_path=config_path,
        cache_dir=cache_dir,
    )
    env.write_fast_config()
    return env
