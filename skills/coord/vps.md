# Coord on the VPS: what you can and must do

Run any command without arguments to print its usage: `coord oq`, `coord work`, `coord coordinator`, `coord checkpoint`, `coord boot-packet`, `coord accept`, `coord pr-watch`, `coord ledger-relay status`, `coord briefing publish --help`, `coord-feedback <command>`. The usage is the source of truth for flags; this page holds what the usage does not say.

## Multi-coordinator routing (`coord coordinator`)

- Register co-located VPS coordinators (`main` + `pp`) and linked remote coordinators (`alpha`) in SQLite `coordinators` so ledger push, study decisions, and owner question answers route natively over Paseo WS:
  - `coord coordinator register main --session <UUID> --role primary` (empty `--server` = local loopback Paseo daemon)
  - `coord coordinator register pp --session <UUID> --role secondary` (co-located on VPS)
  - `coord coordinator register alpha --session <UUID> --server <SERVER_ID> --role secondary` (linked remote Paseo host)
  - `coord coordinator list` / `coord coordinator remove <NAME>` (or MCP `coord_read`/`coord_write` with `workflow: "coordinator"`).
- Pass `--coordinator <NAME>` (or set `COORD_COORDINATOR_NAME` / `COORD_PASEO_AGENT`) on `coord study create|update` and `coord oq add|update` so Owner Board decisions push directly to the owning coordinator.

## Zero-prose handoff

- `coord checkpoint set --focus "..." --watching "..." --orders "..." --next "..."` — updates rolling `<250`-token soft intent in SQLite (partial patch; omitted flags keep existing values). Update incrementally whenever priorities shift so quota limits or crashes lose zero context; keep intent in SQLite and never write `HANDOFF.md`.
- `coord boot-packet` — prints the deterministic ~450-token SQLite snapshot loaded automatically on boot, compaction, and cross-session handoff.
- `coord accept` — run by a newly spawned candidate session after reviewing its boot packet to prove liveness and atomically switch active coordinator authority.

## Work board (`coord work`)

- Every piece of owner work has one task. Create it with `work new W#### TITLE --lane L`; take the next free id from `work ls all`.
- Keep `who`, `state`, `next` and `eta` true after every change (`work set`). `who` names the live worker label and session (`WSUP1 be813eb5 pat-dev3`). The dropped-work check matches `who` against live sessions, so a stale `who` reads as dropped work.
- Write `work note` only for facts the ledger and PRs do not hold.
- Done means live. A staff fix ships as a hotfix the same day; set `live` only after the production deploy succeeds and its health check passes.

## Checks (`coord-feedback checks`, `seen`)

1. Read `checks`. Act on each item, or give it an owner, a next step and a recheck time.
2. Run `seen DIGEST` with the digest from the notice. Without a digest, `seen` marks the current version.
- A cleared check does not mean the work is done.
- `owner-work-not-picked` fires when a `queue-launch` stays unstarted past its deadline (`--deadline`, default 1800 s).

## Stack slots and launches

- `stack-want HOST WORKER [TASK]` grants a free app slot (`held`) or queues the worker (`queued`). `stack-free HOST WORKER` releases it. `stack-ls` shows the slots.
- After each grant post a `main->WORKER STACK-GRANT` ledger line; for a queued worker post `STACK-QUEUED` with its place.
- The queue has no priority flag. To let a same-day staff fix go first, hand the slot over yourself when it frees.
- `queue-launch WORKER TASK --brief PATH --host HOST` only records the launch. You still start the session with `paseo run` when the host has room. `fleet` and `queue` show host capacity.
- A screen check or Tear receipt counts only from a session that did not write the PR.

## Owner summaries

Publish each edition with `coord briefing publish --slot 06:00|12:00|21:00 --date YYYY-MM-DD --file PATH` (Bangkok slots).

## Studies (`coord study`)

