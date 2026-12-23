use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
use chrono::Utc;

use crate::agents::registered_probe_specs;
use crate::detector::identify::match_command_line;
use crate::model::{AgentMetadata, HostProbeResult, RawPane, TmuxVersion, UnmanagedAgent};

static SENTINEL_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Standard package-manager and user binary directories appended to `PATH` when
/// running non-interactive remote shells (for example macOS `sshd`, which
/// defaults to `/usr/bin:/bin:/usr/sbin:/sbin` and omits Homebrew).
pub const REMOTE_PATH_FALLBACK_DIRS: &str =
    "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/local/sbin:/opt/local/bin:/nix/var/nix/profiles/default/bin";

/// POSIX shell snippet that appends [`REMOTE_PATH_FALLBACK_DIRS`] and
/// `$HOME/.local/bin` to `PATH` without overriding existing entries.
pub fn remote_path_export_line() -> String {
    format!(
        "PATH=\"${{PATH:-}}:{REMOTE_PATH_FALLBACK_DIRS}:${{HOME:-}}/.local/bin\"\nexport PATH\n"
    )
}

#[derive(Debug, Clone, Default)]
pub struct ProbeOptions<'a> {
    pub tmux_bin: Option<&'a str>,
    pub tmux_socket: Option<&'a str>,
    pub known_pane_ids: &'a [String],
    pub deep_capture_pane: Option<&'a str>,
    pub extra_deep_capture_panes: &'a [String],
    pub deep_capture_lines: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CachedPaneBlob {
    pub checksum: String,
    pub content: String,
}

#[derive(Debug, Clone, Default)]
pub struct ProbeCaptureCache {
    pub captures: HashMap<String, CachedPaneBlob>,
    pub histories: HashMap<String, CachedPaneBlob>,
}

impl ProbeCaptureCache {
    pub fn clear(&mut self) {
        self.captures.clear();
        self.histories.clear();
    }

    fn capture_checksums_arg(&self, deep_ids: &[&str]) -> String {
        let mut out = String::new();
        for id in deep_ids {
            if let Some(blob) = self.captures.get(*id) {
                if is_safe_pane_id(id) && is_safe_checksum(&blob.checksum) {
                    if out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(id);
                    out.push('=');
                    out.push_str(&blob.checksum);
                    out.push(' ');
                }
            }
        }
        out
    }

    fn history_checksums_arg(&self, deep_ids: &[&str]) -> String {
        let mut out = String::new();
        for id in deep_ids {
            if let Some(blob) = self.histories.get(*id) {
                if is_safe_pane_id(id) && is_safe_checksum(&blob.checksum) {
                    if out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(id);
                    out.push('=');
                    out.push_str(&blob.checksum);
                    out.push(' ');
                }
            }
        }
        out
    }

    fn prune(&mut self, live_pane_ids: &HashSet<&str>) {
        self.captures
            .retain(|pane_id, _| live_pane_ids.contains(pane_id.as_str()));
        self.histories
            .retain(|pane_id, _| live_pane_ids.contains(pane_id.as_str()));
    }
}

fn is_safe_checksum(ck: &str) -> bool {
    !ck.is_empty() && ck.bytes().all(|b| b.is_ascii_digit() || b == b':')
}

pub fn generate_sentinel() -> String {
    let state = RandomState::new();
    let mut hasher = state.build_hasher();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SENTINEL_COUNTER.fetch_add(1, Ordering::Relaxed);
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    hasher.write_u64(seq);
    let token = hasher.finish();
    format!("__ATM_BOUNDARY_{token:016x}__")
}

pub fn shell_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub fn build_probe_script(sentinel: &str, opts: &ProbeOptions<'_>) -> String {
    build_probe_script_with_cache(sentinel, opts, None)
}

