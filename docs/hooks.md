# Optional Lifecycle Hooks

`atm` works out of the box without hooks using terminal OSC sequences and screen heuristics. Installing optional lifecycle hooks adds Tier 2 (`HOOK`) detection by writing pane-scoped `@atm_agent`, `@atm_state`, `@atm_ts`, `@atm_detail`, and `@atm_tokens` options onto `$TMUX_PANE`.

## Commands

```sh
# Preview local hook changes without writing files
atm install-hooks --dry-run

# Install hooks locally for all detected agents
atm install-hooks

# Install hooks on a remote host for specific agents
atm install-hooks --host devbox --agent claude --agent hermes

# Install hooks for all 6 built-in agents even if not detected
atm install-hooks --all

# Remove atm-managed hooks while preserving existing user hooks
atm uninstall-hooks
atm uninstall-hooks --host devbox
atm install-hooks --uninstall
```

## Safety Guarantees

- By default, `install-hooks` modifies only agents detected on the target host (matching an existing config directory, hook file, or executable in `PATH`). Pass `--agent <AGENT>` or `--all` to target undetected agents.
- `--host` accepts at most one host name or SSH target per invocation. Omit `--host` or pass `local` for the local machine.
- Before modifying or deleting any existing file, `atm` creates a timestamped backup (`<path>.bak.<unix_timestamp>`).
- JSON and YAML merges preserve unrelated user settings and existing hooks.
- Managed entries carry explicit markers (`# atm-hook` in JSON/YAML commands, `# BEGIN atm-managed-hooks` / `# END atm-managed-hooks` in Hermes YAML, and `// atm-managed-hook` in standalone plugins).
- `uninstall-hooks` removes only marked entries, prunes empty managed plugin directories, and refuses to delete standalone files that lack the marker.

## Target Paths and Hooked Events

| Agent | Target File | Format | Events Hooked |
|-------|-------------|--------|---------------|
| `claude` | `~/.claude/settings.json` | JSON merge | `UserPromptSubmit`, `PermissionRequest`, `Stop`, `StopFailure`, `SessionEnd` |
| `codex` | `~/.codex/hooks.json` | JSON merge | `UserPromptSubmit`, `PermissionRequest`, `Stop`, `Interrupt`, `SessionEnd` |
| `opencode` | `~/.config/opencode/plugins/atm-status.js` | Standalone plugin | `session.status`, `session.error`, `permission.asked` |
| `pi` | `~/.pi/agent/extensions/atm-status.ts` | Standalone extension | `agent_start`, `agent_settled`, `ui_prompt_start`, `ui_prompt_end`, `session_shutdown` |
| `hermes` | `~/.hermes/config.yaml` | YAML merge | `pre_llm_call`, `pre_approval_request`, `on_human_input_request`, `on_human_input_resolved`, `on_session_prompt_settled`, `agent_loop_stopped`, `api_request_error`, `on_session_end` |
| `agy` | `~/.gemini/config/hooks.json` | JSON merge | `PreInvocation`, `Stop` |
