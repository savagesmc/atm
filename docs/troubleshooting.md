# Troubleshooting & Safety

## Non-Destructive Guarantee

`atm` inspects and controls `tmux` panes without altering existing client sessions or window layouts:

- `atm` never runs `tmux attach-session` and never resizes existing windows or panes. Newly launched detached sessions created through `atm` (`N` / `+`) are tagged with `@atm_launched=1`, sized to match the preview pane while detached, and release their size override automatically when a `tmux` client attaches.
- Polling reads pane state with `tmux list-panes -a` and `tmux capture-pane -e -p -J`.
- Every keystroke and prompt delivery runs a pre-flight probe first. `atm` aborts delivery if the target pane no longer runs a coding agent.
- Prompt delivery strips `ESC` (`0x1b`) and `NUL` (`0x00`) bytes before loading text into a unique named `tmux` buffer. `atm` pastes with `paste-buffer -p -d` and sends `Enter`.
- Local pane jump (`g`) runs `switch-client`, `select-window`, and `select-pane` only when `$TMUX` is set.
- Remote SSH commands run with `-T`, `BatchMode=yes`, and an isolated `ControlPath` under `/tmp/atm-ssh-<uid>/%C`. `atm` does not share control sockets with interactive SSH sessions.

## Inspect Detection for a Specific Pane

Run `atm explain` to inspect raw probe data for a single pane. Output includes `tmux` version capabilities (`osc94`, `osc7501`), child processes, hook options, detection tier, and the last 20 captured lines:

```sh
atm explain local %0
atm explain devbox %12
```

Use `atm list --all-panes` to verify `atm` can see a pane and find its exact `PANE` id.

## Check TUI and CLI Logs

When running the TUI, `atm` writes logs exclusively to `~/.cache/atm/atm.log` (or `$XDG_CACHE_HOME/atm/atm.log`) so terminal rendering remains clean. Non-interactive subcommands (`list`, `explain`, `init`, `install-hooks`, `update`) log to `stderr`.

Enable debug logging with `RUST_LOG`:

```sh
RUST_LOG=atm=debug atm
RUST_LOG=atm=debug atm list --host devbox
```

## Debug Remote SSH Connections and Control Sockets

`atm` stores remote SSH control sockets in `/tmp/atm-ssh-<uid>/` (mode `0700`) with `ControlPath=/tmp/atm-ssh-<uid>/%C`. Connections use `ControlMaster=auto`, `ControlPersist=10m`, `BatchMode=yes`, `ConnectTimeout=5`, `ServerAliveInterval=15`, and `ServerAliveCountMax=3`.

Verify non-interactive SSH authentication for a target host:

```sh
ssh -T -o BatchMode=yes <ssh-target> true
```

If a remote host remains `offline` after a network change or VPN reconnect:

1. Remove stale sockets in `/tmp/atm-ssh-$(id -u)/`.
2. Press `r` in the TUI to reset backoff and probe immediately.

Failed remote hosts retry automatically with exponential backoff (`2s`, `5s`, `15s`, capped at `30s`).
