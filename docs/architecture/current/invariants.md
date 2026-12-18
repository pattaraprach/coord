# Coordination invariants

An invariant must hold after every committed change, including recovery. The [lifecycle](lifecycle.md) gives the owner’s examples. These checks cover the local fixture runner. Each test starts with synthetic input and a private database.

| ID | What must stay true | Enforcement and test |
| --- | --- | --- |
| I1 | A source and event ID identify one immutable receipt. Different IDs may have identical wording. A different payload or ID occupying a recorded position raises a conflict. | Unique keys and immutable receipt content in the [migration](../../../crates/intake/migrations/0001_init.sql). [Recovery tests](../../../tests/recovery.rs) and the [Tear model](../../../tests/model/intake.rs) exercise replay. |
| I2 | The cumulative acknowledgement equals the end of the longest recorded prefix starting at 1. A hole never counts as progress. The missing ranges cover exactly the absent positions through the highest received event. | SQLite checks advances. The [Rust property](../../../crates/domain/src/coverage.rs) compares the ranges with set difference. The model compares each committed batch with the positions delivered. |
| I3 | A committed receipt has exactly one triage record. An interrupted transaction exposes no partial change. A reply cannot acknowledge an uncommitted event. | A deferred foreign key and a unique triage key reject a [second writer](../../../crates/intake/tests/storage.rs). Stop the CLI immediately before and after commit, reopen and replay. |
| I4 | Only an owner resolution can change scope. Each passage is covered in order or left pending. Pending text is recoverable without the original session. | [Requests](../../../crates/intake/src/requests/resolve.rs) validates each part. Reject worker dispositions and stale revisions. Leave omitted phrases visible. Match repeated text to its next unresolved occurrence. The local actor label is a test fixture. |
| I5 | A resolution changes all its targets or none. Each amendment keeps existing deliverables and criteria and adds exactly one revision against the current base. Two competing changes to that base can have at most one winner. | Crash after the amendment but before creating the other request. Race two processes on separate connections. Check that the losing message remains visible. |
| I6 | Exact retries of a successful change return the saved outcome, even after later revisions. Changed input with the same change ID cannot mutate scope. | Replay the third resolution after the fourth. Compare the original outcome, current revisions and outstanding question. |
| I7 | A checkpoint can advance only with all message receipts and pending triage for that page. A gap, stale writer, malformed message or unproven epoch change preserves the previous boundary. A new epoch must match every saved message in order before a suffix can commit. | [Page recovery](../../../tests/recovery/monitor.rs) interrupts both sides of commit and rejects an invalid second message. [Reconnect tests](../../../verification/reconnect.test.mjs) cover a changed prefix and repeated wording. [CursorOnly](../../../verification/models/CursorOnly.cfg) demonstrates a skipped receipt. |
| I8 | A private board can show unresolved source text. The shared status response must exclude it. A message alone cannot create a confirmed request. | [Owner snapshot tests](../../../tests/recovery/monitor.rs) distinguish pending messages from work. [Publication tests](../../../verification/monitor.test.mjs) reject a public directory, preserve the previous view and round-trip script tags as text. |
| I8a | Classification requires full wording coverage. A repeated fragment with no unique position, a partial quote or an earlier disposition keeps the message in review. A closed tracker match cannot prove fulfillment. | [Reconciliation tests](../../../verification/intake-cycle.test.mjs) cover disjoint and overlapping passages, repeated text, older collisions, stale tasks and dropped work. [Rotation tests](../../../verification/rotation.test.mjs) fence access to a flagged message. |
| I8b | A report on one unlinked suggestion revision cannot suppress a missing or dropped tracker row or change the authority of a request. | [Briefing replay](../../../verification/briefing.test.mjs) checks the full scope fingerprint, conflicts and restart. [Rotation tests](../../../verification/rotation.test.mjs) reject a stale session and revision. |
| I8c | Unclassified messages and known work gaps are independent. A partially quoted message can need both checks. Likely context stays visible and pending. Only a repeated bare link in the same source, a standalone handoff command or a recognized rendering diagnostic can enter that group. | [Intake checks](../../../verification/intake-cycle.test.mjs) keep the first link, cross-session copies, mixed instructions, possible approvals and changes of scope in review. A dropped task stays visible alongside an uncovered passage. |
| I8d | A report cannot resolve a different task, commit, deployment or request revision. A replacement review requires explicit source evidence and the same PR. Neither grants fulfillment or approval. | [Linked reports](../../../verification/reconciliation-results.test.mjs), [review outcomes](../../../verification/answers.test.mjs) |
| I9 | A suggestion cites exact text from unreviewed receipts in one source. It cannot resolve text or authorize work. Reviewing any cited receipt removes that suggestion from the current view. | [Suggestion tests](../../../tests/recovery/suggestions.rs) reject invented quotes, cross-source references, invalid revisions and authority fields. Retry a batch and compare intake before and after. |
| I10 | Model input is scoped to a single source. Each selected receipt must be cited or deferred. A failed response leaves pending text intact. | [Interpreter tests](../../../verification/interpret.test.mjs) reject invented IDs, omissions, mixed deferrals, authority fields and stale review. Replay a lost save reply. |
| I11 | A possible follow-up cannot remove pending text. Only earlier evidence from the same source is eligible. An accepted suggestion link has a revision and keeps the original quote. | [Owner tests](../../../verification/owner.test.mjs) reject a foreign origin, unknown command, cross-source link and stale revision. Repeating an attachment saves it once. Confirm a request and recover the candidate references after restart. |
| B3 | A handoff lead is a read-only reference. A single shared W number or ERP issue key must identify one earlier topic from a previously monitored session on the same host. Existing suggestions and confirmed requests retain their own sources. | [Continuity tests](../../../verification/continuity.test.mjs) reject ambiguous references, relays, future evidence, still-watched sources and reviewed receipts. |
| B2 | Switching coordinators leaves prior receipts and cursors intact. A final [outgoing ledger receipt](../../../verification/relay.test.mjs) can arrive after the switch and advances only its own source. Tracker tasks can reach the owner before conversation classification. | [Pointer checks](../../../verification/handoff.test.mjs) reject malformed input. [Briefing checks](../../../verification/briefing.test.mjs) introduce an untriaged task between snapshots. |
| B1 | A briefing can record each due time once. A missing source cannot replace history. A merge alone cannot show deployment. | [Briefing tests](../../../verification/briefing.test.mjs) cross midnight, repeat a slot, miss a slot, lose the tracker and compare main, branch and deployment evidence. |
| W1 | Text and time cannot release work. A release requires current scope, confirmed links, merged results and approval for the exact subject. Closed PRs need a decision. | [Wait tests](../../../tests/recovery/waits.rs) rotate which condition arrives last, race the last update, and interrupt both sides of commit. |
| W2 | A cancellation, scope change or revoked approval removes eligibility. Old observations cannot overwrite newer facts. | Reject wrong actors, subject changes and stale or conflicting PR sequences. Read the persisted work item after each change. |
| W3 | A check reports overdue waits once on entry, keeps them visible and reports their removal. Silence or loss of connectivity grants no authority. | Repeat a check after a restart, cancel the request and [disconnect the bridge](../../../verification/monitor.test.mjs). Reject an attempted owner action through MCP. |
| R1 | Fulfillment requires every current deliverable to have accepted evidence or an active waiver and no linked unresolved passage. Cancellation preserves unfinished results. | [Owner review tests](../../../tests/recovery/fulfillment.rs) cover a missing benchmark, shared proof, withdrawal, amendment and partial interpretation. |

