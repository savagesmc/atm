# atm (Agentic Tmux Manager)

`atm` monitors and controls AI coding agents running in local and remote SSH `tmux` sessions. It provides a terminal user interface (TUI) and CLI subcommands to inspect agent status, preview live pane output, send approvals, and submit prompts.

## Non-Destructive Guarantee

`atm` inspects and controls `tmux` panes without altering existing client sessions or window layouts:

- `atm` never runs `tmux attach-session` and never resizes existing windows or panes. Newly launched detached sessions created through `atm` (`N` / `+`) are tagged with `@atm_launched=1`, sized to match the preview pane while detached, and release their size override automatically when a `tmux` client attaches.
- Polling reads pane state with `tmux list-panes -a` and `tmux capture-pane -e -p -J`.
- Every keystroke and prompt delivery runs a pre-flight probe first. `atm` aborts delivery if the target pane no longer runs a coding agent.
- Prompt delivery strips `ESC` (`0x1b`) and `NUL` (`0x00`) bytes before loading text into a unique named `tmux` buffer. `atm` pastes with `paste-buffer -p -d` and sends `Enter`.
- Local pane jump (`g`) runs `switch-client`, `select-window`, and `select-pane` only when `$TMUX` is set.
- Remote SSH commands run with `-T`, `BatchMode=yes`, and an isolated `ControlPath` under `/tmp/atm-ssh-<uid>/%C`. `atm` does not share control sockets with interactive SSH sessions.

## Requirements

- Rust toolchain `1.88.0` or newer
- `tmux` installed locally and on monitored remote hosts
- OpenSSH (`ssh`) configured for non-interactive key or agent authentication (`BatchMode=yes`) when monitoring remote hosts
- Optional clipboard tools: `pbcopy`/`pbpaste` and `osascript` (macOS), or `wl-copy`/`wl-paste`, `xclip`, or `xsel` (Linux); copy falls back to OSC 52
- Optional notification tool for `backend = "auto"`: `osascript` (macOS) or `notify-send` (Linux)

## Installation

### Shell Installer (macOS and Linux)

Install the latest GitHub Release with SHA-256 verification:

```sh
curl -fsSL https://raw.githubusercontent.com/savagesmc/atm/main/install.sh | sh
```

Override the version or destination directory with environment variables:

```sh
ATM_VERSION=v0.2.0 ATM_INSTALL_DIR="$HOME/.local/bin" \
  curl -fsSL https://raw.githubusercontent.com/savagesmc/atm/main/install.sh | sh
```

### Homebrew (macOS and Linux)

```sh
brew tap savagesmc/tap
brew install atm
```

To upgrade a Homebrew installation:

```sh
brew upgrade atm
```

### Build from Source

Build a release binary in `target/release/atm`:

```sh
cargo build --release
```

Install `atm` into Cargo's binary directory:

```sh
cargo install --path .
```

### Updating `atm`

Check GitHub Releases for a newer version or self-update an existing binary (verifying `SHA256SUMS.txt`):

```sh
atm update --check
atm update
```

The TUI performs a cached 24-hour background update check and shows a subtle `update vX.Y.Z (atm update)` indicator in the top bar when a newer release exists. Set `check_for_updates = false` in `~/.config/atm/config.toml` or export `ATM_NO_UPDATE_CHECK=1` to disable it.

## Quick Start

Create a starter configuration file at `~/.config/atm/config.toml`:

```sh
atm init
```

Launch the interactive TUI dashboard:

```sh
atm
```

Include extra remote SSH hosts for the current run:

```sh
atm --host devbox --host alice@gpu
```

List detected agent panes in a table or as JSON:

```sh
atm list
atm list --json
atm list --host local --host devbox --all-panes
```

Inspect agent identification and state detection for a specific pane:

```sh
atm explain local %0
atm explain devbox %12
```

Install optional lifecycle hooks for detected agents:

```sh
atm install-hooks --dry-run
atm install-hooks
```

### Global and Subcommand Flags

