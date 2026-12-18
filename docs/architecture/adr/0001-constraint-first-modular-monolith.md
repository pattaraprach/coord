# ADR 0001. Constraint-first modular monolith

**Accepted direction · 15 December 2026**
Implementation and enforcement are pending.

## Context

The original workflow divides responsibility among agent conversations, task rows, scripts and external systems. Each can report success while a request remains unfinished. Moving those same decisions onto a server would preserve the ambiguity.

Coord adopts the principle from [RSH ERP ADR 0120](https://github.com/royalsilkholidays/rsh-erp/blob/ef3516651fd3c507ef1e4ad9b14d3afe1f666bd8/docs/architecture/adr/0120-constraint-first-modular-monolith.md#decision).

> More constraints, fewer layers. Deep modules, local slices, one obvious path.

The reference is pinned to the ERP revision reviewed for this decision. Coord owns its interpretation and can evolve independently.

## Decision

Run one authoritative Rust application on an always-on Linux host independent of development workers. Use one service-owned SQLite database in WAL mode per project. Keep a workspace on one filesystem and serialize dispatch with a shared OS file lock. Read every member’s reservations before writing a grant to its owning project. This keeps crash recovery local to one transaction. Clients and workers communicate through authenticated interfaces. Keep the Mac optional for running already accepted work.

Give each capability and table one owner. Expose the smallest operation that answers the consumer’s question. Protect both the canonical entry point and the inputs or writers a second implementation would need. A dashboard may display a readiness verdict. It may never recalculate readiness from raw tables.

Keep use cases local to their module. Use Cargo dependency boundaries and Rust visibility to separate contracts, application behavior and infrastructure. Following [ERP ADR 0231](https://github.com/royalsilkholidays/rsh-erp/blob/ef3516651fd3c507ef1e4ad9b14d3afe1f666bd8/docs/architecture/adr/0231-domain-project-with-first-domain-type.md), introduce a domain crate with its first meaningful domain type. Create only the modules needed by the current slice.

The host wires implementations and translates types. Each feature owns its transport mapping. HTTP and MCP entry points call the same authorized use case. Business decisions and transaction ordering stay with their owners.

Make external actions recoverable. Save durable intent before attempting a side effect. Require a stable action identity and an explicit recovery policy. Preserve uncertain outcomes until reconciliation proves what happened.

The [ownership map](../current/README.md) proposes boundaries under these constraints. The [interface comparison](../current/interface-design.md) explains the first slice. The [recovery contract](../current/recovery.md) defines failure behavior.

## Alternatives considered

| Alternative | Decision |
| --- | --- |
| A workflow engine owns request completion | A successful run proves too little about multiple required outcomes. Keep workflow engines replaceable. |
| Each module deploys as its own service | This would introduce network failures inside local decisions and complicate atomic updates. Revisit only with measured operational need. |
| The desktop owns the writable database | Sleeping or disconnecting the Mac would suspend shared coordination. Use it as a client with an optional local outbox. |

## Consequences

One writer simplifies coordination across modules. Losing that host pauses new grants until recovery. Test restore and reconciliation before enabling unattended dispatch. Each integration must show which actions it can safely retry. A runtime can be replaced between attempts even when its live conversation cannot be transferred.

Start architecture checks with no exceptions. Require executable rejection cases for prohibited dependencies, foreign table access and duplicate decision paths. Keep human review for semantic duplication the checks cannot detect.

## Coordinator replacement

Execution owns the [handoff decision](../../handoff.md). Bind an immutable session and generation at launch. Approve the transfer only in the transaction that verifies the candidate and its current briefing. Keep model-authored notes advisory. Authority over capture, owner review, fulfillment and worker dispatch stays with the existing decision owners.

## Execution and capacity

Keep [dispatch](../../../crates/intake/src/execution/dispatch/mod.rs) within Execution. Work publishes the authorized target. Execution makes a single transactional decision about eligibility, capacity and the next attempt. The host can decline before pickup. An ambiguous outcome stays reserved. Requests alone records acceptance after checking any submitted attempt. A [restore](../current/recovery.md#recover-a-private-backup) retires copied authority. The [ownership guard](../../../crates/intake/tests/ownership.rs) restricts table writers.

## Staff worker continuity

Execution derives an opaque key from a full observed session UUID before projecting a Staff badge. Exposing the UUID would disclose private monitor data. Numbering by position alone would transfer a selected worker's idle timer when the roster reorders. The optional key permits older snapshots and grants no access to a session. Only the read-only [Staff roster](../current/README.md#staff-roster) consumes this signal.
