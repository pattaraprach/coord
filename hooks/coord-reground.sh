#!/usr/bin/env bash
# SessionStart hook (covers startup, resume, and post-compaction).
# Delegates to native `coord boot-packet --compact --hook-json` when the `coord` binary
# is available (`COORD_BIN` -> `command -v coord` -> `/opt/coord/coord`), falling back to
# a lightweight read-only Python projection only when the binary is unavailable.
# Fails open (exit 0 silently) if DB or tools are unavailable.
set -uo pipefail

DB="${COORD_DB:-/var/lib/coord/coord.sqlite}"
[ -f "$DB" ] || exit 0

EXPLICIT_BIN="${COORD_BIN:-}"
BIN="$EXPLICIT_BIN"
if [ -z "$BIN" ] && [ -z "${COORD_BRIEFING_SLOTS:-}" ]; then
  BIN="$(command -v coord 2>/dev/null || true)"
  if [ -z "$BIN" ] && [ -x /opt/coord/coord ]; then
    BIN="/opt/coord/coord"
  fi
fi

if [ -n "$BIN" ] && [ -x "$BIN" ]; then
  NOW_ARGS=()
  if [ -n "${COORD_NOW_UTC:-}" ]; then
    if [[ "${COORD_NOW_UTC}" =~ ^[0-9]+$ ]]; then
      NOW_ARGS=(--now "$COORD_NOW_UTC")
    elif command -v python3 >/dev/null 2>&1; then
      NOW_EPOCH="$(python3 -c '
import datetime, sys
raw = sys.argv[1].strip()
iso = raw[:-1] + "+00:00" if raw.endswith("Z") else raw
dt = datetime.datetime.fromisoformat(iso)
if dt.tzinfo is None:
    dt = dt.replace(tzinfo=datetime.timezone.utc)
print(int(dt.timestamp()))
' "$COORD_NOW_UTC" 2>/dev/null || true)"
      if [[ "$NOW_EPOCH" =~ ^[0-9]+$ ]]; then
        NOW_ARGS=(--now "$NOW_EPOCH")
      fi
    fi
  fi
  if "$BIN" "$DB" boot-packet --compact --hook-json "${NOW_ARGS[@]}" 2>/dev/null; then
    exit 0
  fi
  [ -n "$EXPLICIT_BIN" ] && exit 0
fi

command -v python3 >/dev/null 2>&1 || exit 0

