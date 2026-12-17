"""Read the legacy question store and conditionally record one owner batch."""
import base64
import datetime
import hashlib
import json
import pathlib
import re
import sqlite3
import subprocess
import sys


def fingerprint(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def image_hash(reports, name):
    path = reports / name
    try:
        if (path.resolve() == path and reports in path.parents
                and path.is_file() and path.stat().st_size <= 12 * 1024 * 1024
                and path.suffix.lower() in {".png", ".jpg", ".jpeg", ".gif", ".webp"}):
            return hashlib.sha256(path.read_bytes()).hexdigest()
    except OSError:
        pass
    return None


def item(row, reports):
    q = dict(row)
    if not q.get("tradeoffs"):
        q.pop("tradeoffs", None)
    q["choices"] = json.loads(q["choices"] or "[]")
    q["imgs"] = [[path, caption, image_hash(reports, path)]
                 for path, caption in json.loads(q["imgs"] or "[]")]
    q["revision"] = fingerprint({k: v for k, v in q.items() if k not in ("updated", "status", "answer")})
    return q


def answered_refs(con):
    rows = con.execute(
        "SELECT ref, choices, answer FROM items WHERE status='answered' AND kind='q' "
        "AND answer IS NOT NULL ORDER BY rowid DESC LIMIT 2048"
    )
    for ref, choices, answer in rows:
        if not ref or len(ref) > 64 or not re.fullmatch(r"[\w-]+\.\d+", ref, re.ASCII):
            continue
        try:
            options = json.loads(choices or "[]")
            if not isinstance(options, list) or not all(
                    isinstance(pair, list) and len(pair) >= 2 and
                    isinstance(pair[0], str) and isinstance(pair[1], str) for pair in options):
                continue
            if any(re.search(r"\bapprove\b.*\bgithub\b", pair[1], re.I) for pair in options):
                continue
            if isinstance(answer, str) and answer.split() and answer.split()[0] in {pair[0] for pair in options}:
                yield ref
        except (TypeError, ValueError):
            continue


def review_receipts(con, reports):
    rows = con.execute(
        "SELECT * FROM items WHERE status='answered' AND kind='q' AND answer IS NOT NULL "
        "ORDER BY rowid DESC LIMIT 2048"
    )
    for row in rows:
        if 'prs' not in row.keys() or not re.fullmatch(r"[1-9]\d{0,9}", str(row["prs"]), re.ASCII):
            continue
        if not re.fullmatch(r"[\w-]+\.\d+", row["ref"] or "", re.ASCII):
            continue
        try:
            answer = row["answer"].split()
            if not answer or row["imgs"] not in (None, "", "[]"):
                continue
            choices = json.loads(row["choices"] or "[]")
            selected = [label for key, label in choices if key == answer[0]]
            if len(selected) != 1:
                continue
            match = re.fullmatch(r"I approve #(\d+) on GitHub at ([0-9a-f]{7,40})", selected[0], re.I)
            if not match or match[1] != str(row["prs"]):
                continue
            replacement = re.fullmatch(r"(?i:approve dismissed by a push; replaced by) ([\w-]+\.\d+)\.?",
                                       row["answer"].strip(), re.ASCII)
            yield dict(ref=row["ref"], revision=item(row, reports)["revision"], pr=match[1],
                       head=match[2].lower(), replacement=replacement[1] if replacement else None)
        except (TypeError, ValueError, AttributeError):
            continue


def previews(rows, reports, known):
    result = {}
    left = 16 * 1024 * 1024
    for row in rows:
        if row["kind"] not in ("q", "look"):
            continue
        for name, _, sha in row["imgs"]:
            if not sha:
                continue
            if len(name) > 380 or re.search(r"[\\:\x00-\x1f?#%]", name) or any(
                not part or part.startswith(".") or part.lower() in {"private", "secrets", "node_modules"}
                for part in name.split("/")
            ):
                continue
            path = reports / name
            try:
                if path.resolve() != path or reports not in path.parents or path.stat().st_nlink != 1:
                    continue
                if sha in known or sha in result:
                    result.setdefault(sha, None)
                    continue
                if path.stat().st_size > left:
                    continue
                with path.open("rb") as image:
                    content = image.read(left + 1)
                if len(content) <= left and hashlib.sha256(content).hexdigest() == sha:
                    result[sha] = base64.b64encode(content).decode("ascii")
                    left -= len(content)
            except OSError:
                continue
    return result


def main(data):
    home = pathlib.Path.home()
    folder = home / ".rsh-coord"
    reports = home / "coord/reports"
    target = (home / "coord-run/coord-id").read_text().strip()
    batch = data.get("answers")
    checks = data.get("reports", [])
    mode = "rw" if batch else "ro"
    con = sqlite3.connect((folder / "owner-questions.db").as_uri() + "?mode=" + mode, uri=True)
    con.row_factory = sqlite3.Row
    if not batch and not checks:
        con.execute("begin")
        rows = con.execute("select * from items where status='open' and kind in ('q','look','later') order by rowid desc")
        result = dict(target=target, items=[item(r, reports) for r in rows], answered=list(answered_refs(con)),
                      reviews=list(review_receipts(con, reports)))
        if "knownImages" in data:
            result["previews"] = previews(result["items"], reports, set(data["knownImages"]))
        return result
    if data["target"] != target:
        return dict(result="changed")
    with con:
        con.execute("begin immediate" if batch else "begin")
        for report in checks:
            row = con.execute("select * from items where ref=? and status='open'", (report["ref"],)).fetchone()
            if (not row or row["updated"] != report["updated"]
                    or item(row, reports)["revision"] != report["revision"]):
                return dict(result="changed")
        if not batch:
            return dict(result="recorded")
        states = set()
        for a in batch:
            row = con.execute("select * from items where ref=?", (a["ref"],)).fetchone()
            if not row:
                return dict(result="changed")
            q = item(row, reports)
            keys = [x[0] for x in q["choices"]] if q["kind"] == "q" else ["ok", "change"] if q["kind"] == "look" else []
            if q["revision"] != a["revision"] or a["key"] not in keys:
                return dict(result="changed")
            if q["status"] == "open" and q["updated"] == a["updated"]:
                states.add("fresh")
            elif q["status"] == "answered" and q["answer"] == a["answer"]:
                states.add("same")
            else:
                return dict(result="changed")
        if len(states) != 1:
            return dict(result="changed")
        if "fresh" in states:
            stamp = datetime.datetime.now().strftime("%m-%d %H:%M")
            con.executemany("update items set status='answered',answer=?,updated=? where ref=? and status='open'",
                            [(a["answer"], stamp, a["ref"]) for a in batch])
    subprocess.run([sys.executable, str(folder / "oq.py"), "render"], check=True, stdout=subprocess.DEVNULL, timeout=15)
    return dict(result="recorded")


if __name__ == "__main__":
    print(json.dumps(main(json.loads(input()))))
