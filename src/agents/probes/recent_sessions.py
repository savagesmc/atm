import glob
import json
import os
import re
import sqlite3
import sys


def _clean_title(raw):
    if not isinstance(raw, str):
        return ""
    s = " ".join(raw.replace("\t", " ").replace("\r", " ").replace("\n", " ").split())
    s = "".join(ch for ch in s if ord(ch) >= 32)
    return s[:96].strip()


def _open_ro_sqlite(path):
    return sqlite3.connect(f"file:{path}?mode=ro&immutable=1", uri=True, timeout=0.5)


def _dir_aliases(target_dir):
    out = []
    for d in (target_dir, os.path.realpath(target_dir) if target_dir else ""):
        if d and d not in out:
            out.append(d)
    return out


def _first_jsonl_user_prompt(path):
    try:
        with open(path, "r", encoding="utf-8", errors="ignore") as f:
            for _ in range(80):
                line = f.readline()
                if not line:
                    break
                if '"user"' not in line and '"summary"' not in line and '"title"' not in line:
                    continue
                try:
                    obj = json.loads(line)
                except Exception:
                    continue
                if not isinstance(obj, dict):
                    continue
                if isinstance(obj.get("summary"), str) and obj["summary"].strip():
                    return _clean_title(obj["summary"])
                if isinstance(obj.get("title"), str) and obj["title"].strip():
                    return _clean_title(obj["title"])
                msg = obj.get("message")
                if isinstance(msg, dict) and msg.get("role") == "user":
                    content = msg.get("content")
                    if isinstance(content, str) and content.strip():
                        return _clean_title(content)
                    if isinstance(content, list):
                        for b in content:
                            if isinstance(b, dict) and b.get("type") == "text":
                                t = _clean_title(b.get("text") or "")
                                if t:
                                    return t
                if obj.get("type") == "event_msg":
                    payload = obj.get("payload")
                    if isinstance(payload, dict) and payload.get("type") == "user_message":
                        t = _clean_title(payload.get("message") or "")
                        if t:
                            return t
    except Exception:
        pass
    return ""


def _discover_claude(home, target_dir, limit):
    rows = []
    seen = set()
    for d in _dir_aliases(target_dir):
        enc = re.sub(r"[^A-Za-z0-9-]", "-", d)
        pdir = os.path.join(home, ".claude", "projects", enc)
        if not os.path.isdir(pdir):
            continue
        for path in glob.glob(os.path.join(pdir, "*.jsonl")):
            if not os.path.isfile(path):
                continue
            sid = os.path.splitext(os.path.basename(path))[0]
            if not sid or sid in seen:
                continue
            seen.add(sid)
            try:
                mtime = int(os.path.getmtime(path))
            except Exception:
                mtime = 0
            rows.append((mtime, sid, path))
    rows.sort(key=lambda r: r[0], reverse=True)
    out = []
    for mtime, sid, path in rows[:limit]:
        title = _first_jsonl_user_prompt(path) or sid
        out.append((sid, mtime, title))
    return out


def _discover_opencode(home, target_dir, limit):
    xdg_data = os.environ.get("XDG_DATA_HOME") or os.path.join(home, ".local", "share")
    oc_dir = os.path.join(xdg_data, "opencode")
    if not os.path.isdir(oc_dir):
        return []
    aliases = _dir_aliases(target_dir)
    if not aliases:
        return []
    ph = ",".join("?" for _ in aliases)
    best = {}
    for db in sorted(glob.glob(os.path.join(oc_dir, "opencode*.db"))):
        if not os.path.isfile(db):
            continue
        try:
            con = _open_ro_sqlite(db)
            cols = {r[1] for r in con.execute("PRAGMA table_info(session)")}
            if "id" not in cols or "directory" not in cols:
                con.close()
                continue
            t_col = "title" if "title" in cols else "NULL"
            tu_col = "time_updated" if "time_updated" in cols else "0"
            q = (
                f"SELECT id, {tu_col}, {t_col} FROM session "
                f"WHERE parent_id IS NULL AND directory IN ({ph}) "
                f"ORDER BY {tu_col} DESC LIMIT ?"
            )
            for sid, tu, title in con.execute(q, aliases + [limit]):
                if not sid:
                    continue
                ts = int(tu or 0)
                if ts > 10_000_000_000:
                    ts //= 1000
                prev = best.get(sid)
                if prev is None or ts > prev[0]:
                    best[sid] = (ts, _clean_title(title) or str(sid))
            con.close()
        except Exception:
            continue
    items = sorted(best.items(), key=lambda kv: kv[1][0], reverse=True)[:limit]
    return [(sid, ts, title) for sid, (ts, title) in items]


