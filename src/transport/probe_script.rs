use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
use chrono::Utc;

use crate::detector::identify::match_command_line;
use crate::model::{HostProbeResult, RawPane, TmuxVersion, UnmanagedAgent};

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

    let deep_history_limit = if opts.deep_capture_lines == 0 {
        2000u32
    } else {
        opts.deep_capture_lines.clamp(200, 4000)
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
FMT="#{{session_name}}${{TAB}}#{{session_attached}}${{TAB}}#{{window_index}}${{TAB}}#{{window_name}}${{TAB}}#{{window_bell_flag}}${{TAB}}#{{pane_id}}${{TAB}}#{{pane_index}}${{TAB}}#{{pane_pid}}${{TAB}}#{{pane_current_command}}${{TAB}}#{{pane_title}}${{TAB}}#{{pane_current_path}}${{TAB}}#{{pane_program_state}}${{TAB}}#{{pane_program_name}}${{TAB}}#{{pane_program_message}}${{TAB}}#{{pane_pb_state}}${{TAB}}#{{pane_last_output_time}}${{TAB}}#{{@atm_state}}${{TAB}}#{{@atm_agent}}${{TAB}}#{{@atm_ts}}${{TAB}}#{{@atm_detail}}${{TAB}}#{{@atm_tokens}}${{TAB}}#{{alternate_on}}"
PANES_OUT=$(run_tmux list-panes -a -F "$FMT" 2>/dev/null || true)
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
  DEEP_ALT_ROW=""
  if [ -n "$DEEP_PANE_ID" ]; then
    DEEP_ALT_ROW=$(printf '%s\n' "$PANES_OUT" | awk -F '\t' -v target="$DEEP_PANE_ID" '$6 == target && $22 == "1" {{ print; exit }}')
  fi
  printf '%s\n' "$PANE_IDS" | while IFS= read -r PANE_ID; do
    [ -n "$PANE_ID" ] || continue
    printf '%s CAPTURE %s\n' "$S" "$PANE_ID"
    if [ -n "$DEEP_PANE_ID" ] && [ "$PANE_ID" = "$DEEP_PANE_ID" ]; then
      if [ -n "$DEEP_ALT_ROW" ]; then
        run_tmux capture-pane -e -p -J -t "$PANE_ID" -S 0 2>/dev/null || true
      else
        run_tmux capture-pane -e -p -J -t "$PANE_ID" -S "$DEEP_START" 2>/dev/null || true
      fi
    else
      run_tmux capture-pane -e -p -J -t "$PANE_ID" -S -120 2>/dev/null || true
    fi
  done
  OC_DIR="${{XDG_DATA_HOME:-$HOME/.local/share}}/opencode"
  if [ -d "$OC_DIR" ] && command -v python3 >/dev/null 2>&1; then
    printf '%s OPENCODE_DB\n' "$S"
    printf '%s\n' "$PANES_OUT" | python3 -c '# __ATM_PROBE__
import glob,json,os,sqlite3,sys,urllib.parse
try:
 oc_dir=sys.argv[1]
 dbs=sorted(glob.glob(os.path.join(oc_dir,"opencode*.db")))
 if not dbs: sys.exit(0)
 raw_dirs=[]
 seen=set()
 alias_map={{}}
 for ln in sys.stdin:
  cols=ln.rstrip("\r\n").split("\t")
  if len(cols)>10:
   d=cols[10].strip()
   if d and d not in seen:
    seen.add(d); raw_dirs.append(d)
    alias_map[d]=d
    rp=os.path.realpath(d)
    if rp and rp not in alias_map:
     alias_map[rp]=d
 if not raw_dirs: sys.exit(0)
 query_dirs=list(alias_map.keys())
 ph=",".join("?" for _ in query_dirs)
 best={{}}
 for db in dbs:
  if not os.path.isfile(db): continue
  try:
   uri="file:"+urllib.parse.quote(db,safe="/:")+"?mode=ro"
   con=sqlite3.connect(uri,uri=True,timeout=0.25)
   con.execute("PRAGMA query_only = ON")
   con.execute("PRAGMA busy_timeout = 250")
   cols={{r[1] for r in con.execute("PRAGMA table_info(session)")}}
   if "directory" not in cols or "id" not in cols:
    con.close(); continue
   has_tok="tokens_input" in cols and "tokens_output" in cols
   if has_tok:
    q=f"SELECT id,directory,time_updated,tokens_input,tokens_output,tokens_cache_read FROM session WHERE parent_id IS NULL AND directory IN ({{ph}}) ORDER BY time_updated DESC"
   else:
    q=f"SELECT id,directory,time_updated,0,0,0 FROM session WHERE parent_id IS NULL AND directory IN ({{ph}}) ORDER BY time_updated DESC"
   for row in con.execute(q,query_dirs):
    sid,d,tu,ti,to,tc=row
    orig=alias_map.get(d,d)
    tu=int(tu or 0)
    prev=best.get(orig)
    if prev is None or tu>prev[0]:
     best[orig]=(tu,db,has_tok,sid,int(ti or 0),int(to or 0),int(tc or 0))
   con.close()
  except Exception:
   continue
 by_db={{}}
 for orig,info in best.items():
  by_db.setdefault(info[1],[]).append((orig,info))
 for db,entries in by_db.items():
  try:
   uri="file:"+urllib.parse.quote(db,safe="/:")+"?mode=ro"
   con=sqlite3.connect(uri,uri=True,timeout=0.25)
   con.execute("PRAGMA query_only = ON")
   con.execute("PRAGMA busy_timeout = 250")
   for orig,(_,_,has_tok,sid,ti,to,tc) in entries:
    ctx=0
    if not has_tok:
     for (raw,) in con.execute("SELECT data FROM message WHERE session_id=? ORDER BY time_created DESC",(sid,)):
      try: o=json.loads(raw)
      except Exception: continue
      t=o.get("tokens")
      if isinstance(t,dict):
       i=int(t.get("input") or 0); o2=int(t.get("output") or 0)
       r=int(t.get("reasoning") or 0)
       c=t.get("cache") if isinstance(t.get("cache"),dict) else {{}}
       cr=int(c.get("read") or 0); cw=int(c.get("write") or 0)
       ti+=i; to+=o2; tc+=cr
       if ctx==0:
        tot=int(t.get("total") or 0)
        ctx=tot if tot>0 else (i+o2+r+cr+cw)
    else:
     for (raw,) in con.execute("SELECT data FROM message WHERE session_id=? ORDER BY time_created DESC LIMIT 10",(sid,)):
      try: o=json.loads(raw)
      except Exception: continue
      t=o.get("tokens")
      if isinstance(t,dict):
       tot=int(t.get("total") or 0)
       if tot==0:
        c=t.get("cache") if isinstance(t.get("cache"),dict) else {{}}
        tot=int(t.get("input") or 0)+int(t.get("output") or 0)+int(t.get("reasoning") or 0)+int(c.get("read") or 0)+int(c.get("write") or 0)
       if tot>0:
        ctx=tot; break
    parts=[]
    if ctx>0: parts.append(f"ctx={{ctx}}")
    if ti>0: parts.append(f"in={{ti}}")
    if to>0: parts.append(f"out={{to}}")
    if tc>0: parts.append(f"cache={{tc}}")
    if parts:
     print(orig+"\t"+" ".join(parts))
   con.close()
  except Exception:
   continue
except Exception:
 pass' "$OC_DIR" 2>/dev/null || true
  fi
  if [ -n "$DEEP_ALT_ROW" ] && command -v python3 >/dev/null 2>&1; then
    printf '%s HISTORY %s\n' "$S" "$DEEP_PANE_ID"
    printf '%s\n' "$PS_OUT" | python3 -c '# __ATM_PROBE__
import glob,json,os,re,sqlite3,sys,urllib.parse
try:
 row_str,home,xdg_data,max_lines_s=sys.argv[1],sys.argv[2],sys.argv[3],sys.argv[4]
 max_lines=int(max_lines_s)
 cols=row_str.split("\t")
 if len(cols)<11: sys.exit(0)
 pane_pid=int(cols[7] or 0); cmd=(cols[8] or "").strip(); title=(cols[9] or "").strip(); cwd=(cols[10] or "").strip()
 children={{}}
 by_pid={{}}
 for ln in sys.stdin:
  s=ln.lstrip()
  if not s: continue
  p=s.split(None,4)
  if len(p)<3: continue
  try: pid=int(p[0]); ppid=int(p[1])
  except Exception: continue
  if len(p)>=5 and p[2].isdigit(): args=p[4]
  else: args=s.split(None,2)[2]
  by_pid[pid]=args
  children.setdefault(ppid,[]).append((pid,args))
 desc=[]
 q=[pane_pid]; seen={{pane_pid}}
 while q and len(desc)<64:
  cur=q.pop(0)
  for cp,ca in children.get(cur,[]):
   if cp not in seen:
    seen.add(cp); desc.append(ca); q.append(cp)
 all_cmds=[cmd,by_pid.get(pane_pid,"")]+desc
 joined=" ".join(all_cmds).lower()
 agent=None
 if "opencode" in joined: agent="opencode"
 elif re.search(r"(^|[\s/])pi(\s|$)|pi-coding-agent",joined): agent="pi"
 elif "claude" in joined or ("✳" in title) or re.fullmatch(r"\d+\.\d+\.\d+",cmd): agent="claude"
 if not agent or not cwd: sys.exit(0)
 ses_id=None
 for c in all_cmds:
  m=re.search(r"(?:--session|-s)\s+([A-Za-z0-9._-]+)",c)
  if m: ses_id=m.group(1); break
 def clean(s):
  return re.sub(r"[\x00-\x08\x0b-\x1f\x7f]","",s)
 def fmt_tool(name,arg=""):
  arg=re.sub(r"\s+"," ",str(arg or "")).strip()
  if len(arg)>70: arg=arg[:67]+"..."
  return f"  ● {{name}}({{arg}})" if arg else f"  ● {{name}}"
 out_lines=[]
 def push_user(text,dst=out_lines):
  text=clean(text).strip()
  if not text: return
  ls=text.splitlines()
  if dst and dst[-1]!="": dst.append("")
  dst.append("❯ "+ls[0])
  for l in ls[1:]: dst.append("  "+l)
 def push_assistant(text,dst=out_lines):
  text=clean(text).strip()
  if not text: return
  if dst and dst[-1]!="": dst.append("")
  dst.extend(text.splitlines())
 def push_tool(line,dst=out_lines):
  dst.append(clean(line))
 def read_jsonl_tail(path,handler):
  chunks=[]; total=0
  with open(path,"rb") as f:
   f.seek(0,2); pos=f.tell()
   limit=max(0,pos-16*1048576); rem=b""
   while pos>limit and total<max_lines:
    step=min(1048576,pos-limit); pos-=step
    f.seek(pos); buf=f.read(step)+rem
    parts=buf.split(b"\n")
    if pos>0: rem=parts[0]; raw_lines=parts[1:]
    else: rem=b""; raw_lines=parts
    cur=[]
    for bln in raw_lines:
     if not bln.strip(): continue
     try: o=json.loads(bln.decode("utf-8","ignore"))
     except Exception: continue
     handler(o,cur)
    if cur: chunks.append(cur); total+=len(cur)
  for cur in reversed(chunks):
   if out_lines and out_lines[-1]!="" and cur and cur[0]!="": out_lines.append("")
   out_lines.extend(cur)
 if agent=="opencode":
  oc_dir=os.path.join(xdg_data or os.path.join(home,".local","share"),"opencode")
  dbs=sorted(glob.glob(os.path.join(oc_dir,"opencode*.db")))
  dirs={{cwd}}
  rp=os.path.realpath(cwd)
  if rp: dirs.add(rp)
  best=None
  best_exact=False
  for db in dbs:
   if not os.path.isfile(db): continue
   try:
    uri="file:"+urllib.parse.quote(db,safe="/:")+"?mode=ro"
    con=sqlite3.connect(uri,uri=True,timeout=0.25)
    con.execute("PRAGMA query_only = ON"); con.execute("PRAGMA busy_timeout = 250")
    if ses_id:
     row=con.execute("SELECT id,time_updated FROM session WHERE id=? LIMIT 1",(ses_id,)).fetchone()
     if row:
      tu=int(row[1] or 0)
      if not best_exact or best is None or tu>best[0]:
       best=(tu,db,row[0]); best_exact=True
    if not best_exact:
     ph=",".join("?" for _ in dirs)
     row=con.execute(f"SELECT id,time_updated FROM session WHERE parent_id IS NULL AND directory IN ({{ph}}) ORDER BY time_updated DESC LIMIT 1",list(dirs)).fetchone()
     if row:
      tu=int(row[1] or 0)
      if best is None or tu>best[0]: best=(tu,db,row[0])
    con.close()
   except Exception: continue
  if best:
   _,db,sid=best
   uri="file:"+urllib.parse.quote(db,safe="/:")+"?mode=ro"
   con=sqlite3.connect(uri,uri=True,timeout=0.25)
   con.execute("PRAGMA query_only = ON"); con.execute("PRAGMA busy_timeout = 250")
   msgs=list(con.execute("SELECT id,data FROM message WHERE session_id=? ORDER BY time_created DESC LIMIT 80",(sid,)))
   msgs.reverse()
   for mid,mraw in msgs:
    try: mo=json.loads(mraw)
    except Exception: continue
    role=mo.get("role")
    for (praw,) in con.execute("SELECT data FROM part WHERE message_id=? ORDER BY id ASC",(mid,)):
     try: po=json.loads(praw)
     except Exception: continue
     pt=po.get("type")
     if pt=="text":
      txt=po.get("text") or ""
      if role=="user": push_user(txt)
      elif role=="assistant": push_assistant(txt)
     elif pt=="tool" and role=="assistant":
      st=po.get("state") if isinstance(po.get("state"),dict) else {{}}
      push_tool(fmt_tool(po.get("tool") or "tool",st.get("title") or ""))
   con.close()
 elif agent=="claude":
  cands=[]
  for d in dict.fromkeys([cwd,os.path.realpath(cwd)]):
   if not d: continue
   enc=re.sub(r"[^A-Za-z0-9-]","-",d)
   pdir=os.path.join(home,".claude","projects",enc)
   if os.path.isdir(pdir):
    if ses_id:
     p=os.path.join(pdir,ses_id+".jsonl")
     if os.path.isfile(p): cands.append(p)
    cands.extend(glob.glob(os.path.join(pdir,"*.jsonl")))
  cands=[p for p in dict.fromkeys(cands) if os.path.isfile(p)]
  if cands:
   target=cands[0] if (ses_id and os.path.basename(cands[0]).startswith(ses_id)) else max(cands,key=os.path.getmtime)
   def handle_claude(o,dst):
    t=o.get("type"); m=o.get("message")
    if t not in ("user","assistant") or not isinstance(m,dict): return
    content=m.get("content")
    if t=="user":
     if isinstance(content,str):
      if not content.lstrip().startswith("<local-command"): push_user(content,dst)
     elif isinstance(content,list):
      parts=[b.get("text","") for b in content if isinstance(b,dict) and b.get("type")=="text"]
      txt="\n".join(x for x in parts if x).strip()
      if txt and not txt.lstrip().startswith("<local-command"): push_user(txt,dst)
    else:
     if isinstance(content,str): push_assistant(content,dst)
     elif isinstance(content,list):
      for b in content:
       if not isinstance(b,dict): continue
       bt=b.get("type")
       if bt=="text": push_assistant(b.get("text") or "",dst)
       elif bt=="tool_use":
        inp=b.get("input") if isinstance(b.get("input"),dict) else {{}}
        arg=inp.get("file_path") or inp.get("path") or inp.get("command") or inp.get("pattern") or ""
        push_tool(fmt_tool(b.get("name") or "tool",arg),dst)
   read_jsonl_tail(target,handle_claude)
 elif agent=="pi":
  cands=[]
  for d in dict.fromkeys([cwd,os.path.realpath(cwd)]):
   if not d: continue
   enc="--"+d.lstrip("/").replace("/","-")+"--"
   pdir=os.path.join(home,".pi","agent","sessions",enc)
   if os.path.isdir(pdir):
    if ses_id:
     cands.extend(glob.glob(os.path.join(pdir,f"*{{ses_id}}*.jsonl")))
    cands.extend(glob.glob(os.path.join(pdir,"*.jsonl")))
  cands=[p for p in dict.fromkeys(cands) if os.path.isfile(p)]
  if cands:
   target=cands[0] if (ses_id and ses_id in os.path.basename(cands[0])) else max(cands,key=os.path.getmtime)
   def handle_pi(o,dst):
    if o.get("type")!="message": return
    m=o.get("message")
    if not isinstance(m,dict): return
    role=m.get("role"); content=m.get("content")
    if role=="user":
     if isinstance(content,str): push_user(content,dst)
     elif isinstance(content,list):
      parts=[b.get("text","") for b in content if isinstance(b,dict) and b.get("type")=="text"]
      push_user("\n".join(x for x in parts if x),dst)
    elif role=="assistant":
     if isinstance(content,str): push_assistant(content,dst)
     elif isinstance(content,list):
      for b in content:
       if not isinstance(b,dict): continue
       bt=b.get("type")
       if bt=="text": push_assistant(b.get("text") or "",dst)
       elif bt in ("toolCall","tool_use"):
        args=b.get("arguments") or b.get("input") or {{}}
        arg=""
        if isinstance(args,dict):
         arg=args.get("path") or args.get("file_path") or args.get("command") or args.get("query") or ""
        push_tool(fmt_tool(b.get("name") or "tool",arg),dst)
   read_jsonl_tail(target,handle_pi)
 if len(out_lines)>max_lines:
  out_lines=out_lines[-max_lines:]
 payload="\n".join(out_lines)
 if len(payload.encode("utf-8","ignore"))>120000:
  kept=[]; total=0
  for l in reversed(out_lines):
   nb=len(l.encode("utf-8","ignore"))+1
   if total+nb>120000: break
   kept.append(l); total+=nb
  kept.reverse(); payload="\n".join(kept)
 if payload.strip():
  print(payload)
except Exception:
 pass' "$DEEP_ALT_ROW" "$HOME" "${{XDG_DATA_HOME:-}}" "{deep_history_limit}" 2>/dev/null || true
  fi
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
    OpenCodeDb,
    History(String),
}

