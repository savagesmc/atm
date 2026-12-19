use std::fmt;
use std::str::FromStr;

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use thiserror::Error;

pub const HOOK_COMMAND_MARKER: &str = "# atm-hook";
pub const STANDALONE_FILE_MARKER: &str = "// atm-managed-hook";
pub const HERMES_BEGIN_MARKER: &str = "# BEGIN atm-managed-hooks";
pub const HERMES_END_MARKER: &str = "# END atm-managed-hooks";
pub const AGY_HOOK_NAME: &str = "atm-status";

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("unknown agent '{0}' (expected one of: claude, codex, opencode, pi, hermes, agy)")]
pub struct ParseHookAgentError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HookAgent {
    Claude,
    Codex,
    OpenCode,
    Pi,
    Hermes,
    Agy,
}

impl HookAgent {
    pub const fn all() -> &'static [HookAgent] {
        &[
            Self::Claude,
            Self::Codex,
            Self::OpenCode,
            Self::Pi,
            Self::Hermes,
            Self::Agy,
        ]
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
            Self::Pi => "pi",
            Self::Hermes => "hermes",
            Self::Agy => "agy",
        }
    }

    pub const fn relative_target_path(self) -> &'static str {
        match self {
            Self::Claude => ".claude/settings.json",
            Self::Codex => ".codex/hooks.json",
            Self::OpenCode => ".config/opencode/plugins/atm-status.js",
            Self::Pi => ".pi/agent/extensions/atm-status.ts",
            Self::Hermes => ".hermes/config.yaml",
            Self::Agy => ".gemini/config/hooks.json",
        }
    }

    pub const fn detection_config_dir(self) -> &'static str {
        match self {
            Self::Claude => ".claude",
            Self::Codex => ".codex",
            Self::OpenCode => ".config/opencode",
            Self::Pi => ".pi",
            Self::Hermes => ".hermes",
            Self::Agy => ".gemini",
        }
    }

    pub const fn binary_names(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["claude", "claude-code"],
            Self::Codex => &["codex", "codex-cli"],
            Self::OpenCode => &["opencode"],
            Self::Pi => &["pi", "pi-coding-agent"],
            Self::Hermes => &["hermes", "hermes-agent"],
            Self::Agy => &["agy", "antigravity-cli"],
        }
    }

    pub const fn is_standalone(self) -> bool {
        matches!(self, Self::Pi | Self::OpenCode)
    }
}

impl fmt::Display for HookAgent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HookAgent {
    type Err = ParseHookAgentError;

    fn from_str(raw: &str) -> std::result::Result<Self, Self::Err> {
        let trimmed = raw.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claude_code" => Ok(Self::Claude),
            "codex" | "codex-cli" | "codex_cli" => Ok(Self::Codex),
            "opencode" | "open-code" | "open_code" => Ok(Self::OpenCode),
            "pi" | "pi-coding-agent" | "pi_coding_agent" => Ok(Self::Pi),
            "hermes" | "hermes-agent" | "hermes_cli" => Ok(Self::Hermes),
            "agy" | "antigravity" | "antigravity-cli" => Ok(Self::Agy),
            _ => Err(ParseHookAgentError(trimmed.to_string())),
        }
    }
}

pub fn hook_command(agent: HookAgent, state: &str, detail: &str) -> String {
    let escaped_agent = escape_double_quoted_shell(agent.as_str());
    let escaped_state = escape_double_quoted_shell(state);
    let escaped_detail = escape_double_quoted_shell(detail);

    if agent == HookAgent::Agy {
        return format!(
            r#"([ -n "${{TMUX_PANE:-}}" ] && tmux set-option -p -t "$TMUX_PANE" @atm_agent "{escaped_agent}" \; set-option -p -t "$TMUX_PANE" @atm_state "{escaped_state}" \; set-option -p -t "$TMUX_PANE" @atm_ts "$(date +%s)" \; set-option -p -t "$TMUX_PANE" @atm_detail "{escaped_detail}" 2>/dev/null || true); printf '{{}}\n' {HOOK_COMMAND_MARKER}"#
        );
    }

    format!(
        r#"[ -n "${{TMUX_PANE:-}}" ] && tmux set-option -p -t "$TMUX_PANE" @atm_agent "{escaped_agent}" \; set-option -p -t "$TMUX_PANE" @atm_state "{escaped_state}" \; set-option -p -t "$TMUX_PANE" @atm_ts "$(date +%s)" \; set-option -p -t "$TMUX_PANE" @atm_detail "{escaped_detail}" 2>/dev/null || true {HOOK_COMMAND_MARKER}"#
    )
}

pub fn clear_hook_command() -> String {
    format!(
        r#"[ -n "${{TMUX_PANE:-}}" ] && tmux set-option -pu -t "$TMUX_PANE" @atm_agent \; set-option -pu -t "$TMUX_PANE" @atm_state \; set-option -pu -t "$TMUX_PANE" @atm_ts \; set-option -pu -t "$TMUX_PANE" @atm_detail \; set-option -pu -t "$TMUX_PANE" @atm_tokens 2>/dev/null || true {HOOK_COMMAND_MARKER}"#
    )
}

