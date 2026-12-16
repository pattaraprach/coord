# Which decisions should a caller have to make?

**Proposal for the first slice.** A source can repeat a message after a crash. One message may amend a request, start another and still contain an unclear phrase. A caller should be able to recover all three outcomes from the original receipt.

These sketches describe behavior. The names are illustrative. All three options need authenticated callers, durable capture before acknowledgement and [the same failure cases](lifecycle.md).

## A. Capture first and resolve by receipt

```text
capture(source, event) → receipt | identityConflict
resolve(actor, receipt, expectedVersion, changeId, parts) → outcome | conflict | denied
inspect(actor, inbox | receipt) → view | denied
```

Capture message 42. Resolve it once with `[Amend(Q7, rev2, addKeyboardCheck), New(export), Pending(unclearPhrase)]`. After restart, open the inbox without a receipt ID. Follow the pending question back to message 42 and both requests.

Requests owns this interface. Messaging hides source identity, gaps and replay. Requests hides interpretation, amendment checks and fulfillment. This gives every caller one recovery path. The common case still needs a second operation to interpret a message.

## B. Give each reader a replayable stream

```text
record(source, event) → receipt | identityConflict
read(consumer, after, limit) → page
apply(consumer, position, disposition, baseRevisions) → checkpoint | review
```

Capture message 42. Triage and reporting read it independently. A reader restarts from its last checkpoint, saved with its effects. Local commit order drives replay. Source order detects gaps.

Messaging owns the stream. Each consumer owns its checkpoint and duplicates policy for handling lag unless the interface exposes freshness. This buys independent catch-up at the cost of specifying what a stale reader may decide. Revisit when a second consumer actually needs independent replay.

## C. Optimize direct entry by the owner

```text
open(owner, event, scope) → request | review
amend(owner, event, baseRevision, scope) → revision | review
show(owner, request) → view
backfill(source, events) → outcomes
```

The owner opens a request in one call. For message 42 the importer still needs a way to split mixed input and preserve ambiguity. Stale amendments go to review. Importing a message confers no owner authority.

Moving capture into Requests keeps the common case local. It also makes Requests responsible for gaps and duplicate events from every imported source. A shortcut for manual entry is useful only if it shares the same checks as imported work.

## Recommendation

**Choose A.** The greatest leverage comes from keeping partial interpretation and retries behind one small interface. B puts a seam at every reader and makes callers reason about lag. C has depth for direct entry but loses locality when mixed messages require separate import logic. A keeps changes to source recovery in Messaging and changes to what the owner is owed in Requests.

A structured owner submission can call both operations automatically. For free text, show the original alongside any suggested interpretation. Link each disposition to the passage it covers. Leave uncovered text pending. Only an authorized resolution can clear it. Text coverage alone cannot prove that an interpretation is correct. No language model sits on the capture path.

- **Capture transaction.** Requests asks Messaging to record the event and contiguous position, then creates pending triage only for a new receipt. Commit together. Return a duplicate receipt without resetting prior work. Quarantine conflicting input under the same identity.
- **Resolution transaction.** Authenticate and check access. Return the stored outcome for an exact retry by the same actor with the same change ID and input, even if the version has since advanced. Reject changed input under a reused ID. For a new change, check the receipt version, all base revisions and authority. Save the disposition, revisions and outcome atomically. A conflict applies none of the change and leaves unresolved input visible.
- **Inspection.** The inbox lists open requests, unresolved intake and source gaps within the caller’s scope, including messages with no request yet. Receipt detail returns the original, linked revisions and remaining parts. Use the owner’s published verdicts for fulfillment and delivery. An older successful retry returns its original outcome. Inspect gives the current view.

## Other interface choices

