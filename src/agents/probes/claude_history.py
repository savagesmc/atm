def _find_claude_session_id_for_pane(home, pane_id, pids):
    sdir = os.path.join(home, ".claude", "sessions")
    if not os.path.isdir(sdir):
        return None, None
    best = None
    for path in glob.glob(os.path.join(sdir, "*.json")):
        try:
            if os.path.getsize(path) > 65536:
                continue
            with open(path, "r", encoding="utf-8", errors="ignore") as f:
                data = json.load(f)
            if not isinstance(data, dict):
                continue
            tmux_str = str(data.get("tmux") or "")
            m = re.search(r"%\d+", tmux_str)
            matched = (m and m.group(0) == pane_id) or (data.get("pid") in pids)
            if not matched:
                continue
            updated = int(data.get("updatedAt") or data.get("startedAt") or 0)
            if best is None or updated > best[0]:
                best = (updated, data.get("sessionId"), data.get("cwd"))
        except Exception:
            continue
    return (best[1], best[2]) if best else (None, None)


def extract_claude_history(pane, ses_id, env, max_lines, out_lines):
    home = env["home"]
    exact_sid, exact_cwd = _find_claude_session_id_for_pane(
        home, pane["pane_id"], pane["pids"]
    )
    eff_sid = exact_sid or ses_id
    eff_cwd = exact_cwd or pane["cwd"]

    cands = []
    for d in dict.fromkeys([eff_cwd, os.path.realpath(eff_cwd) if eff_cwd else ""]):
        if not d:
            continue
        enc = re.sub(r"[^A-Za-z0-9-]", "-", d)
        pdir = os.path.join(home, ".claude", "projects", enc)
        if os.path.isdir(pdir):
            if eff_sid:
                p = os.path.join(pdir, eff_sid + ".jsonl")
                if os.path.isfile(p):
                    cands.append(p)
            cands.extend(glob.glob(os.path.join(pdir, "*.jsonl")))
    cands = [p for p in dict.fromkeys(cands) if os.path.isfile(p)]
    if not cands:
        return

    target = (
        cands[0]
        if (eff_sid and os.path.basename(cands[0]).startswith(eff_sid))
        else max(cands, key=os.path.getmtime)
    )

    def handle_claude(o, dst):
        t = o.get("type")
        m = o.get("message")
        if t not in ("user", "assistant") or not isinstance(m, dict):
            return
        content = m.get("content")
        if t == "user":
            if isinstance(content, str):
                if not content.lstrip().startswith("<local-command"):
                    push_user(content, dst)
            elif isinstance(content, list):
                parts = [
                    b.get("text", "")
                    for b in content
                    if isinstance(b, dict) and b.get("type") == "text"
                ]
                txt = "\n".join(x for x in parts if x).strip()
                if txt and not txt.lstrip().startswith("<local-command"):
                    push_user(txt, dst)
        else:
            if isinstance(content, str):
                push_assistant(content, dst)
            elif isinstance(content, list):
                for b in content:
                    if not isinstance(b, dict):
                        continue
                    bt = b.get("type")
                    if bt == "text":
                        push_assistant(b.get("text") or "", dst)
                    elif bt == "tool_use":
                        inp = b.get("input") if isinstance(b.get("input"), dict) else {}
                        arg = (
                            inp.get("file_path")
                            or inp.get("path")
                            or inp.get("command")
                            or inp.get("pattern")
                            or ""
                        )
                        push_tool(fmt_tool(b.get("name") or "tool", arg), dst)

    read_jsonl_tail(target, handle_claude, out_lines, max_lines)


HISTORY_EXTRACTORS["claude"] = extract_claude_history
