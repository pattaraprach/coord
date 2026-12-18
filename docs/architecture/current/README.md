# Architecture and ownership

[ADR 0001](../adr/0001-constraint-first-modular-monolith.md) sets the constraints. This map proposes seven decision owners. Start with Requests and Messaging. The [interface comparison](interface-design.md) explains when to introduce the others. The local CLI implements intake, waiting work, execution grants, coordinator handoffs and owner review. [Intake invariants](invariants.md) describe the checks in this slice.

## Enforced locally

The [CLI](../../../src/main.rs) maps arguments and prints a reply. The [intake crate](../../../crates/intake/src/lib.rs) exposes the fixture operations. Two alternatives were considered. Passing a writable connection to the CLI lets any command bypass triage. Keeping the connection private lets Rust reject direct calls to internal writers.

| Responsibility | Allowed path | Check |
| --- | --- | --- |
| Source gaps and passage matching | [Domain](../../../crates/domain/src/lib.rs) has no runtime dependencies | [Cargo graph test](../../../tests/architecture.rs) rejects storage and reverse dependencies |
| Project identity and fleet membership | [Project](../../../crates/intake/src/project/mod.rs) owns the registered repositories, project ledger and lock. Execution owns grants and counts reservations across verified members. | [Fleet checks](../../../verification/project-fleet.test.mjs) reject missing members, crossed checkpoints and double grants |
| Recording | [Capture](../../../crates/intake/src/requests/capture.rs) creates the private permit required by [Messaging](../../../crates/intake/src/messaging/capture.rs) | Compile-fail examples and a deferred database constraint reject bypasses |
| Interpretation | [Resolution](../../../crates/intake/src/requests/resolve.rs) checks permissions and replay. [Planning](../../../crates/intake/src/requests/resolve/plan.rs) decides the change. [Application](../../../crates/intake/src/requests/resolve/apply.rs) saves it | [Ownership tests](../../../crates/intake/tests/ownership.rs) compare migrations and literal SQLx calls with their owners |
| Read-only views | [Inspection](../../../crates/intake/src/requests/view.rs) uses a read-only snapshot | Foreign reads and writers outside their designated feature fail the ownership check |

[Work](../../../crates/intake/src/work/readiness.rs) alone decides eligibility. A scan that releases rows on text matches would let an incidental PR number start work. The chosen design records candidate numbers separately from owner-confirmed links. It reads scope from Requests, exact approval from Decisions and PR observations from Evidence. The release marker and final input commit together. The marker records the first release. Current eligibility is always reassessed.

[Requests](../../../crates/intake/src/requests/review.rs) checks the reviewed revision and criteria. [Evidence](../../../crates/intake/src/evidence/results.rs) records accepted artifact facts. [Decisions](../../../crates/intake/src/decisions/waivers.rs) records waivers and their withdrawal. Requests owns cancellation and the [owner view](../../../crates/intake/src/requests/view/history.rs). A request can remain open after all PRs merge.

The SQL check covers the literal query entry points in this implementation. New query APIs or generated SQL need an equivalent check. Requests, Messaging, Work, Evidence and Decisions are private Rust modules in the same crate. Extraction into independent crates would require a new dependency decision.

## Local monitoring

Saving the provider cursor in a separate script would let a crash skip a page. Instead, [Requests](../../../crates/intake/src/requests/capture/page.rs) runs the existing capture path and commits the [Messaging checkpoint](../../../crates/intake/src/messaging/checkpoints.rs) in the same transaction. Messaging owns source identity and progress. On a provider reset, the [Paseo adapter](../../../adapters/paseo/replay.mjs) reads from the start. Messaging compares the ordered receipt digest and the saved checkpoint inside the capture transaction. Only new messages enter triage. [Work](../../../crates/intake/src/work/checks.rs) owns the due snapshot and compares successive scans. Reads derive freshness from the clock.

