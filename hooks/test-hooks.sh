#!/usr/bin/env bash
# Comprehensive, self-contained test suite for the Coordinator Hooks Suite.
# Creates a temporary SQLite DB matching coord.sqlite schema, mocks gh when needed,
# validates syntax, permissions, positive/negative cases, JSON schemas, exit codes,
# fail-open behavior, token budgets, and latency.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

CI_GUARD="$SCRIPT_DIR/coord-ci-guard.sh"
CHECKLIST="$SCRIPT_DIR/coord-event-checklist.sh"
REGROUND="$SCRIPT_DIR/coord-reground.sh"
TOOL_GUARD="$SCRIPT_DIR/coord-tool-guard.sh"
POST_NUDGE="$SCRIPT_DIR/coord-post-nudge.sh"

TMPDIR_TEST="$(mktemp -d)"
TMP_BRIEFS=()
cleanup() {
  rm -rf "$TMPDIR_TEST"
  for bf in "${TMP_BRIEFS[@]+"${TMP_BRIEFS[@]}"}"; do
    [ -n "$bf" ] && rm -f "$bf"
  done
}
trap cleanup EXIT

PASS=0
FAIL=0

pass() {
  PASS=$((PASS + 1))
  printf '  [PASS] %s\n' "$1"
}

fail() {
  FAIL=$((FAIL + 1))
  printf '  [FAIL] %s\n' "$1" >&2
  [ -n "${2:-}" ] && printf '         %s\n' "$2" >&2
}

# Run a hook with stdin JSON and capture stdout, stderr, exit code.
HOOK_OUT=""
HOOK_ERR=""
HOOK_RC=0
run_hook() {
  local script="$1"
  local input="$2"
  local out_f="$TMPDIR_TEST/out"
  local err_f="$TMPDIR_TEST/err"
  printf '%s' "$input" | "$script" >"$out_f" 2>"$err_f"
  HOOK_RC=$?
  HOOK_OUT="$(cat "$out_f")"
  HOOK_ERR="$(cat "$err_f")"
}

assert_exit() {
  local label="$1" expected="$2"
  if [ "$HOOK_RC" -eq "$expected" ]; then
    pass "$label"
  else
    fail "$label" "expected exit $expected, got $HOOK_RC (stdout='$HOOK_OUT' stderr='$HOOK_ERR')"
  fi
}

assert_silent_pass() {
  local label="$1"
  if [ "$HOOK_RC" -eq 0 ] && [ -z "$HOOK_OUT" ] && [ -z "$HOOK_ERR" ]; then
    pass "$label"
  else
    fail "$label" "expected silent exit 0, got rc=$HOOK_RC stdout='$HOOK_OUT' stderr='$HOOK_ERR'"
  fi
}

assert_blocked() {
  local label="$1" expected_sub="${2:-}"
  if [ "$HOOK_RC" -ne 2 ]; then
    fail "$label" "expected exit 2, got $HOOK_RC (stderr='$HOOK_ERR')"
    return
  fi
  if [ -n "$expected_sub" ] && [[ "$HOOK_ERR" != *"$expected_sub"* ]]; then
    fail "$label" "stderr missing '$expected_sub' (got: '$HOOK_ERR')"
    return
  fi
  pass "$label"
}

assert_json_ctx() {
  local label="$1" expected_event="$2" expected_sub="$3" forbidden_sub="${4:-}" max_words="${5:-80}"
  if [ "$HOOK_RC" -ne 0 ]; then
    fail "$label" "expected exit 0, got $HOOK_RC (stderr='$HOOK_ERR')"
    return
  fi
  local ev ctx words
  if ! ev=$(printf '%s' "$HOOK_OUT" | jq -er '.hookSpecificOutput.hookEventName' 2>/dev/null); then
    fail "$label" "invalid JSON or missing hookSpecificOutput.hookEventName: '$HOOK_OUT'"
    return
  fi
  if [ "$ev" != "$expected_event" ]; then
    fail "$label" "expected hookEventName='$expected_event', got '$ev'"
    return
  fi
  if ! ctx=$(printf '%s' "$HOOK_OUT" | jq -er '.hookSpecificOutput.additionalContext' 2>/dev/null); then
    fail "$label" "missing additionalContext: '$HOOK_OUT'"
    return
  fi
  if [ -n "$expected_sub" ] && [[ "$ctx" != *"$expected_sub"* ]]; then
    fail "$label" "additionalContext missing '$expected_sub' (got: '$ctx')"
    return
  fi
  if [ -n "$forbidden_sub" ] && [[ "$ctx" == *"$forbidden_sub"* ]]; then
    fail "$label" "additionalContext must NOT contain '$forbidden_sub' (got: '$ctx')"
    return
  fi
  words=$(printf '%s' "$ctx" | wc -w | tr -d ' ')
  if [ "$words" -gt "$max_words" ]; then
    fail "$label" "additionalContext too verbose: $words words > $max_words (got: '$ctx')"
    return
  fi
  pass "$label ($words words)"
}

bash_payload() {
  jq -n --arg c "$1" '{tool_name:"Bash",tool_input:{command:$c}}'
}

bash_post_payload() {
  local cmd="$1" is_err="${2:-false}"
  jq -n --arg c "$cmd" --argjson e "$is_err" \
    '{tool_name:"Bash",tool_input:{command:$c},tool_response:{is_error:$e}}'
}

# ---------------------------------------------------------------------------
# 0. Syntax & executable checks
# ---------------------------------------------------------------------------
printf '\n=== 0. Syntax & executable checks ===\n'
for f in "$CI_GUARD" "$CHECKLIST" "$REGROUND" "$TOOL_GUARD" "$POST_NUDGE" "$SCRIPT_DIR/test-hooks.sh"; do
  name="$(basename "$f")"
  if [ -x "$f" ]; then
    pass "$name is executable"
  else
    fail "$name is executable" "chmod +x missing"
  fi
  if bash -n "$f" 2>"$TMPDIR_TEST/syn.err"; then
    pass "$name passes bash -n"
  else
    fail "$name passes bash -n" "$(cat "$TMPDIR_TEST/syn.err")"
  fi
done

# ---------------------------------------------------------------------------
# Create temp coord.sqlite matching exact schema
# ---------------------------------------------------------------------------
DB="$TMPDIR_TEST/coord.sqlite"
QUIET_DB="$TMPDIR_TEST/quiet.sqlite"
MISSING_DB="$TMPDIR_TEST/does-not-exist.sqlite"