pub fn parse_probe_output(host: &str, sentinel: &str, stdout: &str) -> Result<HostProbeResult> {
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
    let mut opencode_db_lines: Vec<&str> = Vec::new();
    let mut captures: HashMap<String, Vec<&str>> = HashMap::new();
    let mut histories: HashMap<String, Vec<&str>> = HashMap::new();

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
            if let Some(pane_id) = header.strip_prefix("CAPTURE ") {
                let pane_id = pane_id.trim();
                if !pane_id.is_empty() {
                    seen_sentinel = true;
                    section = Section::Capture(pane_id.to_string());
                    captures.entry(pane_id.to_string()).or_default();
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

    let opencode_db_by_dir = parse_opencode_db_lines(&opencode_db_lines);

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
            if let Some(history_lines) = histories.remove(&pane.pane_id) {
                let joined = history_lines.join("\n");
                if !joined.trim().is_empty() {
                    pane.history_text = Some(joined);
                }
            }
            if let Some(db_tokens) = opencode_db_by_dir.get(pane.pane_current_path.trim()) {
                pane.opencode_db_tokens = Some(db_tokens.clone());
            }
            panes.push(pane);
        }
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
        opencode_db_tokens: None,
        child_commands: Vec::new(),
        captured_ansi: None,
        history_text: None,
    })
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
