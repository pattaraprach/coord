# Step 2: ledger bus cutover

The coordinator ledger moves from the git-synced `waiting.tsv` into `coord.sqlite`. Writers append through one transaction; readers query the database. `waiting.tsv` becomes an export that is replaced atomically, never rebased in place.

This fixes the race seen at 14:42:54Z: `rsh-pr` enqueue for #3024 reported "no reviewer VERDICT" because `bin/sync` was rebasing `waiting.tsv` while `review_verdict.py` read it.

## What is in this branch

| Piece | File |
|---|---|
| Tables `ledger_entries`, `pr_owners`, `train_queue`, `owner_holds` (schema version 18 + 20) | `crates/intake/migrations/0018_ledger_bus.sql`, `crates/intake/migrations/0020_train_states.sql` |
| Engine: add, tail, `review_verdict.py`-parity verdict, streaming/incremental `waiting.tsv` import, `coord.lock`-guarded atomic `waiting.tsv` & `pr-owners.tsv` export, PR owners, dev-stack take/free/list, train state transitions, owner holds | `crates/intake/src/execution/ledger_bus.rs`, exported as `coord_intake::ledger_bus` |
| Watch-loop incremental `waiting.tsv` + sibling `accounting/waiting.tsv` import | `crates/intake/src/execution/monitor_loop.rs` |
| Bearer-token HTTP router for `/api/bus/*` (including `/api/bus/train/state`) | `src/bus_api.rs` |
| `/api/train` SQLite projection with legacy file fallback | `src/owner/train.rs` |
| CLI verbs: `coord ledger`, `coord pr-owner`, `coord train` | `src/main.rs` |
| Engine & CLI/HTTP tests | `crates/intake/tests/ledger_bus.rs`, `tests/bus_api.rs` |
| Single-writer rules for the new tables | `crates/intake/tests/ownership.rs` |

Dev-stack slots stay in the existing `stack_slots` table. The ledger writes them only through `workflow_store`, the table's single owner.

### Behaviour