| Command | Flags | Purpose |
|---------|-------|---------|
| `atm` | `--config <PATH>`, `--host <SSH_TARGET>` (repeatable) | Launch the TUI dashboard. |
| `atm init` | `--config <PATH>`, `--force` | Write the starter config file. Pass `--force` to overwrite an existing file. |
| `atm list` | `--config <PATH>`, `--host <SSH_TARGET>` (repeatable), `--json`, `--all-panes` | Print detected agents sorted by urgency. |
| `atm explain <HOST> <PANE_ID>` | `--config <PATH>` | Show tmux capabilities, metadata, process tree, detection tier, and last 20 captured lines. |
| `atm install-hooks` | `--config <PATH>`, `--host <HOST>`, `--agent <AGENT>` (repeatable), `--all`, `--dry-run`, `--uninstall` | Install, update, preview, or remove optional lifecycle hooks. |
| `atm update` | `--check`, `--version <TAG>`, `--force`, `--json` | Check GitHub Releases for a newer version or self-update the binary with SHA-256 verification. |

## Supported Coding Agents

`atm` identifies built-in agents from `@atm_agent` hooks, OSC 7501 program names, pane commands, runtime wrappers (`node`, `bun`, `npx`, `python3`, `uv`, `env`), and child processes:

| Agent | CLI Name | Recognized Binaries / Package Identifiers |
|-------|----------|-------------------------------------------|
| Claude Code | `claude` | `claude`, `claude-code`, `@anthropic-ai/claude-code`, semver command with Claude title or child process |
| OpenAI Codex | `codex` | `codex`, `codex-cli`, `@openai/codex` |
| OpenCode | `opencode` | `opencode`, `@opencode`, `opencode-ai` |
| Pi Coding Agent | `pi` | `pi`, `pi-coding-agent` |
| Hermes Agent | `hermes` | `hermes`, `hermes-agent`, `hermes_cli` |
| Antigravity CLI | `agy` | `agy`, `antigravity-cli` |

You can add more agents with `[[custom_agents]]` entries in `config.toml`.

### 4-Tier State Detection Cascade

`atm` evaluates each identified agent pane through four tiers in strict priority order. The first tier that yields a valid state wins.

| Tier | Source (`atm list`) | TUI Badge | Signal |
|------|---------------------|-----------|--------|
| 1 | `osc7501` | `OSC` | Native `tmux` OSC 7501 variables: `pane_program_state`, `pane_program_name`, `pane_program_message` (`tmux >= 3.9`). |
| 2 | `hook` | `HOOK` | Pane-scoped `tmux` options: `@atm_agent`, `@atm_state`, `@atm_ts`, `@atm_detail`. |
| 3 | `osc94` | `OSC94` | Native `tmux` OSC 9;4 progress bar state `pane_pb_state` (`tmux >= 3.7`): `1` working, `2` error, `3` working (indeterminate), `4` waiting for input. State `0` falls through. |
| 4 | `heuristic` | `HEUR` | Agent-specific regex matching on captured pane text with `working_hysteresis_ms` delay before `Working -> Idle` settles to `Done`. |

Tier 2 ignores hook options older than `hook_stale_secs`. It also retires a stale waiting hook when captured pane text confidently shows active work or an idle prompt.

States sort by urgency in this order: `waiting` (`permission`, `question`, `auth`, `input`), `error`, `done`, `working`, and `idle`.

## Configuration

`atm` loads configuration from `~/.config/atm/config.toml` (or `$XDG_CONFIG_HOME/atm/config.toml`). Pass `--config <PATH>` to load a different file. If no default file exists, `atm` uses built-in defaults.