fn claude_stop_hook_command() -> String {
    let set_state = r#"[ -n "${TMUX_PANE:-}" ] && tmux set-option -p -t "$TMUX_PANE" @atm_agent "claude" \; set-option -p -t "$TMUX_PANE" @atm_state "done" \; set-option -p -t "$TMUX_PANE" @atm_ts "$(date +%s)" \; set-option -p -t "$TMUX_PANE" @atm_detail "turn complete" </dev/null 2>/dev/null || true"#;
    let py = concat!(
        "import json,os,subprocess,sys\n",
        "try:\n",
        " p=json.load(sys.stdin).get('transcript_path')\n",
        " if not p or not os.path.isfile(p): sys.exit(0)\n",
        " ti=to=ctx=0\n",
        " with open(p,'rb') as f:\n",
        "  f.seek(0,2); sz=f.tell(); off=max(0,sz-524288); f.seek(off)\n",
        "  lines=f.read().decode('utf-8','ignore').splitlines()\n",
        "  if off>0 and lines: lines=lines[1:]\n",
        " for ln in lines:\n",
        "  try: o=json.loads(ln)\n",
        "  except Exception: continue\n",
        "  u=(o.get('message') or {}).get('usage') or o.get('usage')\n",
        "  if isinstance(u,dict):\n",
        "   i=int(u.get('input_tokens') or 0); o2=int(u.get('output_tokens') or 0)\n",
        "   cr=int(u.get('cache_read_input_tokens') or 0); cc=int(u.get('cache_creation_input_tokens') or 0)\n",
        "   ti+=i; to+=o2; c=i+cr+cc\n",
        "   if c>0: ctx=c\n",
        " parts=[]\n",
        " if ctx>0: parts.append(f'ctx={ctx}')\n",
        " if ti>0: parts.append(f'in={ti}')\n",
        " if to>0: parts.append(f'out={to}')\n",
        " if parts:\n",
        "  subprocess.run(['tmux','set-option','-p','-t',os.environ['TMUX_PANE'],'@atm_tokens',' '.join(parts)],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)\n",
        "except Exception: pass"
    );
    format!(
        r#"({set_state}); ([ -n "${{TMUX_PANE:-}}" ] && command -v python3 >/dev/null 2>&1 && python3 -c "{py}" 2>/dev/null || true) {HOOK_COMMAND_MARKER}"#
    )
}

fn agy_stop_hook_command() -> String {
    let set_state = r#"[ -n "${TMUX_PANE:-}" ] && tmux set-option -p -t "$TMUX_PANE" @atm_agent "agy" \; set-option -p -t "$TMUX_PANE" @atm_state "done" \; set-option -p -t "$TMUX_PANE" @atm_ts "$(date +%s)" \; set-option -p -t "$TMUX_PANE" @atm_detail "turn complete" </dev/null 2>/dev/null || true"#;
    let py = concat!(
        "import json,os,subprocess,sys\n",
        "try:\n",
        " d=json.load(sys.stdin)\n",
        " a=d.get('artifactDirectoryPath') or ''\n",
        " cid=d.get('conversationId') or ''\n",
        " cands=[\n",
        "  d.get('transcriptPath'),\n",
        "  d.get('transcript_path'),\n",
        "  os.path.join(a,'.system_generated','logs','transcript.jsonl') if a else None,\n",
        "  os.path.expanduser(f'~/.gemini/antigravity-cli/brain/{cid}/.system_generated/logs/transcript.jsonl') if cid else None,\n",
        "  os.path.expanduser(f'~/.gemini/antigravity/brain/{cid}/.system_generated/logs/transcript.jsonl') if cid else None,\n",
        " ]\n",
        " for p in cands:\n",
        "  if not p or not os.path.isfile(p): continue\n",
        "  ti=to=ctx=cr_last=0\n",
        "  with open(p,'r',encoding='utf-8',errors='ignore') as f:\n",
        "   for ln in f:\n",
        "    if not ln.strip(): continue\n",
        "    try: o=json.loads(ln)\n",
        "    except Exception: continue\n",
        "    u=(o.get('message') or {}).get('usage') or o.get('usage') or o\n",
        "    if not isinstance(u,dict): continue\n",
        "    i=int(u.get('input_tokens') or u.get('inputTokens') or 0)\n",
        "    o2=int(u.get('output_tokens') or u.get('outputTokens') or 0)\n",
        "    cr=int(u.get('cache_read_tokens') or u.get('cacheReadTokens') or u.get('cache_read_input_tokens') or 0)\n",
        "    if i or o2 or cr:\n",
        "     ti+=i; to+=o2\n",
        "     if i+cr>0: ctx=i+cr; cr_last=cr\n",
        "  parts=[]\n",
        "  if ctx>0: parts.append(f'ctx={ctx}')\n",
        "  if ti>0: parts.append(f'in={ti}')\n",
        "  if to>0: parts.append(f'out={to}')\n",
        "  if cr_last>0: parts.append(f'cache={cr_last}')\n",
        "  if parts:\n",
        "   subprocess.run(['tmux','set-option','-p','-t',os.environ['TMUX_PANE'],'@atm_tokens',' '.join(parts)],stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)\n",
        "   break\n",
        "except Exception: pass"
    );
    format!(
        r#"({set_state}); ([ -n "${{TMUX_PANE:-}}" ] && command -v python3 >/dev/null 2>&1 && python3 -c "{py}" 2>/dev/null || true); printf '{{}}\n' {HOOK_COMMAND_MARKER}"#
    )
}

