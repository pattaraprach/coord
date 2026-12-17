# What the checks establish

Run `scripts/test-models` from the repository root. It builds the local CLI and runs [Everystate](https://github.com/mattzcarey/everystate/tree/v0.4.12) with one worker. Node.js 20+ and npm are required. The first run installs the locked checker in this directory. Only synthetic input and temporary databases are used.

[CI](../.github/workflows/verify.yml) also runs the same specifications with [TLC 1.8.0](https://github.com/tlaplus/tlaplus/releases/tag/v1.8.0). To use the reference checker locally, set `TLA2TOOLS_JAR` to the absolute path of that release's verified `tla2tools.jar` and run `scripts/test-models` with Java installed. The check requires matching successful state counts and the expected failure type and property for each negative control.

## Capture runs against the implementation

[Capture](models/Capture.tla) models one source with three positions, one stable ID per position and identical wording. A step represents one committed [capture transaction](../crates/intake/src/requests/capture.rs) or a contiguous page of messages. All eight subsets of received events are reachable. Repeats must preserve the receipt count. Every receipt remains pending because this model includes no resolutions. The cursor stops before the first missing event.

[The trace check](check.mjs) starts with an empty inbox. It starts a fresh CLI process for each delivery and read. Delivering `1, 3, 3, 2` must give cumulative acknowledgements `1, 1, 1, 3`. The check compares the replies with the persisted inbox and verifies the trace against the specification. Changing the second acknowledgement in the trace to 3 must fail. A second trace commits a seven-event page with two messages. The model tracks the two receipt positions. The CLI separately checks timeline progress through event seven. [CursorOnly](models/CursorOnly.cfg) deliberately advances a cursor without saving a message and must violate `NoSkippedReceipt`.

[SharedCursor](models/SharedCursor.cfg) applies the outgoing session’s high position to a fresh feed. It must violate `NoSkippedReceipt`. The [relay test](relay.test.mjs) exercises two independent cursors during a handoff.

The page trace also changes the epoch after two matching messages and saves a third with identical text. [ShortReplay](models/ShortReplay.cfg) counts one saved message twice and must violate `OneReceiptPerEvent`. The model abstracts content equality as the number of matching positions. [Adapter and CLI tests](reconnect.test.mjs) check real text and pagination.

The finite trace covers one execution. [Tear and the recovery tests](../docs/architecture/current/invariants.md) still own overlapping processes, termination during a transaction, malformed inputs and resolution conflicts.

## Dispatch checks a proposed design

[Dispatch](models/Dispatch.tla) models the [lost launch reply](../docs/architecture/current/recovery.md#if-a-launch-reply-is-lost) for one reserved slot, one action and at most one retry. `Send` can produce a reply, lose a reply after launch or leave no remote session. `Recover` either receives conclusive evidence or routes uncertainty to review. `Retry` requires proof that the first call did not launch a worker.

| Policy | Required outcome |
| --- | --- |
| [Reconcile](models/Dispatch.cfg) | Reach an attached session or a visible review, with capacity held. |
| [Skip pickup](models/NoPickup.cfg) | `Authorized` fails if a session starts before the grant is accepted. |
| [Blind retry](models/BlindRetry.cfg) | `NoDuplicate` fails when the original session already exists. |
| [Release early](models/EarlyRelease.cfg) | `HoldCapacity` fails when recovery frees the reservation without confirmation. |
| [Silent wait](models/Silent.cfg) | `VisibleOutcome` fails when an unanswered launch can remain invisible indefinitely. |

Progress assumes continuously enabled operations eventually run. A visible review can still require human intervention. The model assumes a definitive negative lookup rules out delayed execution. Adapters unable to guarantee that must choose review. Real host budgets, elapsed time, session fencing, multiple workers and paid launches are outside this proof. The implemented claim and recovery paths are exercised by [dispatch tests](../crates/intake/tests/dispatch.rs).

[Pickup](models/Pickup.tla) models interrupted claims with a local journal, lost authority, changing capacity and a missing journal. [RepeatProfile](models/RepeatProfile.cfg) permits a replay after a profile is issued and must violate `OneEffect`. [Process tests](operations.test.mjs) kill real workers after a claim or acknowledgement commits and verify the grant, proof and remaining reservation on restart.

[Lease](models/Lease.tla) checks one slot and up to two generations through release, pickup, timeout, reconciliation and proof. [ExpiredCapacity](models/ExpiredCapacity.cfg) frees an uncertain slot. [LateProof](models/LateProof.cfg) admits a previous generation. [LostPickup](models/LostPickup.cfg) hides an overdue job. Each control must break its matching invariant. The [Tear grant test](../tests/model/grant.rs) checks one fresh grant across overlapping CLI processes, including duplicate actions whose replies arrive in either order. [Operational tests](operations.test.mjs) check the scripts, a real benchmark, SSH command restrictions, MCP pickup and backup recovery.

## Multiple projects

[Fleet](models/Fleet.tla) checks two projects sharing one slot through holds, reconciliation and missing ledgers. [Separate budgets](models/SeparateBudgets.cfg) and [skipped ledgers](models/MissingLedger.cfg) must each break `OneSlot`. The model assumes serialized grants. [CLI races](project-fleet.test.mjs) exercise the shared lock, CPU, memory, worker identity, checkpoint isolation and paused backup migration. [Workspace checks](workspace.test.mjs) cover private routes and membership. [Adapter checks](project-ids.test.mjs) cover separate issue vocabularies and PR sources.

A separate Mac trial used four synthetic Coord requests for the project picker. A coordinator client resumed and acknowledged its checkpoint. A temporary harness ran OpenCode Go DeepSeek V4.1 Flash for a proposal, Muse Ember 1.1 for audit, GLM 5.3 Flash for critique and Antigravity Hydrogen Medium for polish. Each used one grant and a bound MCP client. A replacement coordinator recovered all four pending reviews before owner-side file verification. Browser checks covered keyboard dismissal, switching projects and saving a message only to the selected ledger. The automated suite never invokes those models.

## Optional Coherence pilot

Run `scripts/check-coherence` with Node.js 22.18+, npm and rust-analyzer on macOS arm64 or Linux. Use `rustup component add rust-analyzer` if missing. The script installs [Coherence 1.18.0](https://github.com/PostHog/coherence/tree/v1.18.0) in a separate directory. It checks the [triage rule](../crates/intake/Intake.spec.md) without installing agent hooks or keeping a server running. Telemetry is disabled. The local run store is ignored.

A disposable copy of `666b3ff` produced these results.

| Deliberate change | Coherence triage rule | [SQL ownership test](../crates/intake/tests/ownership.rs) |
| --- | --- | --- |
| Add a second caller of `create_triage` inside its Rust module | Rejected the named caller | Passed |
| Read `receipts` directly in Requests with `SELECT id FROM receipts` | Passed | Rejected the foreign read |

Keep SQL ownership mandatory. Use Coherence when changing the capture path. The pilot checks a single call restriction. It does not establish general coverage of the repository's architecture.

## Handoff checks a bounded transfer

[Handoff](models/Handoff.tla) explores three generations and up to two changes to the work. [Unfenced](models/Unfenced.cfg) allows a retired generation to write. [Unchecked](models/Unchecked.cfg) accepts an outdated briefing. Both controls must violate their respective invariants. The [MCP tests](rotation.test.mjs) check real SQLite transactions and process failure. Tear’s `handoff` test exercises colliding and repeated connections through the CLI.

[Successor](models/Successor.tla) checks one approved replacement and one pass across a restart. [Unapproved](models/Unapproved.cfg) starts a replacement without an owner grant. [SkipMode](models/SkipMode.cfg) binds a session with the wrong permission mode. [Another](models/Another.cfg) permits two identities. [Overlap](models/Overlap.cfg) permits concurrent timers. [Forget](models/Forget.cfg) loses the pass claim. Each must violate its own invariant. [Runtime cases](successor.test.mjs) use a temporary SQLite database and local simulated connectors without a paid launch.

## Worker relay token replay

Use a private copy or the active read-only comparison database. Install [tiktoken](https://github.com/openai/tiktoken) in a separate Python environment. Set `COORD_TOKEN_PYTHON` to that Python executable and warm the encoding cache before the replay.

```sh
"$COORD_TOKEN_PYTHON" -I -c 'import tiktoken; tiktoken.get_encoding("o200k_base")'
node verification/relay-cost.mjs "$DB.relay/shadow.sqlite"
node verification/relay-cost.mjs "$DB.relay/shadow.sqlite" 65
node verification/relay-cost.mjs "$DB.relay/shadow.sqlite" 120
```

The default uses observed scan times. The optional seconds simulate ideal polling from posted times, without network delay or outages. Rows with missing or pretrial timestamps cannot support that simulation. The script reads the private ledger locally and outputs only aggregate counts. It never contacts an LLM. The first encoding load can download the vocabulary.

Compare the same uniquely matched rows first. Count one modelled Paseo envelope per message. For the old relay, count the matched preview fragments and one full line per clipped row. For the proposed relay, count the inline batch or its pointer, read command and full result. The half-volume case uses half the old full-read tokens. The break-even percentage is the share of that reread volume needed for the inline approach to save input tokens. `allRows` includes rows omitted by the current filter. Unmatched previews stay in the delivery audit.

Message IDs and wrapper text are approximations. Model output, other tool framing, caching, unrelated content in mixed messages and the number of real rereads are unknown. Do not infer billed usage or delivery reliability from the replay.

## Native relay transport check

The Mac trial used three temporary model-free Coord identities on the local Paseo daemon, one sender and two successive recipients. A connection refusal and a stale target both failed before send. Both selected recipients recorded the synthetic notice as an agent message with its expected ID and no owner message. Resending the same ID to the first recipient after reconnecting left one timeline event. The identities were archived. The check did not interrupt a worker, send trial notices to Main or simulate a daemon crash during acknowledgement. Keep the original relay running until the full comparison is reviewed.

## Owner workspace

After `npm run build --prefix mockup`, run `node verification/theme-browser.mjs` with Playwright CLI on PATH. This uses a temporary loopback server and synthetic board. It checks ten saved themes at five viewport sizes, the two-screen overview limit, worker status, local art replacement and reset. It closes the browser and server after the run.

The regular Node tests exercise priority delivery during slow reads and checks, the private publication receipt, signed-in browser updates, acknowledgement from another connection and foreground notification selection. They never message a live coordinator.

### Delivery and recovery trials

Run `node verification/relay-latency.mjs "$DB"` on the Mac. The command compares local Paseo timestamps with the shadow database. Require a complete window, check coverage and exclusions with `coord-feedback relay`, then examine any unmatched or late records. A recorded delay and a delivery delay are separate measurements. Keep the existing relay active during comparison.

The audit preserves the raw comparison counts. For an unmatched line dated before the window, `preTrialLinesReceived` requires the full line in the selected session during the trial. For a clipped prefix shared by multiple lines, `ambiguousParts` lists possible IDs. Even equal numbers of lines and receipts cannot establish one-to-one delivery. When a timestamp omits seconds, `minuteBounds` records the possible delay range. Only a range entirely within five minutes counts as on time. The maximum exact delay excludes those ranges.

Run `node verification/worker-recovery-trial.mjs /absolute/private/new-proof.json` for a local contention and restart trial. The test uses a separate database and two real local workers. It interrupts only its own child processes. The proof excludes customer data and grants no new work.
