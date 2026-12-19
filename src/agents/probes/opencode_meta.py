def collect_opencode_meta(panes, env):
    oc_dir = os.path.join(
        env["xdg_data"] or os.path.join(env["home"], ".local", "share"),
        "opencode",
    )
    if not os.path.isdir(oc_dir):
        return []
    dbs = sorted(glob.glob(os.path.join(oc_dir, "opencode*.db")))
    if not dbs:
        return []

    raw_dirs = []
    seen = set()
    alias_map = {}
    ses_by_pane = {}
    for p in panes:
        d = p["cwd"]
        if d and d not in seen:
            seen.add(d)
            raw_dirs.append(d)
            alias_map[d] = d
            rp = os.path.realpath(d)
            if rp and rp not in alias_map:
                alias_map[rp] = d
        joined = " ".join(p["all_cmds"]).lower()
        if "opencode" in joined:
            sid = extract_session_arg(p["all_cmds"])
            if sid:
                ses_by_pane[p["pane_id"]] = sid

    if not raw_dirs and not ses_by_pane:
        return []

    query_dirs = list(alias_map.keys())
    ph = ",".join("?" for _ in query_dirs) if query_dirs else ""
    best_by_dir = {}
    best_by_sid = {}
    wanted_sids = list(set(ses_by_pane.values()))
    sid_ph = ",".join("?" for _ in wanted_sids) if wanted_sids else ""

    for db in dbs:
        if not os.path.isfile(db):
            continue
        try:
            con = open_ro_sqlite(db)
            cols = {r[1] for r in con.execute("PRAGMA table_info(session)")}
            if "directory" not in cols or "id" not in cols:
                con.close()
                continue
            has_tok = "tokens_input" in cols and "tokens_output" in cols
            has_title = "title" in cols
            t_col = "title" if has_title else "NULL"
            tok_cols = (
                "tokens_input,tokens_output,tokens_cache_read"
                if has_tok
                else "0,0,0"
            )
            if wanted_sids:
                q = f"SELECT id,directory,time_updated,{tok_cols},{t_col} FROM session WHERE id IN ({sid_ph})"
                for row in con.execute(q, wanted_sids):
                    sid, d, tu, ti, to, tc, title = row
                    tu = int(tu or 0)
                    prev = best_by_sid.get(sid)
                    if prev is None or tu > prev[0]:
                        best_by_sid[sid] = (
                            tu,
                            db,
                            has_tok,
                            sid,
                            int(ti or 0),
                            int(to or 0),
                            int(tc or 0),
                            title,
                        )
            if query_dirs:
                q = f"SELECT id,directory,time_updated,{tok_cols},{t_col} FROM session WHERE parent_id IS NULL AND directory IN ({ph}) ORDER BY time_updated DESC"
                for row in con.execute(q, query_dirs):
                    sid, d, tu, ti, to, tc, title = row
                    orig = alias_map.get(d, d)
                    tu = int(tu or 0)
                    prev = best_by_dir.get(orig)
                    if prev is None or tu > prev[0]:
                        best_by_dir[orig] = (
                            tu,
                            db,
                            has_tok,
                            sid,
                            int(ti or 0),
                            int(to or 0),
                            int(tc or 0),
                            title,
                        )
            con.close()
        except Exception:
            continue

    unique_targets = {}
    for key, info in best_by_dir.items():
        unique_targets[("dir", key)] = info
    for key, info in best_by_sid.items():
        unique_targets[("sid", key)] = info

    by_db = {}
    for target_key, info in unique_targets.items():
        by_db.setdefault(info[1], []).append((target_key, info))

    resolved = {}
    for db, entries in by_db.items():
        try:
            con = open_ro_sqlite(db)
            for target_key, (_, _, has_tok, sid, ti, to, tc, title) in entries:
                ctx = 0
                model = None
                if not has_tok:
                    for (raw,) in con.execute(
                        "SELECT data FROM message WHERE session_id=? ORDER BY time_created DESC",
                        (sid,),
                    ):
                        try:
                            o = json.loads(raw)
                        except Exception:
                            continue
                        if not model and isinstance(o.get("modelID"), str):
                            model = o["modelID"]
                        t = o.get("tokens")
                        if isinstance(t, dict):
                            i = int(t.get("input") or 0)
                            o2 = int(t.get("output") or 0)
                            r = int(t.get("reasoning") or 0)
                            c = t.get("cache") if isinstance(t.get("cache"), dict) else {}
                            cr = int(c.get("read") or 0)
                            cw = int(c.get("write") or 0)
                            ti += i
                            to += o2
                            tc += cr
                            if ctx == 0:
                                tot = int(t.get("total") or 0)
                                ctx = tot if tot > 0 else (i + o2 + r + cr + cw)
                else:
                    for (raw,) in con.execute(
                        "SELECT data FROM message WHERE session_id=? ORDER BY time_created DESC LIMIT 10",
                        (sid,),
                    ):
                        try:
                            o = json.loads(raw)
                        except Exception:
                            continue
                        if not model and isinstance(o.get("modelID"), str):
                            model = o["modelID"]
                        t = o.get("tokens")
                        if isinstance(t, dict):
                            tot = int(t.get("total") or 0)
                            if tot == 0:
                                c = t.get("cache") if isinstance(t.get("cache"), dict) else {}
                                tot = (
                                    int(t.get("input") or 0)
                                    + int(t.get("output") or 0)
                                    + int(t.get("reasoning") or 0)
                                    + int(c.get("read") or 0)
                                    + int(c.get("write") or 0)
                                )
                            if tot > 0:
                                ctx = tot
                                break
                tok_wire = format_tokens(ctx=ctx, inp=ti, out=to, cache=tc)
                if tok_wire or model:
                    meta = {"agent": "opencode", "session_id": sid}
                    if tok_wire:
                        meta["tokens"] = tok_wire
                    if model:
                        meta["model"] = model
                    if title:
                        meta["title"] = str(title)
                    resolved[target_key] = meta
            con.close()
        except Exception:
            continue

    results = []
    for p in panes:
        pid = p["pane_id"]
        sid = ses_by_pane.get(pid)
        meta = resolved.get(("sid", sid)) if sid else None
        if meta is None:
            meta = resolved.get(("dir", p["cwd"]))
        if meta is not None:
            results.append((pid, meta))
    return results


META_COLLECTORS.append(collect_opencode_meta)