pub fn is_atm_managed_standalone(content: &str) -> bool {
    content
        .lines()
        .any(|line| line.trim() == STANDALONE_FILE_MARKER)
}

pub fn pi_extension_source() -> &'static str {
    r#"// atm-managed-hook
import { spawnSync } from "node:child_process";

type PiExtensionApi = {
  on: (event: string, handler: (...args: unknown[]) => void) => void;
};

function setAtmState(state: string, detail: string): void {
  const pane = process.env.TMUX_PANE;
  if (!pane) {
    return;
  }

  try {
    spawnSync(
      "tmux",
      [
        "set-option",
        "-p",
        "-t",
        pane,
        "@atm_agent",
        "pi",
        ";",
        "set-option",
        "-p",
        "-t",
        pane,
        "@atm_state",
        state,
        ";",
        "set-option",
        "-p",
        "-t",
        pane,
        "@atm_ts",
        String(Math.floor(Date.now() / 1000)),
        ";",
        "set-option",
        "-p",
        "-t",
        pane,
        "@atm_detail",
        detail,
      ],
      { stdio: "ignore" }
    );
  } catch {
    // Ignore tmux invocation failures when running outside an active server.
  }
}

function clearAtmState(): void {
  const pane = process.env.TMUX_PANE;
  if (!pane) {
    return;
  }

  try {
    spawnSync(
      "tmux",
      [
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_agent",
        ";",
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_state",
        ";",
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_ts",
        ";",
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_detail",
        ";",
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_tokens",
      ],
      { stdio: "ignore" }
    );
  } catch {
    // Ignore tmux invocation failures when running outside an active server.
  }
}

export default function atmStatusExtension(pi: PiExtensionApi): void {
  let sessionInput = 0;
  let sessionOutput = 0;

  function setAtmTokens(wire: string): void {
    const pane = process.env.TMUX_PANE;
    if (!pane || !wire) {
      return;
    }
    try {
      spawnSync(
        "tmux",
        ["set-option", "-p", "-t", pane, "@atm_tokens", wire],
        { stdio: "ignore" }
      );
    } catch {
      // Ignore tmux invocation failures when running outside an active server.
    }
  }

  function asRecord(value: unknown): Record<string, unknown> | null {
    return value && typeof value === "object"
      ? (value as Record<string, unknown>)
      : null;
  }

  function positiveNumber(value: unknown): number | null {
    return typeof value === "number" && Number.isFinite(value) && value > 0
      ? Math.round(value)
      : null;
  }

  function reportTokens(event: unknown, ctx: unknown): void {
    const evObj = asRecord(event);
    const msgObj = asRecord(evObj?.message);
    const usage = asRecord(msgObj?.usage) ?? asRecord(evObj?.usage);

    let lastTotal: number | null = null;
    let lastCache: number | null = null;
    if (usage) {
      const inp = positiveNumber(usage.input);
      const out = positiveNumber(usage.output);
      if (inp) sessionInput += inp;
      if (out) sessionOutput += out;
      lastCache = positiveNumber(usage.cacheRead);
      lastTotal = positiveNumber(usage.totalTokens);
    }

    const ctxObj = asRecord(ctx);
    const getCtx = ctxObj?.getContextUsage;
    const ctxUsage =
      typeof getCtx === "function" ? asRecord(getCtx.call(ctxObj)) : null;

    const ctxTokens = positiveNumber(ctxUsage?.tokens) ?? lastTotal;
    const ctxLimit = positiveNumber(ctxUsage?.contextWindow);
    const ctxPct =
      typeof ctxUsage?.percent === "number" && Number.isFinite(ctxUsage.percent)
        ? Math.round(ctxUsage.percent)
        : null;

    const parts: string[] = [];
    if (ctxTokens && ctxLimit) {
      parts.push(`ctx=${ctxTokens}/${ctxLimit}`);
    } else if (ctxTokens) {
      parts.push(`ctx=${ctxTokens}`);
    }
    if (ctxPct !== null && ctxPct >= 0 && ctxPct <= 100) {
      parts.push(`pct=${ctxPct}`);
    }
    if (sessionInput > 0) parts.push(`in=${sessionInput}`);
    if (sessionOutput > 0) parts.push(`out=${sessionOutput}`);
    if (lastCache) parts.push(`cache=${lastCache}`);

    if (parts.length > 0) {
      setAtmTokens(parts.join(" "));
    }
  }

  pi.on("agent_start", () => {
    setAtmState("working", "agent running");
  });

  pi.on("turn_end", (event: unknown, ctx: unknown) => {
    reportTokens(event, ctx);
  });

  pi.on("agent_settled", (event: unknown, ctx: unknown) => {
    setAtmState("done", "agent settled");
    reportTokens(event, ctx);
  });

  pi.on("ui_prompt_start", () => {
    setAtmState("waiting:question", "waiting for user input");
  });

  pi.on("ui_prompt_end", () => {
    setAtmState("working", "input received");
  });

  pi.on("session_shutdown", () => {
    clearAtmState();
  });
}
"#
}

