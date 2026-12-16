# Recovery and runtime contract

The [ownership map](README.md) names the decision makers. These rules define what they must preserve when a process, connection or host disappears.

## After a Paseo timeline reset

For the same host and session, a changed epoch with a reset or stale cursor starts a bounded replay. The adapter reads from the beginning, up to 500 pages of 100 entries within the monitor timeout. It hashes each user message in order with SHA-256, prefixing the exact UTF-8 bytes with their unsigned eight-byte big-endian length. Messaging recomputes this digest from contiguous receipts inside the sync transaction. The complete saved sequence must match. Equal wording at a later position is a new message.

A truncated, reordered or changed prefix, a second reset, missing coverage or no saved message anchor cannot establish continuity. Preserve the last confirmed boundary. Inspect the source if the gap persists. Identical replacements at the same positions are indistinguishable from replay after the provider changes IDs. Existing owner decisions and work authority stay attached to the original receipts.

## Capture before acknowledgement

1. Give each incoming event a source identity and stable event ID. Include the host and session when IDs are local. A replay of the same event returns its existing receipt. Two different events with the same wording remain distinct.
2. Commit the source event, its pending handling or recorded outcome and the last contiguous source position together. For owner messages, use the [capture transaction](interface-design.md#recommendation). A gap must remain visible. Never advance a cursor past an unrecorded event.
3. Acknowledge each committed event to its sender. A partial batch can acknowledge only the members that committed. For cumulative acknowledgements, stop at the last contiguous position. A repeated ID with a different payload requires investigation.
4. Track acceptance, pickup, completion, notification and acknowledgement separately. Retain deadlines for missing pickup or acknowledgement. A successful send cannot close a handoff.

The server can guarantee capture only for events it receives or can replay. Show unsynced client requests as pending. Show an unavailable or incomplete source as stale, including the last confirmed position. If an offline approval arrives after its subject changes, preserve the answer and request a new decision.

## One active authority

A work item can have several attempts over time. Give each grant a strictly increasing generation. Check the work item, attempt, current generation and expiry inside the write transaction. Do not let an expired attempt renew itself or publish a current result.

Fleet uses existing machine telemetry and local resource limits. Software refreshes observations and checks deadlines even when every model is offline. Reject new work if observations are stale or the host cannot enforce the budget. Recheck locally just before launch so a sudden load spike can veto it. Release a reservation on a confirmed refusal. A lost response requires reconciliation.

A lost heartbeat means execution is uncertain. A responsive host can also have a stalled worker. Check meaningful progress against a due milestone separately from connectivity. Unknown capacity prevents new reservations. Keep uncertain consumption reserved until reconciled.

A lease protects writes that validate it. A disconnected worker may still change a branch or call an external service. Limit worker privileges, isolate each workspace and require current authority at the point of controlled publication.

## If a local worker loses a reply

The [worker journal](../../../scripts/worker-journal.mjs) keeps the original claim action, supported jobs and pickup state in the worker’s private proof directory. SQLite serializes polls for this identity and releases the lock on process death. Keep the same directory on a local filesystem across restarts. Changing the binding or job list prevents replay.

A matching live reservation permits the [worker](../../../scripts/worker.mjs) to replay the same claim. The dispatcher must return the original assignment and revalidate eligibility and capacity. Count the existing reservation once. After an interrupted pickup of a local digest or benchmark, the same acknowledgement must still be current. Only that pure computation may run again before a proof exists. Publish a single proof without overwriting a prior file. If a proof exists, submit it unchanged. Never replace an issued session profile or start a new agent on the strength of a journal. A missing journal cannot authorize execution. A held attempt requires reconciliation.

## If a launch reply is lost

| Observation | Required action |
| --- | --- |
| The runtime shows one session for the durable action ID | Attach to it and record its host, session and workspace. |
| The runtime proves the action did not execute | Retry with the same action ID if policy allows. |
| Multiple matches, unavailable history or uncertain outcome | Hold the action, retain its reservation and show a recovery decision. Do not start another paid session. |
| A previous attempt returns after reassignment | Retain late evidence for review. Reject the change to current state. |

For an irreversible external action, use a stable action ID across delivery retries. If the destination offers neither duplicate protection nor reliable lookup, stop for review after an ambiguous response. A local transaction cannot guarantee exactly one remote effect.

## Runtime replacement

The internal identity is the Coord attempt ID. An adapter stores the external host, session or thread, workspace and checkpoint as a binding. Each adapter reports whether it can launch, find an existing action, read history, subscribe, resume, interrupt and retrieve outputs. An unsupported operation must return an explicit limitation.

- **Paseo** can supply labelled sessions and timeline history. [Its SDK](https://paseo.sh/docs/sdk/events.md) restores live subscriptions after reconnection. The adapter must retrieve missed history and handle gaps.
- **T3 Code** offers [thread commands and external MCP tools](https://t3.codes/docs/outside-agents). Reconcile thread state after interruption. Do not rely on buffered events as the durable ledger.
- **Dagu** can run a bounded job. [Run identifiers](https://docs.dagu.sh/web-ui/api) help detect repeat submissions. Retrying a failed step can repeat an external write. Keep automatic retries limited to safe operations.

Change runtimes at a verified handoff. Preserve request revision, decisions, branch, commit or private patch, test evidence and remaining steps. Verify the destination can reconstruct the work before retiring the original session. Live model context may be unavailable.

## Protect work and restore service

- Never delete a workspace because its lease expired or its PR merged. Check active use, uncommitted changes and unpublished commits. Verify a recoverable copy before authorized cleanup.
- Keep credentials and private artifacts out of prompts, logs and shared reports unless explicitly required and authorized. Give workers scoped access only to the artifacts they need.
- On restore, pause dispatch, fence previous authority, reconcile active sessions and remote effects, and recover source gaps before issuing new grants. A restored database can predate a real external action. Keep unresolved cases visible.
- If the coordination host is unavailable, no new authority is issued. Locally accepted work must follow its grant limits. The dashboard must disclose the age of cached information.

## Recover a private backup

Follow the [operations guide](../../operations.md). Backup freezes only the verified copy. Execution retires copied coordinator terms, holds live attempts and invalidates readings together. Reconcile all runtime activity since the snapshot before resuming. A backup cannot know actions taken after it was made. The [restore test](../../../verification/operations.test.mjs) checks the source and copy independently.

## If a project ledger disappears

Stop new grants across the workspace. Keep local records readable and flag unavailable capacity. A normal write fails against the missing file. Recover the registered member with [the workspace procedure](../../projects.md#upgrade-and-recover). After a partial registration, rerun the complete manifest with the group stopped. Never shrink the list to bypass a failed member. The OS releases the fleet lock on process death. SQLite recovers the one transaction that records the grant.

## After a missed workboard scan

Keep the private briefing SQLite file with its project. Reconciliation commits the observation watermark and the current clocks together. An earlier scan cannot overwrite a later one. On a busy clock writer, retry on the next scan. Until then the board can lack timing. A stale source supplies no current checks. When the source returns, a matching task state keeps its first observation. Changes during the gap remain unknown.

Without saved clocks, seed only from available fresh observations in that project's briefing archive. Without a matching observation, start at the new scan. Retain the six most recent prior intervals for each visible task. Never use task creation, last edit, a linked issue or the last push as a substitute for a transition.

## Lost workflow reply

Retry a read with the previous completed version. Keep the prior set while a source is unavailable. If a page conflicts or the comparison version is gone, fetch the current set from the start. Replace the local set only after all pages arrive. No checkpoint, approval or launch changes during these reads.

## Native wake across a restart

Reuse the same local notification identity and project database location. A changed target gets a separate message identity. Registration uses a stable project key. A failed check before transmission permits another attempt. Once a send has started, a timeout or lost reply stays uncertain. Check the coordinator timeline before intervention. An accepted queue entry, a read receipt and proof of the work are separate facts. See [setup](../../operations.md#native-paseo-notifications) and [rejection cases](../../../verification/signal.test.mjs).

## Worker relay comparison

Restart the board with its original database, start time and host set. Each committed scan saves source fingerprints, first sightings and the conversation cursor together. Unchanged copies skip parsing. A failed read retains prior sightings and marks the source stale. A gap longer than five minutes remains visible after recovery. Missing the final scan delays completion until the monitor returns. Preserve the comparison directory when investigating a gap. A fresh trial needs a separate directory and fixed start time.

If the monitor stops or a database write fails, check the last scan time and coverage in [the local report](../../operations.md#worker-relay-comparison). Resolve clock or host errors before starting a new window. Never turn off the working relay on the strength of a completed comparison. [Rejection tests](../../../verification/relay.test.mjs)

After the grace period, the monitor commits the last scan before publishing the private summary. Restarting with that completed database rebuilds the summary without another host read. A late or incomplete window remains visible in the report. [Notice inspection](../../operations.md#preview-a-worker-notice) works from the saved rows without contact with Paseo.

## CI readings

The monitor saves CI observations with the existing atomic private health snapshot. The first visible kill count establishes a baseline. Preserve it across a failed read. Start a new baseline if the machine or slice changes. A newly observed kill affects the host recommendation for 30 minutes. The check retains the recent incident for 35 minutes, even after recovery. A reading at least three minutes old is unknown. A missing snapshot loses the local incident history and starts new baselines. [CI checks](../../operations.md#ci-memory-and-test-overlap) cannot stop running tests or relax required verification.

## CI cost review

The [collector](../../../scripts/ci_collect.py) commits normalized evidence by identity. A failed fetch preserves existing observations. A failed artifact is deferred for six hours to keep it from blocking later samples. The [report writer](../../../scripts/ci_audit.py) replaces the private JSON only after analysis. A failed refresh keeps the previous file, and a report more than 45 minutes old is stale. The monitor exposes access failures. Inspect `coord-feedback audit` for partial results and outstanding work. Keep `<project-db>.ci-review.sqlite` and `<project-db>.ci-review.json` with the private project. A different workflow needs a separate cache. [Operations](../../operations.md#ci-cost-review)
