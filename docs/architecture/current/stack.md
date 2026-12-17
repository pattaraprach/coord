# Technology choices

[ADR 0001](../adr/0001-constraint-first-modular-monolith.md) sets the architecture. This page records the starting choices and what would justify each additional dependency. See [Cargo.toml](../../../Cargo.toml) for installed dependencies and [Cargo.lock](../../../Cargo.lock) for resolved versions.

## Core direction

- **Rust and Cargo.** Keep a single deployable server. Use workspace dependencies and private types to restrict who can create a grant, approve a revision or record fulfillment.
- **SQLite with WAL.** Keep the writable file on the server's local disk. Use one application writer, short transactions, migrations and database constraints. Treat contention, a full disk and failed commits as visible failures. Acknowledge an event only after its transaction commits.
- **Independent Linux VPS.** Start sizing tests at 2 vCPU and 4 GB of RAM. Reserve this host for coordination. Run coding sessions, CI and benchmarks on the existing worker fleet. Measure resource use before accepting this size.

## First dependency checks

For [capture and replay](../../plans/0001-request-continuity.md#1-capture-one-request-and-recover-it), use SQLite transactions and uniqueness constraints for atomicity and duplicate identity. Use SQLx for connection handling and migrations. Serialize first-open WAL setup and migration across CLI processes with the standard library file lock. SQLite serializes the subsequent writes. Keep disposition, revision conflicts and owner authority in Coord. Demonstrate a missing capability before introducing a queue, workflow engine or custom persistence layer.

For worker protection, test the fleet’s existing resource controls before adding an agent daemon. Measure the cost of collecting observations at idle and during a saturated build. Include stale observations and a local launch refusal. The VPS must still serve the owner view while every worker declines work.

## Local integrations

The [notification adapter](../../../adapters/paseo/signal.mjs) reuses Paseo's SDK for native agent messages. The CLI sender cannot attach a dedicated service identity and stable event ID together. The official `@agentclientprotocol/sdk` 2.15.0 owns protocol negotiation, framing and request validation for the [model-free identity](../../../adapters/paseo/signal-provider.mjs). It provides no shell, file, model or tool operations.

The [Paseo client](../../../adapters/paseo/package.json) pins `@getpaseo/client` 0.18.1 for host discovery and cursor-based timeline reads. The log CLI lacks the resume information needed for crash recovery. The bridge isolates the SDK in a short-lived Node process with a 12-second timeout. A tool call can span projected pages. [Adapter tests](../../../adapters/paseo/page.test.mjs) distinguish that overlap from an ambiguous message.

The [Rust MCP SDK](https://github.com/modelcontextprotocol/rust-sdk) `rmcp` 3.14.0 owns stdio framing, negotiation and tool discovery. Coord selects tools per process and reuses the same intake operations as the CLI. [Protocol tests](../../../verification/monitor.test.mjs) exercise two actual clients against one database.

The [optional interpreter](../../../adapters/interpret/package.json) pins Zod for strict response validation. Provider JSON mode cannot detect invented or missing receipt IDs. A local coverage check validates the full batch before the Rust writer checks the original text. Node 24 supplies fetch, SQLite and the clock. The existing watch loop and unique time slots cover scheduled snapshots without a second scheduler.

The owner host uses Node 24 HTTP on loopback, a private per-database key and an SSH tunnel for a remote owner. The existing CLI enforces domain changes. [SQLite FTS5](https://sqlite.org/fts5.html) handles ranked local search. The Node SQLite backup API produces private copies and each copy passes an integrity check. The [systemd unit](../../../deploy/coord.service) supervises the app and monitor together. Team authentication, public networking and worker launch remain outside this host.

## Candidates by need

| Need | First candidate | Adoption test |
| --- | --- | --- |
| Storage and migrations | SQLx with SQLite | Race two claims, interrupt a write and replay migrations on a disposable database. |
| Typed failures and inputs | thiserror and Serde | Propagate an uncertain outcome without turning it into success. Reject invalid inputs at the boundary. |
| HTTP and live updates | Axum, Tokio and server-sent events | Reconnect a reader and recover missed updates from persisted state. |
| Typed web client | utoipa and a generated TypeScript client | Generate the client from the API contract and catch an incompatible change in CI. |
| Agent tools | Extend local rmcp to authenticated clients | Reuse the HTTP use cases and authorization. Reject a worker attempting to approve its own evidence. |
| Runtime access | Paseo through the Node bridge and a future T3 CLI or MCP adapter | Pass the same [handoff and recovery cases](recovery.md) without provider fields entering domain types. |
| Repeatable jobs | Dagu | Demonstrate a recovery or operational advantage over direct execution. Keep request completion in Coord. |
| Owner view | React, TypeScript, TanStack Query and shadcn/ui | Show current requests and exceptions without a model call. Add a Tauri client only for a demonstrated desktop need. |
| Connectivity and storage | Tailscale and private R2 | Restrict client capabilities and isolate coordination artifacts from ERP data. Verify checksums on retrieval. |
| Backups | Litestream with separate backup credentials | Restore on a clean host, reconcile external actions and avoid duplicate dispatch. |
| Worker protection | Existing host admission controls, systemd and cgroups | Reject a heavy job when capacity is stale or exhausted. Exercise container workloads separately. |

## Enforcing correctness

Use distinct types for request, work item, attempt and artifact IDs. Model transitions as explicit outcomes. Recheck persistent authority inside the transaction even when an in-memory value was valid earlier.

Start with compiler errors, Clippy, module tests and real SQLite race tests. Use the [Tear checks](invariants.md) for generated properties and overlapping CLI calls. Extend the model as later slices add more states. Check protocol safety and progress using [Everystate with TLC as reference](../../../verification/README.md). Keep Coherence optional while its pilot covers one call restriction. Consider Kani for a small pure transition rule only if its proof adds coverage beyond those tests. No proof about in-memory state establishes what an external service actually did.

## Briefing consistency

The monitor clock advances without changing the work. Comparing scan times would reject a valid handoff after every poll. Reuse the already locked `sha2` 0.10 dependency to fingerprint the generation, availability and complete ordered handoff projection. Include unseen pages. A fingerprint detects changed content and conveys no identity or authorization.

## Release view

The workboard supplies a current PR snapshot. It cannot reconstruct past observations. The [briefing history](../../../scripts/release-history.mjs) retains changes in the existing private SQLite store and skips writes on identical polls. The [release plan](../../../adapters/release-plan.mjs) reads the tracker’s ordered stages and branch references. Neither projection changes eligibility or accepts evidence.

Use [ReUI Data Grid](https://reui.io/components/data-grid) with TanStack Table 9.3.1 for sortable rows with a history dialog. The earlier task list had a single status per PR and hid concurrent check and merge failures. The [grid](../../../mockup/src/components/ReleaseGrid.tsx) keeps those facts in separate columns. Registry sources use the existing local `cn` helper and omit unused bindings for strict TypeScript.

## Owner board transfer

The board page and `/api/board` each run to megabytes, and a reload over Tailscale stalled on them. `tower-http` 0.6 compression owns content negotiation, gzip and Brotli (quality 4) for the Axum router. Its predicate skips bodies under 1 KiB and `text/event-stream`, so question events still flush one at a time. Axum and the standard library cover the rest: the page revalidates with a content-hash ETag, and the server reuses one serialized board snapshot until an owner write, a change to a board input file or 10 seconds pass.

The production branch can receive a hotfix without a release PR. GitHub sync records that branch's head commit and `package.json` version in `release_history` under the reserved PR number 0. This avoids a migration and keeps the reader of `briefing.production` independent of PR rows.

## Worker and monitor dependencies

Reuse SQLite write transactions and unique indexes for claims and action replay. A separate broker cannot atomically validate current owner approval and reserve a slot in this database. The existing Tokio runtime now runs the blocking first-open file lock away from the executor. A synchronous waiter could otherwise block the task releasing the lock on a single-thread runtime. The [race test](../../../crates/intake/tests/dispatch.rs) exercises competing writers.

Node provides OS readings, hashing and bounded file access. OpenSSH supplies transport and pinned commands. The [service unit](../../../deploy/coord-worker.service) limits the worker process. External sessions require their own OS budgets. Host admission controls only participating workers.

## Work views

Reuse ReUI [Kanban](https://reui.io/components/kanban), [Gantt](https://reui.io/components/gantt) and [Timeline](https://reui.io/components/timeline) with the existing Base UI dialogs. The registry components use dnd-kit for the board and date-fns with time zone support for the chart. The tracker owns state and dates. Disable scheduling and item moves in the reader. Both a chart with no dated events and a task without issues must remain usable. An owner-authenticated command still owns every change.

[Work names](../../../adapters/work-title.mjs) and [verified issue references](../../../adapters/issue-links.mjs) are added to the read model after comparing saved snapshots. Changing a title convention or refreshing the catalog cannot simulate a task transition. The chart shows elapsed time between recorded events. No component estimates active labor or fills in missing dates.

## Owner question presentation

The asker supplies each outcome, benefit and drawback. The [oq writer](../../../adapters/oq_tradeoffs.py) validates these together and saves them with the question. A change to a trade-off invalidates the prior draft. Missing trade-offs on legacy records leave their fingerprints intact.

React and ReUI own selection and sending. Zod checks the ordered keys and field bounds. [json-render](https://json-render.dev/docs/quick-start) displays the comparison and sequence components without actions. Coord never asks a model to fill missing fields. Screenshots are available only through the owner route. A remote preview must match the source hash and an active question. The app keeps these bytes in memory.

The optional [worker notice replay](../../../verification/README.md#worker-relay-token-replay) uses OpenAI tiktoken for local BPE counting. It was exercised with version 0.14.0. The project supplies message grouping and read assumptions. No tokenizer or model runs in the monitor.

## CI evidence

Reuse the authenticated GitHub CLI for read-only [workflow jobs](https://docs.github.com/en/rest/actions/workflow-jobs) and [artifact downloads](https://docs.github.com/en/rest/actions/artifacts), Python's standard library for bounded ZIP reads and the existing SQLite store pattern. The optional [TRX adapter](../../../scripts/ci_trx.py) verifies a trusted local project reader before use. Archives supply only test data. The Mac trial uses the ERP reader at `scripts/ci/check-slow-backend-tests.py`. The digest and project-specific path stay in the private launcher.

## Dispatch integration

Keep SQLx and SQLite as the durable queue. [Dagu](https://docs.dagu.sh/server-admin/distributed/) can route jobs and limit concurrency, but an independently scheduled job would still need Coord to check the approved revision and account for a lost launch reply. [Apalis SQLite](https://docs.rs/apalis-sqlite/latest/apalis_sqlite/queries/index.html) supports orphan requeue. A missing local consumer cannot establish that the remote session stopped. For this adapter, reuse the existing monitor, worker journal, launcher policy and OS `flock`. Zod validates the private binding and capacity report. The [failure tests](../../../verification/placement.test.mjs) exercise the remote effect that a generic retry cannot safely repeat.

The owner theme picker uses existing Base UI dialogs, CSS custom properties and browser storage. Fontsource supplies bundled Latin display faces for Arcade, Pixel and Tavern. The board embeds the fonts and licenses, so no network font service can observe owner sessions. Use the system face for body text.

Decision delivery keeps the existing SQLite outbox and Paseo SDK. The Mac publisher uses Node's private Unix socket and the existing handoff selection. Node watches the SQLite write-ahead log for changes from separate feedback processes. The authenticated browser stream sends invalidation only. The browser still reads the owner API for current state.
