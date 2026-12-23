# __ATM_PROBE__
import glob, json, os, re, sqlite3, sys, urllib.parse

META_COLLECTORS = []


def open_ro_sqlite(path):
    uri = "file:" + urllib.parse.quote(path, safe="/:") + "?mode=ro"
    con = sqlite3.connect(uri, uri=True, timeout=0.25)
    con.execute("PRAGMA query_only = ON")
    con.execute("PRAGMA busy_timeout = 250")
    return con


def format_tokens(ctx=0, inp=0, out=0, cache=0, limit=0):
    parts = []
    if ctx > 0:
        parts.append(f"ctx={ctx}")
    if limit > 0:
        parts.append(f"limit={limit}")
    if inp > 0:
        parts.append(f"in={inp}")
    if out > 0:
        parts.append(f"out={out}")
    if cache > 0:
        parts.append(f"cache={cache}")
    return " ".join(parts) if parts else None


def extract_session_arg(all_cmds):
    for c in all_cmds:
        m = re.search(r"(?:--session|-s)\s+([A-Za-z0-9._-]+)", c)
        if m:
            return m.group(1)
    return None


def parse_inputs():
    home = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~")
    xdg_data = sys.argv[2] if len(sys.argv) > 2 else ""
    raw = sys.stdin.read()
    panes_blob, _, ps_blob = raw.partition("\n---ATM_META_SPLIT---\n")

    children = {}
    by_pid = {}
    for ln in ps_blob.splitlines():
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

    panes = []
    for ln in panes_blob.splitlines():
        cols = ln.rstrip("\r\n").split("\t")
        if len(cols) < 11:
            continue
        pane_id = cols[5].strip()
        if not pane_id:
            continue
        try:
            pane_pid = int(cols[7] or 0)
        except Exception:
            pane_pid = 0
        cmd = (cols[8] or "").strip()
        title = (cols[9] or "").strip()
        cwd = (cols[10] or "").strip()
        desc_cmds = []
        pids = {pane_pid} if pane_pid > 0 else set()
        q = [pane_pid] if pane_pid > 0 else []
        while q and len(desc_cmds) < 64:
            cur = q.pop(0)
            for cp, ca in children.get(cur, []):
                if cp not in pids:
                    pids.add(cp)
                    desc_cmds.append(ca)
                    q.append(cp)
        all_cmds = [cmd]
        own = by_pid.get(pane_pid, "")
        if own:
            all_cmds.append(own)
        all_cmds.extend(desc_cmds)
        panes.append({
            "pane_id": pane_id,
            "pane_pid": pane_pid,
            "cmd": cmd,
            "title": title,
            "cwd": cwd,
            "all_cmds": all_cmds,
            "pids": pids,
        })

    return panes, {"home": home, "xdg_data": xdg_data}