pub fn opencode_plugin_source() -> &'static str {
    r#"// atm-managed-hook
import { spawnSync } from "node:child_process";

let exitCleanupRegistered = false;

function setAtmState(state, detail) {
  const pane = process.env.TMUX_PANE;
  if (!pane) {
    return;
  }

  try {
    spawnSync(
      "tmux",
      [
        "set-option",
        "-p",
        "-t",
        pane,
        "@atm_agent",
        "opencode",
        ";",
        "set-option",
        "-p",
        "-t",
        pane,
        "@atm_state",
        state,
        ";",
        "set-option",
        "-p",
        "-t",
        pane,
        "@atm_ts",
        String(Math.floor(Date.now() / 1000)),
        ";",
        "set-option",
        "-p",
        "-t",
        pane,
        "@atm_detail",
        detail,
      ],
      { stdio: "ignore" }
    );
  } catch {
    // Ignore tmux invocation failures when running outside an active server.
  }
}

function clearAtmState() {
  const pane = process.env.TMUX_PANE;
  if (!pane) {
    return;
  }

  try {
    spawnSync(
      "tmux",
      [
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_agent",
        ";",
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_state",
        ";",
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_ts",
        ";",
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_detail",
        ";",
        "set-option",
        "-pu",
        "-t",
        pane,
        "@atm_tokens",
      ],
      { stdio: "ignore" }
    );
  } catch {
    // Ignore tmux invocation failures when running outside an active server.
  }
}

function setAtmTokens(wire) {
  const pane = process.env.TMUX_PANE;
  if (!pane || !wire) {
    return;
  }

  try {
    spawnSync(
      "tmux",
      ["set-option", "-p", "-t", pane, "@atm_tokens", wire],
      { stdio: "ignore" }
    );
  } catch {
    // Ignore tmux invocation failures when running outside an active server.
  }
}

function registerExitCleanup() {
  if (exitCleanupRegistered) {
    return;
  }
  exitCleanupRegistered = true;

  process.once("exit", clearAtmState);
  for (const signal of ["SIGINT", "SIGTERM"]) {
    process.once(signal, () => {
      clearAtmState();
      if (process.listenerCount(signal) === 0) {
        process.kill(process.pid, signal);
      }
    });
  }
}

function truncateDetail(raw, fallback) {
  if (typeof raw !== "string") {
    return fallback;
  }
  const sanitized = raw.replace(/[\t\r\n]+/g, " ").trim();
  return sanitized.length > 0 ? sanitized.slice(0, 120) : fallback;
}

export default async function atmStatusPlugin() {
  registerExitCleanup();
  const messageTokens = new Map();

  return {
    event: async ({ event }) => {
      if (!event || typeof event.type !== "string") {
        return;
      }

      switch (event.type) {
        case "session.status": {
          const status = event.properties?.status?.type ?? event.properties?.status;
          if (status === "busy" || status === "retry") {
            setAtmState("working", status === "retry" ? "retrying" : "session busy");
          } else if (status === "idle") {
            setAtmState("done", "session idle");
          }
          break;
        }
        case "message.updated": {
          const info = event.properties?.info;
          const tok = info?.tokens;
          if (info?.id && tok && typeof tok === "object") {
            const inp = Number(tok.input || 0);
            const out = Number(tok.output || 0);
            const cacheRead = Number(tok.cache?.read || 0);
            const cacheWrite = Number(tok.cache?.write || 0);
            if (inp > 0 || out > 0 || cacheRead > 0 || cacheWrite > 0) {
              messageTokens.set(info.id, { inp, out, cacheRead, cacheWrite });
              if (messageTokens.size > 200) {
                const oldest = messageTokens.keys().next().value;
                messageTokens.delete(oldest);
              }
              let totalIn = 0;
              let totalOut = 0;
              for (const m of messageTokens.values()) {
                totalIn += m.inp;
                totalOut += m.out;
              }
              const ctx = inp + cacheRead + cacheWrite + out;
              const parts = [];
              if (ctx > 0) parts.push(`ctx=${Math.round(ctx)}`);
              if (totalIn > 0) parts.push(`in=${Math.round(totalIn)}`);
              if (totalOut > 0) parts.push(`out=${Math.round(totalOut)}`);
              if (cacheRead > 0) parts.push(`cache=${Math.round(cacheRead)}`);
              if (parts.length > 0) {
                setAtmTokens(parts.join(" "));
              }
            }
          }
          break;
        }
        case "session.error": {
          const detail = truncateDetail(event.properties?.error?.message, "session error");
          setAtmState("error", detail);
          break;
        }
        case "permission.asked": {
          const detail = truncateDetail(event.properties?.title, "permission requested");
          setAtmState("waiting:permission", detail);
          break;
        }
        case "session.deleted":
        case "server.instance.disposed": {
          messageTokens.clear();
          clearAtmState();
          break;
        }
        default:
          break;
      }
    },
  };
}
"#
}

