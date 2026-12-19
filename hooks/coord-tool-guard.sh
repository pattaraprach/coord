#!/usr/bin/env bash
# PreToolUse hook (matcher: Bash|mcp__coord__coord_write)
# Enforces 5 zero-false-positive blocks:
#   a) Obsolete Mac oq flags (--tradeoff, oq question <REF>)
#   b) Raw worker mockup paths in oq add/update without --mockup
#   c) Control-plane VPS local heavy-build & worktree-add guard
#   d) Long oq add/update --body (>350 chars) without --explainer-json or --mockup
#   e) Study digestibility & artifact path guard (coord study / MCP workflow: "study")
set -uo pipefail

command -v python3 >/dev/null 2>&1 || exit 0

PY_CODE=$(cat <<'PY'
import json
import os
import re
import shlex
import socket
import sys


def deny(reason: str) -> None:
    sys.stderr.write(f"BLOCKED by coord-tool-guard: {reason}\n")
    sys.exit(2)


try:
    raw = sys.stdin.read()
    if not raw.strip():
        sys.exit(0)
    payload = json.loads(raw)
except Exception:
    sys.exit(0)

if not isinstance(payload, dict):
    sys.exit(0)

tool_name = payload.get("tool_name") or ""
tool_input = payload.get("tool_input")
if not isinstance(tool_input, dict):
    sys.exit(0)

OBSOLETE_OQ_MSG = (
    'Use current VPS syntax: coord oq add/update REF ... '
    '--choice "key:Label|..." --rec <key> --why "<reason>"'
)
MOCKUP_PATH_MSG = (
    "Attach pictures with --mockup <slug> (or MCP input.mockup) instead of "
    "pasting raw worker paths; coord auto-syncs and attaches them."
)
CONTROL_PLANE_HOST = (
    os.environ.get("COORD_CONTROL_PLANE_HOST", "").strip().split(".")[0]
    or "rsh-coord-vps"
)
CONTROL_PLANE_MSG = (
    f"{CONTROL_PLANE_HOST} is a 5.8 GiB control-plane VPS — do not run worktrees, "
    "builds, installs, or test suites locally (causes OOM). Run them on "
    "worker hosts (pat-dev / pat-dev2 / pat-dev3) via ssh or paseo run."
)

MAX_UNSTRUCTURED_BODY_CHARS = 350
MAX_STUDY_SUMMARY_CHARS = 280
MAX_STUDY_RECOMMENDATION_CHARS = 220
MAX_STUDY_NARRATIVE_CHARS = 420
RAW_WORKER_ARTIFACT_RE = re.compile(
    r"(?:^|:)(?:/home/(?:pat|limitrack)/|/Users/|/Volumes/)"
)
STUDY_VALUE_FLAGS = {
    "--status",
    "--summary",
    "--executive-summary",
    "--recommendation",
    "--visual-json",
    "--artifact",
    "--artifact-path",
    "--who",
    "--reviewer",
    "--domain",
    "--title",
    "--ask",
    "--task",
    "--issue",
    "--project",
}


def build_raw_mockup_re() -> re.Pattern[str]:
    patterns = [r"/home/(?:pat|limitrack)/mockups/"]
    custom = os.environ.get("COORD_MOCKUP_REMOTE_DIR", "").strip().rstrip("/")
    if custom:
        patterns.insert(0, re.escape(custom) + r"/")
    return re.compile("|".join(patterns))


RAW_MOCKUP_RE = build_raw_mockup_re()
OQ_VALUE_FLAGS = {
    "--title",
    "--task",
    "--prs",
    "--pr",
    "--rec",
    "--why",
    "--owned-path",
    "--choice",
    "--choices-json",
}


def check_oq_args(
    args: list[str],
    extra_text: str = "",
    has_mcp_mockup: bool = False,
    has_mcp_explainer: bool = False,
) -> None:
    # Rule (a): obsolete Mac oq flags
    for tok in args:
        if tok == "--tradeoff" or tok.startswith("--tradeoff="):
            deny(OBSOLETE_OQ_MSG)
    if len(args) >= 2 and args[0] == "question":
        deny(OBSOLETE_OQ_MSG)

    # Rules (b) and (d): oq add/update checks
    if args and args[0] in ("add", "update"):
        has_mockup_flag = has_mcp_mockup
        has_explainer_flag = has_mcp_explainer
        body: str | None = None
        kind = ""
        i = 1
        while i < len(args):
            t = args[i]
            if t == "--mockup" and i + 1 < len(args):
                if args[i + 1].strip():
                    has_mockup_flag = True
                i += 2
                continue
            if t.startswith("--mockup="):
                if t.split("=", 1)[1].strip():
                    has_mockup_flag = True
                i += 1
                continue
            if t == "--explainer-json" and i + 1 < len(args):
                if args[i + 1].strip():
                    has_explainer_flag = True
                i += 2
                continue
            if t.startswith("--explainer-json="):
                if t.split("=", 1)[1].strip():
                    has_explainer_flag = True
                i += 1
                continue
            if t == "--body" and i + 1 < len(args):
                body = args[i + 1]
                i += 2
                continue
            if t.startswith("--body="):
                body = t.split("=", 1)[1]
                i += 1
                continue
            if t == "--kind" and i + 1 < len(args):
                kind = args[i + 1].strip()
                i += 2
                continue
            if t.startswith("--kind="):
                kind = t.split("=", 1)[1].strip()
                i += 1
                continue
            if t in OQ_VALUE_FLAGS and i + 1 < len(args):
                i += 2
                continue
            i += 1

        # Rule (b): raw worker mockup path in oq add/update without --mockup
        if not has_mockup_flag:
            combined = " ".join(args) + " " + extra_text
            if RAW_MOCKUP_RE.search(combined):
                deny(MOCKUP_PATH_MSG)

        # Rule (d): long body (>350 chars) without --explainer-json or --mockup
        if (
            kind != "later"
            and body is not None
            and not has_explainer_flag
            and not has_mockup_flag
        ):
            body_len = len(body.strip())
            if body_len > MAX_UNSTRUCTURED_BODY_CHARS:
                deny(
                    f"oq body is {body_len} chars (>{MAX_UNSTRUCTURED_BODY_CHARS}) without --explainer-json. "
                    f"Keep --body to 1-2 short sentences (<={MAX_UNSTRUCTURED_BODY_CHARS} chars) and put rules, "
                    "numbered points, options, or trade-offs into --explainer-json "
                    "(MetricStrip, StepTimeline, OptionMatrix, RiskList, BeforeAfter)."
                )


def parse_visual_payload(val: object) -> tuple[bool, object]:
    """Return (has_visual, parsed_obj_or_none) for --visual-json or MCP input.visual."""
    if isinstance(val, dict):
        if not val:
            return False, None
        blocks = val.get("blocks")
        if isinstance(blocks, list) and len(blocks) == 0:
            return False, val
        return True, val
    if isinstance(val, str):
        s = val.strip()
        if not s:
            return False, None
        if s.startswith("@"):
            path = os.path.expanduser(s[1:].strip())
            if not path:
                return False, None
            if os.path.isfile(path):
                try:
                    if os.path.getsize(path) <= 262144:
                        with open(path, "r", encoding="utf-8") as fh:
                            obj = json.load(fh)
                        return parse_visual_payload(obj)
                except Exception:
                    return True, None
            return True, None
        try:
            obj = json.loads(s)
            return parse_visual_payload(obj)
        except Exception:
            return True, None
    return False, None


def find_long_narrative(obj: object, limit: int) -> int | None:
    """Recursively find any string field exceeding limit chars."""
    if isinstance(obj, str):
        s = obj.strip()
        if s.startswith("data:"):
            return None
        if len(s) > limit:
            return len(s)
        return None
    if isinstance(obj, list):
        for item in obj:
            found = find_long_narrative(item, limit)
            if found is not None:
                return found
        return None
    if isinstance(obj, dict):
        for v in obj.values():
            found = find_long_narrative(v, limit)
            if found is not None:
                return found
        return None
    return None


def check_visual_narrative(visual_obj: object) -> None:
    if not isinstance(visual_obj, dict):
        return
    blocks = visual_obj.get("blocks")
    if not isinstance(blocks, list):
        return
    for idx, block in enumerate(blocks, start=1):
        if isinstance(block, dict) and block.get("type") == "EvidenceDrawer":
            continue
        over = find_long_narrative(block, MAX_STUDY_NARRATIVE_CHARS)
        if over is not None:
            btype = block.get("type", "block") if isinstance(block, dict) else "block"
            deny(
                f"Visual block #{idx} ({btype}) text is {over} chars (max {MAX_STUDY_NARRATIVE_CHARS}). "
                "Move long logs, SQL, diffs, or prose into a collapsed EvidenceDrawer."
            )


def check_study_args(
    args: list[str],
    mcp_input: dict | None = None,
) -> None:
    status: str | None = None
    summary: str | None = None
    recommendation: str | None = None
    artifact: str | None = None
    visual_raw: object = None

    i = 1 if args else 0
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
        if t in ("--summary", "--executive-summary") and i + 1 < n:
            summary = args[i + 1]
            i += 2
            continue
        if t.startswith("--summary=") or t.startswith("--executive-summary="):
            summary = t.split("=", 1)[1]
            i += 1
            continue
        if t == "--recommendation" and i + 1 < n:
            recommendation = args[i + 1]
            i += 2
            continue
        if t.startswith("--recommendation="):
            recommendation = t.split("=", 1)[1]
            i += 1
            continue
        if t == "--visual-json" and i + 1 < n:
            visual_raw = args[i + 1]
            i += 2
            continue
        if t.startswith("--visual-json="):
            visual_raw = t.split("=", 1)[1]
            i += 1
            continue
        if t in ("--artifact", "--artifact-path") and i + 1 < n:
            artifact = args[i + 1]
            i += 2
            continue
        if t.startswith("--artifact=") or t.startswith("--artifact-path="):
            artifact = t.split("=", 1)[1]
            i += 1
            continue
        if t in STUDY_VALUE_FLAGS and i + 1 < n:
            i += 2
            continue
        i += 1

    if isinstance(mcp_input, dict):
        if status is None and isinstance(mcp_input.get("status"), str):
            status = mcp_input["status"]
        if summary is None:
            if isinstance(mcp_input.get("executive_summary"), str):
                summary = mcp_input["executive_summary"]
            elif isinstance(mcp_input.get("summary"), str):
                summary = mcp_input["summary"]
        if recommendation is None and isinstance(mcp_input.get("recommendation"), str):
            recommendation = mcp_input["recommendation"]
        if artifact is None:
            if isinstance(mcp_input.get("artifact_path"), str):
                artifact = mcp_input["artifact_path"]
            elif isinstance(mcp_input.get("artifact"), str):
                artifact = mcp_input["artifact"]
        if visual_raw is None:
            if mcp_input.get("visual") is not None:
                visual_raw = mcp_input["visual"]
            elif mcp_input.get("visual_json") is not None:
                visual_raw = mcp_input["visual_json"]

    # Rule (e.1): summary <= 280 chars
    if summary is not None:
        s_len = len(summary.strip())
        if s_len > MAX_STUDY_SUMMARY_CHARS:
            deny(
                f"--summary is {s_len} chars (max {MAX_STUDY_SUMMARY_CHARS}). "
                "Keep summary to 1-2 sentences and place detail in --visual-json blocks "
                "(MetricStrip, ArchitectureDiagram, BenchmarkCompare, EvidenceDrawer)."
            )

    # Rule (e.2): recommendation <= 220 chars
    if recommendation is not None:
        r_len = len(recommendation.strip())
        if r_len > MAX_STUDY_RECOMMENDATION_CHARS:
            deny(
                f"--recommendation is {r_len} chars (max {MAX_STUDY_RECOMMENDATION_CHARS}). "
                "Keep recommendation to 1 concrete decision line and place supporting detail in --visual-json blocks."
            )

    # Rule (e.3): raw worker host paths on --artifact / artifact_path
    if artifact is not None and RAW_WORKER_ARTIFACT_RE.search(artifact.strip()):
        deny(
            f"--artifact cannot use raw worker host path ({artifact.strip()}). "
            "Store study files in $COORD_STUDIES_DIR/<ID>/ and pass a relative path under studies/<ID>/ or docs/."
        )

    has_visual, visual_obj = parse_visual_payload(visual_raw)

    # Rule (e.4): inline narrative fields outside EvidenceDrawer <= 420 chars
    if visual_obj is not None:
        check_visual_narrative(visual_obj)

    # Rule (e.5): ready_for_review requires --visual-json / input.visual
    if status is not None and status.strip() == "ready_for_review" and not has_visual:
        deny(
            "Studies ready_for_review require --visual-json (coord.study_visual.v1, 2..=12 GenUI blocks) "
            "so the Owner Board renders a digestible standalone page instead of raw prose."
        )


# Handle MCP coord_write
if tool_name == "mcp__coord__coord_write":
    workflow = tool_input.get("workflow")
    inp = tool_input.get("input")
    if workflow == "oq" and isinstance(inp, dict):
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
        mockup_val = inp.get("mockup")
        has_mockup = isinstance(mockup_val, str) and bool(mockup_val.strip())
        explainer = inp.get("explainer")
        has_explainer = (
            (isinstance(explainer, dict) and bool(explainer))
            or (isinstance(explainer, str) and bool(explainer.strip()))
        )
        extra = json.dumps(explainer) if explainer is not None else ""
        check_oq_args(
            args,
            extra_text=extra,
            has_mcp_mockup=has_mockup,
            has_mcp_explainer=has_explainer,
        )
    elif workflow == "study" and isinstance(inp, dict):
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
        check_study_args(args, mcp_input=inp)
    sys.exit(0)

if tool_name != "Bash":
    sys.exit(0)

cmd = tool_input.get("command")
if not isinstance(cmd, str) or not cmd.strip():
    sys.exit(0)


def strip_heredocs(script: str) -> str:
    """Replace heredoc bodies with empty lines so brief text never false-triggers."""
    lines = script.splitlines(keepends=True)
    out: list[str] = []
    pending: list[tuple[str, bool]] = []
    heredoc_re = re.compile(r"<<(-?)\s*(?:'([^']+)'|\"([^\"]+)\"|\\?([A-Za-z0-9_.-]+))")

    for line in lines:
        if pending:
            delim, strip_tabs = pending[0]
            candidate = line.rstrip("\r\n")
            if strip_tabs:
                candidate = candidate.lstrip("\t")
            if candidate == delim:
                pending.pop(0)
            continue
        out.append(line)
        masked = re.sub(r"<<<", "   ", line)
        for m in heredoc_re.finditer(masked):
            strip_tabs = m.group(1) == "-"
            delim = m.group(2) or m.group(3) or m.group(4)
            if delim:
                pending.append((delim, strip_tabs))
    return "".join(out)


def split_segments(script: str) -> list[list[str]]:
    """Split shell script into top-level command segments respecting quotes and escapes."""
    cleaned = strip_heredocs(script)
    lexer = shlex.shlex(cleaned, posix=True, punctuation_chars=";&|\n(){}")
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


def unwrap_command(tokens: list[str]) -> list[str]:
    """Strip leading env assignments and wrappers (env, timeout, nice, nohup, flock, command, exec)."""
    i = 0
    n = len(tokens)
    while i < n:
        tok = tokens[i]
        if tok in ("!", "time", "then", "do", "else", "elif"):
            i += 1
            continue
        if ENV_ASSIGN_RE.match(tok):
            i += 1
            continue
        base = os.path.basename(tok)
        if base in ("nohup", "command", "exec"):
            i += 1
            while i < n and tokens[i].startswith("-") and tokens[i] != "--":
                i += 1
            if i < n and tokens[i] == "--":
                i += 1
            continue
        if base == "env":
            i += 1
            while i < n:
                t = tokens[i]
                if t == "--":
                    i += 1
                    break
                if t in ("-u", "--unset", "-C", "--chdir", "-S", "--split-string"):
                    i += 2
                    continue
                if t.startswith("-") or ENV_ASSIGN_RE.match(t):
                    i += 1
                    continue
                break
            continue
        if base == "timeout":
            i += 1
            while i < n and tokens[i].startswith("-"):
                t = tokens[i]
                if t == "--":
                    i += 1
                    break
                if t in ("-k", "--kill-after", "-s", "--signal"):
                    i += 2
                    continue
                i += 1
            if i < n:
                i += 1
            continue
        if base == "nice":
            i += 1
            while i < n and tokens[i].startswith("-"):
                t = tokens[i]
                if t == "--":
                    i += 1
                    break
                if t in ("-n", "--adjustment"):
                    i += 2
                    continue
                i += 1
            continue
        if base == "flock":
            i += 1
            while i < n and tokens[i].startswith("-"):
                t = tokens[i]
                if t == "--":
                    i += 1
                    break
                if t in ("-w", "--wait", "--timeout", "-E", "--conflict-exit-code"):
                    i += 2
                    continue
                i += 1
            if i < n:
                i += 1
            if i < n and tokens[i] == "-c":
                i += 1
                if i < n:
                    try:
                        inner = shlex.split(tokens[i])
                    except ValueError:
                        inner = tokens[i].split()
                    tokens = inner + tokens[i + 1 :]
                    i = 0
                    n = len(tokens)
                continue
            continue
        break
    return tokens[i:]


def is_control_plane_guard_active() -> bool:
    override = os.environ.get("COORD_CONTROL_PLANE_GUARD")
    if override == "0":
        return False
    if override == "1":
        return True
    short_host = socket.gethostname().split(".")[0]
    return short_host == CONTROL_PLANE_HOST


guard_active = is_control_plane_guard_active()
segments = split_segments(cmd)

# First pass: check oq (a, b, d) and study (e) rules on any coord/oq invocation
for seg in segments:
    unwrapped = unwrap_command(seg)
    if not unwrapped:
        continue
    base = os.path.basename(unwrapped[0])
    if base in ("ssh", "scp", "rsync"):
        continue
    if base == "oq":
        check_oq_args(unwrapped[1:])
    elif base == "coord" and len(unwrapped) >= 2:
        if unwrapped[1] == "oq":
            check_oq_args(unwrapped[2:])
        elif unwrapped[1] == "study":
            check_study_args(unwrapped[2:])

if not guard_active:
    sys.exit(0)

# Second pass: control-plane VPS heavy-build & worktree guard (c)
ALWAYS_BLOCKED_BINS = {
    "bunx",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "next",
    "playwright",
    "vitest",
    "jest",
    "tsc",
    "eslint",
    "model-proof",
    "model_proof.py",
    "tear",
}
BUN_BLOCKED = {"install", "i", "add", "test", "run", "x", "build"}
DOTNET_BLOCKED = {"build", "test", "restore", "run", "publish", "format"}
CARGO_BLOCKED = {"build", "test", "check", "clippy", "run"}

GIT_FLAGS_WITH_ARG = {
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--super-prefix",
    "--config-env",
}


def first_git_subcommands(args: list[str]) -> list[str]:
    i = 0
    n = len(args)
    while i < n:
        t = args[i]
        if t in GIT_FLAGS_WITH_ARG:
            i += 2
            continue
        if t.startswith("-"):
            i += 1
            continue
        return args[i:]
    return []


def first_subcommand(
    args: list[str],
    allow_plus_prefix: bool = False,
    flags_with_arg: set[str] | None = None,
) -> str:
    i = 0
    n = len(args)
    while i < n:
        t = args[i]
        if allow_plus_prefix and t.startswith("+"):
            i += 1
            continue
        if flags_with_arg and t in flags_with_arg:
            i += 2
            continue
        if t.startswith("-"):
            i += 1
            continue
        return t
    return ""


for seg in segments:
    unwrapped = unwrap_command(seg)
    if not unwrapped:
        continue
    base = os.path.basename(unwrapped[0])

    # Remote execution and paseo dispatch are always allowed
    if base in ("ssh", "scp", "rsync", "paseo"):
        continue

    if base in ALWAYS_BLOCKED_BINS:
        deny(CONTROL_PLANE_MSG)

    if base == "git":
        sub = first_git_subcommands(unwrapped[1:])
        if len(sub) >= 2 and sub[0] == "worktree" and sub[1] == "add":
            deny(CONTROL_PLANE_MSG)
        continue

    if base == "bun":
        sub = first_subcommand(unwrapped[1:], flags_with_arg={"--cwd", "--config", "-c"})
        if sub in BUN_BLOCKED:
            deny(CONTROL_PLANE_MSG)
        continue

    if base == "dotnet":
        sub = first_subcommand(unwrapped[1:])
        if sub in DOTNET_BLOCKED:
            deny(CONTROL_PLANE_MSG)
        continue

    if base == "cargo":
        sub = first_subcommand(unwrapped[1:], allow_plus_prefix=True)
        if sub in CARGO_BLOCKED:
            deny(CONTROL_PLANE_MSG)
        continue

    if base in ("python", "python3"):
        for arg in unwrapped[1:]:
            if arg.startswith("-"):
                continue
            if os.path.basename(arg) in ("model_proof.py", "model-proof"):
                deny(CONTROL_PLANE_MSG)
            break

sys.exit(0)
PY
)

exec python3 -c "$PY_CODE"
