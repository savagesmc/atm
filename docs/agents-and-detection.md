# Supported Agents & State Detection

## Built-In Coding Agents

`atm` identifies built-in agents through modular `AgentPlugin` implementations using `@atm_agent` hooks, OSC 7501 program names, pane commands, runtime wrappers (`node`, `bun`, `npx`, `python3`, `uv`, `env`), and child process trees:

| Agent | CLI Name | Recognized Binaries / Package Identifiers |
|-------|----------|-------------------------------------------|
| Claude Code | `claude` | `claude`, `claude-code`, `@anthropic-ai/claude-code`, semver command with Claude title or child process |
| OpenAI Codex | `codex` | `codex`, `codex-cli`, `@openai/codex` |
| OpenCode | `opencode` | `opencode`, `@opencode`, `opencode-ai` |
| Pi Coding Agent | `pi` | `pi`, `pi-coding-agent` |
| Hermes Agent | `hermes` | `hermes`, `hermes-agent`, `hermes_cli` |
| Antigravity CLI | `agy` | `agy`, `antigravity-cli` |
| Gemini CLI | `gemini` | `gemini`, `gemini-cli`, `@google/gemini-cli` |
| Aider | `aider` | `aider`, `aider-chat`, `aider_chat` |
| Amazon Q Developer CLI | `amazonq` | `q`, `q chat`, `amazon-q`, `qterm`, `qchat`, `kiro-cli` |

Additional agents can be registered with `[[custom_agents]]` in [configuration.md](configuration.md).

## 4-Tier State Detection Cascade

`atm` evaluates every identified agent pane through four tiers in strict priority order. The first tier that produces a valid state wins.

| Tier | Source (`atm list`) | Preview Header Badge | Signal |
|------|---------------------|----------------------|--------|
| 1 | `osc7501` | `OSC` | Native `tmux` OSC 7501 variables: `pane_program_state`, `pane_program_name`, `pane_program_message` (`tmux >= 3.9`). |
| 2 | `hook` | `HOOK` | Pane-scoped `tmux` options: `@atm_agent`, `@atm_state`, `@atm_ts`, `@atm_detail`. |
| 3 | `osc94` | `OSC94` | Native `tmux` OSC 9;4 progress bar state `pane_pb_state` (`tmux >= 3.7`): `1` working, `2` error, `3` working (indeterminate), `4` waiting for input. State `0` falls through. |
| 4 | `heuristic` | `HEUR` | Agent-specific regex and layout matching on captured pane text with `working_hysteresis_ms` delay before `Working -> Idle` settles to `Done`. |

### Hook Staleness & Waiting Overrides

- Tier 2 ignores hook timestamps older than `hook_stale_secs` (default `900` seconds).
- Tier 2 retires a stale `waiting` hook when captured pane text confidently shows active work or an idle prompt.
- For agents whose lifecycle hooks cannot emit a `waiting` signal (such as `agy` command permission prompts), confident heuristic `Waiting` detection overrides an active `working` hook so the pane immediately surfaces for attention.

### Urgency Ordering

By default (`sort = Urgency`), panes sort in this order:

1. `WAIT` (`permission`, `question`, `auth`, `input`)
2. `ERR`
3. `DONE` (unacknowledged completion; acknowledged when selected)
4. `WORK`
5. `IDLE`

## Token & Context Usage Tracking

`atm` surfaces compact context usage (`ctx 42%` or `ctx 180k`) on Line 2 of each Agents list entry and full token totals (`ctx ... · in ... · out ...`) in the Working pane footer.

Token data is collected read-only from:
- `@atm_tokens` hook options (when hooks are installed)
- Local/remote read-only session metadata probes (OpenCode SQLite database, Claude JSONL transcripts, Hermes session logs)
- Agent footer status parsing (for example Pi and Claude status lines)

## Unmanaged Agents Outside `tmux`

When `warn_unmanaged_agents = true` (default), `atm` scans active local/remote processes for interactive coding agents running outside `tmux` and displays a compact footer notice in the Agents pane and `atm list`.