pub fn build_probe_script_with_cache(
    sentinel: &str,
    opts: &ProbeOptions<'_>,
    cache: Option<&ProbeCaptureCache>,
) -> String {
    let tmux_bin = opts
        .tmux_bin
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("tmux");
    let quoted_bin = shell_quote(tmux_bin);

    let socket_clause = match opts.tmux_socket.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sock) if sock.starts_with('/') => format!(" -S {}", shell_quote(sock)),
        Some(sock) => format!(" -L {}", shell_quote(sock)),
        None => String::new(),
    };

    let deep_pane = opts
        .deep_capture_pane
        .map(str::trim)
        .filter(|id| is_safe_pane_id(id));

    let extra_deep: Vec<&str> = opts
        .extra_deep_capture_panes
        .iter()
        .map(|s| s.trim())
        .filter(|id| is_safe_pane_id(id) && Some(*id) != deep_pane)
        .collect();

    let mut all_deep: Vec<&str> = Vec::new();
    if let Some(id) = deep_pane {
        all_deep.push(id);
    }
    all_deep.extend(extra_deep.iter().copied());

    let mut known_ids: Vec<&str> = opts
        .known_pane_ids
        .iter()
        .map(|s| s.trim())
        .filter(|id| is_safe_pane_id(id))
        .collect();
    if let Some(deep_id) = deep_pane {
        if !known_ids.contains(&deep_id) {
            known_ids.push(deep_id);
        }
    }
    for extra_id in &extra_deep {
        if !known_ids.contains(extra_id) {
            known_ids.push(extra_id);
        }
    }

    let known_joined = if known_ids.is_empty() {
        String::new()
    } else {
        let mut s = String::from(" ");
        for id in known_ids {
            s.push_str(id);
            s.push(' ');
        }
        s
    };

    let extra_deep_joined = if extra_deep.is_empty() {
        String::new()
    } else {
        let mut s = String::from(" ");
        for id in extra_deep {
            s.push_str(id);
            s.push(' ');
        }
        s
    };

    let deep_start_arg = if opts.deep_capture_lines == 0 {
        "-".to_string()
    } else {
        format!("-{}", opts.deep_capture_lines)
    };

    let deep_history_limit = if opts.deep_capture_lines == 0 {
        2000u32
    } else {
        opts.deep_capture_lines.clamp(200, 4000)
    };

    let cache_enabled = if cache.is_some() { 1 } else { 0 };
    let prev_cap_cks = cache
        .map(|c| c.capture_checksums_arg(&all_deep))
        .unwrap_or_default();
    let prev_hist_cks = cache
        .map(|c| c.history_checksums_arg(&all_deep))
        .unwrap_or_default();

    let quoted_sentinel = shell_quote(sentinel);
    let quoted_known = shell_quote(&known_joined);
    let quoted_deep_pane = shell_quote(deep_pane.unwrap_or(""));
    let quoted_extra_deep = shell_quote(&extra_deep_joined);
    let quoted_deep_start = shell_quote(&deep_start_arg);
    let quoted_prev_cap_cks = shell_quote(&prev_cap_cks);
    let quoted_prev_hist_cks = shell_quote(&prev_hist_cks);
    let quoted_meta_py = shell_quote(&assembled_metadata_python());
    let quoted_history_py = shell_quote(&assembled_history_python());

    let path_export = remote_path_export_line();

    format!(
        r##"{path_export}S={quoted_sentinel}
CACHE_ENABLED={cache_enabled}
HAS_CKSUM=0
if [ "$CACHE_ENABLED" -eq 1 ] && command -v cksum >/dev/null 2>&1; then
  HAS_CKSUM=1
fi
PREV_CAP_CKS={quoted_prev_cap_cks}
PREV_HIST_CKS={quoted_prev_hist_cks}
run_tmux() {{
  {quoted_bin}{socket_clause} "$@"
}}
lookup_prev_ck() {{
  case "$1" in
    *" $2="*)
      _rest=${{1#*" $2="}}
      printf '%s' "${{_rest%% *}}"
      ;;
  esac
}}
emit_cached_section() {{
  _tag="$1"
  _pane="$2"
  _prev="$3"
  _raw="$4"
  if [ "$HAS_CKSUM" -eq 1 ]; then
    _ck=$(printf '%s' "$_raw" | cksum 2>/dev/null | awk '{{print $1 ":" $2}}')
    if [ -n "$_ck" ] && [ -n "$_prev" ] && [ "$_ck" = "$_prev" ]; then
      printf '%s %s_UNCHANGED %s %s\n' "$S" "$_tag" "$_pane" "$_ck"
      return
    fi
    if [ -n "$_ck" ]; then
      printf '%s %s_CK %s %s\n' "$S" "$_tag" "$_pane" "$_ck"
      printf '%s' "$_raw"
      case "$_raw" in
        ""|*"
") ;;
        *) printf '\n' ;;
      esac
      return
    fi
  fi
  printf '%s %s %s\n' "$S" "$_tag" "$_pane"
  printf '%s' "$_raw"
  case "$_raw" in
    ""|*"
") ;;
    *) printf '\n' ;;
  esac
}}
printf '%s VERSION\n' "$S"
run_tmux -V 2>/dev/null || true
TAB=$(printf '\t')
FMT="#{{session_name}}${{TAB}}#{{session_attached}}${{TAB}}#{{window_index}}${{TAB}}#{{window_name}}${{TAB}}#{{window_bell_flag}}${{TAB}}#{{pane_id}}${{TAB}}#{{pane_index}}${{TAB}}#{{pane_pid}}${{TAB}}#{{pane_current_command}}${{TAB}}#{{pane_title}}${{TAB}}#{{pane_current_path}}${{TAB}}#{{pane_program_state}}${{TAB}}#{{pane_program_name}}${{TAB}}#{{pane_program_message}}${{TAB}}#{{pane_pb_state}}${{TAB}}#{{pane_last_output_time}}${{TAB}}#{{@atm_state}}${{TAB}}#{{@atm_agent}}${{TAB}}#{{@atm_ts}}${{TAB}}#{{@atm_detail}}${{TAB}}#{{@atm_tokens}}${{TAB}}#{{alternate_on}}${{TAB}}#{{pane_width}}${{TAB}}#{{pane_height}}${{TAB}}#{{@atm_launched}}${{TAB}}#{{@atm_name}}"
PANES_OUT=$(run_tmux -u list-panes -a -F "$FMT" 2>/dev/null || true)
printf '%s PANES\n' "$S"
if [ -n "$PANES_OUT" ]; then
  printf '%s\n' "$PANES_OUT"
fi
printf '%s UID %s\n' "$S" "$(id -u 2>/dev/null || true)"
PS_OUT=$(ps -A -o pid=,ppid=,uid=,tty=,args= 2>/dev/null || ps -eo pid=,ppid=,uid=,tty=,args= 2>/dev/null || ps -A -o pid=,ppid=,args= 2>/dev/null || true)
printf '%s PS\n' "$S"
if [ -n "$PS_OUT" ]; then
  printf '%s\n' "$PS_OUT"