```toml
poll_interval_ms = 1000
remote_poll_interval_ms = 1500
working_hysteresis_ms = 2500
hook_stale_secs = 900
preview_scrollback_lines = 2000
theme = "terminal"
preview_colors = "adapt"
auto_detect_ssh = true
ssh_ignore_hosts = ["github.com", "gitlab.com"]

[notifications]
enabled = true
backend = "auto"
on_done = true
on_waiting = true
on_error = true
cooldown_secs = 15

[[hosts]]
name = "devbox"
ssh_target = "devbox"
tmux_bin = "tmux"
tmux_socket = ""
poll_interval_ms = 1500
enabled = true

[[custom_agents]]
name = "my-agent"
process_patterns = ["my-agent-cli"]
waiting_patterns = ["Approve\\?", "\\[y/N\\]"]
working_patterns = ["Thinking\\.\\.\\.", "Executing"]
launch_command = "my-agent-cli"
```

### Top-Level Settings

| Field | Default | Description |
|-------|---------|-------------|
| `poll_interval_ms` | `1000` | Local host poll interval in milliseconds (minimum effective value: `100`). |
| `remote_poll_interval_ms` | `1500` | Default poll interval in milliseconds for remote SSH hosts (minimum effective value: `100`). |
| `working_hysteresis_ms` | `2500` | Quiet period in milliseconds before a heuristic `Working -> Idle` transition settles to `Done`. |
| `hook_stale_secs` | `900` | Age in seconds after which `@atm_state` hook options expire. |
| `preview_scrollback_lines` | `2000` | Scrollback lines captured for the selected preview pane (`0` captures full `tmux` history with `-S -`). Background panes capture 120 lines (`-S -120`). |
| `theme` | `"terminal"` | UI color scheme: `"terminal"`, `"midnight"`, `"tokyo-night"`, `"catppuccin-mocha"`, `"gruvbox-dark"`, `"nord"`, or `"rose-pine"`. `"terminal"` inherits the terminal background and ANSI palette. |
| `preview_colors` | `"adapt"` | Preview ANSI color mode: `"adapt"` remaps neutral canvas and surface backgrounds to the active theme while keeping syntax and highlight colors; `"theme"` also remaps foreground colors to the active theme palette; `"passthrough"` keeps remote ANSI colors unchanged. |
| `auto_detect_ssh` | `true` | Enables active SSH host auto-detection. |
| `ssh_ignore_hosts` | `["github.com", "gitlab.com"]` | Hostnames or targets excluded from active SSH auto-detection. |

### Active SSH Auto-Detection

When `auto_detect_ssh = true`, `atm` scans local `ssh` processes via `ps` every 5 seconds. It automatically monitors remote hosts with an active interactive SSH client session.

Auto-detection skips these processes:

- `atm`'s own multiplexed SSH connections
- Control and forwarding invocations (`-N`, `-G`, `-V`, `-s`, `-O`, `-W`, `-Q`, `ControlMaster=yes`)
- Non-interactive transfer commands (`git-upload-pack`, `git-receive-pack`, `git-upload-archive`, `scp`, `sftp`, `sftp-server`, `rsync`)
- Hosts listed in `ssh_ignore_hosts`

Auto-detected hosts display a `[auto]` label in the TUI header. `atm` removes an auto-detected host after its SSH process exits and zero agent panes remain.

### Notifications (`[notifications]`)

| Field | Default | Description |
|-------|---------|-------------|
| `enabled` | `true` | Enable or disable desktop and terminal alerts. |
| `backend` | `"auto"` | Alert backend: `"auto"`, `"osascript"`, `"osc9"`, `"bell"`, or `"none"`. |
| `on_done` | `true` | Notify when an agent transitions to `Done`. |
| `on_waiting` | `true` | Notify when an agent transitions to `Waiting`. |
| `on_error` | `true` | Notify when an agent transitions to `Error`. |
| `cooldown_secs` | `15` | Minimum seconds between notifications for the same pane. |

With `backend = "auto"`, `atm` uses `osascript` on macOS, `notify-send` on Linux when present in `PATH`, and falls back to the terminal bell (`\x07`).

### Remote Hosts (`[[hosts]]`)

