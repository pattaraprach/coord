# Coord

Coord is a proposed system for keeping development work moving across machines. Give an instruction once, follow each promised result, and see what needs a decision even when the original conversation is gone.

**Local prototype** · Rust and SQLite on one machine. The CLI records synthetic requests, tracks waits and checks which results are missing. The [interactive inbox](mockup/README.md) uses separate sample data. The server, real authentication and worker dispatch remain planned.

## Try the local fixture

Use a fresh temporary directory. The sample resolutions refer to receipt numbers assigned in this order. Run from the repository root with Rust and Cargo installed.

```sh
cargo build --locked
demo=$(mktemp -d)
db="$demo/coord.sqlite"
for n in 1 2 3 4; do
  target/debug/coord "$db" capture < "fixtures/$n-capture.json" || break
  target/debug/coord "$db" resolve < "fixtures/$n-resolve.json" || break
done
target/debug/coord "$db" inbox
target/debug/coord "$db" inspect 3
```

Expect four receipts, two requests and a question about “that other thing”. Receipt 3 links a change to the comparison with a separate investigation. Repeat the loop with the same database to check replay. Repeated captures should reference their original receipts. Repeated resolutions return their original outcomes.

Use synthetic records only. Local actors are test inputs. Anyone with access to the database can act as the owner. Keep it off the network.

## Reconcile a wait

Use a separate database for the first revision. Run from the repository root after building the CLI.

```sh
db="$(mktemp -d)/wait.sqlite"
target/debug/coord "$db" capture < fixtures/1-capture.json
target/debug/coord "$db" resolve < fixtures/1-resolve.json
target/debug/coord "$db" track < fixtures/wait.json
target/debug/coord "$db" waits 100
```

The [fixture](fixtures/wait.json) mentions three PRs. The next check is due at Unix second 100. The item still needs the owner to confirm all three links. Run the following commands in the same shell.

```sh
target/debug/coord "$db" track <<'JSON'
{"kind":"confirm","actor":"owner","id":"board:42","repo":"demo/design","prs":[11,12,13]}
JSON
target/debug/coord "$db" track <<'JSON'
{"kind":"approve","actor":"owner","id":"board:42","revision":1,"subject":"preview-b:v2"}
JSON
for pr in 11 12 13; do
  target/debug/coord "$db" track <<JSON
{"kind":"observe","actor":"source","repo":"demo/design","pr":$pr,"seq":1,"state":"merged"}
JSON
done
target/debug/coord "$db" waits 101
```

Only the last observation releases the item. A retry returns an empty release list. Read the current state after losing a reply. Eligibility still requires a separate capacity check and execution grant before launch. The fixture makes no external calls.

Use [review](tests/recovery/fulfillment.rs) to record the owner's acceptance of all criteria for one deliverable, waive it, withdraw a waiver or cancel the request. The fixture records the supplied digest and environment. It cannot verify remote bytes or benchmark quality.

## Verify changes

```sh
scripts/verify
```

The [same command](scripts/verify) runs locally and in [CI](.github/workflows/verify.yml). It checks formatting, BeautifulRust lints, dependency and table ownership, recovery, documentation and the concurrent model. [OpenCode](opencode.json) loads the Rust writing and review guides for this project.

Full verification requires Rust, Node.js 20+ and npm. It runs Tear 0.3.1 and Everystate 0.4.12. CI also checks the TLA+ models with TLC. See the [invariants and replay commands](docs/architecture/current/invariants.md) and [model assumptions](verification/README.md). The Rust property tests run under Cargo alone.

Use `scripts/check-coherence` for the optional Rust call-site check. The [pilot](verification/README.md#optional-coherence-pilot) explains its coverage and prerequisites.

The project uses [BeautifulRust](https://github.com/morganlinton/BeautifulRust/tree/355776404b0a115df476401f86e3cbe2bc9cd15d) for Rust writing, review and porting. The local copy includes the three skills and their references, the Cargo lint table, Clippy settings and [upstream license](.agents/skills/BeautifulRust-LICENSE). The upstream evaluation projects are excluded.

## What the owner should see

> Give me three mockups, compare them, measure the current flow, build the design I approve and measure it again.

| Deliverable | Example status | What proves it |
| --- | --- | --- |
| Three mockups | Ready for review | Three versioned previews |
| Comparison | Available | Evaluation against the agreed criteria |
| Baseline | Available | Measurements, environment and revision |
| Implementation | Waiting for owner | A decision on a specific design version releases this work |
| Performance comparison | Waiting for implementation | Comparable before and after measurements on the accepted change |

The owner can see the remaining work without asking a coordinator for a summary. A worker can change hosts or tools without changing the request. A closed laptop leaves already accepted work on the server.

## Start here

| Document | Question it answers |
| --- | --- |
| [Product brief](PRODUCT.md) | What must never get lost? |
| [Glossary](GLOSSARY.md) | What is the difference between a request, a work item and an attempt? |
| [Request lifecycle](docs/architecture/current/lifecycle.md) | What changes when a message adds work or an approval goes stale? |
| [ADR 0001](docs/architecture/adr/0001-constraint-first-modular-monolith.md) | Which design rules carry over from RSH ERP? |
| [Architecture and ownership](docs/architecture/current/README.md) | Which module makes each decision? |
| [Interface design](docs/architecture/current/interface-design.md) | Which alternatives did we compare and which modules should we build first? |
| [Technology choices](docs/architecture/current/stack.md) | Which dependencies should we evaluate and how? |
| [Recovery and runtime contract](docs/architecture/current/recovery.md) | What happens after a crash, duplicate event or runtime change? |
| [First implementation plan](docs/plans/0001-request-continuity.md) | What should we prove before enabling live dispatch? |
| [Contributor instructions](AGENTS.md) | What constraints apply when changing Coord? |

Start with **capture and recovery of one request**. Prove it can survive interruption before giving Coord authority to launch a worker.

Coord is independent of the ERP application and the existing operational coordination repository. Keep private conversations, runtime databases, credentials and work artifacts outside this repository.
