# Run approved work

Keep the database and owner key on one private host. Run the monitor there. Run one restricted worker per participating worker identity. A worker polls once per minute, including while the browser is closed. A model is needed only for tasks you route to an agent. The worker never opens a paid session, runs a supplied shell command or posts to a conversation.

For [multiple projects](projects.md), point each gateway at its project database. Set `project` to its registered ID in the worker configuration. Use the same host ID and capacity limit across all projects on a physical host. A missing or mismatched project prevents pickup.

## Capture and review

1. Start the app with the selected sources. Each pass checks deadlines and drafts up to 48 short, unambiguous requests or questions from up to eight sources. Check **Needs attention** for suggested requests, incomplete passages, possible follow-ups and missing proof. Relayed reports stay separate. Source messages stay pending until reviewed.
   In **Requests**, filter conversation topics by workboard status. **No match** means no candidate is recorded. **Missing task** means at least one referenced row is absent. **Check result** means all candidates have reached done, merged or live. Check the actual proof before accepting. **Messages → Needs sorting** includes partially classified messages.
2. In **Messages**, confirm the exact passage, request and required results. A confirmed result with no work appears under **Unassigned deliverables**. A new scope requires fresh approval.
3. For a private workboard mirror set `COORD_TRACKER_REPO=org/project` on the monitor. Only confirmed PRs in that repository can advance a wait. Publish a fresh SQLite snapshot atomically. The default maximum file age is 1,800 seconds. Set `COORD_TRACKER_MAX_AGE` in seconds to change it. File times measure snapshot freshness. The producer must avoid republishing stale upstream data. A missing or stale mirror blocks new observations. A recorded merge alone cannot satisfy a deliverable.
4. For automatic handoff preparation set `COORD_HANDOFF_AUTO=1` and supply a trusted coordinator file and server. Give the selected session the generated `<db>.coordinator.mcp.json` profile. It must read the briefing and acknowledge the current checkpoint. A session switch never grants worker approval.

## Authorize one job

Use the [work title and branch checks](work-titles.md) to name new assignments. Configure [It’s a Plan](issue-links.md) to link verified references in imported work.

Work from the installation root. Use a private directory outside the installation. Replace the sample with the exact request, revision, deliverable, immutable subject and host. Use Unix seconds for `check_at`. List every prerequisite PR in the note and confirm its number in `prs`. An empty list means no prerequisites. The final `approve` is an owner decision.

```sh
db=/var/lib/coord/coord.sqlite
node scripts/assign.mjs "$db" <<'JSON'
{"work":{"id":"trial:1","request":1,"revision":1,"subject":"fixed-input-v1","deliverable":"Throughput report","repo":"sample/project","note":"Run locally","check_at":1800000000},"prs":[],"budget":{"memory_mb":256,"cpu":25,"host":"lab"},"approve":"fixed-input-v1"}
JSON
echo '{"kind":"status"}' | ./coord "$db" dispatch
```

The helper imports, confirms links, queues the budget and approves last. Inspect partial failures before repeating the identical input. Revocation requires a new subject for another grant. The owner API also allows `/api/track` for import, confirmation, approval and revocation and `/api/dispatch` for enqueue and reconciliation. Keep the CLI, owner key and database away from agents.

## Placement and capacity waits

`coord-feedback queue` separates eligible and held dispatch jobs from workboard waits. It shows the first 24 of each, with total counts. A null wait count means no fresh tracker observation. `fleet` shows worker caps and blocking conditions. A free host still needs a quota check.

A workboard wait uses the existing tracker and the [coordinator instructions](../skills/coord/SKILL.md). It survives monitor and coordinator restarts. A newly available host or matching session can wake the assigned coordinator through checks even during the ordinary cooldown. Board text can never approve or start a worker. An idle session with the same label needs inspection.

Configure `COORD_PLACEMENT` as the absolute path of a trusted launcher and `COORD_PLACEMENT_ROUTES` as a JSON object mapping each observed worker alias to its launcher alias. An example is `{"build-a":"host1"}`. Configure host disk floors and CI observations too. The read-only `--capacity-json` operation must return per-host measurements accepted by the [adapter](../adapters/paseo/placement.mjs). In interactive use the Mac launcher holds one local `flock` from before measuring to receipt, counts running and initializing agents including background sessions, and refuses a duplicate active title. All participating coordinators must use that same launcher on the same machine. Resuming an existing agent or starting one elsewhere bypasses this lock.

### Last CI check before launch