init_schema() {
  sqlite3 "$1" <<'SQL'
CREATE TABLE answer_batches (
    id TEXT PRIMARY KEY,
    digest TEXT NOT NULL,
    target TEXT NOT NULL,
    state TEXT NOT NULL,
    created INTEGER NOT NULL
) STRICT;

CREATE TABLE answer_items (
    batch TEXT NOT NULL REFERENCES answer_batches(id),
    ref TEXT NOT NULL,
    revision TEXT NOT NULL,
    question TEXT NOT NULL,
    choice TEXT NOT NULL,
    note TEXT NOT NULL,
    stage TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (batch, ref)
) STRICT;

CREATE TABLE owner_questions (
    ref TEXT PRIMARY KEY,
    task_id TEXT NOT NULL DEFAULT '',
    prs TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open', 'answered', 'closed')),
    kind TEXT NOT NULL DEFAULT 'q' CHECK (kind IN ('q', 'later')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE tracker_tasks (
    project TEXT NOT NULL,
    id TEXT NOT NULL,
    title TEXT NOT NULL,
    lane TEXT NOT NULL DEFAULT '',
    who TEXT NOT NULL DEFAULT '',
    next TEXT NOT NULL DEFAULT '',
    waits TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL,
    eta TEXT NOT NULL DEFAULT '',
    created TEXT NOT NULL DEFAULT '',
    touched TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (project, id)
) STRICT;

CREATE TABLE owner_summaries (
    edition_id   TEXT PRIMARY KEY,
    project      TEXT NOT NULL,
    date         TEXT NOT NULL,
    slot         TEXT NOT NULL CHECK (slot IN ('06:00', '12:00', '21:00')),
    status       TEXT NOT NULL DEFAULT 'published' CHECK (status IN ('published', 'missed')),
    shipped      INTEGER NOT NULL DEFAULT 0,
    takeaway     TEXT NOT NULL DEFAULT '',
    search_text  TEXT NOT NULL DEFAULT '',
    body         TEXT NOT NULL,
    published_at INTEGER NOT NULL,
    read_at      INTEGER,
    UNIQUE(project, date, slot)
);
SQL
}

init_schema "$DB"
init_schema "$QUIET_DB"

sqlite3 "$DB" <<'SQL'
INSERT INTO answer_batches VALUES ('B42', 'd1', 'main', 'sent', 1776200000);
INSERT INTO answer_batches VALUES ('B43', 'd2', 'main', 'sent', 1776210000);

INSERT INTO answer_items VALUES ('B42', 'OQ-9', 'r1', 'Ship button?', 'yes', '', 'progress', 1776215000);
INSERT INTO answer_items VALUES ('B42', 'OQ-10', 'r1', 'Color?', 'blue', '', 'ack', 1776214000);
INSERT INTO answer_items VALUES ('B43', 'OQ-11', 'r1', 'Retry?', 'yes', '', 'sent', 1776216000);
INSERT INTO answer_items VALUES ('B42', 'OQ-8', 'r1', 'Old done', 'yes', '', 'proved', 1776200000);

INSERT INTO owner_questions VALUES ('OQ-9', 'W101', '812', 'Ship button?', 'answered', 'q', 1776200000, 1776215000);
INSERT INTO owner_questions VALUES ('OQ-10', 'W102', '813', 'Color?', 'answered', 'q', 1776200000, 1776214000);
INSERT INTO owner_questions VALUES ('OQ-11', 'W103', '814', 'Retry?', 'open', 'q', 1776200000, 1776216000);
INSERT INTO owner_questions VALUES ('OQ-12', 'W104', '', 'Scope?', 'open', 'q', 1776200000, 1776216000);
INSERT INTO owner_questions VALUES ('OQ-LATER', 'W105', '', 'Deferred idea', 'open', 'later', 1776200000, 1776216000);
INSERT INTO owner_questions VALUES ('P3', 'W106', '', 'Parked item', 'open', 'q', 1776200000, 1776216000);

INSERT INTO tracker_tasks VALUES ('rsh-erp', 'W101', 'Ship button', 'ui', 'W1 abc123 pat-dev3', '', '', 'building', '', '', '');
INSERT INTO tracker_tasks VALUES ('rsh-erp', 'W200', 'Unstaffed fix', 'be', '', '', '', 'building', '', '', '');
INSERT INTO tracker_tasks VALUES ('rsh-erp', 'W201', 'Staffed fix', 'be', 'W2 def456 pat-dev2', '', '', 'building', '', '', '');
INSERT INTO tracker_tasks VALUES ('rsh-erp', 'W202', 'Done item', 'be', '', '', '', 'live', '', '', '');
INSERT INTO tracker_tasks VALUES ('rsh-erp', 'W203', 'Legacy active unstaffed', 'be', '', '', '', 'active', '', '', '');

INSERT INTO owner_summaries VALUES ('ed-1', 'rsh-erp', '2026-04-15', '06:00', 'published', 2, 'Good morning', '', '{}', 1776207600, NULL);
SQL

# ---------------------------------------------------------------------------
# 1. coord-ci-guard.sh
# ---------------------------------------------------------------------------
printf '\n=== 1. coord-ci-guard.sh ===\n'

# Mock gh binary for R3 and R5
MOCK_BIN="$TMPDIR_TEST/mock-bin"
mkdir -p "$MOCK_BIN"
cat > "$MOCK_BIN/gh" <<'MOCKGH'
#!/usr/bin/env bash
case "$1 $2" in
  "run view")
    case "${MOCK_R3_CASE:-block}" in
      block)
        echo '{"headSha":"aaaa1111","headBranch":"feat-x","workflowName":"CI","status":"in_progress","jobs":[{"conclusion":null}]}'
        ;;
      failed)
        echo '{"headSha":"aaaa1111","headBranch":"feat-x","workflowName":"CI","status":"in_progress","jobs":[{"conclusion":"failure"}]}'
        ;;
      action_required)
        echo '{"headSha":"aaaa1111","headBranch":"feat-x","workflowName":"CI","status":"in_progress","jobs":[{"conclusion":"action_required"}]}'
        ;;
      cancelled)
        echo '{"headSha":"aaaa1111","headBranch":"feat-x","workflowName":"CI","status":"in_progress","jobs":[{"conclusion":"cancelled"}]}'
        ;;
      twin|stale)
        echo '{"headSha":"aaaa1111","headBranch":"feat-x","workflowName":"CI","status":"in_progress","jobs":[{"conclusion":null}]}'
        ;;
    esac
    ;;
  "pr list")
    case "${MOCK_R3_CASE:-block}" in
      stale)
        echo '[{"headRefOid":"bbbb2222"}]'
        ;;
      *)
        echo '[{"headRefOid":"aaaa1111"}]'
        ;;
    esac
    ;;
  "run list")
    if [[ "$*" == *"main-backend-check.yml"* ]]; then
      if [ "${MOCK_R5_ACTIVE:-1}" = "1" ]; then
        echo '[{"status":"in_progress"},{"status":"completed"}]'
      else
        echo '[{"status":"completed"}]'
      fi
    else
      if [ "${MOCK_R3_CASE:-block}" = "twin" ]; then
        echo '[{"databaseId":99999,"workflowName":"CI","conclusion":"success"},{"databaseId":12345,"workflowName":"CI","conclusion":null}]'
      else
        echo '[{"databaseId":12345,"workflowName":"CI","conclusion":null}]'
      fi
    fi
    ;;
  *)
    echo '[]'
    ;;
esac
MOCKGH
chmod +x "$MOCK_BIN/gh"

# Normal commands pass silently
run_hook "$CI_GUARD" "$(bash_payload 'git status')"
assert_silent_pass "normal git status passes"

run_hook "$CI_GUARD" "$(bash_payload 'gh pr view 42')"
assert_silent_pass "normal gh pr view passes"

# R1: merge-check label
run_hook "$CI_GUARD" "$(bash_payload 'gh pr edit 42 --add-label merge-check')"
assert_blocked "R1 blocks --add-label merge-check" "BLOCKED by coord-ci-guard"

run_hook "$CI_GUARD" "$(bash_payload 'gh api repos/royalsilkholidays/rsh-erp/issues/42/labels -f labels[]=merge-check')"
assert_blocked "R1 blocks api /labels merge-check" "BLOCKED by coord-ci-guard"

run_hook "$CI_GUARD" "$(bash_payload 'gh label create merge-check')"
assert_blocked "R1 blocks gh label create merge-check" "BLOCKED by coord-ci-guard"

run_hook "$CI_GUARD" "$(bash_payload 'gh pr edit 42 --add-label bug')"
assert_silent_pass "R1 allows other labels"

# R2: gh run rerun
run_hook "$CI_GUARD" "$(bash_payload 'gh run rerun 12345')"
assert_blocked "R2 blocks gh run rerun without --failed/--job" "BLOCKED by coord-ci-guard"

run_hook "$CI_GUARD" "$(bash_payload 'gh run rerun 12345 --failed')"
assert_silent_pass "R2 allows gh run rerun --failed"

run_hook "$CI_GUARD" "$(bash_payload 'gh run rerun --job 98765')"
assert_silent_pass "R2 allows gh run rerun --job"

# R3: gh run cancel
PATH="$MOCK_BIN:$PATH" MOCK_R3_CASE=block run_hook "$CI_GUARD" "$(bash_payload 'gh run cancel 12345')"
assert_blocked "R3 blocks cancel with 0 failed, 0 twin, current head" "BLOCKED by coord-ci-guard"

PATH="$MOCK_BIN:$PATH" MOCK_R3_CASE=failed run_hook "$CI_GUARD" "$(bash_payload 'gh run cancel 12345')"
assert_silent_pass "R3 allows cancel when failed jobs > 0"