pub fn merge_json_hooks(
    existing: Option<&str>,
    agent: HookAgent,
    uninstall: bool,
) -> Result<Option<String>> {
    let desired_events = json_hook_events(agent)?;

    let existing_trimmed = existing.map(str::trim).filter(|s| !s.is_empty());
    let mut root = match existing_trimmed {
        None if uninstall => return Ok(None),
        None => Value::Object(Map::new()),
        Some(raw) => {
            let parsed: Value = serde_json::from_str(raw).with_context(|| {
                format!(
                    "failed to parse existing JSON hook config for '{}'",
                    agent.as_str()
                )
            })?;
            if !parsed.is_object() {
                bail!(
                    "expected top-level JSON object in {} config",
                    agent.as_str()
                );
            }
            parsed
        }
    };

    let original = root.clone();
    let root_map = root
        .as_object_mut()
        .expect("root JSON value verified as object");

    if agent == HookAgent::Agy {
        // Strip both the named Agy hook entry and any legacy Claude-style `hooks` block.
        let removed_named = strip_atm_agy_named_hooks(root_map);
        let removed_legacy = strip_atm_json_hooks(root_map, agent)?;
        if removed_legacy
            && root_map
                .get("hooks")
                .and_then(Value::as_object)
                .is_some_and(Map::is_empty)
        {
            root_map.remove("hooks");
        }

        if !uninstall {
            let mut hook_spec = Map::new();
            for (event_name, command) in desired_events {
                hook_spec.insert(
                    event_name.to_string(),
                    json!([
                        {
                            "type": "command",
                            "command": command,
                        }
                    ]),
                );
            }
            root_map.insert(AGY_HOOK_NAME.to_string(), Value::Object(hook_spec));
        } else if !removed_named && !removed_legacy {
            return Ok(None);
        }
    } else {
        let removed_any_in_hooks = strip_atm_json_hooks(root_map, agent)?;

        if !uninstall {
            let hooks_entry = root_map
                .entry("hooks".to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            let hooks_map = hooks_entry.as_object_mut().with_context(|| {
                format!(
                    "expected 'hooks' to be a JSON object in {} config",
                    agent.as_str()
                )
            })?;

            for (event_name, command) in desired_events {
                let event_entry = hooks_map
                    .entry(event_name.to_string())
                    .or_insert_with(|| Value::Array(Vec::new()));
                let event_array = event_entry.as_array_mut().with_context(|| {
                    format!(
                        "expected 'hooks.{event_name}' to be a JSON array in {} config",
                        agent.as_str()
                    )
                })?;
                event_array.push(json!({
                    "hooks": [
                        {
                            "type": "command",
                            "command": command,
                        }
                    ]
                }));
            }
        } else if removed_any_in_hooks {
            let hooks_is_empty = root_map
                .get("hooks")
                .and_then(Value::as_object)
                .is_some_and(Map::is_empty);
            if hooks_is_empty {
                root_map.remove("hooks");
            }
        }
    }

    if existing.is_some() && root == original {
        return Ok(None);
    }

    let mut rendered = serde_json::to_string_pretty(&root)
        .with_context(|| format!("failed to serialize JSON hooks for '{}'", agent.as_str()))?;
    rendered.push('\n');
    Ok(Some(rendered))
}

pub fn merge_hermes_yaml(existing: Option<&str>, uninstall: bool) -> Result<Option<String>> {
    let raw = match existing {
        None if uninstall => return Ok(None),
        Some(text) if text.trim().is_empty() && uninstall => return Ok(None),
        Some(text) => text,
        None => "",
    };

    let mut lines: Vec<String> = raw.lines().map(ToString::to_string).collect();
    let had_existing = existing.is_some();

    let removed = strip_hermes_managed_entries(&mut lines)?;

    if uninstall {
        if !removed {
            return Ok(None);
        }

        prune_empty_hermes_hooks_header(&mut lines);
        let rendered = render_lines(&lines);
        if had_existing && rendered == raw {
            return Ok(None);
        }
        return Ok(Some(rendered));
    }

    let events = hermes_hook_events();

    if let Some(section) = find_hermes_hooks_section(&lines) {
        if let Some(normalized_header) = normalize_empty_hooks_header(&lines[section.header_idx]) {
            lines[section.header_idx] = normalized_header;
        }

        let section = find_hermes_hooks_section(&lines)
            .expect("hooks section still present after header normalization");

        let existing_keys = find_hermes_hook_keys(&lines, &section);
        let mut inline_insertions: Vec<(usize, String)> = Vec::new();
        let mut block_events: Vec<(&'static str, String)> = Vec::new();

        for (event_name, command) in events {
            if let Some(key_info) = existing_keys.iter().find(|k| k.name == event_name) {
                if let Some(normalized_key) = normalize_empty_event_key(&lines[key_info.line_idx]) {
                    lines[key_info.line_idx] = normalized_key;
                }
                let item_line = format!(
                    "{}- {}",
                    " ".repeat(key_info.item_indent),
                    yaml_single_quote(&command)
                );
                inline_insertions.push((key_info.insert_idx, item_line));
            } else {
                block_events.push((event_name, command));
            }
        }

        let mut insert_block_idx = section.end_idx;
        inline_insertions.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (idx, item_line) in inline_insertions {
            lines.insert(idx, item_line);
            if idx <= insert_block_idx {
                insert_block_idx += 1;
            }
        }

        if !block_events.is_empty() {
            let block_lines = build_hermes_managed_block(&block_events, section.child_indent);
            lines.splice(insert_block_idx..insert_block_idx, block_lines);
        }
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push("hooks:".to_string());
        lines.extend(build_hermes_managed_block(&events, 2));
    }

    let rendered = render_lines(&lines);
    if had_existing && rendered == raw {
        return Ok(None);
    }

    Ok(Some(rendered))
}

fn json_hook_events(agent: HookAgent) -> Result<Vec<(&'static str, String)>> {
    match agent {
        HookAgent::Claude => Ok(vec![
            (
                "UserPromptSubmit",
                hook_command(HookAgent::Claude, "working", "prompt submitted"),
            ),
            (
                "PermissionRequest",
                hook_command(
                    HookAgent::Claude,
                    "waiting:permission",
                    "permission requested",
                ),
            ),
            ("Stop", claude_stop_hook_command()),
            (
                "StopFailure",
                hook_command(HookAgent::Claude, "error", "stop failure"),
            ),
            ("SessionEnd", clear_hook_command()),
        ]),
        HookAgent::Codex => Ok(vec![
            (
                "UserPromptSubmit",
                hook_command(HookAgent::Codex, "working", "prompt submitted"),
            ),
            (
                "PermissionRequest",
                hook_command(
                    HookAgent::Codex,
                    "waiting:permission",
                    "permission requested",
                ),
            ),
            (
                "Stop",
                hook_command(HookAgent::Codex, "done", "turn complete"),
            ),
            (
                "Interrupt",
                hook_command(HookAgent::Codex, "idle", "interrupted"),
            ),
            ("SessionEnd", clear_hook_command()),
        ]),
        HookAgent::Agy => {
            // PreToolUse is intentionally omitted because Antigravity CLI denies tools
            // when a PreToolUse hook emits empty `{}` output.
            Ok(vec![
                (
                    "PreInvocation",
                    hook_command(HookAgent::Agy, "working", "invocation started"),
                ),
                ("Stop", agy_stop_hook_command()),
            ])
        }
        _ => bail!(
            "merge_json_hooks only supports JSON-configured agents (claude, codex, agy), got '{}'",
            agent.as_str()
        ),
    }
}

fn hermes_hook_events() -> Vec<(&'static str, String)> {
    vec![
        (
            "pre_llm_call",
            hook_command(HookAgent::Hermes, "working", "llm call"),
        ),
        (
            "pre_approval_request",
            hook_command(
                HookAgent::Hermes,
                "waiting:permission",
                "approval requested",
            ),
        ),
        (
            "on_human_input_request",
            hook_command(
                HookAgent::Hermes,
                "waiting:question",
                "human input requested",
            ),
        ),
        (
            "on_human_input_resolved",
            hook_command(HookAgent::Hermes, "working", "human input resolved"),
        ),
        (
            "on_session_prompt_settled",
            hook_command(HookAgent::Hermes, "done", "prompt settled"),
        ),
        (
            "agent_loop_stopped",
            hook_command(HookAgent::Hermes, "done", "agent loop stopped"),
        ),
        (
            "api_request_error",
            hook_command(HookAgent::Hermes, "error", "api request error"),
        ),
        ("on_session_end", clear_hook_command()),
    ]
}

fn strip_atm_agy_named_hooks(root_map: &mut Map<String, Value>) -> bool {
    let mut removed_any = false;
    let mut emptied_groups: Vec<String> = Vec::new();

    for (group_name, group_val) in root_map.iter_mut() {
        let Some(group_map) = group_val.as_object_mut() else {
            continue;
        };

        let mut removed_in_group = false;
        let mut emptied_events: Vec<String> = Vec::new();

        for (event_name, event_val) in group_map.iter_mut() {
            let Some(entries) = event_val.as_array_mut() else {
                continue;
            };

            let before = entries.len();
            entries.retain(|entry| !is_direct_atm_hook_object(entry));
            if entries.len() < before {
                removed_in_group = true;
                if entries.is_empty() {
                    emptied_events.push(event_name.clone());
                }
            }
        }

        for event_name in emptied_events {
            group_map.remove(&event_name);
        }

        if removed_in_group {
            removed_any = true;
            if group_map.is_empty() {
                emptied_groups.push(group_name.clone());
            }
        }
    }

    for group_name in emptied_groups {
        root_map.remove(&group_name);
    }

    removed_any
}

fn strip_atm_json_hooks(root_map: &mut Map<String, Value>, agent: HookAgent) -> Result<bool> {
    let Some(hooks_val) = root_map.get_mut("hooks") else {
        return Ok(false);
    };

    let hooks_map = hooks_val.as_object_mut().with_context(|| {
        format!(
            "expected 'hooks' to be a JSON object in {} config",
            agent.as_str()
        )
    })?;

    let mut removed_any = false;
    let mut emptied_events: Vec<String> = Vec::new();

    for (event_name, event_val) in hooks_map.iter_mut() {
        let Some(entries) = event_val.as_array_mut() else {
            continue;
        };

        let mut removed_in_event = false;
        let mut retained = Vec::with_capacity(entries.len());

        for mut entry in entries.drain(..) {
            if is_direct_atm_hook_object(&entry) {
                removed_in_event = true;
                continue;
            }

            if let Some(inner_hooks) = entry.get_mut("hooks").and_then(Value::as_array_mut) {
                let before_len = inner_hooks.len();
                inner_hooks.retain(|item| !is_direct_atm_hook_object(item));
                let removed_here = inner_hooks.len() < before_len;
                if removed_here {
                    removed_in_event = true;
                    if inner_hooks.is_empty() {
                        continue;
                    }
                }
            }

            retained.push(entry);
        }

        *entries = retained;
        if removed_in_event {
            removed_any = true;
            if entries.is_empty() {
                emptied_events.push(event_name.clone());
            }
        }
    }

    for event_name in emptied_events {
        hooks_map.remove(&event_name);
    }

    Ok(removed_any)
}

fn is_direct_atm_hook_object(value: &Value) -> bool {
    value
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|cmd| cmd.contains(HOOK_COMMAND_MARKER))
}

#[derive(Debug, Clone, Copy)]
struct HermesHooksSection {
    header_idx: usize,
    end_idx: usize,
    child_indent: usize,
}

#[derive(Debug, Clone)]
struct HermesHookKeyInfo {
    name: String,
    line_idx: usize,
    insert_idx: usize,
    item_indent: usize,
}

fn strip_hermes_managed_entries(lines: &mut Vec<String>) -> Result<bool> {
    let mut removed = false;

    let begin_positions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| (line.trim() == HERMES_BEGIN_MARKER).then_some(idx))
        .collect();
    let end_positions: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| (line.trim() == HERMES_END_MARKER).then_some(idx))
        .collect();

    if begin_positions.len() != end_positions.len() {
        bail!(
            "unbalanced Hermes hook markers: found {} '{}' and {} '{}'",
            begin_positions.len(),
            HERMES_BEGIN_MARKER,
            end_positions.len(),
            HERMES_END_MARKER
        );
    }

    for (&begin_idx, &end_idx) in begin_positions.iter().zip(end_positions.iter()).rev() {
        if end_idx < begin_idx {
            bail!(
                "malformed Hermes hook markers: '{}' appears before '{}'",
                HERMES_END_MARKER,
                HERMES_BEGIN_MARKER
            );
        }
        lines.drain(begin_idx..=end_idx);
        removed = true;
    }

    if let Some(section) = find_hermes_hooks_section(lines) {
        let mut idx = section.header_idx + 1;
        let mut end = section.end_idx;
        while idx < end {
            let trimmed = lines[idx].trim();
            if trimmed.starts_with("- ") && trimmed.contains(HOOK_COMMAND_MARKER) {
                lines.remove(idx);
                end -= 1;
                removed = true;
            } else {
                idx += 1;
            }
        }
    }

    Ok(removed)
}

