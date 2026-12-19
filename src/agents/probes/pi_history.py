def extract_pi_history(pane, ses_id, env, max_lines, out_lines):
    home = env["home"]
    cands = []
    for d in dict.fromkeys([pane["cwd"], os.path.realpath(pane["cwd"])]):
        if not d:
            continue
        enc = "--" + d.lstrip("/").replace("/", "-") + "--"
        pdir = os.path.join(home, ".pi", "agent", "sessions", enc)
        if os.path.isdir(pdir):
            if ses_id:
                cands.extend(glob.glob(os.path.join(pdir, f"*{ses_id}*.jsonl")))
            cands.extend(glob.glob(os.path.join(pdir, "*.jsonl")))
    cands = [p for p in dict.fromkeys(cands) if os.path.isfile(p)]
    if not cands:
        return

    target = (
        cands[0]
        if (ses_id and ses_id in os.path.basename(cands[0]))
        else max(cands, key=os.path.getmtime)
    )

    def handle_pi(o, dst):
        if o.get("type") != "message":
            return
        m = o.get("message")
        if not isinstance(m, dict):
            return
        role = m.get("role")
        content = m.get("content")
        if role == "user":
            if isinstance(content, str):
                push_user(content, dst)
            elif isinstance(content, list):
                parts = [
                    b.get("text", "")
                    for b in content
                    if isinstance(b, dict) and b.get("type") == "text"
                ]
                push_user("\n".join(x for x in parts if x), dst)
        elif role == "assistant":
            if isinstance(content, str):
                push_assistant(content, dst)
            elif isinstance(content, list):
                for b in content:
                    if not isinstance(b, dict):
                        continue
                    bt = b.get("type")
                    if bt == "text":
                        push_assistant(b.get("text") or "", dst)
                    elif bt in ("toolCall", "tool_use"):
                        args = b.get("arguments") or b.get("input") or {}
                        arg = ""
                        if isinstance(args, dict):
                            arg = (
                                args.get("path")
                                or args.get("file_path")
                                or args.get("command")
                                or args.get("query")
                                or ""
                            )
                        push_tool(fmt_tool(b.get("name") or "tool", arg), dst)

    read_jsonl_tail(target, handle_pi, out_lines, max_lines)


HISTORY_EXTRACTORS["pi"] = extract_pi_history