PATH="$MOCK_BIN:$PATH" MOCK_R3_CASE=action_required run_hook "$CI_GUARD" "$(bash_payload 'gh run cancel 12345')"
assert_silent_pass "R3 treats action_required as a failed CI conclusion"

PATH="$MOCK_BIN:$PATH" MOCK_R3_CASE=cancelled run_hook "$CI_GUARD" "$(bash_payload 'gh run cancel 12345')"
assert_silent_pass "R3 treats cancelled as a failed CI conclusion"

PATH="$MOCK_BIN:$PATH" MOCK_R3_CASE=twin run_hook "$CI_GUARD" "$(bash_payload 'gh run cancel 12345')"
assert_silent_pass "R3 allows cancel when twin success exists"

PATH="$MOCK_BIN:$PATH" MOCK_R3_CASE=stale run_hook "$CI_GUARD" "$(bash_payload 'gh run cancel 12345')"
assert_silent_pass "R3 allows cancel when head is stale"

# R4: gh variable set mentioning boat
run_hook "$CI_GUARD" "$(bash_payload 'gh variable set BOAT_ENABLE true')"
assert_blocked "R4 blocks gh variable set BOAT_ENABLE" "BLOCKED by coord-ci-guard"

run_hook "$CI_GUARD" "$(bash_payload 'gh variable set my_Boat_flag 1')"
assert_blocked "R4 blocks mixed-case boat variable" "BLOCKED by coord-ci-guard"

run_hook "$CI_GUARD" "$(bash_payload 'gh variable set DEPLOY_MODE fast')"
assert_silent_pass "R4 allows non-boat variable set"

# R5: gh workflow run main-backend-check
PATH="$MOCK_BIN:$PATH" MOCK_R5_ACTIVE=1 run_hook "$CI_GUARD" "$(bash_payload 'gh workflow run main-backend-check.yml')"
assert_blocked "R5 blocks main-backend-check when active run exists" "BLOCKED by coord-ci-guard"

PATH="$MOCK_BIN:$PATH" MOCK_R5_ACTIVE=0 run_hook "$CI_GUARD" "$(bash_payload 'gh workflow run main-backend-check.yml')"
assert_silent_pass "R5 allows main-backend-check when all runs completed"

# R6: paseo run + scp /tmp/*.md without DRAFT
BRIEF_BAD="/tmp/coord-hook-test-bad-$$.md"
BRIEF_DRAFT="/tmp/coord-hook-test-draft-$$.md"
BRIEF_RO="/tmp/coord-hook-test-ro-$$.md"
TMP_BRIEFS=("$BRIEF_BAD" "$BRIEF_DRAFT" "$BRIEF_RO")

printf 'Implement W101 and open a PR with gh pr create.\n' > "$BRIEF_BAD"
printf 'Implement W101 and open a DRAFT PR with gh pr create --draft.\n' > "$BRIEF_DRAFT"
printf 'This is a read-only audit of PR #812 (no pushes, no PRs).\n' > "$BRIEF_RO"

run_hook "$CI_GUARD" "$(bash_payload "scp $BRIEF_BAD pat-dev3:$BRIEF_BAD && paseo run --host pat-dev3 'read $BRIEF_BAD'")"
assert_blocked "R6 blocks PR brief without DRAFT" "DRAFT"

run_hook "$CI_GUARD" "$(bash_payload "scp $BRIEF_DRAFT pat-dev3:$BRIEF_DRAFT && paseo run --host pat-dev3 'read $BRIEF_DRAFT'")"
assert_silent_pass "R6 allows PR brief with DRAFT"

run_hook "$CI_GUARD" "$(bash_payload "scp $BRIEF_RO pat-dev3:$BRIEF_RO && paseo run --host pat-dev3 'read $BRIEF_RO'")"
assert_silent_pass "R6 allows read-only brief"

# ---------------------------------------------------------------------------
# 2. coord-event-checklist.sh
# ---------------------------------------------------------------------------
printf '\n=== 2. coord-event-checklist.sh ===\n'

run_hook "$CHECKLIST" '{"prompt":"Check status of W101 and report back"}'
assert_silent_pass "normal prompt emits nothing"

run_hook "$CHECKLIST" '{"prompt":"Shared memory configured and ordered properly"}'
assert_silent_pass "SHARED/configured/ordered do not false-trigger RED"

run_hook "$CHECKLIST" '{"prompt":"[owner-answers batch=B42] OQ-9: yes"}'
assert_json_ctx "trigger a) [owner-answers" "UserPromptSubmit" "coord-feedback ack <batch> all" "" 80

run_hook "$CHECKLIST" '{"prompt":"[coord-summary-schedule] 12:00 slot due"}'
assert_json_ctx "trigger b) [coord-summary-schedule]" "UserPromptSubmit" "coord.owner_summary.v1" "" 80

run_hook "$CHECKLIST" '{"prompt":"[owner-summary-trigger] manual run"}'
assert_json_ctx "trigger b) [owner-summary-trigger]" "UserPromptSubmit" "coord briefing publish" "" 80

run_hook "$CHECKLIST" '{"prompt":"PR #812 is CI-GREEN and appended to train"}'
assert_json_ctx "trigger c) CI-GREEN (no merge-check text)" "UserPromptSubmit" "skipped != pass" "merge-check" 80

run_hook "$CHECKLIST" '{"prompt":"[train] PR #812 GREEN"}'
assert_json_ctx "trigger c) [train] GREEN" "UserPromptSubmit" "/verify PASS at <sha40>" "merge-check" 80

run_hook "$CHECKLIST" '{"prompt":"CI RED on PR #812 backend shard"}'
assert_json_ctx "trigger d) CI RED" "UserPromptSubmit" "failing job log" "" 80

run_hook "$CHECKLIST" '{"prompt":"possible flake on e2e job"}'
assert_json_ctx "trigger d) flake" "UserPromptSubmit" "flake/infra" "" 80

run_hook "$CHECKLIST" '{"prompt":"Worker posted screenshots after /Verify"}'
assert_json_ctx "trigger e) case-insensitive /verify + screenshots" "UserPromptSubmit" "sha40" "" 80

run_hook "$CHECKLIST" '{"prompt":"Worker posted READY and VERDICT APPROVE"}'
assert_json_ctx "trigger f) READY/VERDICT" "UserPromptSubmit" "THREADS 0" "" 80

# Trigger g) Study protocol (commissioned audits, architecture plans, research studies)
run_hook "$CHECKLIST" '{"prompt":"Please run a CI audit on our backend workflows"}'
assert_json_ctx "trigger g) CI audit" "UserPromptSubmit" "coord study create" "" 60

run_hook "$CHECKLIST" '{"prompt":"Commission an architecture audit of crates/intake"}'
assert_json_ctx "trigger g) architecture audit" "UserPromptSubmit" "skills/coord/audits.md" "" 60

run_hook "$CHECKLIST" '{"prompt":"We need a tooling audit for build speed"}'
assert_json_ctx "trigger g) tooling audit" "UserPromptSubmit" "visual.json" "" 60

run_hook "$CHECKLIST" '{"prompt":"Assign W2 to run a security audit on auth endpoints"}'
assert_json_ctx "trigger g) assign ... audit" "UserPromptSubmit" "ready_for_review" "" 60

run_hook "$CHECKLIST" '{"prompt":"Write an architecture plan for the Studies Hub"}'
assert_json_ctx "trigger g) architecture plan" "UserPromptSubmit" "coord study create" "" 60

run_hook "$CHECKLIST" '{"prompt":"Start a research study on SQLite WAL contention"}'
assert_json_ctx "trigger g) research study" "UserPromptSubmit" "coord.study_visual.v1" "" 60

run_hook "$CHECKLIST" '{"prompt":"Todo: inspect the audit log for W101"}'
assert_silent_pass "trigger g) silent on casual mention of todo/audit log"

