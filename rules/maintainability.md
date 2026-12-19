# Maintainability

Load this file before you resolve a complexity finding, touch a large file or
module, remediate a clippy/lint warning, or add new behavior to an existing
module.

## Governing rule

```text
SRP = one cohesive reason to change.

Keep together code that changes for the same business reason.
Separate code that changes for different business reasons.

Analyzer metrics identify symptoms.
They do not define the decomposition boundary.
```

## Placement test

Before you add behavior to an existing file or module, state:

```text
Responsibility:
Existing change reason:
New behavior change reason:
```

When the two change reasons differ, put the behavior in another cohesive
owner.

Reject these responsibilities. They are generic and prove nothing:

- handles execution;
- manages state;
- processes sync;
- coordinates workflows;
- provides utilities.

## Valid remediation

A complexity or size remediation counts only when the original owner loses at
least one independently changing:

- business decision;
- invariant;
- state transition;
- complete use case;
- representation rule;
- external effect;
- dependency group.

Moving statements into private helpers inside the same god-file, or splitting
files without moving ownership, does not count.

## Symptom-to-direction mapping

| Symptom | Direction |
|---|---|
| independent validation branches | named validator or invariant policy in `crates/domain` |
| business-rule branches | named policy or explicit decision table |
| candidate selection | candidate generation, eligibility, ranking, selection |
| state-dependent branches | transition policy or explicit state machine |
| independently evolving variants | enum-dispatched handler or domain policy |
| long orchestration | typed stages only when each stage owns a decision, effect, or evidence representation |
| mapping complexity | pure mapper or projector after business decisions |
| excessive parameters | meaningful immutable request or value object |
| excessive dependencies | split by use case or responsibility |
| large React / TypeScript owner | split by independently changing capability, commands, state, projection, and rendering |

A `match` or `switch` does not automatically require trait objects or separate
files. Extract variants only when they evolve independently.

## Forbidden metric gaming

These do not remediate a maintainability finding:

- splitting one module into `foo_part1.rs` / `foo_part2.rs` (`Part1` / `Part2` or equivalent);
- local helper functions extracted solely to clear `clippy::too_many_lines`;
- one-line pass-through wrappers;
- `step1`, `step2`, `process`, or `handle_internal` decomposition that only renames statements;
- mutable context bags carrying the original locals across helpers;
- facades that only hide excessive dependencies;
- service locators or lookup tables that only disguise a `match`/`switch`;
- moving one god-file into another god-file;
- threshold bumps, severity reductions, or new/broader `#[allow]`/`#[expect]` suppressions in place of real ownership moves.

Keep [clippy.toml](../clippy.toml) and workspace `-F clippy::too_many_lines`
intact; resolve violations by moving real ownership or keeping cohesive domain
logic structured cleanly.

## Coord examples

### Keep-together deep module

- [`crates/domain/src/staff_status.rs`](../crates/domain/src/staff_status.rs)
  is a **keep-together deep module**. Even though it is large, it has one
  cohesive reason to change (projecting tracker state into zero-jargon staff
  status copy and timelines) behind a small, pure public API. Do not split a
  cohesive deep module merely because of line count.

### Multi-responsibility tangles (split only along real ownership seams)

- [`crates/intake/src/execution/digest_store.rs`](../crates/intake/src/execution/digest_store.rs)
  accumulates multiple persistence concerns (`status_clocks`, `check_digest`,
  `check_receipt`, `check_followup`, `topic_reports`, `briefings`,
  `release_history`). Split only when moving a complete table/domain owner out
  with its queries and invariants.
- [`crates/intake/src/execution/legacy_import.rs`](../crates/intake/src/execution/legacy_import.rs)
  mixes legacy migration I/O with shared project/monitor helpers. Keep new
  behavior out of it and move genuine owners out cleanly.
- [`crates/intake/src/execution/studies.rs`](../crates/intake/src/execution/studies.rs)
  combines study lifecycle persistence, findings management, and CLI/export
  orchestration; extract along real ownership seams rather than arbitrary line
  slices.

## SQLite ownership rule

Every new SQLite table MUST get its own single-writer module in
[`crates/intake/tests/ownership.rs`](../crates/intake/tests/ownership.rs). Zero
new tables may be added to the legacy `"execution"` mega-bucket; cross-owner
reads must go through the owning module's API rather than foreign `SELECT`
queries.

## QA proof

Report this for every analyzer or SRP refactor:

```text
Original responsibility:
Extracted responsibility:
Independent change reason:
Responsibility removed from original owner:
Metric before -> after:
```

Reject the change when the metric improves but responsibility ownership does
not move.