fn prune_empty_hermes_hooks_header(lines: &mut Vec<String>) {
    let Some(section) = find_hermes_hooks_section(lines) else {
        return;
    };

    let has_children = lines[section.header_idx + 1..section.end_idx]
        .iter()
        .any(|line| !line.trim().is_empty());
    if has_children {
        return;
    }

    lines.remove(section.header_idx);

    if section.header_idx > 0
        && section.header_idx == lines.len()
        && lines[section.header_idx - 1].trim().is_empty()
    {
        lines.remove(section.header_idx - 1);
    }
}

fn find_hermes_hooks_section(lines: &[String]) -> Option<HermesHooksSection> {
    let header_idx = lines
        .iter()
        .position(|line| is_top_level_hooks_header(line))?;

    let mut raw_end = header_idx + 1;
    let mut child_indent: Option<usize> = None;

    while raw_end < lines.len() {
        let line = &lines[raw_end];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            raw_end += 1;
            continue;
        }

        let indent = leading_spaces(line);
        if indent == 0 {
            if trimmed.starts_with('#') {
                raw_end += 1;
                continue;
            }
            break;
        }

        if child_indent.is_none() && !trimmed.starts_with('#') {
            child_indent = Some(indent);
        }
        raw_end += 1;
    }

    let mut end_idx = raw_end;
    while end_idx > header_idx + 1 {
        let prev = &lines[end_idx - 1];
        let trimmed = prev.trim();
        if trimmed.is_empty() || (leading_spaces(prev) == 0 && trimmed.starts_with('#')) {
            end_idx -= 1;
        } else {
            break;
        }
    }

    Some(HermesHooksSection {
        header_idx,
        end_idx,
        child_indent: child_indent.unwrap_or(2),
    })
}