run_hook "$CHECKLIST" '{"prompt":"Run tests now. Inspect the audit table later."}'
assert_silent_pass "trigger g) does not cross sentence boundary to false-trigger"

run_hook "$CHECKLIST" '{"prompt":"Review PR #812 and post the summary"}'
assert_silent_pass "trigger g) silent on normal PR review prompt"

# ---------------------------------------------------------------------------
# 3. coord-reground.sh
# ---------------------------------------------------------------------------
printf '\n=== 3. coord-reground.sh ===\n'

# Explicit non-executable path isolates Python fallback projection tests even when `coord` is on PATH.
NO_COORD_BIN="$TMPDIR_TEST/no-coord-bin"

COORD_DB="$MISSING_DB" COORD_BIN="$NO_COORD_BIN" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_silent_pass "missing DB fails open silently"

# 2026-04-15T06:00:00Z = 13:00 Asia/Bangkok -> 06:00 published, 12:00 missing!
COORD_DB="$DB" COORD_BIN="$NO_COORD_BIN" COORD_NOW_UTC="2026-04-15T06:00:00Z" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "populated DB includes pending answers" "SessionStart" "Pending answers (3):" "" 80
assert_json_ctx "populated DB includes actionable open OQs only (excludes later and P%)" "SessionStart" "Open OQs: 2" "" 80
assert_json_ctx "populated DB includes unstaffed building and legacy active tasks" "SessionStart" "Unstaffed building: W200, W203" "" 80
assert_json_ctx "populated DB flags missing 12:00 BKK slot" "SessionStart" "missing today: 12:00" "" 80
assert_json_ctx "populated DB ends with Coord skill line" "SessionStart" "Coord skill: skills/coord/SKILL.md (+ vps.md)." "" 80

# Custom COORD_BRIEFING_SLOTS override at 13:00 BKK -> 06:00 published, 10:00 missing, 15:00 not yet passed
COORD_DB="$DB" COORD_BIN="$NO_COORD_BIN" COORD_NOW_UTC="2026-04-15T06:00:00Z" COORD_BRIEFING_SLOTS="06:00,10:00,15:00" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "COORD_BRIEFING_SLOTS override flags custom missing slot" "SessionStart" "missing today: 10:00" "12:00" 80

# 2026-04-14T22:00:00Z = 05:00 Asia/Bangkok on 2026-04-15 -> no slots passed yet
COORD_DB="$DB" COORD_BIN="$NO_COORD_BIN" COORD_NOW_UTC="2026-04-14T22:00:00Z" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "before 06:00 BKK has no missing slots" "SessionStart" "latest 2026-04-15 06:00" "missing today" 80

# Quiet DB omits empty sections
COORD_DB="$QUIET_DB" COORD_BIN="$NO_COORD_BIN" COORD_NOW_UTC="2026-04-14T22:00:00Z" run_hook "$REGROUND" '{"hook_event_name":"Compact"}'
assert_json_ctx "quiet DB stays minimal and echoes event name" "Compact" "Coord skill: skills/coord/SKILL.md (+ vps.md)." "Pending answers" 20

# Pre-v24 DB (no studies/study_findings tables) fails open cleanly with no Studies line
COORD_DB="$DB" COORD_BIN="$NO_COORD_BIN" COORD_NOW_UTC="2026-04-15T06:00:00Z" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "pre-v24 DB omits Studies line cleanly" "SessionStart" "Coord skill: skills/coord/SKILL.md (+ vps.md)." "Studies:" 80

# Create v24 DB with studies and study_findings tables
V24_DB="$TMPDIR_TEST/coord-v24.sqlite"
V24_EMPTY_DB="$TMPDIR_TEST/coord-v24-empty.sqlite"
init_schema "$V24_DB"
init_schema "$V24_EMPTY_DB"

init_studies_schema() {
  sqlite3 "$1" <<'SQL'
CREATE TABLE studies (
    id TEXT PRIMARY KEY,
    project TEXT NOT NULL,
    kind TEXT NOT NULL,
    domain TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    title TEXT NOT NULL,
    executive_summary TEXT NOT NULL DEFAULT '',
    recommendation TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL
);

CREATE TABLE study_findings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    study_id TEXT NOT NULL,
    code TEXT NOT NULL,
    severity TEXT NOT NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'open',
    linked_task_id TEXT NOT NULL DEFAULT '',
    UNIQUE (study_id, code)
);
SQL
}

init_studies_schema "$V24_DB"
init_studies_schema "$V24_EMPTY_DB"

sqlite3 "$V24_DB" <<'SQL'
INSERT INTO studies VALUES ('PLN-018', 'rsh-erp', 'plan', 'product', 'ready_for_review', 'Studies Hub', 'Summary', 'Rec', 1776216000);
INSERT INTO studies VALUES ('AUD-042', 'rsh-erp', 'audit', 'ci', 'ready_for_review', 'CI Audit', 'Summary', 'Rec', 1776215000);
INSERT INTO studies VALUES ('AUD-043', 'rsh-erp', 'audit', 'ci', 'ready_for_review', 'Empty Audit', 'Summary', 'Rec', 1776214000);
INSERT INTO studies VALUES ('AUD-041', 'rsh-erp', 'audit', 'database', 'accepted', 'DB Audit', 'Summary', 'Rec', 1776213000);
INSERT INTO studies VALUES ('RES-011', 'rsh-erp', 'research', 'performance', 'in_progress', 'Cache Research', '', '', 1776212000);

INSERT INTO study_findings (study_id, code, severity, title, status, linked_task_id) VALUES
  ('AUD-041', 'C1', 'critical', 'Missing index', 'accepted', ''),
  ('AUD-042', 'C1', 'high', 'Uncached NuGet', 'accepted', ''),
  ('AUD-042', 'C2', 'high', 'Template DB', 'tasked', 'W300'),
  ('AUD-042', 'C3', 'medium', 'Open linked finding', 'open', 'W301'),
  ('AUD-042', 'C4', 'low', 'Already fixed finding', 'fixed', 'W302'),
  ('AUD-042', 'C5', 'medium', 'Accepted medium unstaffed', 'accepted', ''),
  ('AUD-041', 'C2', 'critical', 'Open unaccepted critical', 'open', '');
SQL

COORD_DB="$V24_DB" COORD_BIN="$NO_COORD_BIN" COORD_NOW_UTC="2026-04-14T22:00:00Z" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "v24 DB reports ready studies count" "SessionStart" "3 studies ready (PLN-018, AUD-042, AUD-043)" "" 80
assert_json_ctx "v24 DB reports unstaffed accepted P0/P1 findings only" "SessionStart" "2 unstaffed P0/P1 findings (AUD-041/C1, AUD-042/C1)" "C5" 80

# v24 DB with zero actionable studies/findings omits Studies line
COORD_DB="$V24_EMPTY_DB" COORD_BIN="$NO_COORD_BIN" COORD_NOW_UTC="2026-04-14T22:00:00Z" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "v24 DB with 0 actionable studies omits Studies line" "SessionStart" "Coord skill: skills/coord/SKILL.md (+ vps.md)." "Studies:" 20

# Native coord boot-packet delegation via COORD_BIN and PATH
MOCK_COORD_DIR="$TMPDIR_TEST/mock-coord-bin"
mkdir -p "$MOCK_COORD_DIR"
MOCK_COORD="$MOCK_COORD_DIR/coord"
cat > "$MOCK_COORD" <<'MOCKCOORD'
#!/usr/bin/env bash
set -euo pipefail
DB_ARG="$1"
shift
SUB="$1"
shift
ARGS="$*"
STDIN_DATA="$(cat)"
EV="$(python3 -c '
import json, sys
raw = sys.argv[1].strip()
ev = "SessionStart"
if raw:
    try:
        ev = json.loads(raw).get("hook_event_name") or ev
    except Exception:
        pass
print(ev)
' "$STDIN_DATA")"
printf '{"hookSpecificOutput":{"hookEventName":"%s","additionalContext":"MOCK_BOOT_PACKET db=%s sub=%s args=%s"}}\n' "$EV" "$DB_ARG" "$SUB" "$ARGS"
MOCKCOORD
chmod +x "$MOCK_COORD"