| Decision | Caller-managed alternative | Preferred interface and rejection case |
| --- | --- | --- |
| Fulfillment | `setDone(request)` | `assess(request, revision)` checks all requirements and saves a report intent on change. Reject an outdated revision. |
| Dispatch | `pick() → start() → save()` | `claimNext(host, observation)` commits eligibility, reservation, grant and intent together. Two claimants cannot take the last slot. |
| Capacity | `freeSlots(host) → decrement()` | `reserve(host, attempt, demand, observation)` checks current budgets and existing holds atomically. Reject stale observations. |
| Crash recovery | `retry(session)` | `reconcile(actionId)` returns attached, proven absent or uncertain. Uncertainty cannot trigger a second launch. |
| Runtime replacement | `resume(providerSession)` | `handoff(attempt, checkpoint, target)` requires recoverable outputs and reconciled authority. Reject a missing patch. |
| Evidence | `markPassed(url)` | `verify(subject, version, criteria)` records checks against immutable content. Reject evidence for a different build. |

## Which modules earn their place?

Start with **Requests and Messaging**. Deleting Requests pushes revision and disposition rules into every client. Deleting Messaging pushes source recovery into every integration. Keep the owner view a query over those capabilities.

Introduce Work when dependencies must wake waiting items. Execution earns its place when a launch reply can be lost. Fleet must account for reservations across work items, even after one lease expires. Evidence becomes independent when checks or artifacts serve several requests. Until work also needs to enforce approvals, keep simple scope authorization inside Requests. Extract Decisions when revocation and approval scope would otherwise be duplicated across callers. Move the rule and its tests together.

Keep pure policy in process. Exercise storage through real disposable SQLite. At the runtime seam, pair a synthetic adapter that records effects with a real provider adapter. Run the same recovery cases through both. Add another seam when two adapters demonstrate what varies.

## Which coordinator may write after a crash?

Resolving a session name on each call silently upgrades a retired connection if that name returns. A handoff based on a farewell summary also fails when the holder dies without writing one.

Bind a generation at connection startup. Let Execution check it under the same writer lock that commits the note or accepts the handoff. A candidate reads from the existing durable record. If a note wins the race, acceptance needs a new briefing. If acceptance wins, the old note fails. The [race test](../../../verification/rotation.test.mjs) permits exactly these two outcomes.

## When a worker goes silent

A poller could release a slot on timeout and immediately retry. If the first process is still writing, both processes consume the same budget and can publish competing results. With a durable reservation, timeout instead blocks publication and keeps capacity occupied. Execution owns the decision. It accepts evidence of absence, a recovered result or continued uncertainty. An expired worker cannot renew itself. The [lost-reply tests](../../../verification/operations.test.mjs) cover the second design.

## Two projects claim the last slot

Passing a project ID to a common work API requires every caller and query to scope even repeated request numbers. Independent databases simplify that boundary but can both grant the last slot. Bind each endpoint to one ledger at startup. Execution locks the workspace, reads all members and commits one local grant. An unreadable member blocks the grant. Only aggregate host use crosses the project boundary in a board response.

## A poll arrives during a handoff

Putting elapsed minutes in the saved tracker would change the checkpoint while a candidate reads it. Calculating separate thresholds in each client lets the board disagree with the coordinator. Instead, briefing reconciliation supplies the first observation and absolute check time once. Execution computes minutes at the latest fresh observation after hashing the saved rows. The [rotation test](../../../verification/rotation.test.mjs) crosses a minute boundary and accepts the original checkpoint.

## Find eight checks among 157 tasks