fi
if [ -n "$PANES_OUT" ]; then
  KNOWN_PANES={quoted_known}
  DEEP_PANE_ID={quoted_deep_pane}
  EXTRA_DEEP_PANES={quoted_extra_deep}
  DEEP_START={quoted_deep_start}
  PANE_IDS=$(printf '%s\n' "$PANES_OUT" | awk -F '\t' -v known="$KNOWN_PANES" -v deep="$DEEP_PANE_ID" '
    {{
      if ($6 ~ /^%[0-9]+$/) {{
        lines[NR] = $6
        if (deep != "" && $6 == deep) {{
          deep_seen = 1
        }}
        if (index(known, " " $6 " ") > 0 || $13 != "" || $15 != "" || $18 != "" || tolower($9) ~ /(claude|codex|opencode|pi|hermes|agy|node|python|bun|deno|ruby|sh|zsh|bash|fish)/) {{
          cand[NR] = 1
        }}
      }}
    }}
    END {{
      if (NR <= 32) {{
        for (i = 1; i <= NR; i++) if (lines[i] != "") print lines[i]
      }} else {{
        count = 0
        if (deep_seen) {{
          print deep
          count++
        }}
        for (i = 1; i <= NR && count < 48; i++) {{
          if (cand[i] && lines[i] != deep) {{ print lines[i]; count++ }}
        }}
      }}
    }}
  ')
  DEEP_ALT_ROWS=""
  ALL_DEEP_PANES=""
  if [ -n "$DEEP_PANE_ID" ]; then
    ALL_DEEP_PANES=" $DEEP_PANE_ID "
  fi
  if [ -n "$EXTRA_DEEP_PANES" ]; then
    ALL_DEEP_PANES="${{ALL_DEEP_PANES:- }}${{EXTRA_DEEP_PANES# }}"
  fi
  if [ -n "$ALL_DEEP_PANES" ]; then
    DEEP_ALT_ROWS=$(printf '%s\n' "$PANES_OUT" | awk -F '\t' -v deep="$ALL_DEEP_PANES" 'index(deep, " " $6 " ") > 0 && $22 == "1" {{ print }}')
  fi
  DEEP_ALT_IDS=""
  if [ -n "$DEEP_ALT_ROWS" ]; then
    DEEP_ALT_IDS=" $(printf '%s\n' "$DEEP_ALT_ROWS" | awk -F '\t' '{{ printf "%s ", $6 }}')"
  fi
  printf '%s\n' "$PANE_IDS" | while IFS= read -r PANE_ID; do
    [ -n "$PANE_ID" ] || continue
    if [ -n "$ALL_DEEP_PANES" ] && case "$ALL_DEEP_PANES" in *" $PANE_ID "*) true ;; *) false ;; esac; then
      if [ "$HAS_CKSUM" -eq 1 ]; then
        if [ -n "$DEEP_ALT_IDS" ] && case "$DEEP_ALT_IDS" in *" $PANE_ID "*) true ;; *) false ;; esac; then
          _cap=$(run_tmux -u capture-pane -e -p -J -t "$PANE_ID" -S 0 2>/dev/null; printf x)
        else
          _cap=$(run_tmux -u capture-pane -e -p -J -t "$PANE_ID" -S "$DEEP_START" 2>/dev/null; printf x)
        fi
        _cap=${{_cap%x}}
        _prev=$(lookup_prev_ck "$PREV_CAP_CKS" "$PANE_ID")
        emit_cached_section CAPTURE "$PANE_ID" "$_prev" "$_cap"
      else
        printf '%s CAPTURE %s\n' "$S" "$PANE_ID"
        if [ -n "$DEEP_ALT_IDS" ] && case "$DEEP_ALT_IDS" in *" $PANE_ID "*) true ;; *) false ;; esac; then
          run_tmux -u capture-pane -e -p -J -t "$PANE_ID" -S 0 2>/dev/null || true
        else
          run_tmux -u capture-pane -e -p -J -t "$PANE_ID" -S "$DEEP_START" 2>/dev/null || true
        fi
      fi
    else
      printf '%s CAPTURE %s\n' "$S" "$PANE_ID"
      run_tmux -u capture-pane -e -p -J -t "$PANE_ID" -S -120 2>/dev/null || true
    fi
  done
  OC_DIR="${{XDG_DATA_HOME:-$HOME/.local/share}}/opencode"
  if ( [ -d "$OC_DIR" ] || [ -d "$HOME/.claude" ] || [ -f "$HOME/.hermes/state.db" ] ) && command -v python3 >/dev/null 2>&1; then
    printf '%s AGENT_META\n' "$S"
    (printf '%s\n---ATM_META_SPLIT---\n%s\n' "$PANES_OUT" "$PS_OUT") | python3 -c {quoted_meta_py} "$HOME" "${{XDG_DATA_HOME:-}}" 2>/dev/null || true
  fi
  if [ -n "$DEEP_ALT_ROWS" ] && command -v python3 >/dev/null 2>&1; then
    printf '%s\n' "$DEEP_ALT_ROWS" | while IFS= read -r ALT_ROW; do
      [ -n "$ALT_ROW" ] || continue
      ALT_PANE_ID=$(printf '%s\n' "$ALT_ROW" | awk -F '\t' '{{ print $6 }}')
      [ -n "$ALT_PANE_ID" ] || continue
      if [ "$HAS_CKSUM" -eq 1 ]; then
        _hist=$(printf '%s\n' "$PS_OUT" | python3 -c {quoted_history_py} "$ALT_ROW" "$HOME" "${{XDG_DATA_HOME:-}}" "{deep_history_limit}" 2>/dev/null; printf x)
        _hist=${{_hist%x}}
        _prev_hist=$(lookup_prev_ck "$PREV_HIST_CKS" "$ALT_PANE_ID")
        emit_cached_section HISTORY "$ALT_PANE_ID" "$_prev_hist" "$_hist"
      else
        printf '%s HISTORY %s\n' "$S" "$ALT_PANE_ID"
        printf '%s\n' "$PS_OUT" | python3 -c {quoted_history_py} "$ALT_ROW" "$HOME" "${{XDG_DATA_HOME:-}}" "{deep_history_limit}" 2>/dev/null || true
      fi
    done
  fi