The [watch loop](../../../scripts/watch) schedules bounded reads. The [Paseo adapter](../../../adapters/paseo/read.mjs) maps one session to a source and checks history continuity. A replacement adapter must supply a stable source, history epoch, page boundaries and ordered message IDs. The [MCP host](../../../src/mcp.rs) controls access to status, reporting and the coordinator connection. Neither adapter can decide completion.

The [coordinator selector](../../../adapters/paseo/coordinator.mjs) reads a trusted pointer on every poll. It can change which timeline to inspect. It cannot transplant a cursor or accept a message on behalf of another source. The [workboard reader](../../../adapters/workboard.mjs) includes active and recently updated tasks independently of suggested links. [Handoff checks](../../../verification/handoff.test.mjs) cover pointer changes and missing IDs.

The [owner view](../../../mockup/src/board.tsx) reads a private snapshot. Putting transcript text in the shared status response would expose it to every MCP client. Instead the [CLI](../../../src/main.rs) alone exposes `board`. Requests selects messages awaiting review and current deliverables. Work evaluates waits. The [publisher](../../../scripts/board.mjs) only combines the resulting view with the compiled template. The synthetic demo has a separate entry point.

[Reconciliation](../../../scripts/reconciliation.mjs) derives one private view from current suggestions and the project tracker. The owner board and coordinator check list use the same exceptions. [Intake review](../../../scripts/intake-review.mjs) checks quote coverage. The tracker reader includes older matches for explicit PR and issue references before filtering. Requests retains exclusive authority over confirmation and scope.

[External reports](../../../scripts/topic-reports.mjs) stores references and summaries in the private project briefing database. Reconciliation owns the display and the missing-link check. An exact, unlinked topic revision can show a reported result. Changes of source, wording or version invalidate that association. Reports never write Requests, Evidence, Decisions or Work.

## Worker execution

[Work](../../../crates/intake/src/work/readiness.rs) publishes eligibility for an exact request revision and deliverable. [Execution](../../../crates/intake/src/execution/dispatch/mod.rs) owns dispatch control, queue, attempts and action replay. Its [capacity module](../../../crates/intake/src/execution/dispatch/capacity.rs) owns host readings and checks reservations in the same SQLite transaction. Fleet remains a responsibility inside Execution. The trusted [worker](../../../scripts/worker.mjs) can veto pickup. Only [Requests](../../../crates/intake/src/requests/review.rs) can accept evidence, after checking a referenced submission through Execution.

The [monitor](../../../scripts/watch) reads the private workboard. The [observation adapter](../../../scripts/observations.mjs) only forwards exact confirmed links for the configured repository from a fresh snapshot. Intake drafts and tentative topic matches carry no authority. The [gateway](../../../scripts/host-gateway.mjs) fixes worker identity and slot ceiling. The [worker MCP launcher](../../../scripts/worker-mcp.mjs) fixes the attempt and generation. See [boundary tests](../../../verification/operations.test.mjs).

## Coordinator handoff

[Execution](../../../crates/intake/src/execution/handoffs.rs) owns `coordinator_terms` and `coordinator_notes`. Its [tracker adapter](../../../crates/intake/src/execution/tracker.rs) stores the monitor’s last observation in `tracker_view`. The [resume projection](../../../crates/intake/src/execution/resume.rs) consumes published views from Requests and Work. Only a trusted launcher can nominate. The candidate can read private context. Only the active session and generation can add notes. [Protocol tests](../../../verification/rotation.test.mjs) check transfers and crashes.

[Continuity](../../../scripts/continuity.mjs) owns the owner request, operation ID, monitor lease, pass slots and receipts in a private SQLite file beside the project. Execution alone grants the role. The [runtime adapter](../../../adapters/paseo/continuity.mjs) implements session and timer operations. The owner endpoint never accepts a target or a prompt.

The [operator transfer](../../../scripts/transfer.py) updates trusted selection and its optional relay mirror. The [Paseo heartbeat reader](../../../adapters/paseo/heartbeat.mjs) supplies pass evidence to operations. Neither can accept a briefing. [Transfer tests](../../../verification/transfer.test.mjs) cover interrupted updates, stale selection and missed timers.

