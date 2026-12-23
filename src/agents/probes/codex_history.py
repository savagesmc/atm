_CODEX_HARNESS_PREFIXES = (
    "<environment_context",
    "<permissions",
    "<collaboration_mode",
    "<user_instructions",
    "<instructions",
    "<turn_aborted",
    "<skill>",
    "# agents.md",
    "agents.md instructions",
)


def _norm_dir(path):
    if not path:
        return ""
    return os.path.normpath(path)


def _codex_dir_aliases(cwd):
    aliases = set()
    if not cwd:
        return aliases
    aliases.add(_norm_dir(cwd))
    try:
        rp = os.path.realpath(cwd)
        if rp:
            aliases.add(_norm_dir(rp))
    except Exception:
        pass
    return aliases


def _find_open_codex_rollout(pids, sessions_root):
    if not pids or not os.path.isdir("/proc"):
        return None
    root_norm = _norm_dir(sessions_root)
    root_real = _norm_dir(os.path.realpath(sessions_root))
    best = None
    for pid in pids:
        fddir = f"/proc/{pid}/fd"
        if not os.path.isdir(fddir):
            continue
        try:
            entries = os.listdir(fddir)
        except Exception:
            continue
        for fd in entries:
            try:
                target = os.readlink(os.path.join(fddir, fd))
            except Exception:
                continue
            if not target.endswith(".jsonl") or not os.path.isfile(target):
                continue
            tnorm = _norm_dir(target)
            if tnorm.startswith(root_norm + os.sep) or tnorm.startswith(root_real + os.sep):
                try:
                    mt = os.path.getmtime(target)
                except Exception:
                    mt = 0
                if best is None or mt > best[0]:
                    best = (mt, target)
    return best[1] if best else None


def _read_codex_meta(path):
    try:
        with open(path, "r", encoding="utf-8", errors="ignore") as f:
            for _ in range(6):
                line = f.readline()
                if not line:
                    break
                if not line.strip():
                    continue
                try:
                    obj = json.loads(line)
                except Exception:
                    continue
                if not isinstance(obj, dict):
                    continue
                if obj.get("type") == "session_meta" and isinstance(obj.get("payload"), dict):
                    p = obj["payload"]
                    return str(p.get("id") or ""), str(p.get("cwd") or "")
                if "cwd" in obj or "id" in obj:
                    p = obj.get("payload") if isinstance(obj.get("payload"), dict) else obj
                    return str(p.get("id") or ""), str(p.get("cwd") or "")
    except Exception:
        pass
    return "", ""


def _extract_codex_text(content):
    if isinstance(content, str):
        return content
    if not isinstance(content, list):
        return ""
    parts = []
    for b in content:
        if not isinstance(b, dict):
            continue
        if b.get("type") in ("text", "input_text", "output_text"):
            t = b.get("text")
            if isinstance(t, str) and t:
                parts.append(t)
    return "\n".join(parts)


def _is_codex_harness_prompt(text):
    low = text.lstrip().lower()
    return any(low.startswith(p) for p in _CODEX_HARNESS_PREFIXES)


def _codex_tool_arg(raw_args):
    args = raw_args
    if isinstance(raw_args, str):
        s = raw_args.strip()
        if not s:
            return ""
        try:
            args = json.loads(s)
        except Exception:
            for line in s.splitlines():
                t = line.strip()
                if t and not t.startswith("*** Begin Patch"):
                    return t
            return s
    if isinstance(args, dict):
        for key in ("cmd", "command", "file_path", "path", "pattern", "query", "url", "input"):
            val = args.get(key)
            if isinstance(val, list):
                joined = " ".join(str(x) for x in val if x is not None).strip()
                if joined:
                    return joined
            elif isinstance(val, str) and val.strip():
                return val.strip()
    return ""


