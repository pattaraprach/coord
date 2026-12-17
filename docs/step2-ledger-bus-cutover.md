# Step 2: ledger bus cutover

The coordinator ledger moves from the git-synced `waiting.tsv` into `coord.sqlite`. Writers append through one transaction; readers query the database. `waiting.tsv` becomes an export that is replaced atomically, never rebased in place.

This fixes the race seen at 14:42:54Z: `rsh-pr` enqueue for #3024 reported "no reviewer VERDICT" because `bin/sync` was rebasing `waiting.tsv` while `review_verdict.py` read it.

## What is in this branch

| Piece | File |
|---|---|
| Tables `ledger_entries`, `pr_owners`, `train_queue`, `owner_holds` (schema version 18) | `crates/intake/migrations/0018_ledger_bus.sql` |
| Engine: add, tail, review verdict, `waiting.tsv` import and atomic export, PR owners, dev-stack take/free/list, train, owner holds | `crates/intake/src/execution/ledger_bus.rs`, exported as `coord_intake::ledger_bus` |
| Bearer-token HTTP router for `/api/bus/*` | `src/bus_api.rs` (compiled and tested by `tests/bus_api.rs`; not yet served) |
| Engine tests | `crates/intake/tests/ledger_bus.rs` |
| Single-writer rules for the new tables | `crates/intake/tests/ownership.rs` |

Dev-stack slots stay in the existing `stack_slots` table. The ledger writes them only through `workflow_store`, the table's single owner.

### Behaviour

- **One transaction per write.** A `PR-OWNER` row upserts `pr_owners`, and a `STACK-TAKEN`, `STACK-GRANT`, `STACK-WANTED` or `STACK-FREE` row updates `stack_slots`, in the same transaction as the ledger insert. If the projection fails, the ledger row is rolled back too.
- **Retry-safe without merging messages.** A client that may retry sends a `request_id`. A repeat returns the stored row with `"inserted": false` and its projection is not applied again. Reusing a `request_id` for a different message gets `409`. Without a `request_id`, every call is a new row, even with the same wording, as the [recovery contract](architecture/current/recovery.md#capture-before-acknowledgement) requires.
- **Idempotent import.** Each row's hash covers the exported columns plus the row's position among rows with identical content. Re-importing the same file, an export of the ledger, or a legacy file written alongside the bus adds only lines the ledger does not already hold. Two identical lines stay two rows.
- **Stack takes respect capacity.** `STACK-TAKEN` asks for the slot. When the host is already full, the worker is queued instead of double-holding; the reply's `effect.stack[].granted` says which happened. `STACK-FREE` releases the slot and grants the next waiter, bug-first.
- **Train enqueue respects holds.** `train_enqueue` refuses with `409 conflict` while the PR has an owner hold. A PR already queued or running keeps its place. A dropped PR rejoins at the end.
- **Review verdicts.** Only rows whose status is exactly `VERDICT` count. The decision is the first `APPROVE` or `CHANGES` before `": "`; the SHA is the first 8–40 character lower-case hex word there. The newest matching row wins. With `head_sha`, only verdicts naming that commit count (either SHA may be a prefix of the other); `latest` still reports the newest verdict for any commit.
- **Export never truncates.** The export writes a sibling temporary file, syncs it, renames it over the target and syncs the directory. It refuses to write while the ledger is empty or uninitialised, so a missed import cannot wipe the legacy file.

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

- The bus accepts `Authorization: Bearer <token>`, where `<token>` is `COORD_BUS_TOKEN` or the owner key. Comparison is constant-time.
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
| `GET /api/bus/train`, `POST /api/bus/train/enqueue`, `POST /api/bus/train/drop` | `pr`, optional `by`, `note` | `train_list` / `train_enqueue` / `train_drop` |
| `GET` / `POST /api/bus/holds`, `DELETE /api/bus/holds/{pr}` | `pr`, optional `reason`, `held_by` | `owner_hold_list` / `owner_hold_set` / `owner_hold_clear` |

Errors are JSON `{"error", "message"}`: `400` invalid input, `401` bad token, `404` not found, `409` conflict (owner hold, reused `request_id`), `500` storage error. `ledger_tail` without `since_id` returns the newest `limit` rows, oldest first. With `since_id` it pages forward; poll with the returned `next_since_id`.

## Cutover

The order keeps every legacy reader working at each step. Each step can be rolled back on its own.

1. **Deploy.** Merge, apply the wiring, deploy to the VPS and set `COORD_BUS_TOKEN`. Migration 0018 runs the first time a writer opens the database.
2. **Expose import and export.** `import_waiting_tsv` and `export_waiting_tsv_atomic` read and write files on the server, so they are deliberately not HTTP routes. Add two CLI verbs that call them, either `coord-feedback ledger-import PATH` / `ledger-export PATH [LIMIT]` (an intake-only change in `crates/intake/src/execution/feedback.rs`) or a `coord <db> bus …` subcommand in `src/main.rs`. *Planned; not in this branch.*
3. **Import history.** Pause `bin/sync` and the ledger writers, import `~/coord/waiting.tsv`, and check that `inserted + duplicates == parsed`. Re-running is safe. The import also seeds `pr_owners` from the newest `PR-OWNER` row per PR. Run `coord-feedback stack-seed ~/coord/waiting.tsv` once so `stack_slots` matches the history.
4. **Move readers.** Point `review_verdict.py` at `GET /api/bus/review-verdict?pr=N&head_sha=SHA`, mapping `verdict` (`APPROVE`, `CHANGES`, `NONE`) to its current output. This step alone removes the 14:42:54Z failure, because the verdict no longer depends on a file `bin/sync` can rewrite.
5. **Move writers.**
   - `ledger.sh` → `POST /api/bus/ledger` with the same `from->to`, status and text.
   - `pr-owner-relay.sh` → `POST /api/bus/pr-owners`, which also writes the `PR-OWNER` ledger row.
   - `train-queue-write.sh` → `POST /api/bus/train/enqueue` and `/train/drop`.
   - Owner holds (`merge-held.txt`) → `/api/bus/holds`.
   - Dev-stack `STACK-*` lines → `/api/bus/stack/take` and `/stack/free`, or keep posting them as ledger rows.
6. **Regenerate the legacy file.** For readers still on files (`coord _ check-rules --waiting-tsv`, the monitor relay copy), export `waiting.tsv` after writes or every minute. Then take `waiting.tsv` out of `bin/sync`'s git tracking so nothing rebases it.
7. **Move the train view.** `GET /api/train` (`src/owner/train.rs`) still reads `merge-train.txt` and `merge-held.txt`. Switch it to `train_list` once `train-queue-write.sh` writes the bus. *Planned.*

**Rollback.** Point writers back at the file. The database keeps every row it received. Importing the file again later only adds the rows written during the rollback.

## Known limits

- A verdict row counts for one PR: the `pr` field, or the first `#N` in the text. A multi-PR line such as `APPROVE #3001 abc12345; APPROVE #3002 def67890` counts only for #3001. Post one row per PR.
- The short `#N A` approval form and malformed status columns such as `VERDICT APPROVE` are not read as verdicts. `check-rules` already flags those lines.
- Timestamps are stored to the second. Imported timestamps with fractions are truncated.
- `pr_owner_set`, `stack_take` and `stack_free` take no `request_id`. A retried call adds a second row, but the projections are idempotent: the same owner, a slot already held, or a slot already free.
- `PR-OWNER` names the sender as owner. To record a different owner, use `POST /api/bus/pr-owners`.
- The train has no route yet for moving a PR to `running` or `merged`. Add one before the merge runner moves onto the bus.