fi
printf '%s END\n' "$S"
"##
    )
}

fn assembled_metadata_python() -> String {
    let mut py = String::from(include_str!("../agents/probes/meta_harness.py"));
    for spec in registered_probe_specs() {
        if let Some(snippet) = spec.metadata_py {
            py.push('\n');
            py.push_str(snippet);
        }
    }
    py.push_str(
        r#"
try:
    _panes, _env = parse_inputs()
    for _collector in META_COLLECTORS:
        try:
            for _pane_id, _meta in _collector(_panes, _env):
                if _pane_id and isinstance(_meta, dict) and _meta.get("agent"):
                    print(_pane_id + "\t" + json.dumps(_meta, separators=(",", ":")))
        except Exception:
            continue
except Exception:
    pass
"#,
    );
    py
}

fn assembled_history_python() -> String {
    let mut py = String::from(include_str!("../agents/probes/history_harness.py"));
    for spec in registered_probe_specs() {
        if let Some(snippet) = spec.history_py {
            py.push('\n');
            py.push_str(snippet);
        }
    }
    py.push_str(
        r#"
try:
    row_str, home, xdg_data, max_lines_s = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
    max_lines = int(max_lines_s)
    cols = row_str.split("\t")
    if len(cols) < 11:
        sys.exit(0)
    pane_id = (cols[5] or "").strip()
    pane_pid = int(cols[7] or 0)
    cmd = (cols[8] or "").strip()
    title = (cols[9] or "").strip()
    cwd = (cols[10] or "").strip()
    children = {}
    by_pid = {}
    for ln in sys.stdin:
        s = ln.lstrip()
        if not s:
            continue
        p = s.split(None, 4)
        if len(p) < 3:
            continue
        try:
            pid = int(p[0])
            ppid = int(p[1])
        except Exception:
            continue
        if len(p) >= 5 and p[2].isdigit():
            args = p[4]
        else:
            args = s.split(None, 2)[2]
        if "__ATM_PROBE__" in args or "__ATM_BOUNDARY_" in args:
            continue
        by_pid[pid] = args
        children.setdefault(ppid, []).append((pid, args))
    desc = []
    pids = {pane_pid} if pane_pid > 0 else set()
    q = [pane_pid] if pane_pid > 0 else []
    while q and len(desc) < 64:
        cur = q.pop(0)
        for cp, ca in children.get(cur, []):
            if cp not in pids:
                pids.add(cp)
                desc.append(ca)
                q.append(cp)
    all_cmds = [cmd, by_pid.get(pane_pid, "")] + desc
    joined = " ".join(all_cmds).lower()
    hook_agent = (cols[17] if len(cols) > 17 else "").strip().lower()
    agent = None
    if "opencode" in joined or hook_agent == "opencode":
        agent = "opencode"
    elif re.search(r"(^|[\s/])pi(\s|$)|pi-coding-agent", joined) or hook_agent == "pi":
        agent = "pi"
    elif re.search(r"(^|[\s/])codex(?:[-_][a-z0-9._-]+)?(?:\.js)?(\s|$)|@openai/codex", joined) or hook_agent == "codex":
        agent = "codex"
    elif "claude" in joined or hook_agent == "claude" or ("✳" in title) or re.fullmatch(r"\d+\.\d+\.\d+", cmd):
        agent = "claude"
    if not agent or not cwd:
        sys.exit(0)
    ses_id = None
    for c in all_cmds:
        m = re.search(r"(?:--session|-s|--resume)\s+([A-Za-z0-9._-]+)", c)
        if m:
            ses_id = m.group(1)
            break
    extractor = HISTORY_EXTRACTORS.get(agent)
    if not extractor:
        sys.exit(0)
    pane_ctx = {
        "pane_id": pane_id,
        "pane_pid": pane_pid,
        "cmd": cmd,
        "title": title,
        "cwd": cwd,
        "all_cmds": all_cmds,
        "pids": pids,
    }
    env_ctx = {"home": home, "xdg_data": xdg_data}
    out_lines = []
    extractor(pane_ctx, ses_id, env_ctx, max_lines, out_lines)
    if len(out_lines) > max_lines:
        out_lines = out_lines[-max_lines:]
    payload = "\n".join(out_lines)
    if len(payload.encode("utf-8", "ignore")) > 120000:
        kept = []
        total = 0
        for l in reversed(out_lines):
            nb = len(l.encode("utf-8", "ignore")) + 1
            if total + nb > 120000:
                break
            kept.append(l)
            total += nb
        kept.reverse()
        payload = "\n".join(kept)
    if payload.strip():
        print(payload)
except Exception:
    pass
"#,
    );
    py
}

