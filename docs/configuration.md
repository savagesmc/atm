# Configuration

`atm` loads configuration from `~/.config/atm/config.toml` (or `$XDG_CONFIG_HOME/atm/config.toml`). Pass `--config <PATH>` to load another file. If no default file exists, `atm` uses built-in defaults.

Generate a starter configuration file with:

```sh
atm init
```

## Example `config.toml`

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
warn_unmanaged_agents = true
check_for_updates = true

[notifications]
enabled = true
backend = "auto"
on_done = true
on_waiting = true
on_error = true
cooldown_secs = 15
click_to_focus = true
done_urgency = "low"
waiting_urgency = "normal"
error_urgency = "critical"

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

## Top-Level Settings

| Field | Default | Description |
|-------|---------|-------------|
| `poll_interval_ms` | `1000` | Local host poll interval in milliseconds (minimum effective value: `100`). |
| `remote_poll_interval_ms` | `1500` | Default poll interval in milliseconds for remote SSH hosts (minimum effective value: `100`). |
| `working_hysteresis_ms` | `2500` | Quiet period in milliseconds before a heuristic `Working -> Idle` transition settles to `Done`. |
| `hook_stale_secs` | `900` | Age in seconds after which `@atm_state` hook options expire. |
| `preview_scrollback_lines` | `2000` | Scrollback lines captured for the selected preview pane (`0` captures full `tmux` history with `-S -`). Background panes capture 120 lines (`-S -120`). |
| `theme` | `"terminal"` | UI color scheme: `"terminal"`, `"midnight"`, `"tokyo-night"`, `"catppuccin-mocha"`, `"gruvbox-dark"`, `"nord"`, or `"rose-pine"`. `"terminal"` inherits the terminal background and ANSI palette. |
| `preview_colors` | `"adapt"` | Preview ANSI color mode: `"adapt"` remaps neutral canvas backgrounds to the active theme while keeping syntax colors; `"theme"` remaps foreground colors too; `"passthrough"` keeps remote ANSI colors unchanged. |
| `auto_detect_ssh` | `true` | Enable active SSH host auto-detection. |
| `ssh_ignore_hosts` | `["github.com", "gitlab.com"]` | Hostnames or targets excluded from active SSH auto-detection. |
| `warn_unmanaged_agents` | `true` | Display a footer notice when interactive coding agents run outside `tmux`. |
| `check_for_updates` | `true` | Check GitHub Releases once every 24 hours in the background and show a top-bar update notice when a newer release exists. Also disabled by `ATM_NO_UPDATE_CHECK=1`. |

## Active SSH Auto-Detection

When `auto_detect_ssh = true`, `atm` scans local `ssh` processes via `ps` every 5 seconds. It automatically monitors remote hosts that have an active interactive SSH client session.

Auto-detection skips these processes:

- `atm`'s own multiplexed SSH connections
- Control and forwarding invocations (`-N`, `-G`, `-V`, `-s`, `-O`, `-W`, `-Q`, `ControlMaster=yes`)
- Non-interactive transfer commands (`git-upload-pack`, `git-receive-pack`, `git-upload-archive`, `scp`, `sftp`, `sftp-server`, `rsync`)
- Hosts listed in `ssh_ignore_hosts`

Auto-detected hosts display an `[auto]` label in the TUI header. `atm` removes an auto-detected host after its SSH process exits and zero agent panes remain.

## Notifications (`[notifications]`)

| Field | Default | Description |
|-------|---------|-------------|
| `enabled` | `true` | Enable or disable desktop and terminal alerts. |
| `backend` | `"auto"` | Alert backend: `"auto"`, `"osascript"`, `"osc9"`, `"bell"`, or `"none"`. |
| `on_done` | `true` | Notify when an agent transitions to `Done`. |
| `on_waiting` | `true` | Notify when an agent transitions to `Waiting`. |
| `on_error` | `true` | Notify when an agent transitions to `Error`. |
| `cooldown_secs` | `15` | Default minimum seconds between notifications for the same pane. |
| `click_to_focus` | `true` | Attach terminal bundle/desktop-entry activation hints where supported (`terminal-notifier` on macOS, `notify-send` on Linux). |
| `terminal_app` | None | Explicit terminal name or bundle ID for click-to-focus (for example `"Ghostty"`, `"iTerm2"`, `"WezTerm"`, or `"com.mitchellh.ghostty"`). Auto-detected from `$__CFBundleIdentifier` or `$TERM_PROGRAM` when omitted. |
| `done_urgency` / `waiting_urgency` / `error_urgency` | `"low"` / `"normal"` / `"critical"` | Per-state urgency level passed to desktop notifiers (`"low"`, `"normal"`, `"critical"`). |
| `done_sound` / `waiting_sound` / `error_sound` | None | Optional macOS notification sound name per state (for example `"Ping"`, `"Basso"`). |
| `done_cooldown_secs` / `waiting_cooldown_secs` / `error_cooldown_secs` | None | Optional per-state cooldown overrides in seconds (falls back to `cooldown_secs`). |

With `backend = "auto"`, `atm` uses `terminal-notifier` (when installed and `click_to_focus = true`) or `osascript` on macOS, `notify-send` on Linux when present in `PATH`, and falls back to the terminal bell (`\x07`).

## Remote Hosts (`[[hosts]]`)

| Field | Required | Default | Description |
|-------|----------|---------|-------------|
| `name` | Yes | - | Display name shown in the TUI and CLI (must not be `"local"`). |
| `ssh_target` | Yes | - | SSH destination or `~/.ssh/config` alias. |
| `tmux_bin` | No | `"tmux"` | Remote `tmux` executable name or absolute path. |
| `tmux_socket` | No | None | Remote `tmux` socket. Values starting with `/` pass `-S`; other values pass `-L`. |
| `poll_interval_ms` | No | `remote_poll_interval_ms` | Per-host poll interval override in milliseconds. |
| `enabled` | No | `true` | Set to `false` to skip this host without removing its entry. |

## Custom Agents (`[[custom_agents]]`)

| Field | Required | Description |
|-------|----------|-------------|
| `name` | Yes | Display name for the custom agent. |
| `process_patterns` | No | Regular expressions matched against the pane command and descendant process commands. |
| `waiting_patterns` | No | Regular expressions matched against captured pane lines to report `Waiting`. |
| `working_patterns` | No | Regular expressions matched against captured pane lines to report `Working`. |
| `launch_command` | No | Shell command used to launch this custom agent from the `N` / `+` Launch wizard when its binary exists on the target host. |
