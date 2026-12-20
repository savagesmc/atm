# TUI Keybindings & Controls

`Ctrl+h`, `Ctrl+j`, `Ctrl+k`, and `Ctrl+l` remain unbound in every mode so `tmux` and Vim/Neovim pane navigation pass through undisturbed.

## Browse Mode (Agents & Working Panes)

Use `h` / `Left` to focus the **Agents** pane and `l` / `Right` (or `Enter` from Agents) to focus the **Working** pane. The bottom status bar shows the active mode (`AGENTS`, `NORMAL`, `INSERT`, `VISUAL`, `V-LINE`, `V-BLOCK`, `DIFF`, `ACTION`, `RENAME`, `CLOSE`, `META`, `SEARCH`).

| Key | Action |
|-----|--------|
| `h` / `Left` | Focus the Agents pane. |
| `l` / `Right` / `Enter` | Focus the Working pane (`Enter` from Agents). |
| `j` / `Down` | Select next agent (Agents pane) or scroll history down 1 line (Working pane). |
| `k` / `Up` | Select previous agent (Agents pane) or scroll history up 1 line (Working pane). |
| `Tab` / `n` | Jump to the next pane needing attention (`WAIT`, `ERR`, or unacknowledged `DONE`). In Working pane with active search, `n` / `N` jump to the next or previous match. |
| `/` | Open incremental search. Filters Agents by title, directory, host, session, or agent type (`~term` searches scrollback), or searches Working-pane history. |
| `J` / `K` | Scroll live preview down or up by 3 lines from either pane. |
| `PageDown` / `PageUp` / `Ctrl+f` / `Ctrl+b` | Page preview down or up by viewport height. |
| `Ctrl+d` / `Ctrl+u` | Scroll preview down or up by half a viewport height. |
| `gg` / `Home` | Jump preview to the top of captured scrollback (`gg` in Working pane). |
| `G` / `End` | Snap live preview back to the bottom. |
| `v` / `V` / `Ctrl+v` | Enter Visual character, line, or column/block selection in the Working pane. |
| `D` | Toggle the in-preview Git Diff viewer for the selected agent's repository. |
| `p` | Pin or unpin the selected pane for side-by-side split preview monitoring. |
| `P` | Toggle focus between the pinned preview pane and the active preview pane for independent scrolling. |
| `[` / `]` | Narrow or widen the Agents pane by 3% (clamped to 15%–75%). |
| `m` | Toggle mouse capture on or off (`[mouse:off]` indicator in header). |
| `y` | Copy the active preview text selection to the clipboard (OSC 52 fallback). |
| `Esc` | Clear active selection, clear locked search, close Git Diff, or return focus to Agents. |
| `N` / `+` | Open the Launch New Agent wizard for local or remote hosts. |
| `a` | Open the Quick-Action bar docked at the bottom of the Working pane. |
| `i` | Enter Insert mode and open the yellow Prompt Composer at the bottom of the Working pane (`Esc` returns to Navigate mode while keeping the draft; `Ctrl+c` discards it). |
| `,` / `R` | Rename the selected agent (sets `@atm_name` on the pane and runs `tmux rename-window`; submit empty to reset). |
| `x` / `X` | Open the Session Lifecycle confirmation modal to stop or kill an agent pane or session, with optional linked git worktree cleanup. |
| `H` | Open the Cross-Agent Handoff modal to launch another installed agent in the same workspace and optionally stage a handoff summary prompt. |
| `*` | Pin or unpin the selected session as a favorite (`*`) near the top of the Agents list. |
| `M` | Open the Session Group & Note modal (persisted locally under `~/.local/state/atm/session_meta.json`). |
| `z` / `Z` | Collapse the selected session's group (`z`) or expand all collapsed groups (`Z`). |
| `g` | Jump the local `tmux` client to the selected local pane from Agents (requires `$TMUX`). |
| `c` | Copy a pane locator command to the clipboard (OSC 52 fallback). |
| `f` | Cycle filter: `All`, `Attention`, and each monitored host. |
| `s` | Toggle sort order between `Urgency` and `Host/Session`. |
| `t` | Cycle through built-in UI themes. |
| `w` | Toggle live preview wrapping on or off (`[wrap:off]` indicator in header). |
| `r` | Force an immediate refresh across all hosts (and refresh active Git Diff). |
| `?` | Toggle the Help modal. |
| `q` / `Ctrl+c` | Quit `atm`. |