Use `coord-feedback admit` under the launcher's existing lock to list candidate launcher aliases. Intersect this list with the launcher's resource checks. Keep `--capacity-json` independent so the monitor can collect readings. Before preparing a workspace or accepting a pickup, run `coord-feedback admit HOST` with the chosen launcher alias. On failure, refuse before pickup. On success, continue with the existing approval, quota and duplicate checks.

The second check probes only the selected worker. It blocks on an unknown or old inventory, CI pressure, a probe taking more than 15 seconds or less than 14 GiB of available RAM. Neither command starts a worker or cancels a CI job. A clear reading cannot approve work.

### Optional automatic pickup

Keep `COORD_SESSION_BINDINGS` unset for observations only. Enable it only for approved work in the native queue, after checking the launcher contract below. Use an absolute path to an operator-owned mode 0600 JSON file. Set `proofs` to an absolute private directory, `project` to the bound project if present, and `jobs` to up to 64 explicit assignments. Each job needs the exact `id`, `request`, `revision`, `repo`, `deliverable`, `title`, `model`, `thinking`, `brief` and `subject`. The brief is a private regular file. Compute the subject with `sessionSubject(job, bytes)` in the adapter before approving that exact work. Use the same host aliases for dispatch budgets and observation routes. One session reservation per host is supported by this adapter. Keep the database and configuration private.

The monitor uses the worker journal and Execution's existing claim. Only the configured Codex worker account is supported. A changed brief, existing worker, missing reading, pressure or unapproved scope cannot start a new session. A single scan can make one launch attempt. One-shot monitoring and the default worker never open a paid session.

