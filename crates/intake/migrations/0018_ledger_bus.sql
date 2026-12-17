-- Step 2 ledger bus: SQLite replaces the git-synced `waiting.tsv` as the coordination ledger.
-- 1. ledger_entries: append-only ledger. `dedup_hash` (content plus its position among identical rows)
--    makes `waiting.tsv` import idempotent; `request_id` makes client retries idempotent.
-- 2. pr_owners: current owner per PR, projected from `PR-OWNER` ledger rows in the same transaction.
-- 3. train_queue: ordered merge-train queue.
-- 4. owner_holds: owner merge holds that block train enqueue.
-- Dev-stack slots stay in `stack_slots` (0013); `STACK-*` ledger rows update it in the same transaction.
CREATE TABLE ledger_entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts TEXT NOT NULL,
    ts_epoch INTEGER NOT NULL,
    from_agent TEXT NOT NULL CHECK (from_agent != ''),
    to_agent TEXT NOT NULL CHECK (to_agent != ''),
    route TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status != ''),
    text TEXT NOT NULL,
    pr INTEGER CHECK (pr IS NULL OR pr > 0),
    extra TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT 'cli',
    dedup_hash TEXT UNIQUE,
    request_id TEXT UNIQUE
) STRICT;

CREATE INDEX idx_ledger_entries_ts ON ledger_entries (ts_epoch);
CREATE INDEX idx_ledger_entries_pr_status ON ledger_entries (pr, status);
CREATE INDEX idx_ledger_entries_to ON ledger_entries (to_agent, id);
CREATE INDEX idx_ledger_entries_status ON ledger_entries (status, id);

CREATE TABLE pr_owners (
    pr INTEGER PRIMARY KEY CHECK (pr > 0),
    owner TEXT NOT NULL CHECK (owner != ''),
    host TEXT NOT NULL DEFAULT '',
    session_id TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL,
    note TEXT NOT NULL DEFAULT ''
) STRICT;

CREATE TABLE train_queue (
    pr INTEGER PRIMARY KEY CHECK (pr > 0),
    position INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued', 'running', 'merged', 'dropped')),
    added_by TEXT NOT NULL DEFAULT '',
    added_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    note TEXT NOT NULL DEFAULT ''
) STRICT;

CREATE INDEX idx_train_queue_state_position ON train_queue (state, position);

CREATE TABLE owner_holds (
    pr INTEGER PRIMARY KEY CHECK (pr > 0),
    reason TEXT NOT NULL DEFAULT '',
    held_by TEXT NOT NULL DEFAULT 'owner',
    created_at INTEGER NOT NULL
) STRICT;

PRAGMA user_version = 18;
