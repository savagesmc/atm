# Web Workspace & Local API (`atm serve` / `atm web`)

`atm` embeds a browser workspace and local HTTP + Server-Sent Events (SSE) API directly inside the single Rust binary. No separate web server or Node.js runtime is required.

![atm web workspace demo](assets/usage.gif)

## Starting the Server

Start the HTTP/SSE API and embedded web UI on `127.0.0.1:7878`:

```sh
atm serve
```

Start the server and open the authenticated URL in your default browser automatically:

```sh
atm web
```

Include extra remote SSH hosts or run in monitoring-only mode:

```sh
atm serve --host devbox --host alice@gpu
atm serve --read-only
atm web --port 8080 --no-open
```

### CLI Flags

| Flag | Default | Description |
|------|---------|-------------|
| `--bind <IP>` | `127.0.0.1` | IP address to bind. Non-loopback bindings log a warning and still enforce bearer token auth. |
| `--port <PORT>` | `7878` | TCP port to listen on (`0` picks an ephemeral port). |
| `--read-only` | `false` | Disable all mutating endpoints and hide write controls in the UI. |
| `--token <TOKEN>` | Random | Explicit session bearer token (minimum 12 non-whitespace characters). |
| `--no-open` | `false` | (`atm web` only) Skip opening the system browser on startup. |
| `--host <SSH_TARGET>` | - | Additional remote SSH host(s) to monitor (repeatable). |
| `--config <PATH>` | Default config | Path to an alternate `config.toml`. |

### Accessing from Another Machine

Keep `atm serve` bound to loopback on a remote workstation and forward the port over SSH:

```sh
ssh -L 7878:127.0.0.1:7878 devbox
```

Then open the tokenized URL printed by `atm serve` (`http://127.0.0.1:7878/?token=...`) in your local browser.

## Workspace Capabilities

- **Priority Channel (`Needs attention`)**: Always-visible queue of sessions waiting for approval, reporting errors, or awaiting review.
- **Target & Session Navigation**: Switch between `All targets` and individual hosts with live connection health, recency, and agent counts, or search across targets and output with `/`.
- **Live ANSI Terminal & Split Pinning**: Renders live `tmux capture-pane` output with theme-aware ANSI color adaptation (`Colors: Adapt` / `Theme` / `Raw` via `c`, defaulting to `preview_colors` from `config.toml`), line wrapping (`w`), and side-by-side pinned split preview (`p`).
- **Inline Actions & Prompt Composer**: Approve or navigate interactive prompts (`a`), send prompts with clipboard paste or drag-and-drop images (`i`), rename sessions (`,`), and launch new local or remote sessions with git worktrees (`N`).
- **Git Diff Review**: Inspect Unified and Side-by-Side diffs (`D` / `S`) with a clickable changed-files sidebar and `Working Tree` / `Branch vs Base` scope toggle.
- **Themes & Responsive Layout**: Defaults to **Workspace Light** and supports all 7 dark/terminal themes (`t`), persisted in `localStorage`. Collapses target and session rails into a slide-over drawer on mobile viewports.

## Security Model

- **Loopback by default**: Binds to `127.0.0.1` unless `--bind` is set explicitly.
- **Token + session cookie auth**: Opening `/?token=<TOKEN>` or posting to `POST /api/v1/auth` exchanges the token for an `HttpOnly; SameSite=Strict` cookie. All `/api/v1/*` routes require a valid `Authorization: Bearer <TOKEN>` header or session cookie.
- **DNS-rebinding and CSRF defense**: Validates the `Host` header against the bound address and rejects cross-origin `Origin` headers.
- **Non-destructive pre-flight checks**: Every prompt, keystroke, and rename runs the same coding-agent verification as the TUI before sending input to `tmux`.

## Local HTTP & SSE Endpoints

| Method & Path | Purpose |
|---------------|---------|
| `POST /api/v1/auth` | Exchange bearer token JSON for an authenticated session cookie. |
| `GET /api/v1/events` | Live SSE stream (`snapshot` and `event` frames). Accepts optional `?watch=host:%pane,...`. |
| `GET /api/v1/snapshot` | Return the current `DashboardSnapshot` JSON. |
| `GET /api/v1/config` | Return active web UI metadata (`version`, `read_only`, `themes`, `hosts`). |
| `POST /api/v1/refresh` | Force an immediate probe across all hosts. |
| `GET /api/v1/panes/{host}/{pane}` | Fetch pane details, PR badge, worktree conflicts, and update watched panes. |
| `GET /api/v1/panes/{host}/{pane}/explain` | Return detection tier, reason, process tree, and metadata. |
| `GET /api/v1/panes/{host}/{pane}/diff` | Return structured `GitDiffReport` (`?scope=working\|branch`). |
| `POST /api/v1/panes/{host}/{pane}/prompt` | Send prompt text and optional base64 images. |
| `POST /api/v1/panes/{host}/{pane}/images` | Upload multipart image attachments with optional prompt text. |
| `POST /api/v1/panes/{host}/{pane}/keys` | Send a Quick-Action key (`yes`, `no`, `enter`, `1`-`9`, arrows, `escape`, `interrupt`). |
| `PATCH /api/v1/panes/{host}/{pane}/name` | Set or clear `@atm_name` and rename the tmux window. |
| `POST /api/v1/panes/{host}/{pane}/ack` | Acknowledge a `DONE` session. |
| `GET /api/v1/launch/hosts/{host}` | Inspect installed agents, existing tmux sessions, and suggested directories. |
| `GET /api/v1/launch/hosts/{host}/dirs?path=` | List subdirectories for interactive path filtering. |
| `GET /api/v1/launch/hosts/{host}/git?path=` | Inspect git repository status and open GitHub issues. |
| `POST /api/v1/launch` | Create a git worktree/branch and launch a detached `@atm_launched=1` session. |
