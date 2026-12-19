# __ATM_PROBE__
import glob, json, os, re, sqlite3, sys, urllib.parse

HISTORY_EXTRACTORS = {}


def open_ro_sqlite(path):
    uri = "file:" + urllib.parse.quote(path, safe="/:") + "?mode=ro"
    con = sqlite3.connect(uri, uri=True, timeout=0.25)
    con.execute("PRAGMA query_only = ON")
    con.execute("PRAGMA busy_timeout = 250")
    return con


def clean(s):
    return re.sub(r"[\x00-\x08\x0b-\x1f\x7f]", "", s)


def fmt_tool(name, arg=""):
    arg = re.sub(r"\s+", " ", str(arg or "")).strip()
    if len(arg) > 70:
        arg = arg[:67] + "..."
    return f"  ● {name}({arg})" if arg else f"  ● {name}"


def push_user(text, dst):
    text = clean(text).strip()
    if not text:
        return
    ls = text.splitlines()
    if dst and dst[-1] != "":
        dst.append("")
    dst.append("❯ " + ls[0])
    for l in ls[1:]:
        dst.append("  " + l)


def push_assistant(text, dst):
    text = clean(text).strip()
    if not text:
        return
    if dst and dst[-1] != "":
        dst.append("")
    dst.extend(text.splitlines())


def push_tool(line, dst):
    dst.append(clean(line))


def read_jsonl_tail(path, handler, out_lines, max_lines):
    chunks = []
    total = 0
    with open(path, "rb") as f:
        f.seek(0, 2)
        pos = f.tell()
        limit = max(0, pos - 16 * 1048576)
        rem = b""
        while pos > limit and total < max_lines:
            step = min(1048576, pos - limit)
            pos -= step
            f.seek(pos)
            buf = f.read(step) + rem
            parts = buf.split(b"\n")
            if pos > 0:
                rem = parts[0]
                raw_lines = parts[1:]
            else:
                rem = b""
                raw_lines = parts
            cur = []
            for bln in raw_lines:
                if not bln.strip():
                    continue
                try:
                    o = json.loads(bln.decode("utf-8", "ignore"))
                except Exception:
                    continue
                handler(o, cur)
            if cur:
                chunks.append(cur)
                total += len(cur)
    for cur in reversed(chunks):
        if out_lines and out_lines[-1] != "" and cur and cur[0] != "":
            out_lines.append("")
        out_lines.extend(cur)
