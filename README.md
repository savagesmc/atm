# atm (Agentic Tmux Manager)

[![CI](https://github.com/savagesmc/atm/actions/workflows/ci.yml/badge.svg)](https://github.com/savagesmc/atm/actions/workflows/ci.yml)
[![Release](https://github.com/savagesmc/atm/actions/workflows/release.yml/badge.svg)](https://github.com/savagesmc/atm/actions/workflows/release.yml)
[![Dev Pre-release](https://github.com/savagesmc/atm/actions/workflows/staging-release.yml/badge.svg)](https://github.com/savagesmc/atm/releases/tag/dev)
[![Downloads](https://img.shields.io/github/v/release/savagesmc/atm?label=release)](https://github.com/savagesmc/atm/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

`atm` monitors and controls AI coding agents running in local and remote SSH `tmux` sessions from a single Rust binary.

![atm interactive TUI demo](docs/assets/demo.gif)

## Highlights

- **Zero-daemon, SSH-native multi-host control**: Discovers local and remote SSH `tmux` sessions with nothing installed on remote hosts and auto-detects active SSH connections.
- **Non-destructive by design**: Never attaches to or resizes your existing `tmux` panes, leaves `Ctrl+h/j/k/l` unbound for Neovim/tmux, and runs pre-flight checks before sending keystrokes or prompts.
- **9 built-in agents + custom patterns**: Supports Claude Code (`claude`), OpenAI Codex (`codex`), OpenCode (`opencode`), Pi (`pi`), Hermes (`hermes`), Antigravity CLI (`agy`), Gemini CLI (`gemini`), Aider (`aider`), and Amazon Q (`q`) via a 4-tier detection cascade (`OSC` -> `HOOK` -> `OSC94` -> `HEUR`).
- **Vim-style interaction & Git Diff review**: Navigate panes with `h`/`l`, scroll history with `j`/`k`/`Ctrl+f`/`Ctrl+b`, yank with visual selection (`v`/`V`/`Ctrl+v` + `y`), approve prompts inline (`a`), compose prompts with image paste (`i`), rename agents (`,`), and inspect Unified or Side-by-Side git diffs (`D`).
- **Embedded web workspace & local API**: Run `atm serve` or `atm web` for a browser-based workspace with an attention queue, target navigation, pinned split view, HTML Git Diff, image drag-and-drop, and a token-authenticated HTTP/SSE API — still from a single binary.
- **Launch agents with git worktrees**: Spawn new local or remote agents (`N`/`+`) with interactive directory filtering, automatic git worktree creation, and dynamic preview sizing.

## Web Workspace (`atm serve` / `atm web`)

Run the embedded browser UI and local HTTP/SSE API on `127.0.0.1:7878` without installing a separate web server:

```sh
# Start the local HTTP/SSE server and embedded web UI
atm serve

# Start the server and open it in your default browser
atm web

# Monitoring-only mode (disables all mutating endpoints)
atm serve --read-only
```

![atm web workspace demo](docs/assets/usage.gif)

See [Web Workspace & Local API](docs/web.md) for flags, SSH port forwarding (`ssh -L 7878:127.0.0.1:7878 devbox`), security guarantees, and the `/api/v1/*` endpoint reference.

## Downloads & Installation

Prebuilt binaries, native installers (`.pkg`, `.deb`, `.rpm`, `.msi`), and `SHA256SUMS.txt` are published on the **[GitHub Releases (Downloads) page](https://github.com/savagesmc/atm/releases)** (latest formal release: [releases/latest](https://github.com/savagesmc/atm/releases/latest), rolling `dev` pre-release: [releases/tag/dev](https://github.com/savagesmc/atm/releases/tag/dev)).

### Shell Installer (macOS and Linux)

Latest formal release:

```sh
curl -fsSL https://raw.githubusercontent.com/savagesmc/atm/main/install.sh | sh
```

Rolling `dev` pre-release (rebuilt automatically on every merge to `staging`):

```sh
curl -fsSL https://github.com/savagesmc/atm/releases/download/dev/install.sh | ATM_VERSION=dev sh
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

# Or launch the embedded web workspace in your browser
atm web
atm serve --read-only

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
| [Web Workspace & Local API](docs/web.md) | `atm serve` / `atm web` browser UI, flags, SSH port forwarding, security model, and `/api/v1/*` HTTP/SSE endpoints. |
| [Supported Agents & Detection](docs/agents-and-detection.md) | Built-in 9 agents, 4-tier detection cascade, urgency order, token tracking, unmanaged agents. |
| [Optional Lifecycle Hooks](docs/hooks.md) | `atm install-hooks` / `--uninstall`, safety backups, markers, target files and events. |
| [Troubleshooting & Safety](docs/troubleshooting.md) | Non-destructive guarantees, `atm explain`, log files, isolated SSH control sockets. |
| [Releasing & Demo Recording](docs/releasing.md) | Cutting tagged releases to populate Downloads and regenerating the demo GIF via `scripts/record-demo.sh`. |
| [End-to-End Test Suite](e2e/README.md) | Multi-host Docker, PTY, package, and Windows E2E testing instructions. |

## License

MIT — see [LICENSE](LICENSE).
