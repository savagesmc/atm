def _load_claude_sessions(home):
    by_pane = {}
    by_pid = {}
    sdir = os.path.join(home, ".claude", "sessions")
    if not os.path.isdir(sdir):
        return by_pane, by_pid
    for path in glob.glob(os.path.join(sdir, "*.json")):
        try:
            if os.path.getsize(path) > 65536:
                continue
            with open(path, "r", encoding="utf-8", errors="ignore") as f:
                data = json.load(f)
            if not isinstance(data, dict):
                continue
            updated = int(data.get("updatedAt") or data.get("startedAt") or 0)
            tmux_str = str(data.get("tmux") or "")
            m = re.search(r"%\d+", tmux_str)
            if m:
                pid_key = m.group(0)
                prev = by_pane.get(pid_key)
                if prev is None or updated > prev[0]:
                    by_pane[pid_key] = (updated, data)
            proc_pid = data.get("pid")
            if isinstance(proc_pid, int) and proc_pid > 0:
                prev = by_pid.get(proc_pid)
                if prev is None or updated > prev[0]:
                    by_pid[proc_pid] = (updated, data)
        except Exception:
            continue
    return {k: v[1] for k, v in by_pane.items()}, {k: v[1] for k, v in by_pid.items()}


def _claude_jsonl_path(home, cwd, ses_id):
    cands = []
    for d in dict.fromkeys([cwd, os.path.realpath(cwd) if cwd else ""]):
        if not d:
            continue
        enc = re.sub(r"[^A-Za-z0-9-]", "-", d)
        pdir = os.path.join(home, ".claude", "projects", enc)
        if not os.path.isdir(pdir):
            continue
        if ses_id:
            exact = os.path.join(pdir, ses_id + ".jsonl")
            if os.path.isfile(exact):
                return exact
        cands.extend(glob.glob(os.path.join(pdir, "*.jsonl")))
    cands = [p for p in dict.fromkeys(cands) if os.path.isfile(p)]
    if not cands:
        return None
    return max(cands, key=os.path.getmtime)


def _read_claude_usage(path):
    with open(path, "rb") as f:
        f.seek(0, 2)
        sz = f.tell()
        off = max(0, sz - 4 * 1048576)
        f.seek(off)
        lines = f.read().decode("utf-8", "ignore").splitlines()
        if off > 0 and lines:
            lines = lines[1:]

    by_msg = {}
    anon = []
    last_model = None
    last_ctx = 0
    for ln in lines:
        if '"usage"' not in ln:
            continue
        try:
            o = json.loads(ln)
        except Exception:
            continue
        m = o.get("message")
        if not isinstance(m, dict):
            continue
        u = m.get("usage")
        if not isinstance(u, dict):
            continue
        if isinstance(m.get("model"), str) and m["model"]:
            last_model = m["model"]
        inp = int(u.get("input_tokens") or 0)
        cc = int(u.get("cache_creation_input_tokens") or 0)
        cr = int(u.get("cache_read_input_tokens") or 0)
        out = int(u.get("output_tokens") or 0)
        ctx = inp + cc + cr
        if ctx > 0:
            last_ctx = ctx
        mid = m.get("id")
        rec = (inp + cc, out, cr)
        if isinstance(mid, str) and mid:
            by_msg[mid] = rec
        else:
            anon.append(rec)

    tot_in = 0
    tot_out = 0
    tot_cache = 0
    for i, o2, cr in list(by_msg.values()) + anon:
        tot_in += i
        tot_out += o2
        tot_cache += cr

    return last_ctx, tot_in, tot_out, tot_cache, last_model


def collect_claude_meta(panes, env):
    home = env["home"]
    claude_root = os.path.join(home, ".claude")
    if not os.path.isdir(claude_root):
        return []

    by_pane, by_pid = _load_claude_sessions(home)
    results = []
    cache_by_path = {}

    for p in panes:
        pid = p["pane_id"]
        sdata = by_pane.get(pid)
        if sdata is None:
            for proc_pid in p["pids"]:
                if proc_pid in by_pid:
                    sdata = by_pid[proc_pid]
                    break

        joined = " ".join(p["all_cmds"]).lower()
        is_claude = (
            sdata is not None
            or "claude" in joined
            or "✳" in p["title"]
            or bool(re.fullmatch(r"\d+\.\d+\.\d+", p["cmd"]))
        )
        if not is_claude:
            continue

        ses_id = (
            (sdata.get("sessionId") if isinstance(sdata, dict) else None)
            or extract_session_arg(p["all_cmds"])
        )
        cwd = (sdata.get("cwd") if isinstance(sdata, dict) else None) or p["cwd"]
        jpath = _claude_jsonl_path(home, cwd, ses_id)
        if not jpath:
            continue

        if jpath not in cache_by_path:
            try:
                cache_by_path[jpath] = _read_claude_usage(jpath)
            except Exception:
                cache_by_path[jpath] = None
        parsed = cache_by_path[jpath]
        if not parsed:
            continue

        ctx, tot_in, tot_out, tot_cache, model = parsed
        tok_wire = format_tokens(ctx=ctx, inp=tot_in, out=tot_out, cache=tot_cache)
        meta = {
            "agent": "claude",
            "session_id": ses_id or os.path.splitext(os.path.basename(jpath))[0],
        }
        if tok_wire:
            meta["tokens"] = tok_wire
        if model:
            meta["model"] = model
        if isinstance(sdata, dict):
            if isinstance(sdata.get("status"), str) and sdata["status"]:
                meta["session_status"] = sdata["status"]
            if isinstance(sdata.get("name"), str) and sdata["name"]:
                meta["title"] = sdata["name"]
        if tok_wire or model:
            results.append((pid, meta))

    return results


META_COLLECTORS.append(collect_claude_meta)