fn is_safe_pane_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '%' || c == '_' || c == '-')
}

#[derive(Debug, PartialEq, Eq)]
enum Section {
    None,
    Version,
    Panes,
    Ps,
    Capture(String),
    AgentMeta,
    OpenCodeDb,
    History(String),
}

pub fn parse_probe_output(host: &str, sentinel: &str, stdout: &str) -> Result<HostProbeResult> {
    parse_probe_output_with_cache(host, sentinel, stdout, None)
}

pub fn parse_probe_output_with_cache(
    host: &str,
    sentinel: &str,
    stdout: &str,
    mut cache: Option<&mut ProbeCaptureCache>,
) -> Result<HostProbeResult> {
    if sentinel.is_empty() {
        bail!("probe sentinel must not be empty");
    }

    let prefix = format!("{sentinel} ");
    let mut section = Section::None;
    let mut seen_sentinel = false;
    let mut probe_uid: Option<u32> = None;

    let mut version_lines: Vec<&str> = Vec::new();
    let mut pane_lines: Vec<&str> = Vec::new();
    let mut ps_lines: Vec<&str> = Vec::new();
    let mut agent_meta_lines: Vec<&str> = Vec::new();
    let mut opencode_db_lines: Vec<&str> = Vec::new();
    let mut captures: HashMap<String, Vec<&str>> = HashMap::new();
    let mut capture_cks: HashMap<String, String> = HashMap::new();
    let mut capture_unchanged: HashMap<String, String> = HashMap::new();
    let mut histories: HashMap<String, Vec<&str>> = HashMap::new();
    let mut history_cks: HashMap<String, String> = HashMap::new();
    let mut history_unchanged: HashMap<String, String> = HashMap::new();

    for line in stdout.lines() {
        if let Some(header) = line.strip_prefix(&prefix) {
            if header == "VERSION" {
                seen_sentinel = true;
                section = Section::Version;
                continue;
            }
            if header == "PANES" {
                seen_sentinel = true;
                section = Section::Panes;
                continue;
            }
            if let Some(uid_raw) = header.strip_prefix("UID ") {
                seen_sentinel = true;
                probe_uid = uid_raw.trim().parse::<u32>().ok();
                section = Section::None;
                continue;
            }
            if header == "PS" {
                seen_sentinel = true;
                section = Section::Ps;
                continue;
            }
            if header == "AGENT_META" {
                seen_sentinel = true;
                section = Section::AgentMeta;
                continue;
            }
            if header == "OPENCODE_DB" {
                seen_sentinel = true;
                section = Section::OpenCodeDb;
                continue;
            }
            if header == "END" {
                seen_sentinel = true;
                section = Section::None;
                continue;
            }
            if let Some(rest) = header.strip_prefix("CAPTURE_UNCHANGED ") {
                let mut parts = rest.split_whitespace();
                if let (Some(pane_id), Some(ck)) = (parts.next(), parts.next()) {
                    seen_sentinel = true;
                    section = Section::None;
                    capture_unchanged.insert(pane_id.to_string(), ck.to_string());
                    continue;
                }
            }
            if let Some(rest) = header.strip_prefix("CAPTURE_CK ") {
                let mut parts = rest.split_whitespace();
                if let (Some(pane_id), Some(ck)) = (parts.next(), parts.next()) {
                    seen_sentinel = true;
                    section = Section::Capture(pane_id.to_string());
                    captures.entry(pane_id.to_string()).or_default();
                    capture_cks.insert(pane_id.to_string(), ck.to_string());
                    continue;
                }
            }
            if let Some(pane_id) = header.strip_prefix("CAPTURE ") {
                let pane_id = pane_id.trim();
                if !pane_id.is_empty() {
                    seen_sentinel = true;
                    section = Section::Capture(pane_id.to_string());
                    captures.entry(pane_id.to_string()).or_default();
                    continue;
                }
            }
            if let Some(rest) = header.strip_prefix("HISTORY_UNCHANGED ") {
                let mut parts = rest.split_whitespace();
                if let (Some(pane_id), Some(ck)) = (parts.next(), parts.next()) {
                    seen_sentinel = true;
                    section = Section::None;
                    history_unchanged.insert(pane_id.to_string(), ck.to_string());
                    continue;
                }
            }
            if let Some(rest) = header.strip_prefix("HISTORY_CK ") {
                let mut parts = rest.split_whitespace();
                if let (Some(pane_id), Some(ck)) = (parts.next(), parts.next()) {
                    seen_sentinel = true;
                    section = Section::History(pane_id.to_string());
                    histories.entry(pane_id.to_string()).or_default();
                    history_cks.insert(pane_id.to_string(), ck.to_string());
                    continue;
                }
            }
            if let Some(pane_id) = header.strip_prefix("HISTORY ") {
                let pane_id = pane_id.trim();
                if !pane_id.is_empty() {
                    seen_sentinel = true;
                    section = Section::History(pane_id.to_string());
                    histories.entry(pane_id.to_string()).or_default();
                    continue;
                }
            }
        }

        match &section {
            Section::None => {}
            Section::Version => version_lines.push(line),
            Section::Panes => pane_lines.push(line),
            Section::Ps => ps_lines.push(line),
            Section::Capture(pane_id) => {
                if let Some(buf) = captures.get_mut(pane_id) {
                    buf.push(line);
                }
            }
            Section::AgentMeta => agent_meta_lines.push(line),
            Section::OpenCodeDb => opencode_db_lines.push(line),
            Section::History(pane_id) => {
                if let Some(buf) = histories.get_mut(pane_id) {
                    buf.push(line);
                }
            }
        }
    }

    if !seen_sentinel {
        bail!("probe output for host '{host}' did not contain expected sentinel");
    }

    let tmux_version = version_lines
        .iter()
        .find_map(|line| TmuxVersion::parse(line));

    let has_uid_tty_cols = probe_uid.is_some();
    let (procs, children_by_ppid) = parse_process_table(&ps_lines, has_uid_tty_cols);

    let mut agent_meta_by_pane = parse_agent_meta_lines(&agent_meta_lines);
    let opencode_db_by_dir = parse_opencode_db_lines(&opencode_db_lines);

    let mut panes = Vec::new();
    for line in pane_lines {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(mut pane) = parse_pane_line(line) {
            pane.child_commands = collect_descendants(pane.pane_pid, &children_by_ppid, 4);
            if let Some(ck) = capture_unchanged.remove(&pane.pane_id) {
                if let Some(blob) = cache
                    .as_deref()
                    .and_then(|c| c.captures.get(&pane.pane_id))
                    .filter(|b| b.checksum == ck)
                {
                    pane.captured_ansi = Some(blob.content.clone());
                }
            } else if let Some(captured_lines) = captures.remove(&pane.pane_id) {
                let joined = captured_lines.join("\n");
                if let Some(c) = cache.as_deref_mut() {
                    if let Some(ck) = capture_cks.remove(&pane.pane_id) {
                        c.captures.insert(
                            pane.pane_id.clone(),
                            CachedPaneBlob {
                                checksum: ck,
                                content: joined.clone(),
                            },
                        );
                    } else {
                        c.captures.remove(&pane.pane_id);
                    }
                }
                pane.captured_ansi = Some(joined);
            }
            if let Some(ck) = history_unchanged.remove(&pane.pane_id) {
                if let Some(blob) = cache
                    .as_deref()
                    .and_then(|c| c.histories.get(&pane.pane_id))
                    .filter(|b| b.checksum == ck)
                {
                    if !blob.content.trim().is_empty() {
                        pane.history_text = Some(blob.content.clone());
                    }
                }
            } else if let Some(history_lines) = histories.remove(&pane.pane_id) {
                let joined = history_lines.join("\n");
                if let Some(c) = cache.as_deref_mut() {
                    if let Some(ck) = history_cks.remove(&pane.pane_id) {
                        c.histories.insert(
                            pane.pane_id.clone(),
                            CachedPaneBlob {
                                checksum: ck,
                                content: joined.clone(),
                            },
                        );
                    } else {
                        c.histories.remove(&pane.pane_id);
                    }
                }
                if !joined.trim().is_empty() {
                    pane.history_text = Some(joined);
                }
            } else if !pane.pane_alternate_on {
                if let Some(c) = cache.as_deref_mut() {
                    c.histories.remove(&pane.pane_id);
                }
            }
            if let Some(metas) = agent_meta_by_pane.remove(&pane.pane_id) {
                pane.agent_metadata = metas;
            }
            if let Some(db_tokens) = opencode_db_by_dir.get(pane.pane_current_path.trim()) {
                if !pane
                    .agent_metadata
                    .iter()
                    .any(|m| m.agent.eq_ignore_ascii_case("opencode"))
                {
                    pane.agent_metadata.push(AgentMetadata {
                        agent: "opencode".to_string(),
                        tokens: Some(db_tokens.clone()),
                        ..AgentMetadata::default()
                    });
                }
            }
            panes.push(pane);
        }
    }

    if let Some(c) = cache {
        let live_ids: HashSet<&str> = panes.iter().map(|p| p.pane_id.as_str()).collect();
        c.prune(&live_ids);
    }

    let unmanaged_agents =
        detect_unmanaged_agents(host, probe_uid, &procs, &panes, &children_by_ppid);

    Ok(HostProbeResult {
        host: host.to_string(),
        tmux_version,
        panes,
        unmanaged_agents,
        probed_at: Utc::now(),
    })
}

