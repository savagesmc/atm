use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
use chrono::Utc;

use crate::model::{HostProbeResult, RawPane, TmuxVersion};

static SENTINEL_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default)]
pub struct ProbeOptions<'a> {
    pub tmux_bin: Option<&'a str>,
    pub tmux_socket: Option<&'a str>,
    pub known_pane_ids: &'a [String],
    pub deep_capture_pane: Option<&'a str>,
    pub deep_capture_lines: u32,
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

    let deep_start_arg = if opts.deep_capture_lines == 0 {
        "-".to_string()
    } else {
        format!("-{}", opts.deep_capture_lines)
    };

    let quoted_sentinel = shell_quote(sentinel);
    let quoted_known = shell_quote(&known_joined);
    let quoted_deep_pane = shell_quote(deep_pane.unwrap_or(""));
    let quoted_deep_start = shell_quote(&deep_start_arg);

    format!(
        r##"S={quoted_sentinel}
run_tmux() {{
  {quoted_bin}{socket_clause} "$@"
}}
printf '%s VERSION\n' "$S"
run_tmux -V 2>/dev/null || true
TAB=$(printf '\t')
FMT="#{{session_name}}${{TAB}}#{{session_attached}}${{TAB}}#{{window_index}}${{TAB}}#{{window_name}}${{TAB}}#{{window_bell_flag}}${{TAB}}#{{pane_id}}${{TAB}}#{{pane_index}}${{TAB}}#{{pane_pid}}${{TAB}}#{{pane_current_command}}${{TAB}}#{{pane_title}}${{TAB}}#{{pane_current_path}}${{TAB}}#{{pane_program_state}}${{TAB}}#{{pane_program_name}}${{TAB}}#{{pane_program_message}}${{TAB}}#{{pane_pb_state}}${{TAB}}#{{pane_last_output_time}}${{TAB}}#{{@atm_state}}${{TAB}}#{{@atm_agent}}${{TAB}}#{{@atm_ts}}${{TAB}}#{{@atm_detail}}${{TAB}}#{{@atm_tokens}}"
PANES_OUT=$(run_tmux list-panes -a -F "$FMT" 2>/dev/null || true)
printf '%s PANES\n' "$S"
if [ -n "$PANES_OUT" ]; then
  printf '%s\n' "$PANES_OUT"
fi
printf '%s PS\n' "$S"
ps -A -o pid=,ppid=,args= 2>/dev/null || ps -eo pid=,ppid=,args= 2>/dev/null || true
if [ -n "$PANES_OUT" ]; then
  KNOWN_PANES={quoted_known}
  DEEP_PANE_ID={quoted_deep_pane}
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
  printf '%s\n' "$PANE_IDS" | while IFS= read -r PANE_ID; do
    [ -n "$PANE_ID" ] || continue
    printf '%s CAPTURE %s\n' "$S" "$PANE_ID"
    if [ -n "$DEEP_PANE_ID" ] && [ "$PANE_ID" = "$DEEP_PANE_ID" ]; then
      run_tmux capture-pane -e -p -J -t "$PANE_ID" -S "$DEEP_START" 2>/dev/null || true
    else
      run_tmux capture-pane -e -p -J -t "$PANE_ID" -S -120 2>/dev/null || true
    fi
  done
fi
printf '%s END\n' "$S"
"##
    )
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
}

pub fn parse_probe_output(host: &str, sentinel: &str, stdout: &str) -> Result<HostProbeResult> {
    if sentinel.is_empty() {
        bail!("probe sentinel must not be empty");
    }

    let prefix = format!("{sentinel} ");
    let mut section = Section::None;
    let mut seen_sentinel = false;

    let mut version_lines: Vec<&str> = Vec::new();
    let mut pane_lines: Vec<&str> = Vec::new();
    let mut ps_lines: Vec<&str> = Vec::new();
    let mut captures: HashMap<String, Vec<&str>> = HashMap::new();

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
            if header == "PS" {
                seen_sentinel = true;
                section = Section::Ps;
                continue;
            }
            if header == "END" {
                seen_sentinel = true;
                section = Section::None;
                continue;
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
        }
    }

    if !seen_sentinel {
        bail!("probe output for host '{host}' did not contain expected sentinel");
    }

    let tmux_version = version_lines
        .iter()
        .find_map(|line| TmuxVersion::parse(line));

    let children_by_ppid = parse_process_table(&ps_lines);

    let mut panes = Vec::new();
    for line in pane_lines {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(mut pane) = parse_pane_line(line) {
            pane.child_commands = collect_descendants(pane.pane_pid, &children_by_ppid, 4);
            if let Some(captured_lines) = captures.remove(&pane.pane_id) {
                pane.captured_ansi = Some(captured_lines.join("\n"));
            }
            panes.push(pane);
        }
    }

    Ok(HostProbeResult {
        host: host.to_string(),
        tmux_version,
        panes,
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
        child_commands: Vec::new(),
        captured_ansi: None,
    })
}

fn parse_process_table(lines: &[&str]) -> HashMap<u32, Vec<(u32, String)>> {
    let mut children_by_ppid: HashMap<u32, Vec<(u32, String)>> = HashMap::new();
    for line in lines {
        if let Some((pid, ppid, args)) = parse_ps_line(line) {
            children_by_ppid.entry(ppid).or_default().push((pid, args));
        }
    }
    children_by_ppid
}

fn parse_ps_line(line: &str) -> Option<(u32, u32, String)> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return None;
    }

    let pid_end = trimmed.find(char::is_whitespace)?;
    let pid: u32 = trimmed[..pid_end].parse().ok()?;

    let rest = trimmed[pid_end..].trim_start();
    let ppid_end = rest.find(char::is_whitespace)?;
    let ppid: u32 = rest[..ppid_end].parse().ok()?;

    let args = rest[ppid_end..].trim();
    if args.is_empty() {
        return None;
    }

    Some((pid, ppid, args.to_string()))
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