- **One transaction per write.** A `PR-OWNER` row upserts `pr_owners`, and a `STACK-TAKEN`, `STACK-GRANT`, `STACK-WANTED` or `STACK-FREE` row updates `stack_slots`, in the same transaction as the ledger insert. If the projection fails, the ledger row is rolled back too.
- **Retry-safe without merging messages.** A client that may retry sends a `request_id`. A repeat returns the stored row with `"inserted": false` and its projection is not applied again. Reusing a `request_id` for a different message gets `409`. Without a `request_id`, every call is a new row, even with the same wording, as the [recovery contract](architecture/current/recovery.md#capture-before-acknowledgement) requires.
- **Idempotent import.** Each row's hash covers the exported columns plus the row's position among rows with identical content. Re-importing the same file, an export of the ledger, or a legacy file written alongside the bus adds only lines the ledger does not already hold. Two identical lines stay two rows.
- **Stack takes respect capacity.** `STACK-TAKEN` asks for the slot. When the host is already full, the worker is queued instead of double-holding; the reply's `effect.stack[].granted` says which happened. `STACK-FREE` releases the slot and grants the next waiter, bug-first.
- **Train state transitions & holds.** `train_set_state` supports `queued` (`enqueue`/`go`), `waiting` (`wait`), `running`, `merged`, `failed`, and `dropped` (`drop`). `queued` and `running` refuse with `409 conflict` while the PR has an owner hold; `waiting` is allowed while held. Terminal states (`merged`, `dropped`, `failed`) return `404` for unknown PRs, and from any terminal state only `queued` (re-enqueue at the end of the queue) is permitted (`409` otherwise). Active PRs (`queued`, `waiting`, `running`) preserve their queue position across transitions.
- **Review verdicts (`review_verdict.py` parity).** Accepts `VERDICT` from any sender and `REVIEW` from `R<digit>*` senders. Strips leading `VERDICT `/`REVIEW ` first, rejects any body explicitly naming a different leading `#<other_pr>` before splitting on `;`, then matches by leading `#<pr>\b` or `R<pr>[a-z0-9]*` sender (and `;` segments when that gate passes). Parses `\b(APPROVE|CHANGES)\b` and short `#<pr> A` before `": "`, and extracts 8–40 char lower-case hex SHAs from `at <sha>`, `@<sha>`, `<APPROVE|CHANGES|#pr A> <sha>`, or `#<pr> <sha>`. Empty `head_sha` is rejected (`400`). Decides fail-closed from the newest matching verdict only: a newer `CHANGES` (any or missing SHA) always returns `CHANGES`; `APPROVE` is returned only when the newest verdict is `APPROVE` and matches `head_sha` (when provided).
- **Exclusive `coord.lock`-guarded atomic exports.** `export_waiting_tsv_atomic` and `export_pr_owners_tsv_atomic` accept an optional `lock_path` and acquire a bounded exclusive OS advisory lock (`File::try_lock()` polling until `COORD_LOCK_TIMEOUT`, default 120s, compatible with Python `fcntl.flock(LOCK_EX)` used by `~/coord/bin/lock`). When `lock_path` is provided on `export_waiting_tsv_atomic`, it acquires the lock FIRST, incrementally imports any rows appended to `out_path` into SQLite while holding the lock so nothing is lost, writes a sibling temporary file + `sync_all` + `rename` + dir `sync_all`, and advances the in-process incremental cursor to the exported file before releasing the lock. `waiting.tsv` export refuses to write while the ledger is empty or uninitialised.
- **Fast incremental `waiting.tsv` import.** `import_waiting_tsv_incremental` tracks `(dev, ino, byte_offset, tail_hash)` in process (where `tail_hash` is a SHA-256 fingerprint of the last <= 512 bytes before `byte_offset`). On first run or after a replace/rebase/in-place overwrite, it streams line-by-line in 1,000-row batches; on unchanged watch cycles it returns `skipped_unchanged: true` in `< 0.1 ms`; on appends it verifies `tail_hash` and seeks directly to `byte_offset`. Trailing partial lines lacking a `\n` are never parsed and leave the cursor right before them until flushed. `monitor_loop.rs` runs this every cycle for `waiting.tsv` and sibling `accounting/waiting.tsv` (when present), reporting `"ledger_import"` in the cycle summary JSON.

## CLI verbs

Every command uses `COORD_DB` / `COORD_DATA_DIR` / `/var/lib/coord/coord.sqlite` automatically when `DB` is omitted:

```sh
# Ledger
coord ledger append FROM->TO STATUS TEXT [--pr N] [--request-id ID] [--export PATH] [--lock-file LOCK]
coord ledger tail [--limit N] [--since-id ID] [--from A] [--to A] [--status S] [--pr N] [--contains Q]
coord ledger verdict --pr N [--head-sha SHA]
coord ledger find --pr N [--verdict] [--head-sha SHA]
coord ledger import PATH [--source NAME]
coord ledger export PATH [--limit N] [--lock-file LOCK]

# PR owners
coord pr-owner set PR OWNER [--host H] [--session S] [--note N] [--export PATH] [--lock-file LOCK]
coord pr-owner get PR
coord pr-owner ls
coord pr-owner export PATH [--lock-file LOCK]

# Merge train
coord train enqueue|wait|go|running|merged|failed|drop PR [--by WHO] [--note N]
coord train ls
```

## Wiring (after Wave 1 merges)

These three lines expose the router on the owner server. In `src/main.rs`, next to `mod http_server;`:

```rust
mod bus_api;
```

In `src/http_server.rs`, `serve_with_listener_and_bus`, before `let state = Arc::new(AppState {`:

```rust
let bus = crate::bus_api::BusState::from_env(config.db_path.clone(), Some(owner_key.clone()));
```

Then replace `axum::serve(listener, build_router(state))` with:

```rust
axum::serve(listener, build_router(state).merge(crate::bus_api::bus_router(bus)))
```

The merge must come after `build_router`'s layers, as written above, so the owner middleware does not apply to the bus routes. That middleware requires an `Origin` header on POST, which `curl` clients do not send. The bus router sets no fallback, so the merge does not panic. Its routes take priority over the owner router's `/api/{*endpoint}` catch-all. `tests/bus_api.rs::bus_merges_beside_an_owner_router_without_its_layers` checks both.

`tests/bus_api.rs` includes `src/bus_api.rs` with `#[path]`. It keeps working after the wiring.

### Authentication

- The bus accepts `Authorization: Bearer <token>`. `COORD_BUS_TOKEN` authenticates as a worker and the owner key as the owner. Comparison is constant-time against every configured token.
- Only the owner key may place or clear owner holds (`POST /api/bus/holds`, `DELETE /api/bus/holds/{pr}`); a worker token gets `403`. Every other route accepts either.
- Tokens shorter than 32 characters are ignored. With no usable token configured, every request gets `401`.
- Set `COORD_BUS_TOKEN` in the server's environment (for example `openssl rand -hex 32`). Give workers the same value, never the owner key.
- `serve` binds `127.0.0.1` by default. To reach the bus from `pat-dev*` workers, publish the port on the tailnet with `tailscale serve`, or start `serve` with `--bind` set to the VPS tailnet address.

## Remote workers

Remote workers need `COORD_BUS_URL` (for example `http://coord-vps:7840`) and `COORD_BUS_TOKEN`. This branch has no built-in client: no HTTP client crate is in the workspace, and adding one means editing `Cargo.toml`, which was out of scope. Until a `coord bus …` client lands, workers call the API with `curl`:

```sh
bus() { curl -fsS -H "Authorization: Bearer $COORD_BUS_TOKEN" -H 'Content-Type: application/json' "$@"; }

bus -d '{"from":"W3024","to":"main","status":"ACK","text":"#3024 rebased","request_id":"W3024-ack-0042"}' "$COORD_BUS_URL/api/bus/ledger"
bus "$COORD_BUS_URL/api/bus/ledger?to=W3024&since_id=1200&limit=100"
bus "$COORD_BUS_URL/api/bus/review-verdict?pr=3024&head_sha=$(git rev-parse HEAD)"
bus -d '{"pr":3024,"owner":"W3024","host":"pat-dev2","session_id":"abc"}' "$COORD_BUS_URL/api/bus/pr-owners"
bus -d '{"host":"pat-dev2","worker":"W3024","pr":3024}' "$COORD_BUS_URL/api/bus/stack/take"
bus -d '{"host":"pat-dev2","worker":"W3024"}' "$COORD_BUS_URL/api/bus/stack/free"
bus -d '{"pr":3024,"by":"main"}' "$COORD_BUS_URL/api/bus/train/enqueue"
bus -d '{"pr":3024,"reason":"owner review"}' "$COORD_BUS_URL/api/bus/holds"
bus -X DELETE "$COORD_BUS_URL/api/bus/holds/3024"
```

| Route | Body or query | Engine call |
|---|---|---|
| `POST /api/bus/ledger` | `from`, `to`, `status`, `text`, optional `pr`, `host`, `session_id`, `priority`, `extra`, `source`, `request_id` | `ledger_add` |
| `GET /api/bus/ledger` | `limit`, `since_id`, `from`, `to`, `status`, `pr`, `contains` | `ledger_tail` |
| `GET /api/bus/review-verdict` | `pr`, optional `head_sha` | `review_verdict` |
| `GET` / `POST /api/bus/pr-owners`, `DELETE /api/bus/pr-owners/{pr}` | `pr`, `owner`, optional `host`, `session_id`, `note` | `pr_owner_list` / `pr_owner_set` / `pr_owner_remove` |
| `GET /api/bus/stack` | optional `host` | `stack_list` |
| `POST /api/bus/stack/take`, `POST /api/bus/stack/free` | `host`, `worker`, optional `pr`, `priority`, `note` | `stack_take` / `stack_free` |
| `GET /api/bus/train`, `POST /api/bus/train/enqueue`, `POST /api/bus/train/state`, `POST /api/bus/train/drop` | `pr`, `state` (for `/state`), optional `by`, `note` | `train_list` / `train_enqueue` / `train_set_state` / `train_drop` |
| `GET` / `POST /api/bus/holds`, `DELETE /api/bus/holds/{pr}` | `pr`, optional `reason`, `held_by` | `owner_hold_list` / `owner_hold_set` / `owner_hold_clear` |

Errors are JSON `{"error", "message"}`: `400` invalid input, `401` bad token, `403` worker token on an owner-only route, `404` not found, `409` conflict (owner hold, reused `request_id`), `500` storage error. `ledger_tail` without `since_id` returns the newest `limit` rows, oldest first. With `since_id` it pages forward; poll with the returned `next_since_id`.

## Cutover

The order keeps every legacy reader working at each step. Each step can be rolled back on its own.

1. **Deploy.** Merge, deploy to the VPS, and set `COORD_BUS_TOKEN`. Migrations 0018 and 0020 run automatically the first time a writer opens the database.
2. **Phase 2a — Initial import & continuous incremental sync.** Seed the SQLite ledger from the live TSV files while workers still write `waiting.tsv` via `bin/lock printf`:
   ```sh
   coord ledger import ~/coord/waiting.tsv --source waiting.tsv
   coord ledger import ~/coord/accounting/waiting.tsv --source accounting/waiting.tsv
   ```
   Check that `inserted + duplicates == parsed`. Re-running is safe. Start `coord run` / `coord watch` with `--waiting-tsv ~/coord/waiting.tsv` (or `COORD_WAITING_TSV=~/coord/waiting.tsv`) so every 60s cycle incrementally imports newly appended rows from both `waiting.tsv` and sibling `accounting/waiting.tsv` in `< 5 ms`. Run `coord-feedback stack-seed ~/coord/waiting.tsv` once so `stack_slots` matches history.
3. **Move readers.** Point `review_verdict.py` at `coord ledger verdict --pr N --head-sha SHA` or `GET /api/bus/review-verdict?pr=N&head_sha=SHA`, mapping `verdict` (`APPROVE`, `CHANGES`, `NONE`) to its current output. This removes the 14:42:54Z rebase race immediately.
4. **Move writers (with `coord.lock`-guarded mirror export).**
   - During Phase 2a/2b (while `bin/sync` still git-tracks `~/coord/waiting.tsv`), export to a separate mirror path (for example `~/coord/waiting.mirror.tsv`) or run `--export ~/coord/waiting.tsv` only once git tracking on `waiting.tsv` stops, so git rebase and atomic mirror export never fight over the same tracked file.
   - `ledger.sh` → `coord ledger append FROM->TO STATUS TEXT --export ~/coord/waiting.tsv --lock-file "$(git -C ~/coord rev-parse --git-common-dir)/coord.lock"` (or `POST /api/bus/ledger` from remote workers).
   - `pr-owner-relay.sh` → `coord pr-owner set PR OWNER --host H --session S --note N --export ~/coord/pr-owners.tsv --lock-file "$(git -C ~/coord rev-parse --git-common-dir)/coord.lock"` (or `POST /api/bus/pr-owners`).
   - `train-queue-write.sh` → `coord train enqueue|wait|go|running|merged|failed|drop PR` or `POST /api/bus/train/state`.
   - Owner holds (`merge-held.txt`) → `/api/bus/holds`.
   - Dev-stack `STACK-*` lines → `/api/bus/stack/take` and `/stack/free`, or keep posting them as ledger rows.
5. **Phase 2c — Train view.** `GET /api/train` (`src/owner/train.rs`) switches to `coord.sqlite` as soon as `COORD_TRAIN_SOURCE=sqlite` is set or any row exists in `train_queue` / `owner_holds` (including terminal `merged`/`dropped`/`failed` rows, so a drained queue never flips back to stale `merge-train.txt`), while continuing to read `migration-line.txt` so `migrations` is preserved. When `COORD_TRAIN_SOURCE` is unset and both SQLite tables have never been populated, it falls back to `merge-train.txt` / `merge-held.txt` / `migration-line.txt`.
6. **Retire git sync on `waiting.tsv`.** Once all writers use the SQLite bus + locked atomic export, remove `waiting.tsv` from `bin/sync`'s git tracking so nothing rebases it.

**Rollback.** Point writers back at the file. The database keeps every row it received. Incremental watch-loop import (or `coord ledger import`) adds any rows written during the rollback without duplicating history.

## Known limits

- **Senders are self-asserted.** All workers share one `COORD_BUS_TOKEN`, so `from` is whatever the caller sends. A token holder can post a `VERDICT` as any reviewer, drop another PR from the train or remove a PR owner. The old `waiting.tsv` had the same exposure for anyone who could push it. Closing it needs a token per agent, with `from` taken from the authenticated token and `VERDICT` rows accepted only from that PR's reviewer. *Open decision; not in this branch.*
- Malformed status columns such as `VERDICT APPROVE` are not read as verdicts. `check-rules` already flags those lines.
- Timestamps are stored to the second. Imported timestamps with fractions are truncated.
- `pr_owner_set`, `stack_take` and `stack_free` take no `request_id`. A retried call adds a second row, but the projections are idempotent: the same owner, a slot already held, or a slot already free.
- `PR-OWNER` names the sender as owner. To record a different owner, use `coord pr-owner set` or `POST /api/bus/pr-owners`.