fn find_hermes_hook_keys(lines: &[String], section: &HermesHooksSection) -> Vec<HermesHookKeyInfo> {
    let mut keys = Vec::new();
    let mut idx = section.header_idx + 1;

    while idx < section.end_idx {
        let line = &lines[idx];
        let trimmed = line.trim();
        let indent = leading_spaces(line);

        if trimmed.is_empty() || trimmed.starts_with('#') || indent != section.child_indent {
            idx += 1;
            continue;
        }

        let Some((key_name, _rest)) = parse_yaml_mapping_key(trimmed) else {
            idx += 1;
            continue;
        };

        let mut scan = idx + 1;
        let mut item_indent: Option<usize> = None;
        while scan < section.end_idx {
            let sub = &lines[scan];
            let sub_trimmed = sub.trim();
            if sub_trimmed.is_empty() {
                scan += 1;
                continue;
            }
            let sub_indent = leading_spaces(sub);
            if sub_indent <= section.child_indent {
                break;
            }
            if item_indent.is_none() && sub_trimmed.starts_with("- ") {
                item_indent = Some(sub_indent);
            }
            scan += 1;
        }

        let mut insert_idx = scan;
        while insert_idx > idx + 1 && lines[insert_idx - 1].trim().is_empty() {
            insert_idx -= 1;
        }

        keys.push(HermesHookKeyInfo {
            name: key_name.to_string(),
            line_idx: idx,
            insert_idx,
            item_indent: item_indent.unwrap_or(section.child_indent + 2),
        });

        idx = scan;
    }

    keys
}