FAIL_COORD="$TMPDIR_TEST/fail-coord"
cat > "$FAIL_COORD" <<'FAILCOORD'
#!/usr/bin/env bash
exit 1
FAILCOORD
chmod +x "$FAIL_COORD"

COORD_DB="$DB" COORD_BIN="$MOCK_COORD" run_hook "$REGROUND" '{"hook_event_name":"Compact"}'
assert_json_ctx "COORD_BIN delegates to coord boot-packet --compact --hook-json" "Compact" "MOCK_BOOT_PACKET db=$DB sub=boot-packet args=--compact --hook-json" "" 40

COORD_DB="$DB" COORD_BIN="$MOCK_COORD" COORD_NOW_UTC="1776216000" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "COORD_BIN forwards numeric COORD_NOW_UTC via --now" "SessionStart" "--compact --hook-json --now 1776216000" "" 40

COORD_DB="$DB" PATH="$MOCK_COORD_DIR:$PATH" COORD_NOW_UTC="" COORD_BRIEFING_SLOTS="" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "PATH coord delegates to boot-packet when no test clock overrides" "SessionStart" "MOCK_BOOT_PACKET db=$DB sub=boot-packet args=--compact --hook-json" "" 40

COORD_DB="$DB" PATH="$MOCK_COORD_DIR:$PATH" COORD_NOW_UTC="1776216000" COORD_BRIEFING_SLOTS="" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "PATH coord delegates to boot-packet with numeric COORD_NOW_UTC" "SessionStart" "MOCK_BOOT_PACKET db=$DB sub=boot-packet args=--compact --hook-json --now 1776216000" "" 40

COORD_DB="$DB" PATH="$MOCK_COORD_DIR:$PATH" COORD_NOW_UTC="2026-04-15T06:00:00Z" COORD_BRIEFING_SLOTS="" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "PATH coord delegates to boot-packet with ISO COORD_NOW_UTC converted to epoch" "SessionStart" "MOCK_BOOT_PACKET db=$DB sub=boot-packet args=--compact --hook-json --now 1776232800" "" 40

COORD_DB="$DB" PATH="$MOCK_COORD_DIR:$PATH" COORD_NOW_UTC="2026-04-15T06:00:00Z" COORD_BRIEFING_SLOTS="06:00,10:00,15:00" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_json_ctx "COORD_BRIEFING_SLOTS override still falls back to Python projection" "SessionStart" "missing today: 10:00" "MOCK_BOOT_PACKET" 80

COORD_DB="$DB" COORD_BIN="$FAIL_COORD" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
assert_silent_pass "failing explicit COORD_BIN fails open silently"

REAL_COORD_BIN="$SCRIPT_DIR/../target/debug/coord"
if [ -x "$REAL_COORD_BIN" ]; then
  V25_DB="$TMPDIR_TEST/coord-v25.sqlite"
  "$REAL_COORD_BIN" "$V25_DB" checkpoint set --focus "PR #1842" --watching "CI green" --orders "Hold prod" --next "Advance train" --project "acme/demo" >/dev/null
  COORD_DB="$V25_DB" COORD_BIN="$REAL_COORD_BIN" COORD_REPO="acme/demo" COORD_NOW_UTC="1776216000" run_hook "$REGROUND" '{"hook_event_name":"Compact"}'
  assert_json_ctx "real coord binary boot-packet emits Focus from v25 checkpoint" "Compact" "Focus: PR #1842" "" 120
  assert_json_ctx "real coord binary boot-packet emits Orders from v25 checkpoint" "Compact" "Orders: Hold prod" "" 120
  COORD_DB="$V25_DB" PATH="$(dirname "$REAL_COORD_BIN"):$PATH" COORD_BIN="" COORD_REPO="acme/demo" COORD_NOW_UTC="2026-04-15T06:00:00Z" run_hook "$REGROUND" '{"hook_event_name":"SessionStart"}'
  assert_json_ctx "PATH real coord binary delegates boot-packet with ISO COORD_NOW_UTC" "SessionStart" "Focus: PR #1842" "" 120
fi

# ---------------------------------------------------------------------------
# 4. coord-tool-guard.sh
# ---------------------------------------------------------------------------
printf '\n=== 4. coord-tool-guard.sh ===\n'

# Rule (a): obsolete Mac oq flags
run_hook "$TOOL_GUARD" "$(bash_payload 'coord oq add OQ-1 "Title" --tradeoff "pro vs con"')"
assert_blocked "Rule a) Bash --tradeoff blocked" "coord oq add/update REF"

run_hook "$TOOL_GUARD" "$(bash_payload 'oq question OQ-1 "Old syntax"')"
assert_blocked "Rule a) Bash oq question blocked" "coord oq add/update REF"

run_hook "$TOOL_GUARD" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"oq","input":{"args":["add","OQ-1","--tradeoff","x"]}}}'
assert_blocked "Rule a) MCP oq --tradeoff blocked" "coord oq add/update REF"

run_hook "$TOOL_GUARD" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"oq","input":{"args":["question","OQ-1"]}}}'
assert_blocked "Rule a) MCP oq question blocked" "coord oq add/update REF"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord oq add OQ-1 "Title" --choice "a:Option A|b:Option B" --rec a --why "Faster"')"
assert_silent_pass "Rule a) valid VPS oq add allowed"

# Rule (b): raw worker mockup path without --mockup
run_hook "$TOOL_GUARD" "$(bash_payload 'coord oq add OQ-1 "UI" --body "See /home/pat/mockups/pricing/v1.png"')"
assert_blocked "Rule b) Bash /home/pat/mockups/ without --mockup blocked" "--mockup <slug>"

run_hook "$TOOL_GUARD" "$(bash_payload 'oq update OQ-1 --body "Check /home/limitrack/mockups/demo.png"')"
assert_blocked "Rule b) Bash /home/limitrack/mockups/ without --mockup blocked" "--mockup <slug>"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord oq add OQ-1 "UI" --body "See /home/pat/mockups/pricing/v1.png" --mockup pricing')"
assert_silent_pass "Rule b) Bash with --mockup allowed"

run_hook "$TOOL_GUARD" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"oq","input":{"args":["update","OQ-1","--body","Look at /home/pat/mockups/foo.png"]}}}'
assert_blocked "Rule b) MCP oq raw mockup path without input.mockup blocked" "--mockup <slug>"

run_hook "$TOOL_GUARD" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"oq","input":{"args":["update","OQ-1","--body","Look at /home/pat/mockups/foo.png"],"mockup":"foo"}}}'
assert_silent_pass "Rule b) MCP oq with input.mockup allowed"

# Rule (d): long oq add/update --body (>350 chars) without --explainer-json or --mockup
BODY_350="$(python3 -c 'print("a" * 350)')"
BODY_351="$(python3 -c 'print("a" * 351)')"
EXPECTED_LONG_BODY_ERR="BLOCKED by coord-tool-guard: oq body is 351 chars (>350) without --explainer-json. Keep --body to 1-2 short sentences (<=350 chars) and put rules, numbered points, options, or trade-offs into --explainer-json (MetricStrip, StepTimeline, OptionMatrix, RiskList, BeforeAfter)."

run_hook "$TOOL_GUARD" "$(bash_payload "coord oq add OQ-1 \"Short\" --body \"$BODY_350\"")"
assert_silent_pass "Rule d) Bash add <=350 chars allowed"

run_hook "$TOOL_GUARD" "$(bash_payload "coord oq add OQ-1 \"Long\" --body \"$BODY_351\"")"
assert_blocked "Rule d) Bash add >350 without explainer blocked" "$EXPECTED_LONG_BODY_ERR"

run_hook "$TOOL_GUARD" "$(bash_payload "oq update OQ-1 --body=\"$BODY_351\"")"
assert_blocked "Rule d) Bash update --body= >350 without explainer blocked" "$EXPECTED_LONG_BODY_ERR"