The [capture model and trace](../../../verification/README.md#capture-runs-against-the-implementation) check I1–I3 for exact replay and ordering. The Rust tests cover the additional cases in the table.

## Run and replay

```sh
PBT_SEED=1214 cargo test --locked missing_positions_are_exactly_the_complement
scripts/test-tear --seed 1214 --runs 50 --max-steps 8 --concurrency 2
```

The first command uses [tear-pbt](https://github.com/anomalyco/tear/tree/1d895602e09b4cd4dd7b6e90430e2d589987c076/crates/tear-pbt) inside Cargo. The second builds a [Rust host](https://github.com/anomalyco/tear/tree/1d895602e09b4cd4dd7b6e90430e2d589987c076/crates/tear-host) and drives the real CLI. It uses the installed Tear CLI or fetches version 0.3.1 via npx. Two child processes can race. Tear controls the input sequence. macOS and SQLite control actual process and lock scheduling.

Replay the specific failure with its printed token.

```sh
PBT_REPLAY="$property_token" cargo test --locked missing_positions_are_exactly_the_complement
scripts/test-tear --replay "$model_token"
```

In a disposable copy, changing the gap condition to skip a single missing event produced a minimal failure at cursor 0 with only event 2 present. The expected missing set is [1]. Preserve that case when changing the gap algorithm.

A real failure occurred when two processes concurrently opened a new database with the same first event. Both tried to initialize WAL and the schema. The initialization lock is released before normal transaction handling. Replay the observed input with Tear 0.3.1.

```sh
scripts/test-tear --test capture --concurrency 2 --replay tpbt1_VFBCVAEBdQkjguXGCukBAAAEAAAAAgECAAAEALdXvs0
```

## Outside this proof

Capture cannot prove that the source sent every message, or that an authorized interpretation understood every promise. Process exit does not simulate disk corruption or power loss. The fixture recognizes standalone #numbers for one lowercase repository per note. Owner review covers a whole deliverable at once. It accepts one digest or waiver per target and preserves a withdrawn waiver. The dispatch checks below use private local fixtures. Production authentication, real host limits and the meaning of a submitted artifact require separate validation.

## Coordinator continuity

| ID | Rule | Rejection case |
| --- | --- | --- |
| H1 | At most one unexpired generation can append a coordinator note. | A candidate, an expired holder and a retired A after A → B → A all fail. |
| H2 | Acceptance consumes the current briefing for the nominated generation. | Change scope, a pending report, tracker availability or a note after resume and reject the old checkpoint. |
| H3 | A crash leaves the previous or the next generation in control. | Kill the process before and after commit. Reopen and prove only the durable holder can write. |
| H4 | Worker identity survives a handoff. | Retry the same report after transfer and count one receipt. |
| H5 | An unavailable source preserves the last successful work list with a warning. | Fail the source after a good scan and attempt an older update. |
| H6 | An approved replacement uses one reserved identity across retries. Routing requires a match on the successor’s configured account, workspace, model and permission mode. The project clock waits for activation and retirement of the prior timer. A lost reply cannot trigger a duplicate pass in the same slot. | [Runtime tests](../../../verification/successor.test.mjs) race monitors and interrupt delivery. [Successor](../../../verification/models/Successor.tla) rejects overlapping clocks, lost claims and a second identity. |

[Real MCP sessions](../../../verification/rotation.test.mjs) exercise these rules. The [Tear host](../../../tests/model/intake.rs) overlaps candidate connections and requires one generation per distinct fresh identity. [Handoff](../../../verification/models/Handoff.tla) covers H1 and H2 in a bounded model.

## Dispatch and review

| ID | Rule | Rejection case |
| --- | --- | --- |
| I11 | Every pending receipt stays visible as a draft, review item or relay. A suggestion has no execution authority. | [Mixed intake](../../../verification/intake-cycle.test.mjs) checks partial quotes, relays and duplicate scans. |
| W4 | A ready item stays overdue until picked up or made ineligible. | [Next-day pickup](../../../verification/operations.test.mjs) repeats the scan after 24 hours. |
| E1 | One current attempt per worker and job. Unknown execution consumes capacity. Only a fresh reading and sufficient headroom allow admission. | [Dispatch](../../../crates/intake/tests/dispatch.rs) races claims, expires pickup, revokes approval and rejects stale updates. |
| E2 | Every meaningful milestone is distinct. Replaying a message cannot extend a deadline. | [Worker protocol](../../../verification/operations.test.mjs) retries the same text with a fresh action. |
| E3 | Submitted proof stays open for owner review. Scope, generation, digest, environment and criteria must match at acceptance. | [Verification](../../../verification/verify-result.test.mjs) changes the file or revokes approval between preview and acceptance. |
| H4 | A backup cannot resume with live writer authority. | [Restore](../../../verification/operations.test.mjs) rejects the copied coordinator and holds unresolved reservations until reconciliation. |

## Project isolation and shared capacity

A project owns its repository allowlist, local work IDs, messages, approvals, checkpoints and evidence. Registration can extend membership. It cannot discard a member or repository. The [project tests](../../../verification/project-fleet.test.mjs) race two processes, withhold one ledger and replay the wrong checkpoint. A grant requires every ledger to agree on membership. Count all active and uncertain reservations against the same worker, slots, memory and CPU before committing. A normal write must never create a missing project ledger.

## Follow-up clocks

A state change resets the task interval. The same open draft keeps its own interval across review, ready and waiting. No note, timestamp edit or later poll can restart either interval. A missing task in a successful scan breaks continuity. [Clock tests](../../../verification/status-age.test.mjs) cover reentry, stale feeds and older reads. [Handoff tests](../../../verification/rotation.test.mjs) check that old rows cannot create fresh warnings and shared status contains no reasons.

## Workflow isolation

Only a current coordinator may request private checks or task details. A version cannot accept a nomination. Old pages cannot be combined with a new version. A missing source cannot clear an item. See the [workflow rejection cases](../../../verification/workflows.test.mjs). [Timing tests](../../../verification/status-age.test.mjs) reject mismatched approvals and duplicate observations of one CI run.

## Staff visibility

A Staff badge can follow a session across snapshots without publishing the private session identifier, host or worker code. Only working badges count toward active work. A stale monitor cannot keep a worker visible. [Snapshot tests](../../../crates/intake/tests/monitor_batch_proof.rs) swap the states of sessions sharing a prefix and reject private fields. [State tests](../../../crates/intake/src/execution/staff_status_store.rs) reject inferred completion from an idle session or a merge.

## Workboard reconciliation

[Pending references](../../../verification/intake-cycle.test.mjs) preserve the original message and do not grant work. A unique PR reference can suggest a match. A shared issue cannot select one of several tasks by itself. A message that resembles a Coord notification stays available as a relay. It can neither confirm delivery nor close a request. [Task clocks](../../../verification/status-age.test.mjs) preserve missing open work across fresh scans without resurrecting completed work.

An advisory match requires a fresh board, the same source and whole request, and one unambiguous task. A dropped task can block a match. A slash between two identifiers cannot make the second disappear. Stale evidence cannot create a draft link.

[Escalation](../../../verification/escalation.test.mjs) measures unchanged checks across fresh observations for one coordinator. Reading cannot clear or postpone them. Only the current observations count. [Decision reminders](../../../verification/answers.test.mjs) follow each answer’s deadline even when other answers in the same batch finish. [Release notes](../../../verification/release-feed.test.mjs) cannot certify a merge, approval or deployment.

[Automatic matches](../../../verification/intake-cycle.test.mjs) are reversible observations. An exact single ask can follow one active task, provided no other suggestion or disposition claims the passage. A split, gap, stale scan, ambiguous reference or closed match cannot acquire that status. The original request and permissions stay unchanged.

[Recorded answers](../../../verification/decision-reconciliation.test.mjs) can redirect a check but cannot lift a hold. An exact ref, a single later task-linked answer, or a uniquely identified release merge and its linked decision are required. A reopened question overrides older evidence. A GitHub self-report grants nothing. [Recovered PR bases](../../../verification/merge-evidence.test.mjs) require the configured repository, full merge ID and matching PR on the local first-parent main history.
