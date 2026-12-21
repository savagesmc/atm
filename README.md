# atm (Agentic Tmux Manager)

[![CI](https://github.com/savagesmc/atm/actions/workflows/ci.yml/badge.svg)](https://github.com/savagesmc/atm/actions/workflows/ci.yml)
[![Release](https://github.com/savagesmc/atm/actions/workflows/release.yml/badge.svg)](https://github.com/savagesmc/atm/actions/workflows/release.yml)
[![Staging Pre-release](https://github.com/savagesmc/atm/actions/workflows/staging-release.yml/badge.svg)](https://github.com/savagesmc/atm/releases/tag/staging)
[![Downloads](https://img.shields.io/github/v/release/savagesmc/atm?label=release)](https://github.com/savagesmc/atm/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

`atm` monitors and controls AI coding agents running in local and remote SSH `tmux` sessions from a single Rust binary.

![atm interactive TUI demo](docs/assets/demo.gif)

## Highlights

- **Zero-daemon, SSH-native multi-host control**: Discovers local and remote SSH `tmux` sessions with nothing installed on remote hosts and auto-detects active SSH connections.
- **Non-destructive by design**: Never attaches to or resizes your existing `tmux` panes, leaves `Ctrl+h/j/k/l` unbound for Neovim/tmux, and runs pre-flight checks before sending keystrokes or prompts.
- **9 built-in agents + custom patterns**: Supports Claude Code (`claude`), OpenAI Codex (`codex`), OpenCode (`opencode`), Pi (`pi`), Hermes (`hermes`), Antigravity CLI (`agy`), Gemini CLI (`gemini`), Aider (`aider`), and Amazon Q (`q`) via a 4-tier detection cascade (`OSC` -> `HOOK` -> `OSC94` -> `HEUR`).
- **Vim-style interaction & Git Diff review**: Navigate panes with `h`/`l`, scroll history with `j`/`k`/`Ctrl+f`/`Ctrl+b`, yank with visual selection (`v`/`V`/`Ctrl+v` + `y`), approve prompts inline (`a`), compose prompts with image paste (`i`), rename agents (`,`), and inspect Unified or Side-by-Side git diffs (`D`).
- **Launch agents with git worktrees**: Spawn new local or remote agents (`N`/`+`) with interactive directory filtering, automatic git worktree creation, and dynamic preview sizing.

## Downloads & Installation

Prebuilt binaries, native installers (`.pkg`, `.deb`, `.rpm`, `.msi`), and `SHA256SUMS.txt` are published on the **[GitHub Releases (Downloads) page](https://github.com/savagesmc/atm/releases)** (latest formal release: [releases/latest](https://github.com/savagesmc/atm/releases/latest), rolling staging pre-release: [releases/tag/staging](https://github.com/savagesmc/atm/releases/tag/staging)).

### Shell Installer (macOS and Linux)

Latest formal release:

```sh
curl -fsSL https://raw.githubusercontent.com/savagesmc/atm/main/install.sh | sh
```

Rolling `staging` pre-release (rebuilt automatically on every merge to `staging`):

```sh
curl -fsSL https://github.com/savagesmc/atm/releases/download/staging/install.sh | ATM_VERSION=staging sh
```

### Homebrew (macOS and Linux)

```sh
brew tap savagesmc/tap
brew install atm
```

### Build from Source (Cargo)

Requires Rust `1.88.0` or newer:

```sh
cargo install --git https://github.com/savagesmc/atm.git --locked
```

See [Installation & Downloads](docs/installation.md) for platform package tables (`.pkg`, `.deb`, `.rpm`, `.msi`, `.tar.gz`, `.zip`), runtime requirements, and `atm update` self-updating.

## Quick Start

```sh
# Generate ~/.config/atm/config.toml
atm init

# Launch the interactive TUI dashboard
atm

# Include extra remote SSH hosts for one run
atm --host devbox --host alice@gpu

# List detected agents in a table or JSON
atm list
atm list --json

# Inspect detection details for a specific pane
atm explain local %0

# Install optional lifecycle hooks (preview with --dry-run)
atm install-hooks --dry-run
atm install-hooks

# Check for or install updates from GitHub Releases
atm update --check
atm update
```

### CLI Subcommands

| Command | Flags | Purpose |
|---------|-------|---------|
| `atm` | `--config <PATH>`, `--host <SSH_TARGET>` (repeatable) | Launch the TUI dashboard. |
| `atm init` | `--config <PATH>`, `--force` | Write the starter config file. |
| `atm list` | `--config <PATH>`, `--host <SSH_TARGET>`, `--json`, `--all-panes` | Print detected agents sorted by urgency. |
| `atm explain <HOST> <PANE_ID>` | `--config <PATH>` | Show tmux capabilities, metadata, process tree, detection tier, and recent lines. |
| `atm install-hooks` | `--config <PATH>`, `--host <HOST>`, `--agent <AGENT>`, `--all`, `--dry-run`, `--uninstall` | Install, preview, or remove optional lifecycle hooks. |
| `atm serve` | `--bind <IP>`, `--port <PORT>`, `--read-only`, `--token <TOKEN>`, `--host <SSH_TARGET>` | Start the local HTTP/SSE API server and embedded web UI. |
| `atm web` | `--bind <IP>`, `--port <PORT>`, `--read-only`, `--token <TOKEN>`, `--no-open`, `--host <SSH_TARGET>` | Start the embedded web UI server and open it in the default browser. |
| `atm update` | `--check`, `--version <TAG>`, `--force`, `--json` | Check GitHub Releases or self-update with SHA-256 verification. |

## Documentation

| Guide | Contents |
|-------|----------|
| [Installation & Downloads](docs/installation.md) | Release packages for macOS, Linux, and Windows; shell installer; Homebrew; Cargo; `atm update`. |
| [Configuration](docs/configuration.md) | Full `config.toml` reference, themes, preview color modes, SSH auto-detection, notifications, remote hosts, custom agents. |
| [TUI Keybindings](docs/keybindings.md) | Browse/Working panes, Visual selection, Git Diff viewer, Launch wizard, Quick Actions, Prompt Composer, image paste, rename, mouse, wrapping. |
| [Supported Agents & Detection](docs/agents-and-detection.md) | Built-in 6 agents, 4-tier detection cascade, urgency order, token tracking, unmanaged agents. |
| [Optional Lifecycle Hooks](docs/hooks.md) | `atm install-hooks` / `--uninstall`, safety backups, markers, target files and events. |
| [Troubleshooting & Safety](docs/troubleshooting.md) | Non-destructive guarantees, `atm explain`, log files, isolated SSH control sockets. |
| [Releasing & Demo Recording](docs/releasing.md) | Cutting tagged releases to populate Downloads and regenerating the demo GIF via `scripts/record-demo.sh`. |
| [End-to-End Test Suite](e2e/README.md) | Multi-host Docker, PTY, package, and Windows E2E testing instructions. |

## License

MIT — see [LICENSE](LICENSE).