| Field | Required | Default | Description |
|-------|----------|---------|-------------|
| `name` | Yes | - | Display name shown in the TUI and CLI (must not be `"local"`). |
| `ssh_target` | Yes | - | SSH destination or `~/.ssh/config` alias. |
| `tmux_bin` | No | `"tmux"` | Remote `tmux` executable name or absolute path. |
| `tmux_socket` | No | None | Remote `tmux` socket. Values starting with `/` pass `-S`; other values pass `-L`. |
| `poll_interval_ms` | No | `remote_poll_interval_ms` | Per-host poll interval override in milliseconds. |
| `enabled` | No | `true` | Set to `false` to skip this host without removing its entry. |

### Custom Agents (`[[custom_agents]]`)

| Field | Required | Description |
|-------|----------|-------------|
| `name` | Yes | Display name for the custom agent. |
| `process_patterns` | No | Regular expressions matched against the pane command and descendant process commands. |
| `waiting_patterns` | No | Regular expressions matched against captured pane lines to report `Waiting`. |
| `working_patterns` | No | Regular expressions matched against captured pane lines to report `Working`. |
| `launch_command` | No | Shell command used to launch this custom agent from the `N` / `+` Launch wizard when its binary exists on the target host. |

## TUI Keybindings

`Ctrl+h`, `Ctrl+j`, `Ctrl+k`, and `Ctrl+l` remain unbound in every mode. `tmux` and Vim/Neovim pane navigation pass through undisturbed.

### Browse Mode (Agents & Working Panes)

Use `h`/`Left` to focus the **Agents** pane and `l`/`Right` (or `Enter` from Agents) to focus the **Working** pane. The status bar displays the active mode (`AGENTS`, `NORMAL`, `INSERT`, `VISUAL`, `V-LINE`, `V-BLOCK`, `ACTION`).

| Key | Action |
|-----|--------|
| `h` / `Left` | Focus the Agents pane. |
| `l` / `Right` / `Enter` | Focus the Working pane (`Enter` from Agents). |
| `j` / `Down` | Select next agent (Agents pane) or scroll history down 1 line (Working pane). |
| `k` / `Up` | Select previous agent (Agents pane) or scroll history up 1 line (Working pane). |
| `Tab` / `n` | Jump to next pane needing attention (`WAIT`, `ERR`, or unacknowledged `DONE`). |
| `J` / `K` | Scroll live preview down or up by 3 lines from either pane. |
| `PageDown` / `PageUp` / `Ctrl+f` / `Ctrl+b` | Page preview down or up by viewport height. |
| `Ctrl+d` / `Ctrl+u` | Scroll preview down or up by half a viewport height. |
| `gg` / `Home` | Jump preview to the top of captured scrollback (`gg` in Working pane). |
| `G` / `End` | Snap live preview back to the bottom. |
| `v` / `V` / `Ctrl+v` | Enter Visual character, line, or column/block selection in the Working pane. |
| `D` | Toggle the in-preview Git Diff viewer for the selected agent's repository. |
| `[` / `]` | Narrow or widen the roster pane by 3% (clamped to 15%-75%). |
| `m` | Toggle mouse capture on or off (displays `[mouse:off]` in the header when disabled). |
| `y` | Copy the active preview text selection to the clipboard (OSC 52 fallback). |
| `Esc` | Clear active selection, or return focus to Agents when in Working pane. |
| `N` / `+` | Open the Launch New Agent wizard for local or remote hosts. |
| `a` | Open the Quick-Action bar docked at the bottom of the Working pane. |
| `i` | Enter Insert mode and open the yellow Prompt Composer at the bottom of the Working pane (`Esc` returns to Navigate mode while keeping the draft; `Ctrl+c` discards it). |
| `,` / `R` | Rename the selected agent (sets `@atm_name` on the pane and runs `tmux rename-window`; submit empty to reset). |
| `g` | Jump the local `tmux` client to the selected local pane from Agents (requires `$TMUX`). |
| `c` | Copy a pane locator command to the clipboard (OSC 52 fallback). |
| `f` | Cycle filter: `All`, `Attention`, and each monitored host. |
| `s` | Toggle sort order between `Urgency` and `Host/Session`. |
| `t` | Cycle through built-in UI themes. |
| `w` | Toggle live preview wrapping on or off (displays `[wrap:off]` in the header when disabled). |
| `r` | Force an immediate refresh across all hosts. |
| `?` | Toggle the Help modal. |
| `q` / `Ctrl+c` | Quit `atm`. |

