def collect_hermes_meta(panes, env):
    db_path = os.path.join(env["home"], ".hermes", "state.db")
    if not os.path.isfile(db_path):
        return []

    hermes_panes = []
    alias_map = {}
    for p in panes:
        joined = " ".join(p["all_cmds"]).lower()
        if "hermes" in joined:
            hermes_panes.append(p)
            d = p["cwd"]
            if d:
                alias_map[d] = d
                rp = os.path.realpath(d)
                if rp and rp not in alias_map:
                    alias_map[rp] = d

    if not hermes_panes or not alias_map:
        return []

    try:
        con = open_ro_sqlite(db_path)
        cols = {r[1] for r in con.execute("PRAGMA table_info(sessions)")}
        if "id" not in cols or "cwd" not in cols:
            con.close()
            return []

        query_dirs = list(alias_map.keys())
        ph = ",".join("?" for _ in query_dirs)
        in_col = "input_tokens" if "input_tokens" in cols else "0"
        out_col = "output_tokens" if "output_tokens" in cols else "0"
        cr_col = "cache_read_tokens" if "cache_read_tokens" in cols else "0"
        model_col = "model" if "model" in cols else "NULL"
        title_col = "title" if "title" in cols else "NULL"
        pcc_col = "prompt_cache_clock" if "prompt_cache_clock" in cols else "NULL"
        end_col = "ended_at" if "ended_at" in cols else "NULL"
        act_col = (
            "COALESCE(last_activity_at, started_at, 0)"
            if ("last_activity_at" in cols and "started_at" in cols)
            else ("started_at" if "started_at" in cols else "rowid")
        )

        q = (
            f"SELECT id, cwd, {in_col}, {out_col}, {cr_col}, {model_col}, {title_col}, {pcc_col}, {end_col} "
            f"FROM sessions WHERE cwd IN ({ph}) "
            f"ORDER BY ({end_col} IS NOT NULL) ASC, {act_col} DESC"
        )
        best_by_dir = {}
        for row in con.execute(q, query_dirs):
            sid, d, ti, to, tc, model, title, pcc, _ended = row
            orig = alias_map.get(d, d)
            if orig in best_by_dir:
                continue
            ctx = 0
            if isinstance(pcc, str) and pcc:
                try:
                    po = json.loads(pcc)
                    if isinstance(po, dict):
                        ctx = int(po.get("read_tokens") or 0)
                except Exception:
                    pass
            tok_wire = format_tokens(
                ctx=ctx,
                inp=int(ti or 0),
                out=int(to or 0),
                cache=int(tc or 0),
            )
            meta = {"agent": "hermes", "session_id": str(sid)}
            if tok_wire:
                meta["tokens"] = tok_wire
            if isinstance(model, str) and model:
                meta["model"] = model
            if isinstance(title, str) and title:
                meta["title"] = title
            if tok_wire or model:
                best_by_dir[orig] = meta
        con.close()
    except Exception:
        return []

    results = []
    for p in hermes_panes:
        meta = best_by_dir.get(p["cwd"])
        if meta is not None:
            results.append((p["pane_id"], meta))
    return results


META_COLLECTORS.append(collect_hermes_meta)