run_hook "$TOOL_GUARD" "$(bash_payload "coord oq add OQ-1 \"Long\" --body \"$BODY_351\" --explainer-json @/tmp/e.json")"
assert_silent_pass "Rule d) Bash add >350 with --explainer-json allowed"

run_hook "$TOOL_GUARD" "$(bash_payload "coord oq add OQ-1 \"Long\" --body \"$BODY_351\" --mockup pricing")"
assert_silent_pass "Rule d) Bash add >350 with --mockup allowed"

run_hook "$TOOL_GUARD" "$(bash_payload "coord oq add OQ-1 \"Long\" --body \"$BODY_351\" --kind later")"
assert_silent_pass "Rule d) Bash add >350 with --kind later allowed"

MCP_OQ_LONG_NO_EXP="$(jq -n --arg b "$BODY_351" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"oq",input:{args:["add","OQ-1","Long","--body",$b]}}}')"
run_hook "$TOOL_GUARD" "$MCP_OQ_LONG_NO_EXP"
assert_blocked "Rule d) MCP coord_write add >350 without explainer blocked" "$EXPECTED_LONG_BODY_ERR"

MCP_OQ_UPD_LONG_NO_EXP="$(jq -n --arg b "$BODY_351" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"oq",input:{args:["update","OQ-1","--body",$b]}}}')"
run_hook "$TOOL_GUARD" "$MCP_OQ_UPD_LONG_NO_EXP"
assert_blocked "Rule d) MCP coord_write update >350 without explainer blocked" "$EXPECTED_LONG_BODY_ERR"

MCP_OQ_LONG_WITH_EXP="$(jq -n --arg b "$BODY_351" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"oq",input:{args:["add","OQ-1","Long","--body",$b],explainer:{schema:"coord.question_explainer.v1",blocks:[{type:"SummaryCallout",text:"ok"}]}}}}')"
run_hook "$TOOL_GUARD" "$MCP_OQ_LONG_WITH_EXP"
assert_silent_pass "Rule d) MCP coord_write >350 with input.explainer allowed"

MCP_OQ_LONG_WITH_MOCKUP="$(jq -n --arg b "$BODY_351" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"oq",input:{args:["add","OQ-1","Long","--body",$b],mockup:"pricing"}}}')"
run_hook "$TOOL_GUARD" "$MCP_OQ_LONG_WITH_MOCKUP"
assert_silent_pass "Rule d) MCP coord_write >350 with input.mockup allowed"

MCP_OQ_LONG_LATER="$(jq -n --arg b "$BODY_351" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"oq",input:{args:["add","OQ-1","Long","--body",$b,"--kind","later"]}}}')"
run_hook "$TOOL_GUARD" "$MCP_OQ_LONG_LATER"
assert_silent_pass "Rule d) MCP coord_write >350 with --kind later allowed"

# Rule (c): control-plane VPS guard matrix
# Blocked local commands (COORD_CONTROL_PLANE_GUARD=1)
BLOCKED_LOCAL_CMDS=(
  "git worktree add /home/coord/wt-foo origin/main"
  "cd ~/src/rsh-erp && git -C ~/src/rsh-erp worktree add /home/coord/wt-bar origin/main"
  "git fetch && bun install"
  "FOO=1 timeout 60 nice -n 5 bun test"
  "bunx playwright test"
  "npm ci"
  "npx tsc --noEmit"
  "pnpm build"
  "yarn test"
  "dotnet test"
  "dotnet build src/App.csproj"
  "cargo test --workspace"
  "cargo +nightly clippy"
  "next build"
  "playwright test"
  "vitest run"
  "jest"
  "tsc --noEmit"
  "eslint ."
  "model-proof"
  "python3 scripts/model_proof.py"
  "tear"
  "flock /tmp/x.lock -c 'bun test'"
)
for bcmd in "${BLOCKED_LOCAL_CMDS[@]}"; do
  COORD_CONTROL_PLANE_GUARD=1 run_hook "$TOOL_GUARD" "$(bash_payload "$bcmd")"
  assert_blocked "Rule c) blocks local: $bcmd" "5.8 GiB control-plane VPS"
done

# Allowed commands on control-plane VPS (COORD_CONTROL_PLANE_GUARD=1)
ALLOWED_VPS_CMDS=(
  "git worktree list"
  "git worktree remove /home/coord/wt-foo"
  "git worktree prune"
  "git -C ~/src/rsh-erp status"
  "paseo run --host pat-dev3 -- bun test"
  "ssh pat-dev3 'cd ~/src/rsh-erp && bun test'"
  "ssh pat-dev3 \"git worktree add /tmp/wt origin/main\" && git -C ~/src/rsh-erp status"
  "scp /tmp/brief.md pat-dev3:/tmp/brief.md"
  "rsync -av /tmp/x pat-dev3:/tmp/x"
  "bun --version"
  "git fetch && echo done"
)
for acmd in "${ALLOWED_VPS_CMDS[@]}"; do
  COORD_CONTROL_PLANE_GUARD=1 run_hook "$TOOL_GUARD" "$(bash_payload "$acmd")"
  assert_silent_pass "Rule c) allows: $acmd"
done

# Heredoc containing build commands must NOT false-trigger
HEREDOC_CMD=$'cat <<\'EOF\' > /tmp/brief.md\nRun bun test and cargo test on pat-dev3.\nbun install\nEOF'
COORD_CONTROL_PLANE_GUARD=1 run_hook "$TOOL_GUARD" "$(bash_payload "$HEREDOC_CMD")"
assert_silent_pass "Rule c) allows heredoc mentioning bun install / cargo test"

# Disabled guard allows local bun test
COORD_CONTROL_PLANE_GUARD=0 run_hook "$TOOL_GUARD" "$(bash_payload 'bun test')"
assert_silent_pass "Rule c) disabled when COORD_CONTROL_PLANE_GUARD=0"

# Env overrides: COORD_MOCKUP_REMOTE_DIR and COORD_CONTROL_PLANE_HOST
COORD_MOCKUP_REMOTE_DIR="/srv/custom/mockups" run_hook "$TOOL_GUARD" "$(bash_payload 'coord oq add OQ-1 "UI" --body "See /srv/custom/mockups/pricing/v1.png"')"
assert_blocked "Rule b) custom COORD_MOCKUP_REMOTE_DIR without --mockup blocked" "--mockup <slug>"

COORD_MOCKUP_REMOTE_DIR="/srv/custom/mockups" run_hook "$TOOL_GUARD" "$(bash_payload 'coord oq add OQ-1 "UI" --body "See /srv/custom/mockups/pricing/v1.png" --mockup pricing')"
assert_silent_pass "Rule b) custom COORD_MOCKUP_REMOTE_DIR with --mockup allowed"

CURRENT_SHORT_HOST="$(python3 -c 'import socket; print(socket.gethostname().split(".")[0])')"
COORD_CONTROL_PLANE_GUARD="" COORD_CONTROL_PLANE_HOST="$CURRENT_SHORT_HOST" run_hook "$TOOL_GUARD" "$(bash_payload 'bun test')"
assert_blocked "Rule c) COORD_CONTROL_PLANE_HOST matching current host blocks local build" "$CURRENT_SHORT_HOST is a 5.8 GiB control-plane VPS"

COORD_CONTROL_PLANE_GUARD="" COORD_CONTROL_PLANE_HOST="nonmatching-control-host-xyz" run_hook "$TOOL_GUARD" "$(bash_payload 'bun test')"
assert_silent_pass "Rule c) COORD_CONTROL_PLANE_HOST non-matching host allows local build"

# Rule (e): Study digestibility & artifact path guard (Bash + MCP coord_write)
SUM_280="$(python3 -c 'print("s" * 280)')"
SUM_281="$(python3 -c 'print("s" * 281)')"
REC_220="$(python3 -c 'print("r" * 220)')"
REC_221="$(python3 -c 'print("r" * 221)')"
NAR_420="$(python3 -c 'print("n" * 420)')"
NAR_421="$(python3 -c 'print("n" * 421)')"
NAR_1000="$(python3 -c 'print("e" * 1000)')"