## Interpreting messages

Treating an extraction as an owner resolution would let a misread answer silently change scope. [Requests](../../../crates/intake/src/requests/suggestions.rs) stores suggestions in a separate revision history. The CLI exposes them through the private board. They have no effect on timing, permissions, release, acceptance or completion. A [Paseo envelope check](../../../adapters/paseo/relay.mjs) groups likely reports for display and [extraction](../../../scripts/review-pack). It cannot establish who wrote a message.

The [model adapter](../../../adapters/interpret/run.mjs) can propose a batch through the same CLI. A lost reply would risk a second inference if the caller only remembered success. A private job record stores the validated proposal before submission. Replaying it uses the same keys. Requests still owns receipt validity and the commit. The watch loop never imports a provider.

The [workboard reader](../../../adapters/workboard.mjs) maps tentative IDs to read-only tracker evidence. Copying PR states into confirmed work would let a false match close an unrelated request. The [briefing](../../../scripts/briefings.mjs) owns only the display history in a separate file. It reads no Coord tables and has no path to resolve, launch or release work.

## Single-owner host

The [loopback host](../../../scripts/owner.mjs) authenticates an owner key and checks the host, browser origin and action path. Accepting CLI arguments from a browser would expose source observations, monitoring and worker capabilities. The fixed adapter permits owner capture, inspection, exact passage resolution, follow-up links, work authorization, queueing, reconciliation and result review. Rust checks revisions and authority in the existing transaction. The monitor runs in a separate process. MCP has no access to this key through its tools. A user with independent shell access to the data directory is trusted.

The read-only copy and authenticated app use the same [projection](../../../scripts/board.mjs). Resolving a passage hides its previous suggestion. The owner history preserves possible tracker references where the resolved passage contains the cited quote. Search ranks prior same-source evidence locally. Matching never changes a request. [Owner tests](../../../verification/owner.test.mjs) cover stale updates, mixed sources, replay and backup.

## Deployment target

```mermaid
flowchart TB
    Clients["Web, Mac and agent clients"] -->|HTTPS or MCP| Host
    subgraph Server["Always-on Linux VPS"]
        Host["Coord host"] --> Modules["Feature modules"]
        Modules --> DB[("Private SQLite database")]
        Modules --> Adapters["Owner-specific adapters"]
    end
    Adapters --> Runtime["Paseo or T3 on worker hosts"]
    Adapters --> Jobs["Optional Dagu jobs"]
    Adapters --> Systems["It's a Plan, GitHub and private R2"]
```

The modules below share a process. Keep policy in its owning module. A client, tool or scheduler may display a verdict or request an operation. Only the host assembles their dependencies. Runtime connections must work without routing through a Mac. The owner may use an independent web client even if every runtime is unavailable.

## Decision owners

| Owner | Owns and writes | Sole decision |
| --- | --- | --- |
| Requests | Triage, dispositions, links to original receipts, revisions, deliverables, criteria and fulfillment | What does this message require and are all requirements for this revision satisfied? |
| Work | Work items, dependencies, wait reasons, next checks and queue order | Which work is eligible and in what order? |
| Execution | Attempts, execution leases, authority generations, runtime bindings and recovery history | Which attempt may act or submit a result? |
| Fleet | Host inventory, observations, resource budgets and reservations | Can this host reserve capacity for this attempt? |
| Decisions | Questions, answers, approval scope, waivers and revocations | Is this exact action or artifact version authorized? |
| Evidence | Artifact metadata, versions, checksums, verification receipts and comparisons | What did the check establish, for which subject and revision? |
| Messaging | Source cursors, immutable inbound events, receipts, outgoing actions, delivery attempts and acknowledgements | What was captured, delivered or acknowledged? |