PY_CODE=$(cat <<'PY'
import datetime
import json
import os
import sqlite3
import sys
import urllib.parse

db_path = sys.argv[1]

ev = "SessionStart"
try:
    raw = sys.stdin.read()
    if raw.strip():
        data = json.loads(raw)
        if isinstance(data, dict) and data.get("hook_event_name"):
            ev = str(data["hook_event_name"])
except Exception:
    pass

try:
    uri = f"file:{urllib.parse.quote(os.path.abspath(db_path))}?mode=ro"
    conn = sqlite3.connect(uri, uri=True, timeout=0.5)
except Exception:
    sys.exit(0)


def query_all(sql: str, params: tuple = ()) -> list[tuple]:
    try:
        return conn.execute(sql, params).fetchall()
    except sqlite3.Error:
        return []


def parse_now_utc() -> datetime.datetime:
    override = os.environ.get("COORD_NOW_UTC", "").strip()
    if override:
        try:
            if override.isdigit():
                return datetime.datetime.fromtimestamp(int(override), tz=datetime.timezone.utc)
            iso = override[:-1] + "+00:00" if override.endswith("Z") else override
            dt = datetime.datetime.fromisoformat(iso)
            if dt.tzinfo is None:
                dt = dt.replace(tzinfo=datetime.timezone.utc)
            return dt.astimezone(datetime.timezone.utc)
        except Exception:
            pass
    return datetime.datetime.now(datetime.timezone.utc)


lines: list[str] = []

# 1. Pending owner answer items
pending_answers = query_all(
    "SELECT batch, ref, stage FROM answer_items "
    "WHERE stage IN ('sent', 'ack', 'progress') "
    "ORDER BY at DESC LIMIT 6"
)
if pending_answers:
    items = ", ".join(f"{b}/{r}({s})" for b, r, s in pending_answers)
    lines.append(f"Pending answers ({len(pending_answers)}): {items}")

# 2. Open actionable owner questions count (excludes parked/later items)
oq_cols = {r[1] for r in query_all("PRAGMA table_info(owner_questions)")}
if "kind" in oq_cols:
    open_oq_rows = query_all(
        "SELECT COUNT(*) FROM owner_questions "
        "WHERE status = 'open' AND kind != 'later' AND ref NOT LIKE 'P%'"
    )
else:
    open_oq_rows = query_all(
        "SELECT COUNT(*) FROM owner_questions "
        "WHERE status = 'open' AND ref NOT LIKE 'P%'"
    )
open_oq = open_oq_rows[0][0] if open_oq_rows else 0
if open_oq:
    lines.append(f"Open OQs: {open_oq}")

# 3. Unstaffed building tasks (normalizing legacy 'active' -> 'building')
unstaffed = query_all(
    "SELECT id FROM tracker_tasks "
    "WHERE state IN ('building', 'active') AND trim(who) = '' "
    "ORDER BY id ASC LIMIT 6"
)
if unstaffed:
    ids = ", ".join(r[0] for r in unstaffed)
    lines.append(f"Unstaffed building: {ids}")

# 4. Owner summaries (Asia/Bangkok slots; override via COORD_BRIEFING_SLOTS)
DEFAULT_BRIEFING_SLOTS = ("06:00", "12:00", "21:00")


def parse_briefing_slots() -> tuple[str, ...]:
    raw = os.environ.get("COORD_BRIEFING_SLOTS", "").strip()
    if not raw:
        return DEFAULT_BRIEFING_SLOTS
    slots: list[str] = []
    for part in raw.split(","):
        s = part.strip()
        if (
            len(s) == 5
            and s[2] == ":"
            and s[:2].isdigit()
            and s[3:].isdigit()
            and 0 <= int(s[:2]) <= 23
            and 0 <= int(s[3:]) <= 59
        ):
            slots.append(s)
    return tuple(slots) if slots else DEFAULT_BRIEFING_SLOTS


bkk = datetime.timezone(datetime.timedelta(hours=7))
now_bkk = parse_now_utc().astimezone(bkk)
today_str = now_bkk.strftime("%Y-%m-%d")
hhmm = now_bkk.strftime("%H:%M")
passed_slots = [s for s in parse_briefing_slots() if s <= hhmm]

latest_rows = query_all(
    "SELECT date, slot FROM owner_summaries "
    "WHERE status = 'published' "
    "ORDER BY date DESC, slot DESC LIMIT 1"
)
today_pub = {
    r[0]
    for r in query_all(
        "SELECT slot FROM owner_summaries WHERE date = ? AND status = 'published'",
        (today_str,),
    )
}
missing_slots = [s for s in passed_slots if s not in today_pub]

if latest_rows or missing_slots:
    summary_parts: list[str] = []
    if latest_rows:
        summary_parts.append(f"latest {latest_rows[0][0]} {latest_rows[0][1]}")
    if missing_slots:
        summary_parts.append("missing today: " + ", ".join(missing_slots))
    lines.append("Summary: " + "; ".join(summary_parts))

# 5. Studies ready for review & unstaffed accepted P0/P1 findings (fail-open on pre-v24 DBs)
study_parts: list[str] = []
if query_all("PRAGMA table_info(studies)"):
    ready_studies = query_all(
        "SELECT id FROM studies "
        "WHERE status = 'ready_for_review' "
        "ORDER BY updated_at DESC, id ASC"
    )
    if ready_studies:
        n_ready = len(ready_studies)
        ids = ", ".join(r[0] for r in ready_studies[:4])
        suffix = ", ..." if n_ready > 4 else ""
        word = "study" if n_ready == 1 else "studies"
        study_parts.append(f"{n_ready} {word} ready ({ids}{suffix})")

if query_all("PRAGMA table_info(study_findings)"):
    unstaffed_findings = query_all(
        "SELECT study_id, code FROM study_findings "
        "WHERE status = 'accepted' AND severity IN ('critical', 'high') "
        "AND trim(linked_task_id) = '' "
        "ORDER BY CASE severity WHEN 'critical' THEN 0 ELSE 1 END, study_id ASC, code ASC"
    )
    if unstaffed_findings:
        n_unf = len(unstaffed_findings)
        refs = ", ".join(f"{sid}/{code}" for sid, code in unstaffed_findings[:4])
        suffix = ", ..." if n_unf > 4 else ""
        word = "finding" if n_unf == 1 else "findings"
        study_parts.append(f"{n_unf} unstaffed P0/P1 {word} ({refs}{suffix})")

if study_parts:
    lines.append("Studies: " + "; ".join(study_parts))

conn.close()

lines.append("Coord skill: skills/coord/SKILL.md (+ vps.md).")
out = "\n".join(lines)

print(json.dumps({"hookSpecificOutput": {"hookEventName": ev, "additionalContext": out}}))
sys.exit(0)
PY
)

exec python3 -c "$PY_CODE" "$DB"