# e.1) ready_for_review without --visual-json / input.visual
run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update AUD-042 --status ready_for_review --summary "Short" --recommendation "Approve"')"
assert_blocked "Rule e) Bash ready_for_review without --visual-json blocked" "--visual-json"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update AUD-042 --status=ready_for_review --visual-json=""')"
assert_blocked "Rule e) Bash ready_for_review with empty --visual-json blocked" "--visual-json"

run_hook "$TOOL_GUARD" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"study","input":{"action":"update","id":"AUD-042","status":"ready_for_review","executive_summary":"Short","recommendation":"Approve"}}}'
assert_blocked "Rule e) MCP ready_for_review without input.visual blocked" "--visual-json"

run_hook "$TOOL_GUARD" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"study","input":{"action":"update","id":"AUD-042","status":"ready_for_review","visual":{"schema":"coord.study_visual.v1","blocks":[]}}}}'
assert_blocked "Rule e) MCP ready_for_review with empty blocks blocked" "--visual-json"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update AUD-042 --status in_progress --summary "In flight"')"
assert_silent_pass "Rule e) Bash non-ready_for_review without --visual-json allowed"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update AUD-042 --status ready_for_review --summary "Short" --recommendation "Approve" --visual-json @/tmp/nonexistent-visual.json')"
assert_silent_pass "Rule e) Bash ready_for_review with --visual-json @file allowed"

# e.2) summary boundary (<= 280 vs > 280)
run_hook "$TOOL_GUARD" "$(bash_payload "coord study update AUD-042 --summary \"$SUM_280\"")"
assert_silent_pass "Rule e) Bash --summary 280 chars allowed"

run_hook "$TOOL_GUARD" "$(bash_payload "coord study update AUD-042 --summary \"$SUM_281\"")"
assert_blocked "Rule e) Bash --summary 281 chars blocked" "max 280"

run_hook "$TOOL_GUARD" "$(bash_payload "coord study update AUD-042 --summary=\"$SUM_281\"")"
assert_blocked "Rule e) Bash --summary= 281 chars blocked" "max 280"

MCP_SUM_280="$(jq -n --arg s "$SUM_280" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"study",input:{action:"update",id:"AUD-042",executive_summary:$s}}}')"
run_hook "$TOOL_GUARD" "$MCP_SUM_280"
assert_silent_pass "Rule e) MCP executive_summary 280 chars allowed"

MCP_SUM_281="$(jq -n --arg s "$SUM_281" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"study",input:{action:"update",id:"AUD-042",executive_summary:$s}}}')"
run_hook "$TOOL_GUARD" "$MCP_SUM_281"
assert_blocked "Rule e) MCP executive_summary 281 chars blocked" "max 280"

# e.3) recommendation boundary (<= 220 vs > 220)
run_hook "$TOOL_GUARD" "$(bash_payload "coord study update AUD-042 --recommendation \"$REC_220\"")"
assert_silent_pass "Rule e) Bash --recommendation 220 chars allowed"

run_hook "$TOOL_GUARD" "$(bash_payload "coord study update AUD-042 --recommendation \"$REC_221\"")"
assert_blocked "Rule e) Bash --recommendation 221 chars blocked" "max 220"

MCP_REC_220="$(jq -n --arg r "$REC_220" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"study",input:{action:"update",id:"AUD-042",recommendation:$r}}}')"
run_hook "$TOOL_GUARD" "$MCP_REC_220"
assert_silent_pass "Rule e) MCP recommendation 220 chars allowed"

MCP_REC_221="$(jq -n --arg r "$REC_221" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"study",input:{action:"update",id:"AUD-042",recommendation:$r}}}')"
run_hook "$TOOL_GUARD" "$MCP_REC_221"
assert_blocked "Rule e) MCP recommendation 221 chars blocked" "max 220"

# e.4) visual narrative <= 420 outside EvidenceDrawer vs > 420 inside EvidenceDrawer
VIS_OK_JSON="$(jq -nc --arg n "$NAR_420" --arg e "$NAR_1000" '{schema:"coord.study_visual.v1",blocks:[{type:"SummaryCallout",text:$n},{type:"EvidenceDrawer",title:"Logs",defaultOpen:false,items:[{kind:"code",content:$e}]}]}')"
VIS_BAD_JSON="$(jq -nc --arg n "$NAR_421" '{schema:"coord.study_visual.v1",blocks:[{type:"SummaryCallout",text:$n}]}')"
VIS_OK_FILE="$TMPDIR_TEST/vis-ok.json"
VIS_BAD_FILE="$TMPDIR_TEST/vis-bad.json"
printf '%s' "$VIS_OK_JSON" > "$VIS_OK_FILE"
printf '%s' "$VIS_BAD_JSON" > "$VIS_BAD_FILE"

run_hook "$TOOL_GUARD" "$(bash_payload "coord study update AUD-042 --status ready_for_review --visual-json '$VIS_OK_JSON'")"
assert_silent_pass "Rule e) Bash inline visual 420 chars + 1000 chars in EvidenceDrawer allowed"

run_hook "$TOOL_GUARD" "$(bash_payload "coord study update AUD-042 --status ready_for_review --visual-json '$VIS_BAD_JSON'")"
assert_blocked "Rule e) Bash inline visual narrative 421 chars blocked" "max 420"

run_hook "$TOOL_GUARD" "$(bash_payload "coord study update AUD-042 --status ready_for_review --visual-json @$VIS_OK_FILE")"
assert_silent_pass "Rule e) Bash @file visual 420 chars + EvidenceDrawer allowed"

run_hook "$TOOL_GUARD" "$(bash_payload "coord study update AUD-042 --status ready_for_review --visual-json @$VIS_BAD_FILE")"
assert_blocked "Rule e) Bash @file visual narrative 421 chars blocked" "max 420"

MCP_VIS_OK="$(jq -n --argjson v "$VIS_OK_JSON" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"study",input:{action:"update",id:"AUD-042",status:"ready_for_review",executive_summary:"Short",recommendation:"Approve",visual:$v}}}')"
run_hook "$TOOL_GUARD" "$MCP_VIS_OK"
assert_silent_pass "Rule e) MCP visual 420 chars + 1000 chars in EvidenceDrawer allowed"

MCP_VIS_BAD="$(jq -n --argjson v "$VIS_BAD_JSON" '{tool_name:"mcp__coord__coord_write",tool_input:{workflow:"study",input:{action:"update",id:"AUD-042",status:"ready_for_review",executive_summary:"Short",recommendation:"Approve",visual:$v}}}')"
run_hook "$TOOL_GUARD" "$MCP_VIS_BAD"
assert_blocked "Rule e) MCP visual narrative 421 chars outside EvidenceDrawer blocked" "EvidenceDrawer"

# e.5) raw worker host paths on --artifact / artifact_path
run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update AUD-042 --artifact /home/pat/reports/aud.md')"
assert_blocked "Rule e) Bash --artifact /home/pat/ blocked" "raw worker host path"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update AUD-042 --artifact /home/limitrack/reports/aud.md')"
assert_blocked "Rule e) Bash --artifact /home/limitrack/ blocked" "raw worker host path"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update AUD-042 --artifact /Users/boon/aud.md')"
assert_blocked "Rule e) Bash --artifact /Users/ blocked" "raw worker host path"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update AUD-042 --artifact /Volumes/pat-dev-disk/aud.md')"
assert_blocked "Rule e) Bash --artifact /Volumes/ blocked" "raw worker host path"

run_hook "$TOOL_GUARD" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"study","input":{"action":"update","id":"AUD-042","artifact_path":"/Users/boon/aud.md"}}}'
assert_blocked "Rule e) MCP artifact_path /Users/ blocked" "raw worker host path"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update AUD-042 --artifact reports/studies/AUD-042/ARCHITECTURE.md')"
assert_silent_pass "Rule e) Bash --artifact reports/studies/... allowed"

run_hook "$TOOL_GUARD" "$(bash_payload 'coord study update PLN-001 --artifact studies/PLN-001/ARCHITECTURE.md')"
assert_silent_pass "Rule e) Bash --artifact studies/... allowed"

