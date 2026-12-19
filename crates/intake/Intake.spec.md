# Intake

Keep a record of each message until its disposition is known, and confine transport, ledger, and pointer-cutover primitives to their sanctioned chokepoints.

## invariants

- Triage: Only receipt capture creates the first pending disposition.
  protects: create_triage in crates/intake/src/requests/capture.rs
  chokepoint: capture_in_transaction in crates/intake/src/requests/capture.rs
  from: anywhere
  because: A second caller can separate pending work from its original event.
  crossing: external-agent -> intake-store
  refuted: added alternate_intake calling create_triage directly -> Coherence named alternate_intake as a bypass (2026-12-15)
  kinds: none

- CorrelatedRpcFraming: All Paseo RPC sends and responses pass through timeout-bounded correlated framing inside client.rs.
  protects: correlated_rpc_matching in crates/intake/src/paseo/client.rs
  chokepoint: crates/intake/src/paseo/client.rs
  from: anywhere
  because: Uncorrelated frame writes interleave concurrent RPC replies or hang without RPC_TIMEOUT.
  crossing: runtime-control -> external-agent
  refuted: export correlated_rpc_matching outside paseo/client.rs -> Coherence flags bypass or rustc refuses private import (2026-12-19)
  kinds: none

- OutboundMessageTransport: Low-level send_agent_message_over stays confined to paseo/client.rs.
  protects: send_agent_message_over in crates/intake/src/paseo/client.rs
  chokepoint: crates/intake/src/paseo/client.rs
  from: anywhere
  because: Direct FrameTransport writes bypass requestId verification and error mapping.
  crossing: runtime-control -> external-agent
  refuted: re-export send_agent_message_over outside paseo/client.rs -> Coherence flags bypass or rustc refuses private import (2026-12-19)
  kinds: none

- AtomicExportLocking: All TSV mirror rewrites pass through replace_file atomic rename.
  protects: write_then_rename in crates/intake/src/execution/ledger_bus.rs
  chokepoint: replace_file in crates/intake/src/execution/ledger_bus.rs
  from: anywhere
  because: Unlocked direct rewrites truncate waiting.tsv or pr-owners.tsv mid-read during concurrent relays.
  crossing: intake-store -> runtime-control
  refuted: call write_then_rename outside replace_file -> Coherence flags bypass or rustc refuses private import (2026-12-19)
  kinds: none

- LedgerProjectionOrdering: All ledger row inserts pass through ledger_add inside a write transaction.
  protects: append in crates/intake/src/execution/ledger_bus.rs
  chokepoint: ledger_add in crates/intake/src/execution/ledger_bus.rs
  from: anywhere
  because: Unprojected inserts desynchronize ledger_entries from stack_slots and pr_owners.
  crossing: external-agent -> intake-store
  refuted: call append outside ledger_add -> Coherence flags bypass or rustc refuses private import (2026-12-19)
  kinds: none

- SymlinkSafePointerCutover: Coordinator pointer file cutover stays confined to handoff_supervisor.rs so validate_pointer_target always runs first.
  protects: write_pointer_atomic in crates/intake/src/execution/handoff_supervisor.rs
  chokepoint: crates/intake/src/execution/handoff_supervisor.rs
  from: anywhere
  because: Unvalidated pointer writes allow symlink traversal or split-brain coordinator IDs.
  crossing: intake-store -> runtime-control
  refuted: call write_pointer_atomic outside handoff_supervisor.rs -> Coherence flags bypass or rustc refuses private import (2026-12-19)
  kinds: none
