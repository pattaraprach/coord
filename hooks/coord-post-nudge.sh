#!/usr/bin/env bash
# PostToolUse hook (matcher: Bash|mcp__coord__coord_write)
# Always exits 0. Emits <=40-token nudges only on specific coordinator state transitions.
set -uo pipefail

command -v python3 >/dev/null 2>&1 || exit 0

PY_CODE=$(cat <<'PY'
import json
import os
import re
import shlex
import sqlite3
import sys
import urllib.parse


def emit(msg: str) -> None:
    if msg:
        print(
            json.dumps(
                {
                    "hookSpecificOutput": {
                        "hookEventName": "PostToolUse",
                        "additionalContext": msg,
                    }
                }
            )
        )


try:
    raw = sys.stdin.read()
    if not raw.strip():
        sys.exit(0)
    payload = json.loads(raw)
except Exception:
    sys.exit(0)

if not isinstance(payload, dict):
    sys.exit(0)

# Ignore failed tool calls
if payload.get("is_error") is True or payload.get("isError") is True:
    sys.exit(0)

tool_response = payload.get("tool_response")
if isinstance(tool_response, dict):
    if tool_response.get("is_error") is True or tool_response.get("isError") is True:
        sys.exit(0)
    ec = tool_response.get("exit_code", tool_response.get("exitCode"))
    if isinstance(ec, int) and ec != 0:
        sys.exit(0)

tool_name = payload.get("tool_name") or ""
tool_input = payload.get("tool_input")
if not isinstance(tool_input, dict):
    sys.exit(0)

DB_PATH = os.environ.get("COORD_DB") or "/var/lib/coord/coord.sqlite"


def open_db_ro() -> sqlite3.Connection | None:
    if not os.path.isfile(DB_PATH):
        return None
    try:
        uri = f"file:{urllib.parse.quote(os.path.abspath(DB_PATH))}?mode=ro"
        return sqlite3.connect(uri, uri=True, timeout=0.5)
    except Exception:
        return None


def parse_work_set(args: list[str]) -> tuple[str | None, str | None, bool]:
    """Parse `set <ID> ... --state <S> ... [--who <W>]` -> (task_id, state, has_who)."""
    if not args or args[0] != "set":
        return None, None, False
    task_id: str | None = None
    state: str | None = None
    has_who = False
    i = 1
    n = len(args)
    flags_with_val = {"--state", "--who", "--next", "--waits", "--lane", "--eta", "--title", "--pr", "--project"}
    while i < n:
        t = args[i]
        if t == "--state" and i + 1 < n:
            state = args[i + 1]
            i += 2
            continue
        if t.startswith("--state="):
            state = t.split("=", 1)[1]
            i += 1
            continue
        if t == "--who":
            has_who = i + 1 < n and bool(args[i + 1].strip())
            i += 2
            continue
        if t.startswith("--who="):
            has_who = bool(t.split("=", 1)[1].strip())
            i += 1
            continue
        if t in flags_with_val and i + 1 < n:
            i += 2
            continue
        if t.startswith("-"):
            i += 1
            continue
        if task_id is None:
            task_id = t
        i += 1
    return task_id, state, has_who


def split_segments(script: str) -> list[list[str]]:
    lexer = shlex.shlex(script, posix=True, punctuation_chars=";&|\n(){}")
    lexer.whitespace = " \t\r"
    lexer.whitespace_split = True
    lexer.commenters = "#"
    segments: list[list[str]] = []
    current: list[str] = []
    sep_chars = set(";&|\n(){}")
    try:
        for tok in lexer:
            if tok and all(ch in sep_chars for ch in tok):
                if current:
                    segments.append(current)
                    current = []
            else:
                current.append(tok)
    except ValueError:
        if current:
            segments.append(current)
            current = []
    if current:
        segments.append(current)
    return segments


ENV_ASSIGN_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*=")


def strip_env(tokens: list[str]) -> list[str]:
    i = 0
    while i < len(tokens) and ENV_ASSIGN_RE.match(tokens[i]):
        i += 1
    return tokens[i:]


def nudge_live_answers(task_id: str | None) -> str:
    conn = open_db_ro()
    if conn is None:
        return ""
    try:
        if task_id:
            rows = conn.execute(
                "SELECT a.batch, a.ref "
                "FROM answer_items a "
                "JOIN owner_questions q ON q.ref = a.ref "
                "WHERE a.stage IN ('sent', 'ack', 'progress') AND q.task_id = ? "
                "ORDER BY a.at DESC LIMIT 3",
                (task_id,),
            ).fetchall()
        else:
            rows = conn.execute(
                "SELECT a.batch, a.ref "
                "FROM answer_items a "
                "LEFT JOIN owner_questions q ON q.ref = a.ref "
                "WHERE a.stage IN ('sent', 'ack', 'progress') "
                "ORDER BY a.at DESC LIMIT 3"
            ).fetchall()
    except sqlite3.Error:
        rows = []
    finally:
        conn.close()

    if not rows:
        return ""
    if len(rows) == 1:
        b, r = rows[0]
        return f'Close live answer: coord-feedback proof {b} {r} "<proof>"'
    cmds = "\n".join(f'coord-feedback proof {b} {r} "<proof>"' for b, r in rows)
    return f"Close live answers:\n{cmds}"


def nudge_live_study_findings(task_id: str) -> str:
    conn = open_db_ro()
    if conn is None:
        return ""
    try:
        if not conn.execute("PRAGMA table_info(study_findings)").fetchall():
            return ""
        rows = conn.execute(
            "SELECT study_id, code FROM study_findings "
            "WHERE linked_task_id = ? AND status IN ('open', 'accepted', 'tasked') "
            "ORDER BY id ASC LIMIT 3",
            (task_id,),
        ).fetchall()
    except sqlite3.Error:
        rows = []
    finally:
        conn.close()

    if not rows:
        return ""
    if len(rows) == 1:
        sid, code = rows[0]
        return f"{task_id} is live — mark finding fixed: coord study finding set {sid} {code} --status fixed"
    cmds = "; ".join(f"coord study finding set {sid} {code} --status fixed" for sid, code in rows)
    return f"{task_id} is live — mark findings fixed: {cmds}"


def nudge_building_who(task_id: str) -> str:
    conn = open_db_ro()
    if conn is not None:
        try:
            row = conn.execute(
                "SELECT who FROM tracker_tasks WHERE id = ? LIMIT 1",
                (task_id,),
            ).fetchone()
            if row and str(row[0]).strip():
                return ""
        except sqlite3.Error:
            pass
        finally:
            conn.close()
    return f"Set --who <worker> on {task_id} so dropped-work checks know it is staffed."


def handle_work(args: list[str]) -> list[str]:
    task_id, state, has_who = parse_work_set(args)
    if not task_id or not state:
        return []
    state_norm = state.strip().lower()
    if state_norm == "active":
        state_norm = "building"
    out: list[str] = []
    if state_norm == "live":
        ans_msg = nudge_live_answers(task_id)
        if ans_msg:
            out.append(ans_msg)
        study_msg = nudge_live_study_findings(task_id)
        if study_msg:
            out.append(study_msg)
        return out
    if state_norm == "building" and not has_who:
        who_msg = nudge_building_who(task_id)
        if who_msg:
            out.append(who_msg)
        return out
    return []


def parse_study_update(args: list[str], mcp_input: dict | None = None) -> tuple[str | None, str | None]:
    """Parse `update <ID> ... --status <S>` or MCP study input -> (study_id, status)."""
    study_id: str | None = None
    status: str | None = None
    if args and args[0] == "update":
        flags_with_val = {
            "--status",
            "--summary",
            "--executive-summary",
            "--recommendation",
            "--visual-json",
            "--artifact",
            "--artifact-path",
            "--who",
            "--reviewer",
            "--project",
        }
        i = 1
        n = len(args)
        while i < n:
            t = args[i]
            if t == "--status" and i + 1 < n:
                status = args[i + 1]
                i += 2
                continue
            if t.startswith("--status="):
                status = t.split("=", 1)[1]
                i += 1
                continue
            if t in flags_with_val and i + 1 < n:
                i += 2
                continue
            if t.startswith("-"):
                i += 1
                continue
            if study_id is None:
                study_id = t
            i += 1
    if isinstance(mcp_input, dict):
        action = mcp_input.get("action")
        if action in (None, "update"):
            if study_id is None and isinstance(mcp_input.get("id"), str):
                study_id = mcp_input["id"]
            if status is None and isinstance(mcp_input.get("status"), str):
                status = mcp_input["status"]
    return study_id, status


def handle_study(args: list[str], mcp_input: dict | None = None) -> str:
    study_id, status = parse_study_update(args, mcp_input)
    if not study_id or status != "ready_for_review":
        return ""
    conn = open_db_ro()
    if conn is not None:
        try:
            has_studies = bool(conn.execute("PRAGMA table_info(studies)").fetchall())
            has_findings = bool(conn.execute("PRAGMA table_info(study_findings)").fetchall())
            if has_studies and has_findings:
                row = conn.execute(
                    "SELECT kind FROM studies WHERE id = ? LIMIT 1",
                    (study_id,),
                ).fetchone()
                if row and row[0] == "audit":
                    cnt_row = conn.execute(
                        "SELECT COUNT(*) FROM study_findings WHERE study_id = ?",
                        (study_id,),
                    ).fetchone()
                    if cnt_row and cnt_row[0] == 0:
                        return f"Ingest findings: coord study finding add {study_id} --from-json <path>"
        except sqlite3.Error:
            pass
        finally:
            conn.close()
    return f"Ready on Studies page ({study_id}). Link coord oq add --study {study_id} if owner decision needed."


def handle_ack(args: list[str]) -> str:
    if not args or args[0] != "ack":
        return ""
    batch = args[1] if len(args) >= 2 else "<batch>"
    return f'Acked {batch}. Once work starts: coord-feedback progress {batch} <ref> "<started>"'


nudges: list[str] = []

if tool_name == "mcp__coord__coord_write":
    workflow = tool_input.get("workflow")
    inp = tool_input.get("input") if isinstance(tool_input.get("input"), dict) else {}
    raw_args = inp.get("args")
    if isinstance(raw_args, list):
        args = [str(a) for a in raw_args]
    elif isinstance(raw_args, str):
        try:
            args = shlex.split(raw_args)
        except ValueError:
            args = raw_args.split()
    else:
        args = []

    if workflow == "feedback_write":
        msg = handle_ack(args)
        if msg:
            nudges.append(msg)
    elif workflow == "work":
        nudges.extend(handle_work(args))
    elif workflow == "study":
        msg = handle_study(args, mcp_input=inp)
        if msg:
            nudges.append(msg)
    elif workflow == "gh_deployed":
        msg = nudge_live_answers(None)
        if msg:
            nudges.append(msg)

elif tool_name == "Bash":
    cmd = tool_input.get("command")
    if isinstance(cmd, str) and cmd.strip():
        for seg in split_segments(cmd):
            seg = strip_env(seg)
            if not seg:
                continue
            base = os.path.basename(seg[0])
            if base == "coord-feedback":
                msg = handle_ack(seg[1:])
                if msg:
                    nudges.append(msg)
            elif base == "coord" and len(seg) >= 2:
                sub = seg[1]
                if sub == "work":
                    nudges.extend(handle_work(seg[2:]))
                elif sub == "study":
                    msg = handle_study(seg[2:])
                    if msg:
                        nudges.append(msg)
                elif sub in ("gh-deployed", "gh_deployed"):
                    msg = nudge_live_answers(None)
                    if msg:
                        nudges.append(msg)

if nudges:
    seen: set[str] = set()
    uniq = [n for n in nudges if not (n in seen or seen.add(n))]
    emit("\n".join(uniq))

sys.exit(0)
PY
)

python3 -c "$PY_CODE" || true
exit 0
