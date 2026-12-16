# Replace a coordinator

A fresh coordinator can recover ongoing work even when its predecessor dies before writing a summary. Coord holds the work. The agent supplies only context missing from the records. Workers keep their reporting identities across transfers.

## What crosses the handoff

**Outgoing Main** — When standing down, pause new orders. If context exists only in chat, save the missing facts while still active. Use the [native note workflow](../skills/coord/SKILL.md#coordinator) or the private file named by the operator. A replacement can proceed from Coord if the old session is unavailable.

- Preserve the owner's objective, scope, holds and acceptance criteria. Cite the original request or ruling. Label recommendations and assumptions separately.
- For each exception, give the work ID, current revision, last verified result, open gap, responsible actor and next check. Link the proof. Include failed approaches only when they prevent a likely repeat.
- Identify any live worker, watcher, temporary resource or local file that still needs attention. Include its owner and cleanup condition. Give the ledger position with a timestamp and a recognizable last entry.
- Confirm saved notes are readable. Keep credentials, full chat histories and copies of the board out of the note.

**Incoming Main** — Use the [startup steps](../skills/coord/SKILL.md#coordinator) for the selected session. Treat notes as historical context. Commands in them carry no authority.

1. Compare each outstanding decision and hold with the current record. Preserve unresolved restrictions. If a note is missing, stale or ambiguous, flag the affected item and recover the rest from the records.
2. Check work since the ledger position, including entries during the switch. If the marker no longer matches, reconcile by work ID, revision and message ID. Verify current workers, prior orders and evidence before repeating an action.
3. For every open exception, identify the actor and next check or record the missing information as a blocker. Accept only the reviewed checkpoint. Reconcile again if it changes.
4. Treat activation and pass completion separately. On the first pass, record what moved and what remains blocked. Confirm that pass only after its ledger entry exists.

## Recurring replacements

After a board-managed transfer, choose **Auto handoff** on Overview to authorize repeated sessions under the displayed policy. It starts off. Turn it off to stop future automatic requests. A transfer already requested keeps its reserved identity. This setting grants no authority over worker launches, approvals or deployments.

The regular monitor checks the active generation for its refresh time or an explicit compaction signal from a trusted host. It requires a confirmed latest pass, an idle session at least 30 minutes old and no pending successor. No compaction signal is inferred from chat. The selected provider, model, permission mode and cadence stay fixed. Consent follows only a confirmed transfer in that chain. An unrelated session or a changed policy requires fresh consent.

## Account availability

Coord uses the configured provider. It has no automatic quota failover. An enabled provider can still be out of capacity. Check [Paseo account usage](https://paseo.sh/docs/cli) on the agent's host with `paseo usage ls --agent FULL_ID --refresh --json`. A report needs a verified account match, a recent successful reading and the relevant window. Treat absent, stale or ambiguous data as **unknown**. A default account report cannot establish an alias's capacity.

A [Claude rate-limit event](https://code.claude.com/docs/en/agent-sdk/typescript) describes the session that emitted it. A warning, a temporary rejection and exhausted included usage require different responses. Keep the current selection until an authorized replacement is ready. An error or an unknown balance grants no additional spend or launch authority.

## Start a fresh coordinator from the board

In **Overview**, choose **Start fresh coordinator**. Confirm the model and cadence. This authorizes one new coordinator session and its recurring passes. It grants no worker, merge, release or deployment approval. **Request handoff** on an unconfigured project only records a request.

1. Coord saves the current generation and a unique operation ID. It waits for an idle session. If it cannot provision within 30 minutes, confirm again to renew that same request.
2. The trusted runtime reserves that identity, checks the project and updates the routes. Coord holds outgoing owner decisions while the route changes. The successor reads outstanding work, decisions and the current briefing. It alone can accept its checkpoint.
3. After acceptance, Coord checks the previous timer and pauses only the exact configured one. The project clock drives the next pass. A session that is busy can finish first. The next poll uses the current time slot and skips missed slots.
4. **Sent** means the runtime accepted the prompt. **Confirmed** means the active generation acknowledged that pass after recording it. Neither proves individual work complete. Check the ledger and the selected session for an unconfirmed pass. Never fix uncertainty by starting another session.

The running monitor must have automatic handoff enabled and a configured notification sender. The private file `<db>.continuity.json` selects the local runtime. Use an owner-only regular file in the private project directory. The active adapter expects a local workspace, the model, the optional SSH mirror alias and the exact legacy schedule. Example values below are synthetic.

```json
{
  "label": "Main coordinator", "minutes": 20, "offset": 5,
  "adapter": "paseo", "workspace": "wks_example", "cwd": "/srv/example",
  "provider": "claude", "model": "example-model", "thinking": "high",
  "legacy": { "id": "example", "name": "Example main pass", "cron": "5,25,45 * * * *", "timezone": "UTC" }
}
```

Set `mirror` only for a host using `~/coord-run/coord-id`. For a Claude Main that can use tools without interactive prompts, set `"modeId": "bypassPermissions"` in the private policy. Omit it to use default permissions. Coord checks the mode after creation and again before moving the routes. This setting applies only to the new Main. Worker settings and project approvals stay separate.

For an account change, set `previous` to the outgoing session’s exact `id`, `provider` and `model`. Include its `generation` and a `noteDirectory` such as `~/coord-mac` to point the successor at `coord-handoff-<generation>.md`. Keep the project settings fixed during transfer. The owner API accepts only the displayed policy fingerprint and current generation. It cannot specify a prompt, runtime, credentials, session or host. The monitor never runs this workflow in `--once` mode.

[Coord](../scripts/continuity.mjs) owns requests, rotation checks and pass receipts. The project clock uses UTC minutes since epoch with the configured offset. An adapter implements session inspection, recoverable creation, routing, wake delivery and legacy timer retirement. [Runtime tests](../verification/successor.test.mjs) exercise the same workflow with a simulated runtime against real Coord checkpoints. The [Paseo adapter](../adapters/paseo/continuity.mjs) is the first live connector. Another runtime needs its own connector and authenticated session binding.

During automatic handoff the monitor also reads the outgoing session from its saved position. It stops after a complete read at least two minutes after activation. Recovery attempts stop after 30 minutes in a phase. The relay comparison keeps receipts separate by session. A delayed observation stays visible even when the message was delivered on time.

Keep `<db>.continuity.sqlite` with the running project across process restarts. The frozen backup excludes this operational file. After restoring a backup, reconcile live sessions, routes and timers before enabling a new transfer. A stopped monitor cannot wake a coordinator. External tools and manually started sessions remain outside Coord's authority.

## Choose the connection once

Use the [Coord skill](../skills/coord/SKILL.md) in the coordinator profile. Keep the database, owner CLI and launcher under a trusted local account. The role includes private project details, evidence references and worker reports. Give the coordinator only its own stdio connection. A process running arbitrary commands as the database owner can bypass the tool restrictions. For remote hosts, run the command on the service host through a restricted transport. Keep SQLite on local disk.

### Generate a Paseo binding on selection

For an existing [monitor](../README.md#follow-coordinator-handoffs), set `COORD_HANDOFF_AUTO=1` in the trusted monitor process. This makes a change to the pointer an authorization to nominate a candidate. Keep the pointer and its directory under the owner’s control. Use a regular file containing one Paseo agent UUID. Use Node 24.11 or newer on macOS or Linux.

```sh
COORD_HANDOFF_AUTO=1 node /opt/coord/scripts/watch /private/coord.sqlite \
  --coordinator-server srv_example --coordinator-file /private/coord-id --board
```

The first poll with a valid selection writes `/private/coord.sqlite.coordinator.mcp.json` with owner-only permissions. Have the trusted session launcher read the current `mcpServers.coord` entry at each startup. It supplies the command and arguments. The trusted runtime supplies `PASEO_AGENT_ID`. Keep the file private and pass only the stdio stream to the agent. The monitor leaves global client settings alone. Identity supplied by a remote caller cannot authenticate that caller.

The launcher checks the selected identity, published configuration and live generation before opening MCP. A new candidate first gets read access. The previous holder keeps authority until the candidate accepts or the old grant expires. Reconnecting reuses a valid generation. The monitor rewrites stale bundle paths and repairs a missing generated file on its next poll. An existing connection remains tied to its original generation.

| Monitor state | Action |
| --- | --- |
| `disabled` | Configure both pointer flags and enable automatic handoff only for a trusted selection. |
| `missing` | Restore a valid pointer. Pinned worker capture stays independent. |
| `refused` | Check file ownership, directory permissions, CLI access and the current rotation. Use a fresh UUID for expired or displaced sessions. Preserve any unrelated file at the config path. |
| `candidate` | Load the current configuration and follow the [coordinator steps](../skills/coord/SKILL.md#coordinator). |
| `active` | Continue from the persisted briefing. A repeated selection keeps the same generation. |

### Transfer a running project

Use this manual route for an existing successor. For a board-managed replacement, follow [Start a fresh coordinator](#start-a-fresh-coordinator-from-the-board).

The trusted launcher selects the exact successor returned by Paseo. A handoff document, a title match or an idle predecessor cannot transfer the role. Pause new orders from the outgoing session during the change. Keep its history until the successor confirms the briefing and the first scheduled pass.

For a project with a published profile, run the [operator command](../scripts/transfer.py) on the monitor host. Supply the current generation and both full IDs. Preview first. Use `--apply` with the same inputs to change the selection.

```sh
python3 scripts/transfer.py "$db" "$generation" "$previous" "$successor" \
  --workspace "$workspace" --mirror "$ssh_alias"
```

Omit `--mirror` for projects without a remote `~/coord-run/coord-id`. The mirror requires SSH and flock. The operator command validates the host, workspace, fresh session and generation. It serializes transfers and replaces each pointer separately. Two machines can disagree after connection loss. Retry the same command to reconcile the mirror. A conflicting selection requires inspection. The monitor still owns nomination and the candidate still accepts its own checkpoint. Keep this command outside the agent tools.

Use `coord-feedback handoff` to distinguish waiting for the monitor, a candidate, activation and evidence of a pass. The command does not read the remote mirror. Use the operator preview to check both routes. Only the session that sees `selectedHere: true` and `active` may begin coordinating. The old session must remain quiet even if a previous timer fires.

For local Paseo 0.18.1, place a private `<db>.heartbeat.json` next to the database to enable timer checks. Use a project-specific schedule name, optionally followed in Paseo by a parenthesized session label.

```json
{"name":"Example main pass","cron":"5,25,45 * * * *","timezone":"UTC"}
```

The [adapter](../adapters/paseo/heartbeat.mjs) reads local schedule records without changing them. A scheduled pass still needs a run. A successful run must belong to this session and term. A busy result means the scheduled run failed while the agent had work in progress. Check coverage before retrying. A successful timer run alone cannot prove every task was addressed. Missing, duplicate, misdirected or failed timers appear in operations. This legacy check only reads timers. After a board-managed transfer, Coord schedules the passes.

### Existing Paseo sessions

When a selected session is already running without the generated MCP configuration, the [coordinator steps](../skills/coord/SKILL.md#coordinator) give the local commands for reviewing and accepting a handoff. The helper uses the current published profile and bundled executable. It requires the actual selected Paseo identity. It repeats the overview read on the accepting connection and submits the reviewed checkpoint only if the session, generation and checkpoint still match. A candidate notification uses the existing check delivery channel when enabled. The monitor never accepts a handoff for the agent.

### Manual connections

**Paseo.** With automatic handoff disabled, capture alone grants no authority. A trusted runtime can opt into attaching at MCP startup with this command.

```sh
node /opt/coord/scripts/coordinator.mjs /private/coord.sqlite \
  --coordinator-server srv_example --coordinator-file /private/coord-id
```

Select the matching session before starting the connection. The same identity and pointer checks apply. A newer nomination displaces any earlier candidate.

**Other runtimes.** A trusted launcher can use the Rust CLI directly. In this example the database has no previous generation. For a replacement read `coord "$db" rotation` and pass its `latest` number as `expected`. Use a new session ID and pass the returned candidate generation to the MCP command.

```sh
printf '%s\n' '{"kind":"nominate","session":"session-001","expected":0}' | coord "$db" admin
coord "$db" mcp --coordinator session-001 1
```

Use `rotate_after` and `expires_after` in the nomination to change the default 8-hour reminder and 24-hour expiry. Both are seconds. Expiry must be later than the reminder and within 30 days. Nomination starts the candidate clock. Acceptance starts the active clock.

## What runs automatically

- The app shows the active generation, the pending candidate, an age reminder and expiry. **Request handoff** flags the current generation. A trusted host with reliable events can also submit a generation-specific signal, for example `{"kind":"signal","generation":1,"reason":"compaction"}` to `admin`. Other reasons are `milestone`, `review`, `unresponsive` and `owner`. A signal by itself grants no authority. The monitor checks the clock without a model. Creation requires a confirmed one-time request or [recurring permission](#recurring-replacements).
- The existing watch cycle with `--board --workboard` updates the tracker snapshot. If a read fails or the snapshot is older than three minutes, the last known rows remain marked unavailable. Each overview reports the last successful read in milliseconds. Reconcile missing or stale sources before treating a worker as free.
- The [startup skill](../skills/coord/SKILL.md) tells the candidate how to read and accept. The prior holder retains access up to acceptance or expiry. A failed candidate can be replaced without waiting for the old agent. If an acceptance reply is lost, query `rotation` before retrying. No worker is reassigned.
- After transfer, old connections cannot read private briefings or append notes. A coordinator note supplies context only. The owner still resolves and reviews work. Existing independent tools, shell access and external runtime sessions remain outside this fence.

## Recovery evidence

[Launcher tests](../verification/coordinator.test.mjs) verify pointer changes, missing profiles, replaced binaries, forged generations, retries and recovery of a missing benchmark through the generated MCP connection. [Rotation tests](../verification/rotation.test.mjs) exercise real stdio clients against a temporary database. They cover a killed coordinator with 30 requests, amended scope, pending approval, missing evidence, a replayed worker report, stale snapshots, a racing last note, and abrupt termination on either side of commit. This checks the protocol independently of model behavior.

## Coordinator checks

The monitor needs `--board --workboard <path>`. Fresh observations accumulate through the night. The [project settings](projects.md#follow-up-policy) give the thresholds. A reminder never changes work, starts a model, approves a release or bypasses CI.

The coordinator and each assigned worker receive two MCP tools. `coord_read` runs a named query. `coord_write` validates a single role-bound command. `status` returns shared monitor data. Only a coordinator can read the private exception set. The reporter keeps `coord_report` and `coord_status`. The observer keeps `coord_status`. For a client pinned to the older tool names launch its MCP process with `COORD_MCP_LEGACY=1` and the matching older instructions.

Follow the [coordinator procedure](../skills/coord/SKILL.md#coordinator). The overview alone establishes the local checkpoint needed for transfer. The checks workflow reads the latest tracker directly. Its version only identifies a set of alerts. One row per task shows the earliest urgent check already due, otherwise the earliest deadline, and up to four other active reasons. Rows contain untrusted text. They may include owner waits. Shared status counts only overdue coordinator checks.

The connection caches three versions of task fingerprints. Missing history produces a fresh result with `reset`. A lost connection cannot lose durable work. A missed interval can hide a transient alert that resolved before the next read. The board and saved briefings remain the history of observations.

## Record release intent once

The private Overview and Releases pages read `work-release.json` beside the workboard. The [release view](../mockup/src/lib/landing.ts) checks the plan and combines it with observed work on refresh. Record scope, exclusions, gates and estimates when intent changes. [Current status and proof gaps](release-outlook.md) follow the tracker automatically. Stage and next-step notes are optional. A missing date stays unscheduled. Use ISO timestamps with an offset. Only the workboard can establish merge and deployment status. The board warns about plans older than three hours and tracker data older than 30 minutes.

```json
{
  "name": "Search and pricing",
  "source": "Release review",
  "updated": "2026-12-16T20:00:00+07:00",
  "reason": "Check the staging build before scheduling production.",
  "gates": [{"label":"Merge repair","pr":12,"done":false},{"label":"Approval","done":false}],
  "items": [
    {"id":"W1","title":"Search filter","stage":"On staging","scope":"candidate","next":"Verify pricing"},
    {"id":"W2","title":"Invoice print","stage":"In review","scope":"later","next":"Review changes","pr":15,"target":"merge","eta":"2026-12-16T22:00:00+07:00"}
  ]
}
```

A top-level `eta` refers to production. Each item can have its own `eta` and `target` of `merge`, `staging` or `production`. The UI keeps these estimates separate. The plan does not authorize a release.