Terminal bracketed paste in Browse mode opens the Prompt Composer for the selected pane, inserting text, attaching a local image file path, or reading the system clipboard on an empty paste.

## Visual Selection Mode (`v`, `V`, `Ctrl+v`)

Press `v` (characterwise), `V` (linewise), or `Ctrl+v` (rectangular column/block) in the Working pane to select text with the keyboard:

| Key | Action |
|-----|--------|
| `h` / `j` / `k` / `l` / Arrows | Move the selection cursor (auto-scrolls at viewport edges). |
| `w` / `b` / `0` / `$` | Move by word or to line start / end. |
| `Ctrl+u` / `Ctrl+d` / `Ctrl+b` / `Ctrl+f` / `PgUp` / `PgDn` | Move selection by half-page or full-page. |
| `gg` / `G` | Extend selection to top or bottom of scrollback. |
| `v` / `V` / `Ctrl+v` | Switch selection mode (pressing the active mode key cancels selection). |
| `y` / `Enter` | Yank selected text to clipboard (native + OSC 52) and return to Navigate mode. |
| `Esc` / `q` / `Ctrl+c` | Cancel selection and return to Navigate mode. |

## Git Diff Viewer (`D`)

Press `D` to toggle the Working pane between live terminal output and a strictly read-only Git Diff view (`git --no-optional-locks`) over local or SSH transports.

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

## Launch New Agent Wizard (`N` / `+`)

Press `N` or `+` in Browse mode to start a new interactive agent in `tmux` on any connected local or remote SSH host:

1. **Host**: Choose `local` or any configured/auto-detected SSH host.
2. **Agent**: Choose from coding agents installed on that host (built-in agents plus `[[custom_agents]]` with `launch_command`).
3. **Directory**: Narrow suggested directories live as you type, or type a path ending in `/` (`/` or `~/`) to list local or remote subfolders dynamically.
4. **Session** (when recent conversations exist for the agent and directory): Start a new blank conversation or resume a recent session. Press `f` or `Tab` to toggle **Fork** mode where supported (`Claude`, `Codex`, `Antigravity`).
5. **Git Options** (for git repos): Create a sibling git worktree (`../<repo>-<branch-slug>`) on a new branch, create a new branch in place, or use the current checkout as-is. On the Branch Name step, press `Up` or `Down` to pick an open GitHub issue via `gh` and populate the branch name and sibling worktree path automatically. `atm` warns when the repository is on a protected branch (`main`, `master`, `develop`, `dev`, `staging`, `trunk`).
6. **Tmux Placement**: Create a new detached `tmux` session (editable session name) or add a new window to an existing session.

Newly created detached sessions receive `@atm_launched=1`, match `atm`'s preview dimensions while detached, and clear the manual size override automatically when a `tmux` client attaches.

| Key | Action |
|-----|--------|
| `Up` / `Down` | Move selection (`j` / `k` also move on non-text steps). |
| `Tab` | Drill into highlighted directory (`Directory`) or cycle branch prefix (`Branch`). |
| `Ctrl+w` | Delete the last path segment or identifier word. |
| `Ctrl+u` | Clear the active text input. |
| `Enter` | Confirm step or launch the agent. |
| `Shift+Tab` / `Ctrl+b` | Return to the previous step (`Backspace` also goes back on non-text steps). |
| `Esc` / `Ctrl+c` | Cancel and close the wizard. |

## Quick-Action Bar (`a`)

