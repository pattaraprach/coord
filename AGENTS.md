# Working in Coord

Coord starts with [capture and replay](docs/plans/0001-request-continuity.md#1-capture-one-request-and-recover-it). Use the [local workflow](README.md#try-the-local-fixture) with synthetic inputs.

## Choose the relevant guidance

- **Rust** — Before editing a crate, read [rust-best-practices](.agents/skills/rust-best-practices/SKILL.md). Before handoff, review with [rust-review](.agents/skills/rust-review/SKILL.md) and use [rust-port](.agents/skills/rust-port/SKILL.md) when migrating existing code. Keep [BeautifulRust’s lint settings](clippy.toml) active.
- **Maintainability, SRP or large files** — Before structural edits, complexity findings, or adding new behavior to an existing file, read [rules/maintainability.md](rules/maintainability.md) and apply the Placement Test. Move real ownership; never game metrics or add new SQLite tables to the legacy `"execution"` mega-bucket.
- **Terms, scope or lifecycle** — Use `domain-modeling`. Check the [product brief](PRODUCT.md), update the [glossary](GLOSSARY.md) and test the rule against a [counterexample](docs/architecture/current/lifecycle.md).
- **Ownership, public interfaces or dependency direction** — Use `codebase-design`. Read [ADR 0001](docs/architecture/adr/0001-constraint-first-modular-monolith.md) and the [ownership map](docs/architecture/current/README.md). Compare two [interface sketches](docs/architecture/current/interface-design.md) for the same failure. Name the one decision owner. Update the map, affected decisions and rejection tests together.
- **New dependency** — Check [existing candidates](docs/architecture/current/stack.md). Record which behavior the dependency covers and demonstrate the remaining gap before writing custom machinery.
- **Capture path or launch policy** — Update the affected [TLA+ model and negative control](verification/README.md). Run `scripts/test-models`. For changes to who may create pending triage, also run the [Coherence pilot](verification/README.md#optional-coherence-pilot).
- **Intake changes** — Update the affected [invariant](docs/architecture/current/invariants.md) and its rejection case. Use Tear properties for pure rules and its Rust host for sequences or overlapping processes. Replay failures before changing the implementation.
- **Storage, delivery, execution or host capacity** — Apply the [recovery contract](docs/architecture/current/recovery.md). Exercise the failure through the same interface a caller uses.
- **Agent instructions** — Use `writing-for-agents`. Put each rule in one place and link to it from the condition that needs it.

OpenCode loads both Rust guides through [project instructions](opencode.json). Other agents must open the local copies. When an optional design skill is unavailable, follow the steps and linked guidance in its entry.

## Safety and verification

Use synthetic fixtures. Never commit live prompts, private artifacts, credentials or database snapshots. Dry runs must have no path to paid launches, live messages, pushes, deployment or workspace deletion.

For Rust changes, run [scripts/verify](scripts/verify) from the repository root. For documentation, check links, paths and whitespace, including untracked files. Report verified behavior, authorization limits, checks run and remaining risks. Label planned checks separately.