### Visual Selection Mode (`v`, `V`, `Ctrl+v`)

Press `v` (characterwise), `V` (linewise), or `Ctrl+v` (column/block) in the Working pane to select text with the keyboard:

| Key | Action |
|-----|--------|
| `h` / `j` / `k` / `l` / Arrows | Move the selection cursor (auto-scrolls at viewport edges). |
| `w` / `b` / `0` / `$` | Move by word or to line start / end. |
| `Ctrl+u` / `Ctrl+d` / `Ctrl+b` / `Ctrl+f` / `PgUp` / `PgDn` | Move selection by half-page or full-page. |
| `gg` / `G` | Extend selection to top or bottom of scrollback. |
| `v` / `V` / `Ctrl+v` | Switch selection mode (or cancel if pressing the active mode key). |
| `y` / `Enter` | Yank selected text to clipboard (native + OSC 52) and return to Navigate mode. |
| `Esc` / `q` / `Ctrl+c` | Cancel selection and return to Navigate mode. |

### Git Diff Viewer (`D`)

Press `D` to toggle the Working pane between live terminal output and a read-only Git Diff view for the selected agent's repository. It runs read-only `git --no-optional-locks` commands over the active local or SSH transport.

| Key | Action |
|-----|--------|
| `D` / `Esc` | Close the Git Diff view and return to live terminal output. |
| `b` | Toggle scope between `Working Tree` (staged + unstaged + untracked) and `Branch vs Base` (`merge-base`). |
| `S` | Toggle layout between `Unified` and `Side-by-Side` (requires Working pane width >= 76 columns). |
| `F` | Show or hide the clickable Changed-Files summary strip. |
| `)` / `(` | Jump to the next or previous changed file. |
| `}` / `{` | Jump to the next or previous diff hunk. |
| `r` | Refresh the git diff immediately. |
| `j` / `k` / `Ctrl+b` / `Ctrl+f` / `v` | Scroll, page, and visually select/yank diff lines using Working-pane controls. |

Terminal bracketed paste in Browse mode opens the Prompt Composer for the selected pane. It inserts pasted text, attaches a dropped or pasted local image path, or reads the system clipboard on an empty paste.

### Launch New Agent Wizard (`N` / `+`)

Press `N` or `+` in Browse mode to launch a new interactive coding agent in `tmux` on any connected local or remote SSH host:

1. **Host**: Select the target host (`local` or a configured/auto-detected SSH host).
2. **Agent**: Choose from coding agents installed on that host (built-in agents plus `[[custom_agents]]` entries that define `launch_command`).
3. **Directory**: Narrow suggested directories live as you type, or type a path ending in `/` (`/` or `~/`) to list remote or local subfolders dynamically. Press `Tab` to drill into a highlighted folder, `Ctrl+W` to delete a path segment, and `Ctrl+U` to clear the input.
4. **Git Options** (for git repositories): Choose to create a new sibling git worktree (`../<repo>-<branch-slug>`) with a new branch, create a new branch in place, or use the current checkout as-is. `atm` warns when the repository is on a protected branch (`main`, `master`, `develop`, `dev`, `staging`, `trunk`). Press `Tab` in the branch input to cycle prefixes (`feat/`, `fix/`, `chore/`, `refactor/`).
5. **Tmux Placement**: Create a new detached `tmux` session (type directly to edit the generated session name, `Ctrl+W`/`Ctrl+U` to edit) or add a new window to an existing project session.

