# Coord

Coord tracks what the owner asked for across conversations, machines and changes of plan. Use the terms below to distinguish a promise from the work and proof behind it.

## Language

### Projects

**Workspace**

The projects one owner operates together. They share machines and the limits on what those machines can run.

**Project**

A named collection of repositories, conversations, requests, decisions, work and results with its own coordinator. The same work number in two projects identifies two different commitments.

**Fleet**

The worker hosts available to a workspace. Each running or uncertain attempt consumes its host’s capacity across all projects.

### Intake

**Source event**

One message or change identified by its origin and position or ID. Repeated delivery of the same event has one identity.

**Feed checkpoint**

The last timeline boundary saved together with all message receipts on that page. The timeline can advance through tool activity without adding a message. A changed history or a missing page requires reconciliation.

**Receipt**

The durable record that Coord captured a source event. A receipt can exist while its meaning is still unclear.
_Avoid_ “accepted request” for a captured message.

**Suggestion**

A reading of one or more messages that someone can check against the original words. A suggestion may describe an ask, a question, an operating rule or a past decision. It carries no authority. One message can support several suggestions.

**Reconciliation**

Comparing exact passages with suggested outcomes and possible workboard matches. A message is classified when the cited passages cover its wording. The owner can still change the interpretation. A tracked task can be waiting, dropped or missing proof.

**Automatic match**

A temporary link from an exact single ask to one active task. Coord checks the link against the current project at each refresh. The link can disappear without changing the original receipt, suggestion or task.

**Reported outside the workboard**

The coordinator supplied a reference and a result for one unlinked suggestion revision. The owner can inspect it under **Reported**. It gives no approval or fulfillment credit.

**Disposition**

An account of what a source event means, including any parts still waiting for interpretation. One message can start several requests, amend an existing one or require no work.

**Request**

An instruction from the owner with its original wording and a history of revisions.
_Avoid_ “task” and “ticket” for an owner instruction.

**Revision**

One version of a request’s scope and acceptance criteria. An amendment creates a new revision of the same request.

**Deliverable**

One result the owner expects, with criteria for accepting it. A mockup, an evaluation and a benchmark can each be a separate deliverable.

### Work

**Work item**

A unit of work that contributes to one or more deliverables. It keeps its place in the queue across waits and retries.

**Dependency**

A specific result or decision a work item needs before it can proceed.
_Avoid_ “waiting” without naming the missing condition.

**Eligibility**

Work has enough confirmed prerequisites and authorization to seek capacity. Its first release is recorded once. Later changes can remove eligibility before execution.

**Attempt**

One execution of a work item. Reconnecting to the same execution continues the same attempt.

**Lease**

Time-limited authority for one attempt to act on a work item.

**Capacity wait**

A request to signal when a host could take a named worker. The work stays with its current coordinator until a worker accepts it.

**Reservation**

The share of a worker host’s capacity held for an attempt. A reservation can outlast a lease when the worker may still be running.

**Pickup**

A worker confirms that it has taken responsibility for a particular attempt before its deadline. Recovering a lost pickup reply continues that attempt under the original deadline.

**Progress**

A new milestone for the current attempt. A repeated report or a host health check cannot extend the milestone deadline.

**Submitted result**

Proof offered for one attempt. The deliverable stays open until its current criteria are accepted or waived.

**Recovery hold**

An attempt may still be consuming resources. Keep its reservation until the host establishes what happened.

**Possible follow-up**

A later message that shares a reference or wording with an earlier topic in the same session. Linking the message to a suggestion keeps it available for review. An amendment changes the actual request and has a new revision.

**Briefing**

A dated view of possible workboard matches, their next steps and release evidence. The scheduled time identifies the reporting period. The read time shows when Coord actually saw the tracker. A briefing cannot change scope or confirm a delivery.

### Proof and communication

**Evidence**

A versioned result and the facts established by checks on that result.
_Avoid_ “done” for a worker’s claim of success.

**Superseded review**

An earlier review replaced by a review of a different commit on the same pull request. Approval of the earlier commit carries no authority over the replacement.

**GitHub approval report**

An owner message that they reviewed and approved a pull request on GitHub. It can travel with decisions in a batch. Only GitHub establishes approval for the current commit.

**Decision**

An authorized answer to a specific question about an exact subject and version. A choice among existing options need not change the scope.

**Waiver**

An authorized decision to excuse a named requirement for a specific revision.

**Fulfillment**

The finding that each required deliverable of a revision has sufficient evidence or a valid waiver. Cancellation is a separate outcome.

**Acknowledgement**

Confirmation by a recipient that they received a specific update. Reading an update grants no permission to act.

**Coordinator generation**

One numbered term for the main coordinator role. A runtime session can return under another generation. Its original connection retains its original number.

**Handoff**

A nominated successor reads a briefing as a candidate. Acceptance makes it the active coordinator and ends the prior holder’s access in one transaction. Worker identities and owner decisions stay in place.

**Replacement request**

An owner instruction to start one fresh coordinator in a configured project. The successor must accept the latest briefing to receive authority.

**Scheduled pass**

A timer asks the active coordinator to check its work. A future run shows the timer is configured. A completed run is separate evidence from activation and from progress on individual tasks.

**Briefing checkpoint**

A fingerprint of the generation and all sections available for handoff, including rows beyond the overview. Acceptance requires the same checkpoint. A routine successful poll with unchanged facts preserves it.

**Workboard check**

A time to inspect a specific task and decide who acts next. Acknowledging the check records that the coordinator saw it. The work stays open until the source shows what changed.

**Time in status**

Time between the first and latest observations of the same task state. An edit, note or coordinator change keeps the clock running. The tracker may have changed between observations.

**Coordinator check**

A reminder for the active coordinator to resolve a wait or explain the next action. Lateness measures the time past the follow-up threshold. It says nothing about promised delivery, worker performance or permission to release.

**Escalated check**

A due Main check that fresh scans have shown unchanged for at least an hour. Reading it leaves its clock running. A change of coordinator starts a new observation interval.

**Draft release change**

A visible entry in a version’s local release notes. Coord groups an entry under Earlier only when the previous patch notes account for every PR it names. A draft alone cannot prove deployment.

**Exception set**

Active warnings and red checks visible to a coordinator for one project. Each task appears once. A version identifies the set of actionable facts. A changed minute count alone leaves the version unchanged. A cleared check only means its condition no longer appears.

**Answer batch**

One explicit send of one or more answers to the current coordinator. A draft is excluded. The batch shares one delivery attempt. Each answer has its own acknowledgement, progress and evidence. Verifying one answer leaves its siblings open.

### Worker relay comparison

**Ledger row**

One distinct line addressed to the coordinator. Copies of that exact line across worker and local files share one event reference.

**Relay receipt**

A preview observed in the coordinator conversation that matches exactly one ledger row. It shows what reached the conversation. Work completion needs separate proof.

### CI cost review

**Repeat candidate**

An executed job that resembles one that already passed. Matching job metadata is a reason to inspect the actual verification inputs. It cannot authorize skipping the check.

**Comparable sample**

An earlier success from a distinct revision that satisfies the measurement-specific [comparison rules](docs/operations.md#ci-cost-review).

**Test review candidate**

An expensive test method without a non-pass in the imported evidence. Demonstrating a defect that the method detects requires separate evidence.

**Automatic handoff** — Standing owner permission for Coord to replace an idle coordinator when its refresh is due or a trusted compaction signal arrives. It follows the configured policy and the accepted line of successors. It does not confer worker or release authority.
