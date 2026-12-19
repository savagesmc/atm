def extract_opencode_history(pane, ses_id, env, max_lines, out_lines):
    oc_dir = os.path.join(
        env["xdg_data"] or os.path.join(env["home"], ".local", "share"),
        "opencode",
    )
    dbs = sorted(glob.glob(os.path.join(oc_dir, "opencode*.db")))
    dirs = {pane["cwd"]}
    rp = os.path.realpath(pane["cwd"])
    if rp:
        dirs.add(rp)
    best = None
    best_exact = False
    for db in dbs:
        if not os.path.isfile(db):
            continue
        try:
            con = open_ro_sqlite(db)
            if ses_id:
                row = con.execute(
                    "SELECT id,time_updated FROM session WHERE id=? LIMIT 1",
                    (ses_id,),
                ).fetchone()
                if row:
                    tu = int(row[1] or 0)
                    if not best_exact or best is None or tu > best[0]:
                        best = (tu, db, row[0])
                        best_exact = True
            if not best_exact:
                ph = ",".join("?" for _ in dirs)
                row = con.execute(
                    f"SELECT id,time_updated FROM session WHERE parent_id IS NULL AND directory IN ({ph}) ORDER BY time_updated DESC LIMIT 1",
                    list(dirs),
                ).fetchone()
                if row:
                    tu = int(row[1] or 0)
                    if best is None or tu > best[0]:
                        best = (tu, db, row[0])
            con.close()
        except Exception:
            continue

    if not best:
        return
    _, db, sid = best
    con = open_ro_sqlite(db)
    msgs = list(
        con.execute(
            "SELECT id,data FROM message WHERE session_id=? ORDER BY time_created DESC LIMIT 80",
            (sid,),
        )
    )
    msgs.reverse()
    for mid, mraw in msgs:
        try:
            mo = json.loads(mraw)
        except Exception:
            continue
        role = mo.get("role")
        for (praw,) in con.execute(
            "SELECT data FROM part WHERE message_id=? ORDER BY id ASC", (mid,)
        ):
            try:
                po = json.loads(praw)
            except Exception:
                continue
            pt = po.get("type")
            if pt == "text":
                txt = po.get("text") or ""
                if role == "user":
                    push_user(txt, out_lines)
                elif role == "assistant":
                    push_assistant(txt, out_lines)
            elif pt == "tool" and role == "assistant":
                st = po.get("state") if isinstance(po.get("state"), dict) else {}
                push_tool(
                    fmt_tool(po.get("tool") or "tool", st.get("title") or ""),
                    out_lines,
                )
    con.close()


HISTORY_EXTRACTORS["opencode"] = extract_opencode_history