The trusted launcher accepts `--coord-pickup DEADLINE`, the selected host, title, private brief copy, class, model and thinking level. It checks host and quota under the shared lock. Before launch it writes `COORD_READY`, waits for `START` on stdin and aborts on timeout or EOF. Only a fresh successful pickup permits that reply. Return the session UUID, host and provider. Exit 3 with only `COORD_REFUSED_BEFORE_PICKUP` on stdout for a definite prelaunch refusal. A refusal releases the claim and preserves queue age. Hold any uncertain attempt for [reconciliation](architecture/current/recovery.md#if-a-launch-reply-is-lost). The private receipt and progress report prove session startup only. Progress and proof still follow the assigned worker workflow.

## Bind the worker

Use Node.js 24. Create a worker-owned directory with mode `0700` and a regular config file with mode `0600`. Use absolute canonical paths. For a local trusted trial, use this shape with the actual lowercase SHA-256 of the approved input.

```json
{
  "db": "/private/lab/coord.sqlite",
  "host": "lab",
  "worker": "worker-a",
  "slots": 1,
  "proofs": "/private/lab/proofs",
  "jobs": [
    {
      "id": "trial:1", "request": 1, "revision": 1,
      "subject": "fixed-input-v1", "deliverable": "Throughput report",
      "repo": "sample/project", "operation": "benchmark",
      "input": "/private/lab/sample.txt", "sha256": "replace-with-approved-digest"
    }
  ]
}
```

Run `node scripts/worker.mjs /private/lab/config.json --once` to check one cycle. Omit `--once` for continuous polling. A worker with `jobs: []` reports capacity only. Keep at most 64 explicit bindings. Use `digest` for one SHA-256 computation or `benchmark` for eight timed rounds on a regular file of at most 8 MiB. The worker writes a private `<action>.json` report before submitting its digest. If submission is interrupted, a restart can resend the same report while the attempt is current.

For an existing, separately limited agent use `operation: "session"` without input or digest. Its launcher reads the generated `<action>.mcp.json` from the private proof directory and supplies that profile to the designated session. The worker polls for progress. The profile grants access to one attempt. Stop using it when the attempt ends. A local profile assumes a trusted account with database access. Use forced commands for isolation across machines.

## Connect another machine

Replace `db` with `"via": "coord-host"`. For sessions also set `"agentVia": "coord-agent"`. Configure these SSH aliases on the worker with distinct keys, verified host keys and no forwarding. Give the remote account only these restricted authorized-key entries, each on one line with the corresponding public key appended. Pin the database, worker identity, host and maximum slots on the server.

```text
restrict,command="/usr/bin/node /opt/coord/scripts/host-gateway.mjs /var/lib/coord/coord.sqlite lab worker-a 1" ssh-ed25519 REPLACE_HOST_KEY
restrict,command="/usr/bin/node /opt/coord/scripts/worker-mcp.mjs /var/lib/coord/coord.sqlite lab worker-a" ssh-ed25519 REPLACE_AGENT_KEY
```

The gateway accepts a single host observation or worker operation per connection. The session key accepts only `coord-attempt N G` for an active assignment on that host. Keep each key with its designated process. Use the same slot ceiling for every identity on one host. Stagger polling by a few seconds to avoid conflicting observations. Use a private runtime account with a working shell for SSH forced commands. The monitor service account has no login shell by default. Keep access to the state directory restricted to the state owner.

On Linux, `deploy/coord-worker.service` runs the poller as `coord-worker`. Give that account a private home under `/var/lib/coord-worker` for SSH config, the JSON config and proofs. Give it read access to the runtime. The unit limits the poller. Apply independent OS limits to external sessions before registering them. Include pre-existing workloads in the host budget. Set the slot ceiling to zero to drain admissions.

Coord requires a reading younger than 120 seconds, a free slot and sufficient measured idle CPU and free memory after current reservations plus 10 percentage points and 512 MiB headroom. The worker checks again locally and requires at least 128 MiB and one logical CPU's share. Unknown capacity blocks new work. One-core hosts cannot meet this policy. Monitor and cap processes outside Coord separately.

## Interruptions and proof

- A worker has 120 seconds to pick up the attempt and 15 minutes per milestone. A repeated update cannot extend a deadline. Check overdue pickups, held attempts, missing evidence and stale hosts in **Needs attention**. Use `dispatch` status for the attempt and generation. Keep the same action ID when retrying an unchanged operation.
- Restart the worker with the same config and private proof directory. Keep the hidden pickup database there. The worker can recover a lost claim or pickup reply within its original deadline. It reuses saved proof. A missing journal, changed assignment or unresolved session cannot start another worker. See [local recovery](architecture/current/recovery.md#if-a-local-worker-loses-a-reply).
- A held attempt keeps capacity. Inspect the runtime and proof directory. Record `unknown` or `running` to keep the hold. Use `finished` with `sha256` and `environment` to submit recovered evidence. Use `absent` only after ruling out a delayed start or a remaining effect. This permits another attempt on eligible work.

```sh
echo '{"kind":"reconcile","attempt":1,"generation":1,"action":"inspect-1","outcome":"unknown","text":"Runtime unavailable"}' | ./coord "$db" dispatch
node scripts/verify-result.mjs "$db" 1 /private/review/report.json
```

- Transfer remote proof to a private owner-controlled file. Inspect its contents and compare them with the actual acceptance criteria. The command checks the digest and prints the current criteria. To accept, repeat it with `--accept --sha256 "$digest" --criteria "$criteria"` using the reviewed digest and complete ordered JSON array. Changed evidence or scope fails closed.
- Use `scripts/backup "$db" /private/new-backup` before a move. It stages and checks SQLite copies, retires copied coordinator terms, holds active reservations and pauses the copy. Stop old writers before switching. Transfer private inputs, proof files, source configuration and credentials separately. Inspect work since the snapshot, including actions absent from the copy. Reconcile every hold, select a fresh coordinator and refresh readings. Only then run `echo '{"kind":"resume"}' | ./coord "$db" dispatch`. Keep a single active database.

## Private owner answers on one Mac

Start the authenticated single-project app with its existing coordinator file and server. Set `COORD_QUESTIONS_HOST` to the SSH alias of the host with the existing owner question store. The host must have Python 3, `~/.rsh-coord/owner-questions.db`, its renderer `~/.rsh-coord/oq.py` and `~/coord-run/coord-id`. The local and source coordinator IDs must agree. All lanes in this alpha route through Main. Set `COORD_QUESTIONS_REPO` to the project’s GitHub owner/repository for PR links. Set `COORD_QUESTIONS_REVIEWER` to the owner’s GitHub login and authenticate `gh` with read access to the project.

**Review on GitHub** opens the PR. After approving there, choose **I approved on GitHub**, add an optional note and send it with other answers. Coord checks the owner’s latest review with a verdict against the requested and current commit. If the revision changed or GitHub is unavailable, the report still goes to Main with the check result. The report leaves the source question open. Main must verify the current head on GitHub and reconcile the question in `oq`. No button in Coord submits a GitHub review.

Set `COORD_QUESTIONS_UNTIL` to a Unix timestamp in milliseconds for a trial cutoff. Source polling, sending and reminders stop at the cutoff.

Install the [publisher patch](../adapters/oq-writer.patch) on a copy of the matching `oq.py` first. Run `python3 verification/oq-writer.py /path/to/patched/oq.py` from the repo. It uses a temporary home. Back up the original writer and database. Install [oq_tradeoffs.py](../adapters/oq_tradeoffs.py) next to the writer before replacing it. The first successful comparison adds a nullable `items.tradeoffs` column. Old writers can mistake new flags for question text. Check the installed writer before using [the authoring instructions](../skills/coord/SKILL.md#owner-decisions).

Existing decisions remain answerable. To add missing details, use `oq edit REF tradeoffs --tradeoff KEY "benefit" "drawback" ...` with all options together. Changed details require a fresh decision. Use `oq edit REF rec KEY --why "reason"` to change a recommendation.


Use Questions to select answers. Review the list before Send now. Closing a tab can discard unsent selections. The private ledger at `<db>.answers.sqlite` holds sent decisions across restarts. Back it up with the main database. Keep local access restricted to the owner account. The feedback helper runs as that account. For the default Mac database, symlink `~/Applications/coord-feedback` to the bundle's `scripts/coord-feedback`. For other paths use Node 24 with `scripts/answer-feedback.mjs <db>.answers.sqlite` followed by the same arguments.

- `list` shows outstanding decisions after a handoff.
- `show BATCH [REF]` retrieves the complete decision text. The message includes one row per answer, with reference, lane, decision, subject and optional note. Large messages point to the saved batch.
- `ack BATCH all` acknowledges the complete message. A single reference may replace `all`.
- `progress BATCH REF "what changed"` reports progress.
- `proof BATCH REF "what to check"` reports the result. For an already answered visual review, the coordinator update goes to History without a second approval. Request a new review for a changed mockup. Other evidence still requires owner verification.

The source refreshes about every 45 seconds. During the trial a missing acknowledgement after 15 minutes or missing progress after 30 minutes triggers a flag and a follow-up. A new coordinator receives unresolved work. A failed source transaction retries with the same content. A lost Paseo receipt stays uncertain. Check the actual recipient history and message ID before taking any further action. A coordinator who received the message can acknowledge it without a duplicate send.

On a Paseo timeline reset the monitor checks the saved message sequence before resuming. An incomplete or changed sequence keeps the gap visible. Leave the saved position intact until the source can be reconciled.

## Watch existing work without taking over dispatch

The recurring monitor uses the same workboard and project database. Open tasks keep a check even without an estimate. In the absence of a more specific check, missing assignments or actions are due in 30 minutes, builds in two hours, plans in three and waits in six. These are review intervals, not delivery promises. Override `triage`, `progress`, `planning` and `waiting` with [project thresholds](projects.md#follow-up-policy). An explicit ISO 8601 deadline with a time zone can bring a check forward.

Set `COORD_OBSERVE_HOSTS` to comma-separated trusted Linux SSH aliases. The recurring monitor samples CPU idle time, available memory, disk space on the home filesystem, live Paseo sessions and pending permission counts in parallel. Permission contents stay on the host. The Linux hosts need Python 3, `timeout` and `paseo` in `~/.local/bin` or on PATH for worker inventory. Each session contributes its ID, worker label, provider and status. Full titles, prompts, directories and logs stay on the host. A missing CLI leaves capacity visible. A failed read means unknown. Readings expire after 120 seconds. It writes zero-slot readings under reserved `observed-` names. Leave these names out of worker bindings. If a direct connection intermittently fails, set `COORD_OBSERVER_JUMPS` to a JSON object mapping the affected aliases to a trusted SSH jump alias, such as `{"build-b":"build-a"}`. The second connection still checks the destination host key. Authentication failures never trigger a route change. A failed sample surfaces as unavailable. Real workers retain their own admission checks. Remove the setting to stop sampling.

To flag disk pressure, set `COORD_DISK_MIN_GIB` to a map of host aliases and their minimum free GiB, such as `{"worker-a":40,"ci":10}`. Omit a host to display its measurement without a minimum. Unknown readings remain unknown. Warnings never remove files, approve permissions or grant capacity.

For a coordinator responsible for part of the board, set `COORD_OTHER_LANES` to a comma-separated list of lanes managed separately. Those lanes stay in the owner view. Unassigned work and trackers without lanes stay in the coordinator digest.

Set `COORD_CHECKS_PUSH=1` with the owner question connection for Paseo notifications. A fresh check list goes only to the selected Main after the two coordinator pointers agree. The trial cutoff stops notifications. A new recipient can receive the current list immediately. Changed checks for the same recipient wait at least 30 minutes between notices. Clearing checks alone causes no new notice. A lost receipt stays uncertain. Inspect the recipient history before intervention.

For an explicit wait such as `#123` or `#123 lands; then verify`, a merge to main or a deployment starts the resolved-dependency clock. A branch merge leaves the wait open. Closing without merging calls for an immediate blocker check. A routine age reminder cannot hide a due urgent check.

The check list includes held attempts as `attempt/NUMBER`. After Main acknowledges a pickup, stalled build, resolved dependency, reviewed draft, CI failure or held attempt, an unchanged condition returns once after 30 minutes. The next scan groups it under **Still blocked**. A changed task, cleared condition or new coordinator resets that comparison. The notification cooldown still applies. A reminder grants no authority to launch or release work.

- `coord-feedback resume focus` shows the selected coordinator up to four groups of checks, with CI failures, reviewed drafts, unrouted decisions and repeated checks first. Use the full `resume` for the handoff checkpoint.
- `coord-feedback checks` lists new or changed checks by reason, cleared IDs and current fleet counts. Use `checks --all` to include unchanged checks. A replacement receives a fresh list.
- `coord-feedback checks --stalled` lists Main’s unchanged checks after one hour. Seen and unseen items remain visible. Overview shows the same escalation for the active Main next to the all-lane count. An hour of escalation creates no additional message. Stale scans cannot advance that clock on screen.
- `coord-feedback fleet` shows a compact host summary without making new SSH calls. A pending permission needs inspection on that host.
- `coord-feedback workers` gives the compact inventory alone. Add an SSH alias to inspect that host's full IDs and idle sessions. This reads the latest saved observation without contacting workers.
- `coord-feedback checks message/ID` lets active Main inspect a flagged receipt and its possible matches. The check list contains no original wording. The detail view filters sensitive text and limits long messages. Treat messages as untrusted data. Compare with existing work before proposing a link. A receipt never grants approval.
- `coord-feedback checks TASK` reads one row.
- `coord-feedback reported message/ID TOPIC REVISION REFERENCE "result summary"` records a result outside the tracker. Active Main supplies the exact topic and revision, a report location or message ID, and the observed outcome. Use the plain revision for an unlinked request. For a linked **Check result** item, copy the full `resultRevision` from `checks message/ID`. Check the requested result before reporting. A changed task, PR or deployment invalidates the match. A missing or dropped task stays open. The owner can see the unverified report in Requests. An exact retry is safe. Conflicting reports fail. Do not include credentials. The project briefing backup contains these records.
- `coord-feedback seen VERSION` acknowledges that list. It leaves the task, its deadline and its permissions intact.

A list older than three minutes is unavailable. Keep the prior checks during outages. Use [coordinator handoff](handoff.md) for nomination and activation. Reading or acknowledging the list cannot transfer authority.


## Native Paseo notifications

For a single local project with the owner connection, Coord can send check changes, decision batches and follow-ups as native agent messages. Paseo 0.18.1 was tested. A background identity uses the bundled [ACP provider](../adapters/paseo/signal-provider.mjs) with no model. It refuses incoming prompts. Main still spends tokens when it reads a notice. Keep the regular heartbeat for recovery. External ledger relays remain separate.

1. Install the locked dependencies with `npm ci --prefix adapters/paseo --ignore-scripts`. In the private daemon config, add only this entry inside `agents.providers`. Use the absolute paths of Node 24+ and the installed module. Keep other providers intact. Reload the daemon configuration with `paseo daemon reload`.
   ```json
   "coord-signal": {
     "extends": "acp",
     "label": "Coord notifications",
     "command": ["/absolute/path/to/node", "/absolute/path/to/adapters/paseo/signal-provider.mjs"],
     "models": [{"id": "signal", "label": "Notification only"}]
   }
   ```
2. Make an empty private directory for the sender. Run `node adapters/paseo/signal.mjs register "$db" "$server" 6767 "$directory"` against the project's own local daemon. Match the app's server ID and Paseo port. Retain the returned ID in `COORD_PASEO_SENDER` for this project's launcher. Restart the app. Never supply an operator or coordinator agent as sender.
   Set `COORD_SIGNAL_DIRECTORY` to that private directory to enable sender recovery. If Paseo archives the sender, the next delivery can replace only an archived background `coord-signal` identity bound to this database and directory. Retries use the same replacement key. Stop the service or remove this setting before intentionally retiring the sender.
3. Confirm the next check is an `agent_message` in the intended coordinator's timeline. Check its version with `coord-feedback checks`. An inline change list replaces the summary read for normal notices. A large list, handoff or unknown identifier asks for a fresh read. A version mismatch also requires a fresh read.
4. If setup fails before send, the next pass can retry. If delivery is uncertain, inspect the recipient timeline and the existing ledger first. Never send a second copy via the CLI on a missing reply. To return future sends to the legacy path, remove the sender setting and restart Coord. Retire the background identity and remove only its provider entry after resolving pending delivery.

An answered GitHub report goes to History when the source revision matches, GitHub confirms the configured owner's approval at the merged head, and the source either confirms that revision or names its confirmed replacement for the same PR. A reopened question removes that match. No decision, review, release or verification is written back.

Only new owner decisions request steering for an active foreground Claude session (claude, claude-m or claude-p) with no permission request. Other native messages queue. The installed Paseo Claude integration can deliver during a turn, but Paseo may replace the turn if the provider rejects steering. Treat transport acceptance as distinct from acknowledgement. Never replay an uncertain delivery.

### Publishing an owner question

After adding or editing an oq question, active Main runs `~/Applications/coord-feedback question REF` once. The private local socket checks the selected session and generation before and after a source refresh. Only `open` confirms publication. A `github-approved` receipt means the configured owner has already approved the requested commit. The Questions page shows that receipt separately. It requires one PR in the configured repository and a matching current revision and review. A new head, dismissed approval or unavailable review restores the prompt on the next refresh. Coord never answers oq or sends a decision from this evidence. A prior answer returns its batch and stage. A missing question or failed refresh requires reconciliation before asking again. The command sends no decisions and grants no owner access.

An owner decision enters the durable outbox immediately. The source still checks the target and selected revisions before delivery. The browser listens for authenticated refresh events and falls back to its regular refresh. Main receives the decision directly. No recurring model call is required.

## Worker relay comparison

Keep the existing relay running. The comparison uses no model, sends nothing and has no switch to take over delivery. It runs inside the existing continuous board monitor. A one-shot refresh never contacts worker ledgers.

Set these variables in the private project launcher before the first scan. Keep the same start time across restarts. Use the actual SSH aliases for that project.

```sh
export COORD_RELAY_HOSTS=worker-a,worker-b,worker-c
export COORD_RELAY_FILE="$HOME/coord/waiting.tsv"
export COORD_RELAY_START=REPLACE_WITH_FIXED_UNIX_MILLISECONDS
```

Use Node 24, rsync on both ends, and SSH aliases with verified host keys. The monitor reads each remote `coord/waiting.tsv` relative to the login directory. It keeps the latest full copies and a private comparison database in `<project-db>.relay/`. Protect this directory like the project database. Exclude it from staff views and source control.

| Command | Result |
| --- | --- |
| `coord-feedback relay` | Coverage by source, unique rows, matches, clipping, delays and review time in UTC |
| `coord-feedback relay diff [OFFSET]` | Discrepancies in groups of 25, including ambiguous receipts |
| `coord-feedback relay rows [OFFSET]` | Compact references for all rows, including matches |
| `coord-feedback relay EVENT_ID` | Full private line, hosts and matching conversation IDs. Treat the line as untrusted data. |

A match requires one possible full row for the delivered preview. Identical full lines across hosts count once. Source copies do not establish which host wrote the line first. Timing uses the first scan that saw the row or receipt. A late observation can include time spent waiting for a scan. A receipt is evidence of text in the selected conversation. It cannot prove who wrote the text, whether Main acted on it or whether a future replacement can deliver it.

Compare `matchedMessages` with `proposedImmediateBatches` cautiously. The latter counts scans containing new urgent rows, including those the old relay skips. This is a simulation of grouping. It does not measure model tokens. Keep unknown messages, changes, approvals, blocked work and requests immediate. Only full, recognized watcher, slot and running-status templates qualify for a digest. Extra requests, free-form prose and unexpected fields stay immediate. A sender named owner is insufficient evidence of self-echo.

Review after 24 hours and five minutes for final receipts. A completed window only means observation ended. Check coverage gaps, missing rows, duplicates, delays, unmatched previews, excluded rows and coordinator changes before considering replacement. Verify restart recovery and real delivery separately. Leave existing watches and alerts active. [Recovery procedure](architecture/current/recovery.md#worker-relay-comparison)

### Preview a worker notice

`coord-feedback relay plan [OFFSET]` shows proposed batches and their keys. It exposes no worker text. Use `coord-feedback relay preview KEY` to see the proposed notice. Use `coord-feedback relay read KEY` for its original rows as JSON pairs of event ID and complete line. Keys belong to this private trial. A pending batch has no readable key.

The simulation keeps urgent rows on the first scan and groups them by recipient. A recognized routine update can join the next batch for the same recipient. It waits up to two minutes, less when close to the five-minute limit. A batch over 3,500 UTF-8 bytes or containing Paseo framing gets one read command. Nothing is truncated. The worker text carries no authority.

After the last scan the monitor saves counts and coverage to `<project-db>.relay/shadow.sqlite.summary.json`. It excludes the private row bodies and never changes the active relay. Check `coord-feedback relay diff` for discrepancies. The [token replay](../verification/README.md#worker-relay-token-replay) estimates the trade-off between full notices and follow-up reads.

## CI memory and test overlap

Use `coord-feedback ci` for all monitored hosts and `coord-feedback ci HOST` for one. A green check can still consume excessive resources. The command reads the last local scan without waking a model or contacting the machines. It returns MiB and Unix seconds.

The existing continuous host observer reads Linux process statistics. Set `COORD_CI_HOSTS` to a JSON object in the private launcher. Example setup for a worker and a dedicated runner follows.

```sh
export COORD_OBSERVE_HOSTS=worker-a
export COORD_CI_HOSTS='{"worker-a":null,"runner-a":"build.slice/ci.slice"}'
```

A null value checks host memory and visible test processes. A slice path adds the [Linux cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html) anonymous memory, limit and kill counter. The slice needs a numeric limit. A dedicated runner listed only in `COORD_CI_HOSTS` adds no worker or dispatch capacity. A one-shot board refresh never opens these SSH connections.

| Signal | Initial threshold or condition |
| --- | --- |
| Heavy test overlap | Multiple processes with one test executable name and at least 4 GiB of anonymous memory together |
| Heavy test process | One visible test suite at 8 GiB |
| High total test memory | 12 GiB across visible test suites |
| Host pressure | Available memory below 10% of host RAM or 2 GiB |
| Runner pressure | Anonymous memory at least 85% of the configured slice limit |
| New kill | An increase in the slice kill counter within the same boot and slice identity |

`defer-heavy` advises against adding another heavy run. It also applies at 4 GiB of total test memory before a warning is necessary. An unavailable or stale sample gives no clearance. A clear sample grants no permission. Compare commits, test filters and worktrees before deciding two runs are redundant. `locations` counts distinct absolute binary directories when visible. A zero means no such directory was visible.

The board retains pressure warnings for at least 35 minutes from the observed transition so short incidents can outlast a 30-minute notification cooldown. The CLI reports current state separately. Existing coordinator checks include `ci/HOST` and retain their notification cooldown. The private monitor snapshot retains the latest 32 incident transitions. The CLI shows the latest six for the selection. It can miss short jobs between polls. The probe identifies executable names ending in `.Tests` and direct testhost processes. It cannot count multiple in-process web hosts, infer a commit from a process name or prove that two results are interchangeable. It never cancels jobs, waives checks, starts a replacement or changes memory limits.

## CI cost review

The private monitor can review completed GitHub Actions runs alongside current host pressure. It never changes a check, retries a job, posts to a PR or calls a model. Use the local `coord-feedback` launcher.

| Command | Result |
| --- | --- |
| `coord-feedback audit` | Current counts, coverage and up to eight recently flagged runs |
| `coord-feedback audit list [OFFSET]` | Ten findings with evidence and the next offset |
| `coord-feedback audit RUN_ID [OFFSET]` | Revision, comparison base when available, plan, runner seconds, scope, findings and GitHub run URL |

Use each flag to investigate the underlying verification decision.

| Flag | Initial rule | Check next |
| --- | --- | --- |
| `repeat-pass` | A job ran for at least 60 seconds after a matching job passed. Match a prior attempt within one run, or the same workflow, event, mode, PR, head, reported base and job name. | Compare actual selected tests, inputs, merge revision and retry reason. A prior success does not establish identical inputs. |
| `docs-repeat` | At least 60 seconds spent on a previously successful job with only documentation changes between successive heads on the same base. | Check whether those files feed this job. |
| `docs-cost` or `small-cost` | At least 600 runner seconds for a documentation-only change, or at most three text files and 60 changed lines. | Check blast radius and why the full selection was necessary. |
| `slow-job` | A passing job took at least 1.5 times the historical median and at least 60 seconds longer. | Compare the named runner, plan, selected projects and cache state. |
| `memory-spike` | A sampled shard peak reached 1.5 times the median and at least 512 MiB above it. | Compare test selection, parallelism and host pressure. |
| `test-review` | An expensive method had only passes in the imported evidence on at least eight distinct heads, with at least 120 seconds total and a median of at least five seconds per head. | Show a real failure this test catches or use a controlled negative case. Never retire a test on pass history alone. |

Time and peak baselines use five to twenty earlier successful samples on distinct revisions. Runtime also matches the workflow event, mode, job and runner. Peak comparisons use the same event and partition with a test count within 10%. Peaks measure sampled cgroup anonymous memory. Executed runner seconds include concurrent jobs and previous attempts. They cannot be interpreted as end-to-end delay. Parameterized cases share one method total. Fast successful method totals below one second per artifact are omitted. A recorded non-pass disqualifies the method from all-pass review. When the ERP reader rejects a failed TRX file, only identifiable non-passes from that file can contribute. A rejected file with no usable negative evidence remains a gap.

### Setup and limits

Use the existing private project launcher with `COORD_TRACKER_REPO=owner/repository` and `COORD_CI_REVIEW_WORKFLOW=.github/workflows/ci-required.yml`, replacing the workflow path as appropriate. The authenticated GitHub CLI needs read access to Actions and repository contents. Use Python 3.9 or newer. Optionally set `COORD_CI_TRX_READER` to an absolute path to a trusted local Python reader exposing `parse_trx(path)` and `COORD_CI_TRX_SHA256` to its reviewed SHA-256 digest. Reader code comes only from that trusted local file. A digest mismatch stops the refresh.

The monitor polls asynchronously every 15 minutes while the app runs. One-shot refreshes do not access GitHub. It examines the latest 100 run and artifact entries per poll and caps each enrichment category at eight requests. Artifact downloads have a 12 MiB total budget per normal poll, a 5 MiB per-file cap and digest verification. The normalized SQLite cache retains up to 14 days. High-volume periods, outages, unsupported report types, truncated comparisons or expired artifacts can leave gaps. Check the coverage numbers before drawing conclusions. Zero comparable samples means the baseline is unavailable.

The current project adapter understands the ERP job names, affected and merge plans, backend timing JSON, aggregate memory reports and optional TRX reports. Other workflows may have less coverage. Planning and final gate jobs do not count as repeated tests. The action digest uses one `ci/review` entry for recent findings. Details stay in the local report. [Recovery](architecture/current/recovery.md#ci-cost-review)

## Gate review

Enable `COORD_GATE_REVIEW=1` with one trusted train host or directory and the associated tracker repository. Each regular monitor pass reads the train, held list and `ready-gate-fail.seen` together. It checks open PR numbers and full head revisions through GitHub CLI. This adapter accepts up to 100 open PRs. Incomplete data, stale readings or unavailable sources produce a visibility warning. Preserve outstanding investigations until readings return.

A `gate/PR` check means the gate recorded a failure for this exact open head and the train shows no matching queued or held entry. It does not establish whether someone has since supplied missing evidence. A new finding bypasses the routine notification cooldown. Confirm the original reason and latest result before taking action. The monitor has no permission to enqueue, waive checks or merge.

Capacity signals also work during parallel review or implementation. A single explicit capacity clause can share the waits field with another prerequisite when separated by a semicolon. A capacity opening leaves that other prerequisite in place.

### Automatic reconciliation

Open **Overview → Reconciliation**. The monitor compares pending receipts, current suggestions, tracker tasks, question receipts and local merge evidence on each scan. Opening the dialog never acknowledges a check. Main gets changed exceptions through the existing digest. The counts cover different records. One message may contain two requests, and several messages may concern one task.

- A unique, complete single ask can follow an active task even if its first scan found no match. A collision, closure or stale board takes that match out of the active list. Check the original message if it returns.
- A recorded answer against an owner hold routes a recheck to the coordinator. The tracker stays untouched. The existing question refresh supplies at most 2,048 recent answered references without the answer text. Source-only evidence expires in three minutes. An open reference blocks reuse of a past answer.
- A review with only closed or merged PRs returns for reconciliation. The local Git comparison uses the configured project checkout and matching GitHub repository and checks up to 1,024 first-parent commits on origin/main. Unknown history stays unknown. A merge never verifies deployment.
- Work marked complete stays separate from unresolved messages. Open the request to check its result against the original ask.
