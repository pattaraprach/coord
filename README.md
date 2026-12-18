# Coord

Coord keeps a private record of development requests, work and the results that still need proof. Give an instruction once, follow each promised result, and see what needs a decision even when the original conversation is gone.

[Run multiple projects](docs/projects.md) when several boards share the same worker machines. Each project has its own coordinator, requests and evidence.

**Private owner app** · Rust and SQLite own the work record. The [monitor](#run-the-monitor) checks waits and reads selected Paseo sessions. The [app](#open-the-owner-app) supports owner review, the [HTML copy](#open-the-private-board) works offline, and [MCP](#connect-a-local-agent) supports status, worker reports and [coordinator handoffs](docs/handoff.md). The [demo](mockup/README.md) uses sample data. The [worker guide](docs/operations.md) covers owner authorization, capacity, restricted worker connections, lost replies, proof and restore. Existing launchers still own paid sessions.

## Open the owner app

Use Node.js 24 and rustup. The checkout selects Rust 1.100.0 with Clippy and rustfmt. On a private host follow [deployment and recovery](deploy/README.md). For a local trial from the checkout, run the following with a new private database.

```sh
cargo build --locked
npm ci --prefix mockup --ignore-scripts
npm run build --prefix mockup
db="$(mktemp -d)/coord.sqlite"
scripts/start "$db" --open
```

`--open` opens the Mac browser and signs in for the current tab. Opening the same build again with the same settings reuses the running app and monitor. If another build or configuration owns the port, stop that Coord window with Control-C before switching. For an unrelated service, leave it running and choose another port with `--listen`. On Linux omit this flag. Open `http://127.0.0.1:7840/` and use the private key beside the database with the suffix `.owner-key`. Keep the entire directory private. The key permits owner writes. Stop with Control-C. Pass the same database path to resume. To follow sessions, install the [Paseo adapter](#run-the-monitor) and add one `--agent` per session. Add `--workboard /private/work.db` for task and release evidence. The monitor also saves the private HTML copy each pass.

- **Needs attention** groups suggested requests, unresolved messages, missing assignments, overdue pickups, stalled workers, stale readings and evidence awaiting review. Open a receipt number to check the original text.
- **Overview** shows the latest briefing, changes, unlinked messages, possible follow-ups, dropped tasks and release evidence. Use the time menu to review saved briefings.
- **Work and Releases** filter and search the tracker. Opening a row shows its recorded owner, next step and PR state. Imported IDs are possible matches.
- **Messages** preserves pending text. Capture with the plus button. Open a message to inspect similar earlier topics. Linking as a follow-up changes a suggestion and leaves the original pending. Use Review message to create a request, amend all of its required results or record why no work is needed. Use an exact passage to keep the rest pending.
- **Requests** separates confirmed results and source history from suggestions. Verify evidence independently before recording its SHA-256 and environment. A waiver needs a reason. Cancelling a request affects all of its results.

After a coordinator switch, check **Possible match** for the shared work ID and earlier message. A match needs one exact workboard ID or configured issue key in both sessions on the same Paseo host. Review the new message independently. Linking a suggestion still requires both messages to come from one session.

The [local ranking](scripts/related.mjs) uses SQLite FTS5 over earlier same-source quotations. It offers at most three alternatives. [Specific shared references](scripts/follow-ups.mjs) can also appear in the briefing. Neither mechanism sends text to a model or changes scope. To evaluate on private data locally, pipe `target/debug/coord "$db" board` into `node verification/replay-follow-ups.mjs "$source" "$last_receipt"`. Only counts are printed. Each batch sees quotations from earlier batches. The previous suggestions are a working reference and can contain mistakes.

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

Keep tests synthetic. Local actors are test inputs. Anyone with access to the database can act as the owner. Keep it off the network.

## Run the monitor

Build the CLI above. Use Node.js 24 and a private SQLite path outside the checkout. Without an agent, the monitor checks local waits and can refresh a saved board.

```sh
db="$(mktemp -d)/watch.sqlite"
scripts/watch "$db" --once
target/debug/coord "$db" status
```

To read Paseo, install the pinned client. Replace the example with a server ID and agent ID from your trusted local Paseo daemon. Repeat `--agent` to follow more sessions, including sessions on registered hosts.

```sh
npm ci --prefix adapters/paseo --ignore-scripts
scripts/watch "$db" --agent srv_example/agent-id --once
```

Omit `--once` to keep checking until stopped. The loop waits 60 seconds between scans. Set `--interval` to 10–120 seconds, `--port` for a different local daemon or `COORD_BIN` for a release binary. Each scan reads up to 100 projected entries per session, serially, starting at the oldest available boundary. A long history can take hours to catch up. The loop needs its host and the daemon online. No service is installed.

- `status` shows due waits, the pending receipt count and each session's signal. After three minutes without a check, treat the snapshot as stale. A running session with at least 30 minutes of observed silence is `quiet` once caught up. Neither signal authorizes a retry.
- `gap` or `unavailable` preserves the last good cursor. Check daemon connectivity and history before resuming. A one-shot scan exits unsuccessfully on a failed feed. Ongoing scans retry and print opened and cleared wait IDs. There is no outbound notification.
- The database contains plaintext user-message text. A relay can also produce these events. Treat them as untrusted. `inbox` shows the text locally. Attachments are not archived. Keep the directory private and protect the logs, which include session and work IDs.

## Read Releases

Open **Releases → Trains** for the next action on each feature. Expand a train for stage order, dependencies and PRs. Inspect its PRs to open the filtered **PRs** grid. **Work type** groups bugs, features, CI and maintenance across trains. Standalone PRs stay available. A PR with both a conflict and a failed check counts once in the blocked total.

The [workboard adapter](adapters/workboard.mjs) reads the optional `work-features.json` beside the tracker database. It reuses `pins` and `stacks` with ordered `task`, `label`, `issue`, `state` and `after` fields. Plan membership takes precedence over inferred groups. Remaining changes group by an unambiguous target branch or a shared task. Optional `"kinds": {"W42": "Bug"}` overrides the work type for one task. Valid values are `Bug`, `Feature`, `CI`, `Maintenance` and `Other`. Inferred types are display hints only.

Open a grid row to see the last 12 changed observations from the last 14 days. Each successful workboard read records changes in the private briefing database. The grid shows the required check reported by the tracker, including unknown or skipped checks. Runs between reads can be absent. Deployment needs a recorded live commit.

### Optional release sources

Set the paths in the environment of `scripts/start`. The app reads the existing files in place. No worker or model is involved.

- **CI journey** reads `COORD_CI_BUDGET`, a six-column `ci-budget.tsv` or the corresponding `waiting.tsv` alert log. Only 24-hour windows ending at 07:30 Bangkok appear in the main grid. Other cutoffs stay separate. A repeated window uses its last valid reading. Missing days stay absent. `COORD_CI_JOURNAL` adds the searchable Markdown record. These measurements and notes also appear in the private snapshot when set for `scripts/watch --board`.
- **Trains** shows merge order, holds and migration dependencies separately. Set `COORD_TRAIN_DIR` to a folder with `merge-train.txt`, `merge-held.txt` and `migration-line.txt`. Alternatively set `COORD_TRAIN_HOST` to an existing trusted SSH alias with these files in `~/coord-run`. The live view reads them at most once per minute while visible. It cannot admit or merge a PR.
- **Files** indexes HTML previews, plans and images in `COORD_REPORTS` and `COORD_HANDOFF`. Set `COORD_BRIEFS` to the corresponding briefs folder for recorded approvals. The index reads owner question references and linked documents. A matching SHA-256 in an explicit owner approval applies only to that file. Nearby images and answered questions do not inherit approval. Use **Feature files** inside a train to filter by its references. HTML previews are static and sandboxed. The live app requires owner authentication for file and queue access. Files stay out of snapshots and agent tools.

## Follow coordinator handoffs

For a fresh agent that can resume work, use the [coordinator connection](docs/handoff.md) and [startup skill](skills/coord/SKILL.md). The candidate reads a bounded briefing, checks for changes and accepts the role. The outgoing agent can disappear without preparing a summary. A handoff flag alone starts no paid session. Confirm **Start fresh coordinator** to authorize one replacement and its recurring passes.

When a trusted handoff process maintains a file with the current agent UUID, pass `--coordinator-server srv_example --coordinator-file /private/coord-id` to `scripts/start` or `scripts/watch`. Use these options in place of the original coordinator's `--agent` entry. Keep `--agent` for independent sessions you always want to monitor. Each poll reads the file again. Session history and cursors stay separate. A missing or invalid UUID pauses that source and displays a warning. An ID change does not copy decisions across sessions.

## Open the private board

Build the UI once. Use a private directory owned by your account (mode `0700`) outside the repository. With the same `db` as above, run the following from the repository root.

```sh
npm ci --prefix mockup --ignore-scripts
npm run build --prefix mockup
scripts/watch "$db" --board --once
open "$(dirname "$db")/Coord.html"
```

Include your `--agent` arguments to refresh sessions. Keep `--board` on recurring runs. A scan saves `Coord.html` next to SQLite using a temporary file and a rename. If saving fails, the last good file remains. Check the timestamp. An idle browser at the top of the page reloads once a minute. Searching or reading an expanded row pauses reload. The refresh button reloads the saved file.

The exported HTML file is read-only. Use the [owner app](#open-the-owner-app) to save changes. Search unresolved messages by text, source or `#` followed by a receipt number. Each row shows the original message, including any parts already resolved. Confirmed requests, missing results and waiting work appear separately. A receipt alone never creates a request.

**Keep the HTML private.** It contains the original message text and session identifiers. The local `board` command reads this data in one SQLite snapshot. MCP has no board tool. The browser uses local assets and opens no network connections. The monitor limits each CLI response to 8 MiB. If the owner export exceeds that limit, capture continues and the saved board ages until the export fits again.

## Refresh the work briefing

Add `--workboard` to the [private board](#open-the-private-board) command. Supply a readable local copy of the tracker database. A VPS needs its own current copy. This option installs no login job and makes no network calls.

```sh
scripts/watch "$db" --once --board --workboard "$HOME/.rsh-coord/work.db"
```

Omit `--once` for continuous checks. Each pass refreshes the latest view and compares it with the previous scheduled briefing. At 09:00, 12:00, 15:00 and 18:00 Bangkok time, the first successful read saves a snapshot. On restart only the most recent due slot is filled. The actual read time appears separately. The board offers eight saved briefings and the private `.briefings.sqlite` file retains two weeks. Check timestamps after interruptions. An unreadable tracker leaves a warning and the previous history.

The board includes open tracker tasks, changes from the last 24 hours and explicitly referenced older items. Parked work appears with recent changes or existing matches. It stays outside the open count. New work appears without any model or message labels. The board shows next steps, work quiet for over 12 hours, dropped entries and their latest notes. A merge into main needs separate deployment evidence. A tracker deployment marker records what the tracker observed. No release date is inferred. The board flags file writes older than 30 minutes as potentially stale. A recent write alone cannot prove a successful upstream sync.

## Extract suggestions from a session

`scripts/review-pack "$db" "$source"` prints private JSON for an authorized reviewer. Use the full source from `status`, such as `paseo/srv_example/agent-id`. The default pack shows pending messages with no suggestion and no recognized relay header. Use `--all` to audit the entire pending set, including partially covered messages, likely reports and the complete existing suggestions. Short replies and quoted worker text need special care. This step never contacts a model.

For each independent ask, group amendments and follow-ups. List deliverables separately. Record uncertain prerequisites in `depends` and tentative workboard IDs in `related`. Keep questions, rules and historical answers separate. The same receipt may support multiple groups. Verify against the full messages before saving. The CLI checks quotations and source identity. A reviewer judges the interpretation.

Try this on a private test database after building the CLI.

```sh
sample="$(mktemp -d)/demo.sqlite"
target/debug/coord "$sample" capture < fixtures/1-capture.json
scripts/review-pack "$sample" demo
target/debug/coord "$sample" suggest < fixtures/suggestions.json
scripts/watch "$sample" --once --board
```

Follow the [batch example](fixtures/suggestions.json). Each `key` identifies a topic within its source. Start at revision 1. For a correction, submit the whole topic at the next revision. Retrying the latest identical revision adds nothing. The batch commits together. Supported kinds are `request`, `question`, `operating_rule` and `decision`. Evidence roles are `ask`, `amendment`, `follow_up`, `context` and `answer`.

The board shows suggestions separately from confirmed work. A direct owner disposition, including a partial one, removes affected suggestions from view. Receipts with prior dispositions need individual review. Matching text or work IDs alone cannot establish approval or completion.

## Optional model review

`scripts/watch` always runs without a model. For a separate, explicitly authorized external review, install `npm ci --prefix adapters/interpret --ignore-scripts`. Run `scripts/interpret "$db" "$source" --send opencode-go` with the exact source from `status`. This can incur costs and sends up to 15 messages to the chosen provider. Read the provider's privacy terms first. Redaction masks common paths, links, email addresses and UUIDs. Project details can remain.

OpenCode Go uses `OPENCODE_GO_API_KEY` or the existing OpenCode login. The default is `deepseek-v4.1-flash`. Use `--model` to select `muse-ember-1.1-free`, `gpt-6-luna` or `claude-haiku-5-5`. The alternative `--send ollama-cloud` uses `OLLAMA_API_KEY` and `deepseek-v4.1-flash:1214`. This route requires its own authorization.

Linked messages, likely relays, reviewed receipts, likely credentials and messages longer than 4,000 characters are skipped. Only unreviewed suggestions go through the same Rust writer as manual review. No model can confirm work or add workboard IDs. Refresh the board to see saved results. Check unlinked messages for deferrals and skipped content.

Keep `.interpret.sqlite` private alongside the database. A cached valid answer can replay without another call. A failed or interrupted call requires `--retry` and may incur a second charge. An in-flight claim expires after four minutes. If the owner reviews an input during inference, the stale batch is discarded. Run deterministic checks with `scripts/verify`. They use a simulated response and never call a provider.

## Connect a local agent

Configure a stdio MCP client with the absolute path to `target/debug/coord` as the command and `["/absolute/private/watch.sqlite", "mcp"]` as arguments. `coord_status` reads the same snapshot without transcript bodies. For a trusted reporting process append `["--reporter", "worker-1"]`. This adds `coord_report`. Provide a stable `id`, positive sequential `position` starting at 1 and `text`. Retry the same payload after an uncertain reply.

The server fixes the reporter name at startup. A report creates pending triage. Neither tool can approve, launch or complete work. This is a local tool restriction. A process with independent access to the SQLite file or CLI can bypass it.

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

Full verification uses the pinned Rust toolchain, Node.js 24 and npm. It runs Tear 0.3.1 and Everystate 0.4.12. CI also checks the TLA+ models with TLC. See the [invariants and replay commands](docs/architecture/current/invariants.md) and [model assumptions](verification/README.md). The Rust property tests run under Cargo alone.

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

Start with a synthetic request and a single [restricted worker](docs/operations.md). Test the host limits and a disconnected worker before authorizing real work.

Coord is independent of the ERP application and the existing operational coordination repository. Keep private conversations, runtime databases, credentials and work artifacts outside this repository.