def _discover_pi(home, target_dir, limit):
    rows = []
    seen = set()
    for d in _dir_aliases(target_dir):
        enc = "--" + d.lstrip("/").replace("/", "-") + "--"
        pdir = os.path.join(home, ".pi", "agent", "sessions", enc)
        if not os.path.isdir(pdir):
            continue
        for path in glob.glob(os.path.join(pdir, "*.jsonl")):
            if not os.path.isfile(path) or path in seen:
                continue
            seen.add(path)
            try:
                mtime = int(os.path.getmtime(path))
            except Exception:
                mtime = 0
            rows.append((mtime, path))
    rows.sort(key=lambda r: r[0], reverse=True)
    out = []
    for mtime, path in rows[:limit]:
        title = _first_jsonl_user_prompt(path) or os.path.splitext(os.path.basename(path))[0]
        out.append((path, mtime, title))
    return out


def _discover_hermes(home, target_dir, limit):
    db_path = os.path.join(home, ".hermes", "state.db")
    if not os.path.isfile(db_path):
        return []
    aliases = _dir_aliases(target_dir)
    if not aliases:
        return []
    ph = ",".join("?" for _ in aliases)
    out = []
    try:
        con = _open_ro_sqlite(db_path)
        cols = {r[1] for r in con.execute("PRAGMA table_info(sessions)")}
        if "id" not in cols or "cwd" not in cols:
            con.close()
            return []
        t_col = "title" if "title" in cols else "NULL"
        act_col = (
            "COALESCE(last_activity_at, started_at, 0)"
            if ("last_activity_at" in cols and "started_at" in cols)
            else ("started_at" if "started_at" in cols else "0")
        )
        q = f"SELECT id, {act_col}, {t_col} FROM sessions WHERE cwd IN ({ph}) ORDER BY {act_col} DESC LIMIT ?"
        for sid, ts, title in con.execute(q, aliases + [limit]):
            if not sid:
                continue
            t_int = int(ts or 0)
            if t_int > 10_000_000_000:
                t_int //= 1000
            out.append((str(sid), t_int, _clean_title(title) or str(sid)))
        con.close()
    except Exception:
        return []
    return out


def _discover_codex(home, target_dir, limit):
    root = os.path.join(home, ".codex", "sessions")
    if not os.path.isdir(root):
        return []
    aliases = set(_dir_aliases(target_dir))
    if not aliases:
        return []
    candidates = []
    for dirpath, _dirnames, filenames in os.walk(root):
        for fn in filenames:
            if not fn.endswith(".jsonl"):
                continue
            path = os.path.join(dirpath, fn)
            try:
                candidates.append((int(os.path.getmtime(path)), path))
            except Exception:
                continue
    candidates.sort(key=lambda r: r[0], reverse=True)
    out = []
    for mtime, path in candidates[:60]:
        try:
            with open(path, "r", encoding="utf-8", errors="ignore") as f:
                first = f.readline()
            obj = json.loads(first) if first else None
            if not isinstance(obj, dict):
                continue
            payload = obj.get("payload") if isinstance(obj.get("payload"), dict) else obj
            cwd = payload.get("cwd") or ""
            if cwd not in aliases and os.path.realpath(cwd) not in aliases:
                continue
            sid = str(payload.get("id") or os.path.splitext(os.path.basename(path))[0])
            title = _first_jsonl_user_prompt(path) or sid
            out.append((sid, mtime, title))
            if len(out) >= limit:
                break
        except Exception:
            continue
    return out


def main():
    if len(sys.argv) < 3:
        return
    agent = sys.argv[1].strip().lower()
    target_dir = sys.argv[2].strip()
    limit = 10
    home = os.path.expanduser("~")

    dispatch = {
        "claude": _discover_claude,
        "opencode": _discover_opencode,
        "pi": _discover_pi,
        "hermes": _discover_hermes,
        "codex": _discover_codex,
    }
    fn = dispatch.get(agent)
    if fn is None:
        return
    for sid, ts, title in fn(home, target_dir, limit):
        clean_sid = _clean_title(sid)
        clean_title = _clean_title(title) or clean_sid
        if clean_sid:
            sys.stdout.write(f"RECENT_SESSION\t{clean_sid}\t{ts}\t{clean_title}\n")


if __name__ == "__main__":
    main()