fn non_empty(field: Option<&&str>) -> Option<String> {
    field
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn parse_optional_i64(field: Option<&&str>) -> Option<i64> {
    field
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<i64>().ok())
}

fn parse_pane_line(line: &str) -> Option<RawPane> {
    let fields: Vec<&str> = line.split('\t').collect();
    if fields.len() < 11 {
        return None;
    }

    let pane_id = fields[5].trim();
    if pane_id.is_empty() {
        return None;
    }

    Some(RawPane {
        session_name: fields[0].to_string(),
        session_attached: fields[1].trim() != "0" && !fields[1].trim().is_empty(),
        window_index: fields[2].trim().parse().unwrap_or(0),
        window_name: fields[3].to_string(),
        window_bell_flag: fields[4].trim() != "0" && !fields[4].trim().is_empty(),
        pane_id: pane_id.to_string(),
        pane_index: fields[6].trim().parse().unwrap_or(0),
        pane_pid: fields[7].trim().parse().unwrap_or(0),
        pane_current_command: fields[8].to_string(),
        pane_title: fields[9].to_string(),
        pane_current_path: fields[10].to_string(),
        pane_alternate_on: fields.get(21).is_some_and(|v| v.trim() == "1"),
        pane_width: fields
            .get(22)
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(0),
        pane_height: fields
            .get(23)
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(0),
        atm_launched: fields.get(24).is_some_and(|v| v.trim() == "1"),
        custom_name: non_empty(fields.get(25)),
        pane_program_state: non_empty(fields.get(11)),
        pane_program_name: non_empty(fields.get(12)),
        pane_program_message: non_empty(fields.get(13)),
        pane_pb_state: non_empty(fields.get(14)),
        pane_last_output_time: parse_optional_i64(fields.get(15)),
        hook_state: non_empty(fields.get(16)),
        hook_agent: non_empty(fields.get(17)),
        hook_ts: parse_optional_i64(fields.get(18)),
        hook_detail: non_empty(fields.get(19)),
        hook_tokens: non_empty(fields.get(20)),
        agent_metadata: Vec::new(),
        child_commands: Vec::new(),
        captured_ansi: None,
        history_text: None,
    })
}