run_hook "$TOOL_GUARD" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"study","input":{"action":"update","id":"PLN-001","artifact_path":"studies/PLN-001/ARCHITECTURE.md"}}}'
assert_silent_pass "Rule e) MCP artifact_path studies/... allowed"

run_hook "$TOOL_GUARD" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"study","input":{"action":"update","id":"AUD-042","artifact_path":"docs/plans/0001.md"}}}'
assert_silent_pass "Rule e) MCP artifact_path docs/... allowed"

# ---------------------------------------------------------------------------
# 5. coord-post-nudge.sh
# ---------------------------------------------------------------------------
printf '\n=== 5. coord-post-nudge.sh ===\n'

# Trigger a): coord-feedback ack (Bash + MCP)
COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord-feedback ack B42 all')"
assert_json_ctx "Trigger a) Bash coord-feedback ack" "PostToolUse" "coord-feedback progress B42" "" 40

COORD_DB="$DB" run_hook "$POST_NUDGE" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"feedback_write","input":{"args":["ack","B42","all"]}}}'
assert_json_ctx "Trigger a) MCP feedback_write ack" "PostToolUse" "coord-feedback progress B42" "" 40

# Trigger b): work set --state live (Bash + MCP)
COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W101 --state live')"
assert_json_ctx "Trigger b) Bash work set W101 --state live" "PostToolUse" 'coord-feedback proof B42 OQ-9 "<proof>"' "" 40

COORD_DB="$DB" run_hook "$POST_NUDGE" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"work","input":{"args":["set","W101","--state","live"]}}}'
assert_json_ctx "Trigger b) MCP work set W101 --state live" "PostToolUse" 'coord-feedback proof B42 OQ-9 "<proof>"' "" 40

# No matching pending answer -> silent exit 0
COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W999 --state live')"
assert_silent_pass "Trigger b) silent when task has no pending answers"

# Trigger b): gh-deployed (Bash + MCP)
COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord gh-deployed deadbeef')"
assert_json_ctx "Trigger b) Bash coord gh-deployed" "PostToolUse" "coord-feedback proof B43 OQ-11" "" 40

COORD_DB="$DB" run_hook "$POST_NUDGE" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"gh_deployed","input":{"sha":"deadbeef"}}}'
assert_json_ctx "Trigger b) MCP gh_deployed" "PostToolUse" "coord-feedback proof B42 OQ-9" "" 40

COORD_DB="$MISSING_DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord gh-deployed deadbeef')"
assert_silent_pass "Trigger b) gh-deployed silent on missing DB (fail-open)"

# Trigger c): work set --state building without --who
COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W200 --state building')"
assert_json_ctx "Trigger c) Bash building without --who (DB empty who)" "PostToolUse" "Set --who <worker> on W200" "" 40

COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W200 --state active')"
assert_json_ctx "Trigger c) Bash legacy active normalizes to building without --who" "PostToolUse" "Set --who <worker> on W200" "" 40

COORD_DB="$DB" run_hook "$POST_NUDGE" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"work","input":{"args":["set","W200","--state","building"]}}}'
assert_json_ctx "Trigger c) MCP building without --who (DB empty who)" "PostToolUse" "Set --who <worker> on W200" "" 40

COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W201 --state building')"
assert_silent_pass "Trigger c) silent when DB already has who staffed"

COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W200 --state building --who W9')"
assert_silent_pass "Trigger c) silent when --who is passed"

COORD_DB="$MISSING_DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W200 --state building')"
assert_json_ctx "Trigger c) nudges when DB missing and no --who" "PostToolUse" "Set --who <worker> on W200" "" 40

# Failed tool calls must be ignored
COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord-feedback ack B42 all' true)"
assert_silent_pass "PostToolUse ignores failed tool call (is_error=true)"

COORD_DB="$DB" run_hook "$POST_NUDGE" 'not-valid-json'
assert_silent_pass "PostToolUse fails open silently on invalid JSON"

# Trigger d): Study finding nudge when linked task goes live (fail-open on pre-v24 DB)
COORD_DB="$DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W300 --state live')"
assert_silent_pass "Trigger d) pre-v24 DB fails open silently on live task"

COORD_DB="$V24_DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W300 --state live')"
assert_json_ctx "Trigger d) Bash work set W300 --state live nudges tasked study finding" "PostToolUse" "coord study finding set AUD-042 C2 --status fixed" "" 40

COORD_DB="$V24_DB" run_hook "$POST_NUDGE" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"work","input":{"args":["set","W300","--state","live"]}}}'
assert_json_ctx "Trigger d) MCP work set W300 --state live nudges tasked study finding" "PostToolUse" "coord study finding set AUD-042 C2 --status fixed" "" 40

COORD_DB="$V24_DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W301 --state live')"
assert_json_ctx "Trigger d) Bash work set W301 --state live nudges open study finding" "PostToolUse" "coord study finding set AUD-042 C3 --status fixed" "" 40

COORD_DB="$V24_DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord work set W302 --state live')"
assert_silent_pass "Trigger d) silent when linked study finding is already fixed"

# Trigger e): Study ready_for_review post-nudge
COORD_DB="$V24_DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord study update AUD-043 --status ready_for_review')"
assert_json_ctx "Trigger e) Bash audit ready_for_review with 0 findings nudges ingest" "PostToolUse" "coord study finding add AUD-043 --from-json" "" 40

COORD_DB="$V24_DB" run_hook "$POST_NUDGE" "$(bash_post_payload 'coord study update PLN-018 --status ready_for_review')"
assert_json_ctx "Trigger e) Bash plan ready_for_review nudges Studies page & oq link" "PostToolUse" "Ready on Studies page (PLN-018)" "" 40

COORD_DB="$V24_DB" run_hook "$POST_NUDGE" '{"tool_name":"mcp__coord__coord_write","tool_input":{"workflow":"study","input":{"action":"update","id":"PLN-018","status":"ready_for_review"}}}'
assert_json_ctx "Trigger e) MCP study ready_for_review nudges Studies page & oq link" "PostToolUse" "coord oq add --study PLN-018" "" 40

# ---------------------------------------------------------------------------
# 6. Timing check (single warm invocation per hook)
# ---------------------------------------------------------------------------
printf '\n=== 6. Timing summary ===\n'

measure_hook() {
  local label="$1" script="$2" input="$3" max_ms="${4:-0}"
  local dt
  dt="$(python3 -c '
import subprocess, sys, time
script, payload = sys.argv[1], sys.argv[2]
# Single warm measurement (run once to warm OS page cache, then measure)
subprocess.run([script], input=payload.encode(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
t0 = time.perf_counter()
subprocess.run([script], input=payload.encode(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
print(int((time.perf_counter() - t0) * 1000))
' "$script" "$input")"
  printf '  %-28s %3d ms\n' "$label" "$dt"
  if [ "$max_ms" -gt 0 ]; then
    if [ "$dt" -le "$max_ms" ]; then
      pass "$label latency ${dt}ms <= ${max_ms}ms"
    else
      fail "$label latency ${dt}ms > ${max_ms}ms"
    fi
  fi
}

measure_hook "coord-ci-guard.sh" "$CI_GUARD" "$(bash_payload 'git status')" 60
measure_hook "coord-event-checklist.sh" "$CHECKLIST" '{"prompt":"Please run a CI audit"}' 60
COORD_DB="$V24_DB" COORD_NOW_UTC="2026-04-15T06:00:00Z" measure_hook "coord-reground.sh" "$REGROUND" '{"hook_event_name":"SessionStart"}' 60
COORD_CONTROL_PLANE_GUARD=1 measure_hook "coord-tool-guard.sh" "$TOOL_GUARD" "$MCP_VIS_OK" 60
COORD_DB="$V24_DB" measure_hook "coord-post-nudge.sh" "$POST_NUDGE" "$(bash_post_payload 'coord work set W300 --state live')" 60

printf '\n=== Result: %d passed, %d failed ===\n' "$PASS" "$FAIL"
[ "$FAIL" -eq 0 ]