def extract_codex_history(pane, ses_id, env, max_lines, out_lines):
    codex_home = os.environ.get("CODEX_HOME") or os.path.join(env["home"], ".codex")
    sessions_root = os.path.join(codex_home, "sessions")
    if not os.path.isdir(sessions_root):
        return

    eff_sid = ses_id
    if not eff_sid:
        for c in pane.get("all_cmds") or []:
            m = re.search(r"\bcodex\b[^\n]*?\b(?:resume|fork)\s+([A-Za-z0-9._-]+)", c)
            if m and not m.group(1).startswith("-"):
                eff_sid = m.group(1)
                break

    target = None
    if not eff_sid:
        target = _find_open_codex_rollout(pane.get("pids"), sessions_root)

    if not target:
        candidates = []
        for dirpath, _dirnames, filenames in os.walk(sessions_root):
            for fn in filenames:
                if not fn.endswith(".jsonl"):
                    continue
                path = os.path.join(dirpath, fn)
                try:
                    candidates.append((os.path.getmtime(path), path))
                except Exception:
                    continue
        if not candidates:
            return
        candidates.sort(key=lambda r: r[0], reverse=True)
        aliases = _codex_dir_aliases(pane.get("cwd"))
        cwd_match = None
        for _mt, path in candidates[:100]:
            if eff_sid and eff_sid in os.path.basename(path):
                target = path
                break
            mid, mcwd = _read_codex_meta(path)
            if eff_sid and mid == eff_sid:
                target = path
                break
            if cwd_match is None and aliases and mcwd:
                if _norm_dir(mcwd) in aliases or _norm_dir(os.path.realpath(mcwd)) in aliases:
                    cwd_match = path
                    if not eff_sid:
                        break
        target = target or cwd_match

    if not target or not os.path.isfile(target):
        return

    last_user = [None]
    last_assistant = [None]
    last_tool = [None]
    seen_response_tool = [False]

    def emit_user(txt, dst):
        t = txt.strip()
        if not t or _is_codex_harness_prompt(t) or t == last_user[0]:
            return
        last_user[0] = t
        push_user(t, dst)

    def emit_assistant(txt, dst):
        t = txt.strip()
        if not t or t == last_assistant[0]:
            return
        last_assistant[0] = t
        push_assistant(t, dst)

    def emit_tool(name, arg, dst):
        line = fmt_tool(name or "tool", arg)
        if line == last_tool[0]:
            return
        last_tool[0] = line
        push_tool(line, dst)

    def handle_codex(o, dst):
        if not isinstance(o, dict):
            return
        ot = o.get("type")
        if ot == "event_msg":
            p = o.get("payload")
            if not isinstance(p, dict):
                return
            pt = p.get("type")
            if pt == "user_message":
                emit_user(str(p.get("message") or ""), dst)
            elif pt == "agent_message":
                emit_assistant(str(p.get("message") or ""), dst)
            elif pt == "exec_command_begin" and not seen_response_tool[0]:
                cmd = p.get("command")
                arg = " ".join(str(x) for x in cmd) if isinstance(cmd, list) else str(cmd or "")
                emit_tool("exec", arg, dst)
        elif ot == "response_item":
            p = o.get("payload")
            if not isinstance(p, dict):
                return
            pt = p.get("type")
            if pt == "message":
                role = p.get("role")
                txt = _extract_codex_text(p.get("content"))
                if role == "user":
                    emit_user(txt, dst)
                elif role == "assistant":
                    emit_assistant(txt, dst)
            elif pt == "function_call":
                seen_response_tool[0] = True
                emit_tool(p.get("name") or "tool", _codex_tool_arg(p.get("arguments")), dst)
            elif pt == "custom_tool_call":
                seen_response_tool[0] = True
                emit_tool(p.get("name") or "tool", _codex_tool_arg(p.get("input")), dst)
            elif pt == "local_shell_call":
                seen_response_tool[0] = True
                act = p.get("action") if isinstance(p.get("action"), dict) else {}
                emit_tool("shell", _codex_tool_arg(act), dst)
        elif ot == "message":
            role = o.get("role")
            txt = _extract_codex_text(o.get("content"))
            if role == "user":
                emit_user(txt, dst)
            elif role == "assistant":
                emit_assistant(txt, dst)

    read_jsonl_tail(target, handle_codex, out_lines, max_lines)


HISTORY_EXTRACTORS["codex"] = extract_codex_history