- Register every owner-commissioned audit, architecture plan, or research study with `coord study create` before launching the worker; follow [the study protocol](audits.md).
- Every `ready_for_review` study must ship a validated `coord.study_visual.v1` payload (`--visual-json`), concise summary (`<= 280` chars), and recommendation (`<= 220` chars). Place raw logs, SQL, and diffs inside collapsed `EvidenceDrawer` blocks and store study source files in `$COORD_STUDIES_DIR/<ID>/` (default `/var/lib/coord/studies/<ID>/`, passed as `--artifact studies/<ID>/...`), never inside git-tracked `~/coord/reports/`.
- Keep finding statuses (`open -> accepted -> tasked -> fixed|wontfix`) synced when a linked `W####` starts or ships live; setting `tasked` requires `--task W####`.

## CI Journey (`coord ci-journey`)

- Log CI records, benchmarks, changes, decisions, and incidents with `coord ci-journey note add` and budget snapshots with `coord ci-journey reading add` so the Owner Board CI Journey view stays current from SQLite.
- `coord ci-journey import` (`--journal`, `--budget-tsv`, `--from-ledger`) is idempotent for backfills; use direct `note add` and `reading add` for live updates.

## Ledger (VPS)

- **Native push relay**: `coord.service` pushes actionable `ledger_entries` directly to Main and every active registered coordinator (`pp`, `alpha`, ...) via Paseo `queue` mode, cursor-tracked per `(project, coordinator_name)` in SQLite `ledger_relay_cursors` (instant wakeup on `POST /api/bus/ledger`, <=5s check for `waiting.tsv` imports). Main must **NOT** run a polling `Monitor` task or `coordw/ledger-watch.sh`. Inspect per-coordinator cursors, `sent_count`, and `last_error` with `coord ledger-relay status`.
- Append one line: `cd ~/coord && bin/lock bash -c "printf '%s\n' \"\$1\" >> waiting.tsv" _ "$L"`, then `bin/sync`.
- Line format: `UTC<TAB>FROM->TO<TAB>STATUS<TAB>text<TAB>ref`.
- `PR-OWNER` text is `#N agent <first 8 hex of the real Paseo id> note ...`. Take the id from `paseo inspect`; a wrong id makes the stall watcher and the train gates lose the owner.
- `bin/sync` refuses a file that looks like a credential or customer identity. Keep mirrors and evidence folders out of the coord git tree (`.gitignore` or a folder outside `~/coord`).
- Reach alpha with `main->alpha` lines; alpha answers by Paseo message.

## Merge train

- `bash ~/coord/coordw/train-queue-write.sh enqueue PR SHA40` admits a PR only when it is open, non-draft and CLEAN at that head and every gate passes: the newest reviewer `VERDICT APPROVE` at that head (or an older head with the same patch), Tear and `/verify PASS` receipts for stateful or UI files, CsCheck for money and state C# files, and the owner's GitHub approval for code-owned files.
- A draft runs no CI. Mark it ready only after its implementer posts READY.
- An approved ratchet exception goes in `~/coord-run/ratchet-waivers.tsv` (`PR<TAB>sha40<TAB>path<TAB>reason`). Owner rule W1534: a route's round trips never grow; a first-measured route is not a raise.

## PR watches (`coord pr-watch`)

- Main must **NEVER** spawn background `gh pr view` polling loops or `sleep ...; bash /tmp/enq*.sh` scripts. Use native `coord pr-watch` instead: `coord.service` evaluates active `pr_watches` rows right after each `github_sync` against SQLite `tracker_prs` (zero extra GitHub API calls, survives restarts and coordinator handoffs, auto-expires after 24h) and delivers outcomes to Main via Paseo `queue` mode.
- `coord pr-watch add <PR> [--sha <SHA>] [--on-green notify|enqueue] [--require-clean] [--note <TEXT>] [--project <PROJECT>]` — registers a watch (or atomically re-arms an active watch for the same PR). Omitting `--sha` snapshots `tracker_prs.head_sha` when available; `--on-green enqueue` auto-enqueues through `ledger_bus::train_enqueue` (honoring `owner_holds`), and `--require-clean` waits for `checks=success`, `merge_state=CLEAN`, and `draft=0`.
- `coord pr-watch list [--all] [--project <PROJECT>]` — lists active watches (`--all` includes completed and cancelled rows).
- `coord pr-watch cancel <PR> [--project <PROJECT>]` — cancels an active watch without notifying Main.