fn is_top_level_hooks_header(line: &str) -> bool {
    if leading_spaces(line) != 0 {
        return false;
    }
    let Some((key, rest)) = parse_yaml_mapping_key(line) else {
        return false;
    };
    if key != "hooks" {
        return false;
    }
    let value = strip_yaml_inline_comment(rest).trim();
    value.is_empty() || matches!(value, "{}" | "[]" | "null" | "~")
}

fn normalize_empty_hooks_header(line: &str) -> Option<String> {
    let (key, rest) = parse_yaml_mapping_key(line)?;
    if key != "hooks" {
        return None;
    }
    let value_part = strip_yaml_inline_comment(rest).trim();
    if value_part.is_empty() {
        return None;
    }
    if matches!(value_part, "{}" | "[]" | "null" | "~") {
        let comment = extract_yaml_inline_comment(rest);
        return Some(match comment {
            Some(c) => format!("hooks: {c}"),
            None => "hooks:".to_string(),
        });
    }
    None
}

fn normalize_empty_event_key(line: &str) -> Option<String> {
    let indent = leading_spaces(line);
    let trimmed = line.trim();
    let (key, rest) = parse_yaml_mapping_key(trimmed)?;
    let value_part = strip_yaml_inline_comment(rest).trim();
    if matches!(value_part, "[]" | "null" | "~") {
        let comment = extract_yaml_inline_comment(rest);
        let prefix = " ".repeat(indent);
        return Some(match comment {
            Some(c) => format!("{prefix}{key}: {c}"),
            None => format!("{prefix}{key}:"),
        });
    }
    None
}

fn parse_yaml_mapping_key(trimmed: &str) -> Option<(&str, &str)> {
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('-') {
        return None;
    }
    let colon_idx = trimmed.find(':')?;
    let key = trimmed[..colon_idx].trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        return None;
    }
    let rest = &trimmed[colon_idx + 1..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    Some((key, rest))
}

fn strip_yaml_inline_comment(rest: &str) -> &str {
    match rest.find('#') {
        Some(idx) => &rest[..idx],
        None => rest,
    }
}

fn extract_yaml_inline_comment(rest: &str) -> Option<&str> {
    rest.find('#').map(|idx| rest[idx..].trim_end())
}

fn build_hermes_managed_block(
    events: &[(&'static str, String)],
    child_indent: usize,
) -> Vec<String> {
    let key_pad = " ".repeat(child_indent);
    let item_pad = " ".repeat(child_indent + 2);

    let mut block = Vec::with_capacity(events.len() * 2 + 2);
    block.push(format!("{key_pad}{HERMES_BEGIN_MARKER}"));
    for (event_name, command) in events {
        block.push(format!("{key_pad}{event_name}:"));
        block.push(format!("{item_pad}- {}", yaml_single_quote(command)));
    }
    block.push(format!("{key_pad}{HERMES_END_MARKER}"));
    block
}

fn render_lines(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn yaml_single_quote(raw: &str) -> String {
    let escaped = raw.replace('\'', "''");
    format!("'{escaped}'")
}

fn escape_double_quoted_shell(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' | '"' | '$' | '`' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}
