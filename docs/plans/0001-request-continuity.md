# First implementation plan

**Goal** — Close the laptop during a handoff, return later, and see the original request, every outstanding result, and who acts next. No model should be needed to reconstruct status.

This plan is proposed. The first slice runs locally with synthetic data. The existing coordinator retains authority until a controlled cutover.

## 1. Capture one request and recover it

Implement the [receipt interface](../architecture/current/interface-design.md#recommendation) in Rust with a local fixture runner and a read-only inspection command. Evaluate [SQLx with SQLite](../architecture/current/stack.md) first. Use a file-backed disposable database, real migrations, two independent connections and a process that the test can stop and restart. Keep network, models, UI and worker launch out of this slice.

### First failing test

Capture event 1, stop the process after commit but before replying, then replay twice. Open the inbox in a fresh process with no saved receipt ID. Expect the same receipt each time, one pending message, position 1 and no invented request. Resolve it as the owner. Restart again and expect exactly one request with the five named deliverables in the [example](../architecture/current/lifecycle.md#from-a-message-to-a-promise). Each has a next actor, action and check. None has evidence yet.

### Replay fixture

Use a synthetic ordered source starting at position 1. Give each event a distinct stable ID. Authenticated test actors stand in for the owner, source and worker.

| Position | Input | Expected result after authorized interpretation |
| --- | --- | --- |
| 1 | The five deliverables in the example | Request A at revision 1. Preserve exact original text. |
| 2 | “Thanks for the update.” | No work, with an actor and reason. |
| 3 | “Also check keyboard access in the comparison. Separately, investigate the export delay.” | A at revision 2 still has five deliverables. The comparison gains one criterion. Request B starts at revision 1. Both link to receipt 3. |
| 4 | “Make a mobile version of the mockups too and check that other thing.” | A at revision 3. Keep the second part visible for clarification without dropping the mobile requirement. |

### Exit tests

The [invariant register](../architecture/current/invariants.md) maps rules to test surfaces and replay commands.

Run each fault against a fresh fixture. Assert persisted results through the public view and acknowledgements observed by the source.

| Fault | Required observation |
| --- | --- |
| Stop before capture commit or force a failed write | No acknowledgement or partial state. Replay saves the event once. |
| Deliver 1, 3, 3, then 2 | Before 2, show the gap and position 1. After 2, position 3 and three receipts. A cumulative acknowledgement never skips 2. |
| Repeat an ID with changed content, then send identical wording under a fresh ID | Preserve the original and surface the conflict. Give the fresh event its own receipt. |
| Stop between the amendment and the new request for 3 | Neither change survives. Receipt 3 remains pending. Retry applies both once. |
| Lose the resolution reply for 3, resolve 4, then retry 3 | Return the original outcome for 3. Current inspection still shows A at revision 3 and only one B. Reusing the change ID with altered input fails. |
| Race two different amendments based on A revision 1 | Exactly one succeeds. The other remains visible for review. Neither may silently overwrite the other. |
| Let a source or worker attempt to resolve a receipt | Deny the mutation. Preserve pending intake and the prior request state. |
| Submit only the first sentence of 3 as a disposition | The export question stays visible in the inbox. The receipt cannot be fully resolved while the second sentence is unaccounted for. |
| Restart with the unclear part of 4 outstanding | Show the original phrase, who acts next and when to check. Zero external calls. |

Add a failing architecture fixture for a second capture path and check [module and table ownership](../architecture/current/README.md#feature-shape). Record actual build and test commands in [AGENTS.md](../../AGENTS.md). Exit when all cases pass from a clean database and after reopening the same file.

## 2. Prove that work cannot disappear into a wait

Add explicit dependencies, decisions, evidence and due checks. Import representative legacy rows read-only. Reconcile references in notes as candidates for review. Do not treat text matches as permission to dispatch.

**Exit test.** A waiting item mentions three merged PRs only in prose. The item appears for reconciliation. After explicit links are confirmed, the last prerequisite releases it once, subject to approval and capacity. A closed, unmerged PR leaves a visible decision. A missing benchmark keeps the parent request open. Exercise [shared evidence, cancellation and revocation](../architecture/current/lifecycle.md#cases-that-break-a-single-status-field) against the owner view.

## 3. Prove one safe execution

Add Execution and Fleet for one synthetic job. Use a fake runtime that records actual launches separately from Coord. Run the same contract tests against a Paseo adapter and a T3 adapter where supported. Compare direct execution with Dagu on a repeatable benchmark before adopting a second service.

| Fault injected | Pass condition |
| --- | --- |
| Two workers claim the last slot | Exactly one grant and one reservation commit. |
| Launch succeeds but the response is lost | Reattach or hold for review. No second launch. |
| Old worker returns late | Preserve its output without accepting its result. |
| Approved design changes | Previous approval cannot release work for the new version. |
| Machine is full or telemetry is stale | Leave work queued and explain why. |
| Host load spikes after reservation | Local admission refuses launch. On confirmed refusal release the hold and keep the work queued. |
| Host stays healthy but progress stops | Surface the overdue milestone without asking a model to poll the host. |
| Mac disconnects | The independent host continues the accepted job and records the result. |
| Server restarts from backup | Reconcile remote work before resuming dispatch. |
| Provider is unavailable | Show pending work and continue deterministic checks without a model. |

## 4. Shadow, compare and cut over

Run on a dedicated Linux host with read-only integrations. Compare the same requests with the existing board, issue tracker, PRs and private artifact references. Include parked work, unclaimed results and revisions. Independently list the promises in a sample of original messages, including multiple promises in one sentence. Compare that list with the recorded deliverables. Count missed promises separately from missed messages. Check duplicate actions, time to pickup, overdue waits, false completion, resource use and model calls spent on tracking.

Proceed only when each sampled event is accounted for or visibly unresolved, no required deliverable can silently close, and the recovery tests pass. Confirm that status queries use zero model calls.

Transfer one low-risk benchmark workflow first. Disable the old dispatcher for that workflow before enabling the new one. Leave other workflows unchanged. For rollback, pause new grants, reconcile in-flight actions, then return authority to the previous dispatcher. Preserve receipts and evidence throughout.

## Explicitly deferred

Native desktop packaging, automated cleanup, automatic paid failover, broad migration and retirement of legacy jobs each require their own evidence. Do not make them prerequisites for proving request continuity.