fn parse_agent_meta_lines(lines: &[&str]) -> HashMap<String, Vec<AgentMetadata>> {
    let mut map: HashMap<String, Vec<AgentMetadata>> = HashMap::new();
    for line in lines {
        let Some((pane_id, raw_json)) = line.split_once('\t') else {
            continue;
        };
        let pane_id = pane_id.trim();
        let raw_json = raw_json.trim();
        if pane_id.is_empty() || raw_json.is_empty() {
            continue;
        }
        if let Ok(meta) = serde_json::from_str::<AgentMetadata>(raw_json) {
            if !meta.agent.trim().is_empty() {
                map.entry(pane_id.to_string()).or_default().push(meta);
            }
        }
    }
    map
}

fn parse_opencode_db_lines(lines: &[&str]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in lines {
        let Some((dir, wire)) = line.split_once('\t') else {
            continue;
        };
        let dir = dir.trim();
        let wire = wire.trim();
        if !dir.is_empty() && !wire.is_empty() {
            map.insert(dir.to_string(), wire.to_string());
        }
    }
    map
}

#[derive(Debug, Clone)]
struct ProcessEntry {
    pid: u32,
    ppid: u32,
    uid: Option<u32>,
    tty: Option<String>,
    args: String,
}

type ChildrenByPpid = HashMap<u32, Vec<(u32, String)>>;

fn parse_process_table(
    lines: &[&str],
    expect_uid_tty: bool,
) -> (Vec<ProcessEntry>, ChildrenByPpid) {
    let mut procs = Vec::new();
    let mut children_by_ppid: ChildrenByPpid = HashMap::new();
    for line in lines {
        if let Some(entry) = parse_ps_line(line, expect_uid_tty) {
            children_by_ppid
                .entry(entry.ppid)
                .or_default()
                .push((entry.pid, entry.args.clone()));
            procs.push(entry);
        }
    }
    (procs, children_by_ppid)
}

fn parse_ps_line(line: &str, expect_uid_tty: bool) -> Option<ProcessEntry> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return None;
    }

    let pid_end = trimmed.find(char::is_whitespace)?;
    let pid: u32 = trimmed[..pid_end].parse().ok()?;

    let rest = trimmed[pid_end..].trim_start();
    let ppid_end = rest.find(char::is_whitespace)?;
    let ppid: u32 = rest[..ppid_end].parse().ok()?;

    let after_ppid = rest[ppid_end..].trim_start();
    if after_ppid.is_empty() {
        return None;
    }

    if expect_uid_tty {
        if let Some(uid_end) = after_ppid.find(char::is_whitespace) {
            if let Ok(uid) = after_ppid[..uid_end].parse::<u32>() {
                let after_uid = after_ppid[uid_end..].trim_start();
                if let Some(tty_end) = after_uid.find(char::is_whitespace) {
                    let tty = after_uid[..tty_end].trim();
                    let args = after_uid[tty_end..].trim();
                    if !tty.is_empty() && !args.is_empty() {
                        return Some(ProcessEntry {
                            pid,
                            ppid,
                            uid: Some(uid),
                            tty: Some(tty.to_string()),
                            args: args.to_string(),
                        });
                    }
                }
            }
        }
    }

    Some(ProcessEntry {
        pid,
        ppid,
        uid: None,
        tty: None,
        args: after_ppid.trim().to_string(),
    })
}

