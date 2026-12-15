# Intake

Keep a record of each message until its disposition is known.

## invariants

- Triage: Only receipt capture creates the first pending disposition.
  protects: create_triage in crates/intake/src/requests/capture.rs
  chokepoint: capture_in_transaction in crates/intake/src/requests/capture.rs
  from: anywhere
  because: A second caller can separate pending work from its original event.
  refuted: added alternate_intake calling create_triage directly -> Coherence named alternate_intake as a bypass (2026-12-15)
  kinds: none
