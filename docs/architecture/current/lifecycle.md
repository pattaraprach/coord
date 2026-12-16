# How a request survives a handoff

**Proposed behavior.** Use the [glossary](../../../GLOSSARY.md) for terms and the [ownership map](README.md) for decision authority. The examples below are synthetic acceptance cases.

## Before confirmation

“Compare these designs and measure latency” can support two suggestions. A later “go ahead” may refer to only one of them. Keep the original messages pending. An exact quote establishes which text exists. It cannot establish the speaker’s authority, agreement on scope or delivery of the work.

## From a message to a promise

> Give me three mockups, compare them, measure the current flow, build the design I approve and measure it again.

One receipt leads to one request with five deliverables. The three previews are a count within the first deliverable. The comparison, baseline, implementation and second measurement each need their own proof. Approval gates implementation. It does not satisfy any of those five requirements.

| Next event | What the owner should see |
| --- | --- |
| “Also check keyboard access in the comparison. Separately, investigate the export delay.” | Revision 2 adds a comparison criterion. A separate request tracks export. Both link to this receipt. Keep the original wording and all unchanged requirements. |
| “Use the second one.” Two versions exist. | The choice stays unresolved. Show both versions and who can clarify. The export investigation can proceed. |
| Owner approves preview B version 2 against revision 2. | Record the decision. Scope stays at revision 2. Implementation can proceed once its other dependencies pass. |
| Worker silently replaces B with version 3. | Keep the approval for version 2. Block substitution of version 3. Show the choice to keep version 2 or request fresh approval. |
| Implementation lands without the second measurement. | Show exactly one missing result if the other four passed. A merged change cannot supply a benchmark. |
| The second measurement passes. Delivery of the report fails. | Record fulfillment and a pending report together. Retry delivery without repeating the benchmark. |

## Independent questions

| Question | Rule |
| --- | --- |
| Did we capture it? | Each event has one receipt. Every part has a disposition or stays visible for triage. A source gap remains visible even if every recorded request is fulfilled. |
| What is owed? | Each request has one current revision with at least one required deliverable. An amendment must account for each prior requirement by keeping, changing or explicitly retiring it with authority and a reason. Preserve prior revisions. |
| Who acts next? | Each unresolved part, open deliverable or wait names the next actor, action and next check. A due check asks software to reconcile the condition or escalate the exception. A timer alone never releases work. |
| Can work start? | A work item names its target deliverables and exact prerequisites. Work decides eligibility. Execution must also obtain capacity and a current grant. A heartbeat proves connectivity alone. |
| Is the promise met? | Evaluate each criterion against its exact subject and accepted evidence. A missing or failed check keeps the deliverable open unless covered by a valid waiver. Cancellation stops the request separately and preserves unfinished results. |
| Does the owner know? | Track report delivery and acknowledgement independently of fulfillment. Acknowledging report 4 leaves changes after report 4 unread. |

## Cases that break a single status field

- **Partial interpretation.** “Make a mobile version too and check that other thing.” Save the mobile requirement. Leave the unclear part visible under the same receipt. A later answer resolves only that part. A no-work disposition needs an actor and reason.
- **Shared result.** Two requests need the same baseline. One work item supplies a measurement. Only the request whose environment and revision match can use it. Cancelling one request leaves the other’s work intact.
- **Retry.** A lost reply may mean a worker is already running. Follow [launch recovery](recovery.md#if-a-launch-reply-is-lost). Redelivery keeps the action and attempt. A confirmed failure followed by a fresh execution gets a new attempt and lease on the original work item.
- **Revocation.** Revoking a waiver removes its effect on current fulfillment. Show the newly uncovered requirement, retain the earlier finding and queue a correction if it was reported. Revoking permission during an attempt blocks controlled publication and triggers reconciliation.

## Proposed defaults to test

1. A pending change linked to a request holds affected actions and final fulfillment until resolved. If its impact is unclear, hold that request. Unlinked messages stay in triage and flag incomplete coverage in the overview. They do not freeze the fleet.
2. On amendment, reassess earlier evidence against the current criteria. Reuse proof only when the subject, version and required conditions match. Decisions and waivers remain scoped to the original revision.
3. Only the authenticated owner can change scope, approve, waive or cancel in the first release. An interpreter may propose a disposition. A worker can submit evidence. Neither role can authorize its own proposal.

These defaults keep authority narrow while allowing independent work to continue. Test them with shadow traffic before expanding delegation.

## Counterexample — no pickup after the last PR

At the check time the final confirmed PR has merged and the approved benchmark can start. Removing it from the due list would hide an entire day without pickup. Keep it due. A claim starts a pickup deadline. Acknowledgement starts a milestone deadline. A healthy machine with a silent worker still enters recovery. A late worker cannot publish over its replacement. A submitted result creates a review deadline and fulfillment still requires owner verification. See the [executable case](../../../verification/operations.test.mjs).

## Identical work IDs

Coord and ERP can each approve W1. Coord claims the final slot. If pickup times out, ERP still waits. Only a verified release or confirmed absence allows a new claim. A replacement coordinator for ERP cannot acknowledge Coord’s checkpoint, even when both names and generations match.

## A draft moves from review to waiting

At 09:00 a scan finds a draft in review. At 10:00 it sees the same draft waiting on another task. At 11:59 a note changes the title. At noon the check is due. The task has two hours in waiting and the draft has three hours across both states. Using the last edit would hide the wait. Moving a task to an explicit owner decision ends this coordinator check. A later return to review starts a new interval.

If a single named prerequisite is marked complete, the coordinator checks what remains immediately. A merge may still require deployment. Only the owner or existing authorization can permit the next step. See the [counterexamples](../../../verification/status-age.test.mjs).

## Repeated scans without new work

A fresh scan moves a review from warning to red. The active coordinator receives the change once per completed comparison. A minute later the same review is still overdue. The unchanged set produces no rows. After an outage, only a successful fresh observation can clear it. A new coordinator reads the current set independently of its predecessor’s last read.

A capacity wait can survive a handoff. If a session with the requested label already exists, verify it before acting. Even a fresh empty host and a waiting task together cannot approve a launch. A confirmed pickup followed by a lost receipt consumes the reservation until reconciliation.