fn detect_unmanaged_agents(
    host: &str,
    probe_uid: Option<u32>,
    procs: &[ProcessEntry],
    panes: &[RawPane],
    children_by_ppid: &ChildrenByPpid,
) -> Vec<UnmanagedAgent> {
    if probe_uid.is_none() && procs.iter().all(|p| p.tty.is_none()) {
        return Vec::new();
    }

    let mut by_pid: HashMap<u32, &ProcessEntry> = HashMap::with_capacity(procs.len());
    for proc in procs {
        by_pid.insert(proc.pid, proc);
    }

    let mut tmux_pids: HashSet<u32> = HashSet::new();
    for pane in panes {
        if pane.pane_pid == 0 {
            continue;
        }
        collect_descendant_pids(pane.pane_pid, children_by_ppid, 32, &mut tmux_pids);
    }

    let mut candidates: Vec<(&ProcessEntry, crate::model::AgentKind)> = Vec::new();
    let mut candidate_pids: HashSet<u32> = HashSet::new();

    for proc in procs {
        if let Some(uid) = probe_uid {
            if proc.uid != Some(uid) {
                continue;
            }
        }

        let Some(tty) = proc.tty.as_deref() else {
            continue;
        };
        if !is_interactive_tty(tty) {
            continue;
        }

        if tmux_pids.contains(&proc.pid) || has_tmux_ancestor(proc.pid, &by_pid) {
            continue;
        }

        if is_non_interactive_agent_invocation(&proc.args) {
            continue;
        }

        if let Some(agent) = match_command_line(&proc.args) {
            candidate_pids.insert(proc.pid);
            candidates.push((proc, agent));
        }
    }

    // Deduplicate wrapper -> child agent hierarchies so each interactive session counts once.
    let mut unmanaged = Vec::new();
    for (proc, agent) in candidates {
        if has_ancestor_in_set(proc.ppid, &by_pid, &candidate_pids) {
            continue;
        }
        unmanaged.push(UnmanagedAgent {
            host: host.to_string(),
            agent,
            pid: proc.pid,
            tty: proc.tty.clone().unwrap_or_default(),
        });
    }

    unmanaged.sort_by(|a, b| {
        a.agent
            .as_str()
            .cmp(b.agent.as_str())
            .then_with(|| a.pid.cmp(&b.pid))
    });
    unmanaged
}

fn collect_descendant_pids(
    root_pid: u32,
    children_by_ppid: &ChildrenByPpid,
    max_depth: usize,
    out: &mut HashSet<u32>,
) {
    if !out.insert(root_pid) {
        return;
    }
    let mut queue = VecDeque::new();
    queue.push_back((root_pid, 0usize));
    while let Some((pid, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }
        let Some(children) = children_by_ppid.get(&pid) else {
            continue;
        };
        for (child_pid, _) in children {
            if out.insert(*child_pid) {
                queue.push_back((*child_pid, depth + 1));
            }
        }
    }
}

fn has_tmux_ancestor(pid: u32, by_pid: &HashMap<u32, &ProcessEntry>) -> bool {
    let mut visited = HashSet::new();
    let mut current = pid;
    while let Some(proc) = by_pid.get(&current) {
        if !visited.insert(current) {
            break;
        }
        if is_tmux_process(&proc.args) {
            return true;
        }
        if proc.ppid == 0 || proc.ppid == current {
            break;
        }
        current = proc.ppid;
    }
    false
}

fn has_ancestor_in_set(
    start_ppid: u32,
    by_pid: &HashMap<u32, &ProcessEntry>,
    set: &HashSet<u32>,
) -> bool {
    let mut visited = HashSet::new();
    let mut current = start_ppid;
    while current != 0 && visited.insert(current) {
        if set.contains(&current) {
            return true;
        }
        let Some(proc) = by_pid.get(&current) else {
            break;
        };
        if proc.ppid == current {
            break;
        }
        current = proc.ppid;
    }
    false
}

fn is_tmux_process(args: &str) -> bool {
    let Some(first) = args.split_whitespace().next() else {
        return false;
    };
    let base = first
        .trim_start_matches('-')
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first)
        .to_ascii_lowercase();
    base == "tmux" || base.starts_with("tmux:")
}

fn is_interactive_tty(tty: &str) -> bool {
    let trimmed = tty.trim();
    !trimmed.is_empty() && !matches!(trimmed, "?" | "??" | "-")
}

fn is_non_interactive_agent_invocation(args: &str) -> bool {
    let lower = args.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    for tok in &tokens {
        if matches!(
            *tok,
            "--version"
                | "-v"
                | "--help"
                | "-h"
                | "--print"
                | "-p"
                | "mcp"
                | "serve"
                | "daemon"
                | "worker"
                | "install-hooks"
                | "uninstall-hooks"
        ) {
            return true;
        }
        if tok.contains("langserver") || tok.contains("language-server") {
            return true;
        }
    }
    // Skip `codex exec ...` one-shot non-interactive invocations.
    tokens.len() >= 2 && tokens[1] == "exec"
}

fn collect_descendants(
    root_pid: u32,
    children_by_ppid: &HashMap<u32, Vec<(u32, String)>>,
    max_depth: usize,
) -> Vec<String> {
    if root_pid == 0 {
        return Vec::new();
    }

    let mut commands = Vec::new();
    let mut visited = HashSet::new();
    visited.insert(root_pid);

    let mut queue = VecDeque::new();
    queue.push_back((root_pid, 0usize));

    while let Some((pid, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }
        let Some(children) = children_by_ppid.get(&pid) else {
            continue;
        };
        for (child_pid, args) in children {
            if visited.insert(*child_pid) {
                commands.push(args.clone());
                queue.push_back((*child_pid, depth + 1));
            }
        }
    }

    commands
}
