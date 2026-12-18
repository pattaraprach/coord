# Coordinator Hooks Suite

Portable, low-token, fail-open Claude Code hooks for Coord coordinators on Linux (`rsh-coord-vps`, Ubuntu) and macOS.

## Design principles

- **Memory-free & fast**: single-pass shell + `jq` / `python3` (`sqlite3` read-only URI), typical latency `<50ms`.
- **Low-token**: silent on normal turns; `<80` tokens per event/session injection, `<=40` tokens per post-tool nudge.
- **Fail-open on non-guard hooks**: missing DB, missing tools, or malformed payloads exit `0` silently. No blocking `Stop` hook.
- **Zero-false-positive guards**: `PreToolUse` guards exit `2` with actionable replacement instructions only on concrete, verified violations.

## Hooks

| Script | Event | Matcher | Purpose |
| --- | --- | --- | --- |
| `coord-ci-guard.sh` | `PreToolUse` | `Bash` | Preserves CI & dispatch rules R1–R6: blocks `merge-check` label edits, full `gh run rerun` (requires `--failed`/`--job`), cancelling live unfailed runs with no twin success on current head, `boat` repo variables, overlapping `main-backend-check` dispatches, and `paseo run` + `scp /tmp/*.md` PR briefs missing `DRAFT`. |
| `coord-tool-guard.sh` | `PreToolUse` | `Bash\|mcp__coord__coord_write` | Blocks (a) obsolete Mac `oq` flags (`--tradeoff`, `oq question <REF>`), (b) raw worker `/home/(pat\|limitrack)/mockups/` paths in `oq add\|update` without `--mockup` / `input.mockup`, and (c) local worktree creation (`git worktree add`), builds, installs, and test suites on `rsh-coord-vps` while allowing `ssh`/`scp`/`rsync`/`paseo` and `git worktree list\|remove\|prune`. |
| `coord-event-checklist.sh` | `UserPromptSubmit` | `""` | Injects short checklists only when the prompt matches `[owner-answers`, `[coord-summary-schedule]` / `[owner-summary-trigger]`, CI `GREEN` / `[train]`, CI `RED` / `FAILED` / `flake`, `/verify` / `pictures` / `screenshot`, or `READY` / `VERDICT` / `APPROVE` / `PUSHED`. |
| `coord-reground.sh` | `SessionStart` | `""` | Runs on startup, resume, and post-compaction. Queries `COORD_DB` read-only for pending `answer_items`, open `owner_questions`, unstaffed `building` tasks, and missing Asia/Bangkok `owner_summaries` slots (`06:00`, `12:00`, `21:00`). Omits empty sections. |
| `coord-post-nudge.sh` | `PostToolUse` | `Bash\|mcp__coord__coord_write` | Always exits `0`. Nudges (a) `coord-feedback progress` after `ack`, (b) ready-to-run `coord-feedback proof` commands after `work set ... --state live` or `gh-deployed` when matching pending answers exist, and (c) `--who` after `work set ... --state building` when unstaffed. |

## Environment variables

- `COORD_DB`: path to SQLite database (default: `/var/lib/coord/coord.sqlite`).
- `COORD_CONTROL_PLANE_GUARD`: `1` forces the VPS local build/worktree guard on, `0` disables it; unset activates automatically when `hostname -s` is `rsh-coord-vps`.
- `COORD_CI_REPO`: GitHub repo for `coord-ci-guard.sh` R3/R5 queries (default: `royalsilkholidays/rsh-erp`).
- `COORD_NOW_UTC`: optional ISO-8601 UTC timestamp or Unix epoch seconds for deterministic `coord-reground.sh` slot testing.

## `settings.json` snippet

Replace `/path/to/coord/hooks` with the deployed checkout path (for example `/home/coord/coord/hooks`):

```json
{
  "hooks": {
    "SessionStart": [
      {
        "matcher": "",
        "hooks": [
          { "type": "command", "command": "/path/to/coord/hooks/coord-reground.sh" }
        ]
      }
    ],
    "UserPromptSubmit": [
      {
        "matcher": "",
        "hooks": [
          { "type": "command", "command": "/path/to/coord/hooks/coord-event-checklist.sh" }
        ]
      }
    ],
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          { "type": "command", "command": "/path/to/coord/hooks/coord-ci-guard.sh" }
        ]
      },
      {
        "matcher": "Bash|mcp__coord__coord_write",
        "hooks": [
          { "type": "command", "command": "/path/to/coord/hooks/coord-tool-guard.sh" }
        ]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "Bash|mcp__coord__coord_write",
        "hooks": [
          { "type": "command", "command": "/path/to/coord/hooks/coord-post-nudge.sh" }
        ]
      }
    ]
  }
}
```

## Verification

```bash
bash hooks/test-hooks.sh
```