Newly created detached sessions receive `@atm_launched=1` and match the inner width and height of `atm`'s preview pane. While detached, `atm` keeps them synced when you resize the terminal or split divider. When a human attaches or switches to the session in `tmux`, session hooks clear the manual size override so `tmux` fits the attached client automatically.

| Key | Action |
|-----|--------|
| `Up` / `Down` | Move selection (`j` / `k` also move on non-text steps). |
| `Tab` | Drill into highlighted directory (`Directory`) or cycle branch prefix (`Branch`). |
| `Ctrl+w` | Delete the last path segment or identifier word. |
| `Ctrl+u` | Clear the active text input. |
| `Enter` | Confirm step or launch the agent. |
| `Shift+Tab` / `Ctrl+b` | Return to the previous step (`Backspace` also goes back on non-text steps). |
| `Esc` / `Ctrl+c` | Cancel and close the wizard. |

### Quick-Action Bar (`a`)

The Quick-Action bar docks at the bottom of the screen so the live preview stays visible while you navigate interactive prompts. Navigation and toggle keys keep the bar open and trigger a quick preview refresh; confirmation and exit keys close it.

| Key | Action |
|-----|--------|
| `Up` / `Down` / `Left` / `Right` | Send arrow keys (`Up`, `Down`, `Left`, `Right`); keeps Quick-Action open. |
| `Tab` / `Shift+Tab` | Send `Tab` / `BTab`; keeps Quick-Action open. |
| `Space` / `Backspace` | Send `Space` / `BSpace`; keeps Quick-Action open. |
| `Enter` | Send `Enter` and close Quick-Action. |
| `y` | Send `y` and close Quick-Action. |
| `n` | Send `n` and close Quick-Action. |
| `1` - `9` | Send choice digit `1` through `9` and close Quick-Action. |
| `e` | Send `Escape` and close Quick-Action. |
| `c` | Send `Ctrl+C` (`C-c`) and close Quick-Action. |
| `Esc` / `q` / `Ctrl+c` | Close Quick-Action and return to Browse mode. |

### Prompt Composer (`i`)

| Key | Action |
|-----|--------|
| `Enter` / `Ctrl+s` | Submit the prompt and any attached images to the selected pane. |
| `Alt+Enter` / `Shift+Enter` | Insert a newline. |
| `Left` / `Right` / `Up` / `Down` | Move the cursor across logical lines and characters. |
| `Home` / `End` | Move to the start or end of the current logical line. |
| `Backspace` / `Delete` | Delete the previous or current character. |
| `Ctrl+v` | Paste an image or text from the system clipboard. |
| `Ctrl+x` | Remove the last attached image. |
| Terminal paste (`Cmd+V` / `Ctrl+Shift+V`) | Insert text via bracketed paste, attach a local image file path, or read the system clipboard on an empty paste. |
| `Right-click` / `Middle-click` | Paste an image or text from the system clipboard. |
| `Esc` / `Ctrl+c` | Cancel and clear the composer text and attachments. |

The composer normalizes `CRLF` and `CR` line endings to `LF` and strips control characters except newlines and tabs.

#### Image Paste and Remote Upload

- **Clipboard images**: Press `Ctrl+v`, right-click, or middle-click to attach a clipboard image or paste text. When `Cmd+V` produces an empty bracketed paste, `atm` falls back to reading the system clipboard directly.
- **Local image file paths**: Dragging or pasting a local `.png`, `.jpg`, `.jpeg`, `.webp`, or `.gif` path attaches that file. Path detection supports bare paths, `~` expansion, single or double quotes, percent-encoded `file://` URLs, and POSIX backslash-escaped spaces.
- **Limits and controls**: Each image must be non-empty and at most `20 MiB`. A prompt accepts up to `8` attached images. Attached images appear as chips above the composer input; press `Ctrl+x` to remove the last image.
- **Default caption**: Submitting images with no text sends `See attached image.` for one image or `See attached images.` for multiple images.
- **Staging**: After the pre-flight agent check passes, `atm` writes each image atomically to `/tmp/atm-uploads/` (`0700` directory, `0600` files). Remote SSH targets receive the image bytes over SSH stdin.
- **Per-agent delivery**: For `hermes` with multiple attached images, `atm` sends `/image <path>` followed by `Enter` for each image, then submits the prompt text. For all other agents and single-image `hermes` prompts, `atm` bracket-pastes each staged path, appends the prompt text, and sends `Enter`.