[Cloudflare](https://blog.cloudflare.com/code-mode-mcp/) lets a model discover operations and compose them in an isolated runtime. [Anthropic](https://www.anthropic.com/engineering/code-execution-with-mcp) describes filtering intermediate results before they reach the model. A general execution endpoint would need a sandbox, explicit capability bindings and resource limits for each call.

Coord has a small set of recurring decisions. The server runs prewritten workflows behind one read tool and one write tool. Execution checks authority and limits the reply before serialization. The client can retrieve one task, keep a version for the next pass or load a full handoff when responsibility changes. A single named write keeps its original retry and approval rules.

## Sending owner decisions

Sending each click to an agent can interrupt it before the owner finishes editing. Saving an unversioned message and asking the recipient to parse it can apply an old answer to a revised question.

The owner instead sends one batch of reference, revision, choice and note records. A repeated message ID must have identical content. A second ID cannot claim an already pending revision. The source checks all revisions before committing any. Delivery shares one receipt while progress and evidence belong to each answer.

## A task vanishes between scans

Replacing all clocks from displayed rows loses an open task when the source drops it. Retaining every omitted row instead produces false alarms for completed work outside the display window. Reconciliation compares prior open identities with the complete source ID set from the same read transaction. A missing row prompts investigation. Reappearance starts a new observed interval.

A prompt per overdue task repeats context and wakes a coordinator on every scan. A versioned list lets one short notice point to current checks. A receipt acknowledges one version, while the workboard owns progress. The [replay tests](../../../verification/check-digest.test.mjs) cover lost delivery, changes, stale scans and replacement.

## A provider rebuilds its timeline

Resuming at the old event number could skip new requests. Replaying every message as new could repeat decisions. The monitor instead requests a full ordered prefix from the same session after an explicit reset to a different epoch. Messaging checks the prior epoch, timeline position, receipt count and ordered content in the existing write transaction. It preserves each saved receipt and its decisions. The next page starts after the last matched message. An unproven boundary stays visible as a gap.

## A running coordinator lacks the configured tools

Editing the role table directly would skip the briefing and allow an old process to accept the wrong generation. The local helper opens the same bound tools as a new session. It reads the briefing again on the accepting connection and rejects an outdated checkpoint. The [rotation tests](../../../verification/rotation.test.mjs) switch sessions and replay an earlier acceptance.

A new receipt for each host measurement would repeatedly wake the coordinator. The monitor publishes only changed warning conditions to the digest. The [digest tests](../../../verification/check-digest.test.mjs) vary memory and disk readings while a permission stays pending.

## Reconciliation across receipts and work

Writing a request whenever a tracker title matches would let a reference to an old fix authorize new scope. Instead, derive a [tracking view](../../../scripts/reconciliation.mjs) from the durable suggestion revisions and current tracker. Keep collisions, missing tasks and dropped candidates visible. The same gap has one receipt ID across scans. A closed candidate prompts a result check. Only the existing owner workflow can confirm a request or accept evidence.

An unconditional dismissal by receipt could hide a second ask in the same message. A [report pinned to the exact topic](../../../scripts/topic-reports.mjs) affects only an unlinked suggestion with matching source, wording, evidence and revision. A dropped or missing task remains an exception, with each affected task named.

## A build host becomes available

Launching from a waiting tracker row would turn stale text into spending authority. Sending every poll to a coordinator consumes attention and still races another coordinator. Keep external waits as change notifications. For approved work, reuse the existing claim under Execution and require a fresh pickup before the launcher proceeds. The local launcher serializes competing host checks with the same OS lock. A missing session receipt holds the existing attempt. See [placement tests](../../../verification/placement.test.mjs).

## Coordinator replacement

A send can fail after the runtime accepts it. With a session-owned timer, each successor must recreate the schedule and find out if the previous one still exists. With the [project clock](../../../scripts/continuity.mjs), one durable claim identifies each pass by generation and slot. Choose the project clock. A runtime change replaces the session connector. The claim, current role and work history remain with Coord. Ambiguous sends remain visible until confirmed. Only a proven failure before sending permits an automatic retry in that slot.

### Late evidence

Rewriting the saved suggestion on a match would lose the distinction between a human revision and a later observation. Derive the relationship again on every fresh scan. The tracking projection owns the result and retracts it when the evidence no longer agrees. Likewise, when a confirmed answer meets a pending owner hold, route the discrepancy to the coordinator. Releasing the hold in the source would assume that the answer permits the next step.

## Result and review reconciliation

One option rewrites a task or owner answer when a matching merge appears. This loses the original observation and can make a changed commit inherit an old approval.

The chosen interface returns a reversible comparison against current evidence. A coordinator report must cite the request revision and the observed work. A replacement review must match the source, project, reviewer and merged head. Only the existing owner workflow can accept deliverables.