The Quick-Action bar docks at the bottom of the Working pane so live prompt choices stay visible. Navigation and toggle keys keep the bar open; confirmation and exit keys close it.

| Key | Action |
|-----|--------|
| `Up` / `Down` / `Left` / `Right` | Send arrow keys; keeps Quick-Action open. |
| `Tab` / `Shift+Tab` | Send `Tab` / `BTab`; keeps Quick-Action open. |
| `Space` / `Backspace` | Send `Space` / `BSpace`; keeps Quick-Action open. |
| `Enter` | Send `Enter` and close Quick-Action. |
| `y` / `n` / `1`–`9` | Send `y`, `n`, or choice digit `1`–`9` and close Quick-Action. |
| `e` / `c` | Send `Escape` or `Ctrl+C` (`C-c`) and close Quick-Action. |
| `Esc` / `q` / `Ctrl+c` | Close Quick-Action without sending keys. |

## Prompt Composer (`i`)

The yellow Prompt Composer docks at the bottom of the Working pane and expands dynamically from 3 to 7 visual lines.

| Key | Action |
|-----|--------|
| `Enter` / `Ctrl+s` | Submit the prompt and any attached images to the selected pane. |
| `Alt+Enter` / `Shift+Enter` | Insert a newline. |
| `Left` / `Right` / `Up` / `Down` / `Home` / `End` | Move the cursor across lines and characters. |
| `Backspace` / `Delete` | Delete the previous or current character. |
| `Ctrl+v` / `Right-click` / `Middle-click` | Paste an image or text from the system clipboard. |
| `Ctrl+x` | Remove the last attached image. |
| `Esc` | Return to Working-pane Navigate mode while preserving the unsent draft. |
| `Ctrl+c` | Discard the draft and close the composer. |

### Image Paste and Remote Upload

- **Clipboard and file images**: Paste clipboard images via `Ctrl+v`, `Cmd+V`, right-click, or middle-click, or drag/paste local `.png`, `.jpg`, `.jpeg`, `.webp`, or `.gif` paths (supports `~`, quotes, `file://` URLs, and escaped spaces).
- **Limits**: Up to `8` images per prompt, `20 MiB` max per image. Submitting images with empty text sends `See attached image.` (or `See attached images.`).
- **Staging & delivery**: After the pre-flight agent check passes, `atm` writes images atomically to `/tmp/atm-uploads/` (`0700` dir, `0600` files; streamed over SSH stdin for remote hosts). Multi-image `hermes` prompts send `/image <path>` per image; all other deliveries bracket-paste staged paths with the prompt text.

## Rename Agent Modal (`,` / `R`)

| Key | Action |
|-----|--------|
| `Enter` | Save `@atm_name` and rename the tmux window (empty input resets `@atm_name` and re-enables `automatic-rename`). |
| `Left` / `Right` / `Home` / `End` / `Ctrl+a` / `Ctrl+e` | Move the cursor. |
| `Ctrl+u` / `Ctrl+w` | Clear the input or delete the previous word. |
| `Esc` / `Ctrl+c` | Cancel without renaming. |

## Mouse Support & Soft Wrapping

| Action | Area / Mode | Behavior |
|--------|-------------|----------|
| `Left-click` | Agents / Working pane | Focus pane, select agent (acknowledges `DONE`), or jump to a clicked file in Git Diff summary. |
| `Left-drag` | Split border | Resize Agents and Working pane split width (15%–75%). |
| `Scroll wheel` | Agents / Working pane | Move selection in Agents or scroll Working pane by 3 lines per tick. |
| `Left-drag` | Working pane | Select text and auto-copy on release (rejoins soft-wrapped lines cleanly; edge auto-scrolls by 2 lines). |
| `Right-click` | Working pane | Re-copy active preview selection. |

Press `m` to toggle mouse capture off for native terminal selection (or hold `Shift` / `Option` while dragging). Press `w` to toggle preview soft-wrapping and boxed/open-grid Unicode table reflow on or off.