### Help Modal (`?`)

| Key | Action |
|-----|--------|
| `Esc` / `?` / `q` / `Enter` / `Left-click` | Close the Help modal. |
| `Ctrl+c` | Quit `atm`. |

### Mouse Support

`atm` enables terminal mouse capture and bracketed paste on startup.

| Action | Area / Mode | Behavior |
|--------|-------------|----------|
| `Left-click` | Roster (Browse) | Select the clicked pane (acknowledges an unacknowledged `DONE` pane). |
| `Left-drag` | Split border (Browse, Compose) | Resize the roster and preview panes horizontally (15%-75%). |
| `Scroll wheel` | Roster (Browse) | Move pane selection up or down (acknowledges an unacknowledged `DONE` pane). |
| `Scroll wheel` | Preview (Browse, Compose, Quick-Action) | Scroll live preview up or down by 3 lines per tick. |
| `Left-drag` | Preview (Browse) | Select preview text and auto-copy to the clipboard on release (OSC 52 fallback). Soft-wrapped lines rejoin without artificial newlines. Dragging past the top or bottom border auto-scrolls by 2 lines. |
| `Right-click` | Preview (Browse) | Re-copy the active preview text selection to the clipboard (OSC 52 fallback). |
| `Right-click` / `Middle-click` | Anywhere (Compose) | Paste an image or text from the system clipboard into the Prompt Composer. |
| `Left-click` | Anywhere (Help) | Close the Help modal. |

For native terminal selection, press `m` in Browse mode to toggle mouse capture off. The header displays `[mouse:off]` while capture is disabled. You can also hold `Shift` or `Option` while dragging to bypass terminal mouse capture temporarily.

### Soft Wrapping

- **Live preview**: Preview lines soft-wrap to the pane inner width while preserving ANSI styles, Unicode display widths, and hanging indentation for indented paragraphs and list items. Tabs expand to 8-column stops. When a wider source pane hard-wraps prose or list items beyond the preview width, `atm` reflows consecutive lines with matching indentation before wrapping. Code blocks, tables, diffs, headings, tool status lines, and box-drawing borders stay unmerged. Press `w` in Browse mode to toggle wrapping off and view raw pane lines.
- **Soft-wrap-aware selection copy**: Copying a preview mouse selection rejoins soft-wrapped continuation lines without inserting newlines, strips synthetic hanging-indent spaces on continuation rows, and preserves spaces across wrap boundaries. Hard line breaks remain newlines and trim trailing padding spaces.
- **Prompt Composer**: Composer lines soft-wrap to the input width using the same word-boundary rule and expand tabs to 4 spaces. The input area expands from 3 to 7 visual text rows (plus 1 row for attached images) and scrolls vertically with the cursor.

## Optional Hook Installation

`atm` detects agents without hooks using screen heuristics and terminal OSC sequences. Optional lifecycle hooks add Tier 2 (`HOOK`) detection by writing `@atm_agent`, `@atm_state`, `@atm_ts`, and `@atm_detail` options to `$TMUX_PANE`.

```sh
atm install-hooks [--host <HOST>] [--agent <AGENT>]... [--all] [--dry-run] [--uninstall]
```

### Examples

```sh
# Preview local hook changes without writing files
atm install-hooks --dry-run

# Install hooks locally for all detected agents
atm install-hooks

# Install hooks on a remote host for specific agents
atm install-hooks --host devbox --agent claude --agent hermes

# Install hooks for all 6 supported agents even if not detected
atm install-hooks --all

# Remove only atm-managed hooks while keeping existing user hooks
atm install-hooks --uninstall
atm install-hooks --host devbox --uninstall
```