Requests owns the [intake operations](interface-design.md#recommendation). Messaging owns the original wording. The [lifecycle](lifecycle.md) separates fulfillment from reporting. An owner can still be owed a report after the work has passed verification.

It's a Plan remains authoritative for project issues. GitHub supplies PR and CI facts. R2 stores private bytes. Coord stores stable references and the facts used to reach each decision. Imported records keep their source identity. Conflicting facts trigger review.

## Allowed dependencies

A consumer defines a narrow interface for the facts or capability it needs. The host binds that interface to the owner's published operation. A caller cannot import another owner's domain, application implementation, repository or write command.

| Consumer | Facts or actions it may request |
| --- | --- |
| Requests | Event capture, receipts, source coverage and reporting intent through Messaging, decisions from Decisions and verified results from Evidence |
| Work | Required scope from Requests, approvals from Decisions and prerequisite results from Evidence |
| Execution | Current request views from Requests, wait assessments and eligible work from Work, current authorization from Decisions, reservations from Fleet, durable dispatch through Messaging and receipt registration through Evidence |
| Fleet | Host observations and capacity controls through its own infrastructure |
| Decisions | Subject identities and versions supplied with the decision request |
| Evidence | Immutable artifact bytes and external check results through its own infrastructure |
| Messaging | Transport receipts and source positions through its own infrastructure |

For a multi-owner write, the initiating use case owns transaction order and passes the same transaction to owner operations. Each participant writes only its own data. Keep network calls outside the transaction.

**Dispatch example.** Execution obtains a conditional claim from Work, obtains the Fleet reservation, grants one attempt and records a dispatch intent through Messaging. Commit all four changes together or none. A sender can now deliver that intent. If the connection drops, follow the [recovery contract](recovery.md).

## Feature shape

For an illustrative `execution/application/features/accept_result/` slice, keep endpoint mapping, typed input, handler and behavior tests together. The handler checks the active grant and current authorization before accepting a result. It delegates evidence registration. An adapter maps a provider result into the local input. It cannot mark the request fulfilled.

| Constraint | Planned enforcement |
| --- | --- |
| Domain isolation | Keep transport, storage and runtime SDKs out of domain code. Keep contracts data-only. Reject a fixture that puts a decision in a contract. |
| Intake | Reject a second path that advances an owner message cursor without saving the event and its triage record. |
| Module dependencies | When modules become separate crates, Cargo metadata checks reject forbidden edges. Private constructors restrict who creates verdicts. |
| Canonical decisions | Pin the decision entry point and its protected reads or writes. Include a fixture that attempts a second path. |
| Persistence | Register each table with its owner at creation. Reject cross-owner SQL and unowned migrations. Test concurrent claims against real disposable SQLite. |
| Transport | Keep provider types and credentials inside adapters. Restrict Axum and MCP types to their entry points. Test equivalent authorization through each entry point. |
| Recovery | Exercise crash points and reordered events. Verify the resulting records and actual external side effects. |

## Dependency choices

See [technology choices](stack.md) for candidates and acceptance tests. Use one dispatch authority for each job. Keep private network access, per-client identity and operation-specific authorization separate. A worker must never approve its own result or alter its host budget.

## Workboard timing

[Briefing reconciliation](../../../scripts/status-age.mjs) owns observed task intervals and follow-up deadlines in the project’s private briefing database. The UI, monitor and [handoff](../../../crates/intake/src/execution/tracker.rs) read the same deadlines. Execution checks source freshness and exposes only a count through shared status. Existing work grants and delivery deadlines remain independent.

## Workflow reads

[Execution](../../../crates/intake/src/execution/exceptions.rs) authorizes exception and task reads against the current term. It retains three compact indexes per connection for repeatable comparisons. The [MCP host](../../../src/mcp.rs) routes named workflows through the existing role bindings. The [workboard adapter](../../../adapters/change-scope.mjs) summarizes optional head-specific evidence. Each project owns its [timing policy](../../projects.md#follow-up-policy). Repository CI still owns verification selection.

## Owner questions alpha

The private, single-project owner host is the only entry point for a batch. The [question service](../../../scripts/questions.mjs) binds a configured source and one current Main recipient. The [source adapter](../../../adapters/owner-questions.py) owns the conditional write to the existing question store. The [delivery ledger](../../../scripts/answer-store.mjs) owns the separate private answers database beside the board. Worker reports from the local coordinator account can add acknowledgement, progress or proof. Only the owner endpoint can verify. None of these operations changes execution grants or request fulfillment.

The source adapter checks the revision of every row in the batch and writes only ordinary answers. An approval report uses a separate choice from the original GitHub action. Writing that action from an owner claim would let a stale review authorize a new commit. The [read-only GitHub check](../../../scripts/github-review.mjs) records a snapshot in the ledger. GitHub alone owns PR approval. Main rechecks the current head before acting.

[Review outcomes](../../../scripts/review-outcomes.mjs) reconcile completed GitHub reports using the source revision, replacement reference and owner approval at the merged head. The answer store keeps this evidence separate from the owner's decision and the coordinator's progress. The owner UI, reminders and open-batch list read the same outcome.

The server excludes questions from static snapshots and does not enable this adapter in the multi-project proxy. See the [operations guide](../../operations.md) and [recovery tests](../../../verification/answers.test.mjs).

## Workboard continuity

[Status clocks](../../../scripts/status-age.mjs) keep the last open identity with the task clock. A fresh scan distinguishes an omitted closed row from a missing open row. Missing work remains visible until the source accounts for it. Only explicit task references and unique issue or PR matches are proposed alongside the original messages. These observations never create a request, approval or assignment.

The [Paseo sender](../../../adapters/paseo/signal.mjs) translates a durable event key into one message ID for the bound project, daemon, sender and recipient. Delivery authority stays with the existing check and decision ledgers. The adapter checks the selected recipient again immediately before queueing. Native notices are tool events. Capture keeps all user messages, even identical wording.

The [check digest](../../../scripts/check-digest.mjs) owns the current notice, receipt and first acknowledgement of each unresolved stall in the private briefing database. It can raise one follow-up per unchanged stall. The [worker journal](../../../scripts/worker-journal.mjs) stores the local claim before transmission. Execution remains the only authority for grant replay. The monitor publishes checks only after Execution saves the tracker observation. The owner answer connection supplies a validated recipient. The [host observer](../../../scripts/host-observer.mjs) supplies readings with zero slots through the existing dispatch interface. Execution retains capacity and launch authority.

[Worker inventory](../../../scripts/worker-roster.mjs) groups observed sessions by host in the private monitor snapshot. One exact worker label or an unambiguous agent ID prefix can connect a session to a task. The [reconciliation tests](../../../verification/status-age.test.mjs) cover an idle worker on a building task. Idleness prompts a check and cannot close the task, reclaim a slot or trigger a retry.

The [coordinator helper](../../../scripts/coordinator-pass.mjs) connects already running Paseo sessions to the same bound MCP workflows. Only the selected session may accept its reviewed checkpoint. The [check digest](../../../scripts/check-digest.mjs) stores one recipient's last acknowledged list for comparison. [Host health](../../../scripts/host-health.mjs) translates local resource readings into exceptions without exposing permission payloads. Neither the digest nor an observation grants execution authority.

## Staff roster

[Execution](../../../crates/intake/src/execution/staff_status_store.rs) joins fresh private monitor observations to task evidence. It derives an optional Staff-only key from the full session UUID. Ambiguous session prefixes cannot select a task. [Domain](../../../crates/domain/src/staff_status.rs) owns the public badge shape, sanitized copy, state and priority. The browser uses the key to preserve selection and idle time. Numbering workers by list position alone would move a sleeping pose to another person when assignments reorder. The [snapshot test](../../../crates/intake/tests/monitor_batch_proof.rs) exercises that change without exposing private session data.

## Worker relay comparison

The [ledger adapter](../../../adapters/ledger.mjs) interprets addresses, full content and legacy preview boundaries. The [trial](../../../scripts/relay-shadow.mjs) owns observations in a separate private database. The [report](../../../scripts/relay-report.mjs) matches receipts against the complete set on each read, so a later collision invalidates a previously unique match. Polling each host catches rows absent from the Mac. A Mac-only tail would hide that failure. The comparison has no sender, action grants or access to owner answers. See [recovery](recovery.md#worker-relay-comparison).

The [notice simulation](../../../scripts/relay-plan.mjs) owns grouping. It projects immutable observations into recipient-specific batches. Urgent rows flush the current batch. Waiting for a fixed two-minute tick could defer a blocker. Only the [ledger adapter](../../../adapters/ledger.mjs) can classify a full row as a routine update. It requires a recognized sender and format for watcher confirmations and complete status templates for other routine rows. A reference carries the trial, recipient and row identities in its digest. The CLI can inspect these batches locally. The monitor saves an aggregate comparison at the end of the trial. Neither path calls a sender.

## CI resource observations

The [Linux probe](../../../scripts/ci-probe.py) aggregates test process counts and anonymous memory locally. It sends no command lines, source paths, process IDs or environment. The [observer](../../../scripts/host-observer.mjs) reuses worker SSH sessions for configured machines and excludes dedicated CI hosts from dispatch. The [pressure rules](../../../scripts/ci-pressure.mjs) own thresholds, counter baselines and incident transitions. Treating successful checks as proof of adequate capacity misses overlapping heavy runs. Cancelling identical suite names could discard required checks for different commits. The board and check digest report the condition without changing execution or merge policy. See [operations](../../operations.md#ci-memory-and-test-overlap) and [rejection cases](../../../verification/ci-pressure.test.mjs).

## CI cost review

The [GitHub reader](../../../scripts/ci_evidence.py) normalizes job attempts and downloaded reports. The [collector](../../../scripts/ci_collect.py) binds a private SQLite cache to one repository and workflow. The [review rules](../../../scripts/ci_review.py) own the decision to flag work. The [monitor and CLI](../../../scripts/ci-audit.mjs) expose one check and local details. Grouping entire workflow runs by head would classify skipped jobs and different plans as repeated tests. Comparing executed jobs keeps the original job and attempt references. CI policy remains with the project. [Checks](../../../verification/ci_audit_test.py) cover changed scope, reruns, distinct baselines and incomplete input.

## Host placement

[Execution](../../../crates/intake/src/execution/dispatch/mod.rs) owns admission. The [monitor](../../../scripts/placement.mjs) offers measured hosts to the existing [worker](../../../scripts/worker.mjs). The [launcher adapter](../../../adapters/paseo/placement.mjs) binds a private brief to a grant, waits for pickup and records the session receipt. External workboard rows can request a signal only. See [rejection tests](../../../verification/placement.test.mjs) and the [operating contract](../../operations.md#placement-and-capacity-waits).

### Recurring coordinator replacements

[Continuity](../../../scripts/continuity.mjs) owns the project-local grant and the reserved replacement identity. The authenticated owner route can enable or revoke the grant for a current term. The monitor evaluates the trigger against that grant and uses the existing transfer. Letting an adapter decide to launch from a timer would bypass consent after configuration changes. [Replacement tests](../../../verification/successor.test.mjs) cover wrong policies, disabled schedules, overdue sessions and overlapping polls.

### Reconciliation evidence

[Result evidence](../../../scripts/result-evidence.mjs) binds tracker facts to a suggested request. [Topic reports](../../../scripts/topic-reports.mjs) accept a linked report only from the active coordinator against the latest fresh check. A new revision or changed work invalidates the match.

[Reconciliation](../../../scripts/reconciliation.mjs) owns the reversible request-to-task projection. The [decision reader](../../../scripts/decision-reconciliation.mjs) compares tracker holds with observed references from the project answer store. The [Git reader](../../../adapters/merge-evidence.mjs) fills missing branch evidence in memory. [Check policy](../../../scripts/check-policy.mjs) decides which discrepancies need follow-up. None of these paths can write to the tracker, resolve a request, grant work or attest to production.