### Safety Behavior

- By default, `install-hooks` modifies only agents detected on the target host (matching an existing config directory, hook file, or executable in `PATH`).
- Pass `--agent <AGENT>` (repeatable) or `--all` to include undetected agents.
- `--host` accepts at most one host name or SSH target per invocation. Omit `--host` or pass `local` to target the local machine.
- Before modifying or deleting any existing file, `atm` writes a timestamped backup (`<path>.bak.<unix_timestamp>`).
- JSON and YAML merges preserve unrelated user settings and existing hooks.
- Managed entries carry markers: `# atm-hook` for JSON/YAML commands, `# BEGIN atm-managed-hooks` / `# END atm-managed-hooks` for Hermes YAML blocks, and `// atm-managed-hook` for standalone plugins.
- `--uninstall` removes only marked entries and refuses to delete standalone files that lack the marker.

### Hook Target Paths and Events

| Agent | Target File | Format | Events Hooked |
|-------|-------------|--------|---------------|
| `claude` | `~/.claude/settings.json` | JSON merge | `UserPromptSubmit`, `PermissionRequest`, `Stop`, `StopFailure`, `SessionEnd` |
| `codex` | `~/.codex/hooks.json` | JSON merge | `UserPromptSubmit`, `PermissionRequest`, `Stop`, `Interrupt`, `SessionEnd` |
| `opencode` | `~/.config/opencode/plugins/atm-status.js` | Standalone plugin | `session.status`, `session.error`, `permission.asked` |
| `pi` | `~/.pi/agent/extensions/atm-status.ts` | Standalone extension | `agent_start`, `agent_settled`, `ui_prompt_start`, `ui_prompt_end`, `session_shutdown` |
| `hermes` | `~/.hermes/config.yaml` | YAML merge | `pre_llm_call`, `pre_approval_request`, `on_human_input_request`, `on_human_input_resolved`, `on_session_prompt_settled`, `agent_loop_stopped`, `api_request_error`, `on_session_end` |
| `agy` | `~/.gemini/config/hooks.json` | JSON merge | `PreInvocation`, `Stop` |

## Troubleshooting

### Inspect Detection for a Specific Pane

Run `atm explain` to inspect raw probe data for a single pane. Output includes tmux version capabilities (`osc94`, `osc7501`), child processes, hook options, detection tier, and the last 20 captured lines:

```sh
atm explain local %0
atm explain devbox %12
```

Use `atm list --all-panes` to confirm `atm` can see a pane and find its exact `PANE` id.

### Check TUI and CLI Logs

When running the TUI, `atm` writes logs exclusively to `~/.cache/atm/atm.log` (or `$XDG_CACHE_HOME/atm/atm.log`) so terminal rendering remains clean. Non-interactive subcommands (`list`, `explain`, `init`, `install-hooks`) log to `stderr`.

Enable debug logging with `RUST_LOG`:

```sh
RUST_LOG=atm=debug atm
RUST_LOG=atm=debug atm list --host devbox
```

### Debug Remote SSH Connections and Isolated Control Sockets

`atm` stores remote SSH control sockets in `/tmp/atm-ssh-<uid>/` (mode `0700`) with `ControlPath=/tmp/atm-ssh-<uid>/%C`. Connections use `ControlMaster=auto`, `ControlPersist=10m`, `BatchMode=yes`, `ConnectTimeout=5`, `ServerAliveInterval=15`, and `ServerAliveCountMax=3`.

Verify that non-interactive SSH authentication succeeds for a target host:

```sh
ssh -T -o BatchMode=yes <ssh-target> true
```

If a remote host remains `offline` after a network change or VPN reconnect:

1. Remove stale sockets in `/tmp/atm-ssh-$(id -u)/`.
2. Press `r` in the TUI to reset backoff and probe immediately.

Failed remote hosts retry automatically with exponential backoff (`2s`, `5s`, `15s`, capped at `30s`).
