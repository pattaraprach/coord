-- Extend train_queue.state to include 'waiting' and 'failed' alongside the original states.
CREATE TABLE train_queue_new (
    pr INTEGER PRIMARY KEY CHECK (pr > 0),
    position INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued', 'waiting', 'running', 'merged', 'dropped', 'failed')),
    added_by TEXT NOT NULL DEFAULT '',
    added_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    note TEXT NOT NULL DEFAULT ''
) STRICT;

INSERT INTO train_queue_new (pr, position, state, added_by, added_at, updated_at, note)
SELECT pr, position, state, added_by, added_at, updated_at, note FROM train_queue;

DROP TABLE train_queue;
ALTER TABLE train_queue_new RENAME TO train_queue;

CREATE INDEX idx_train_queue_state_position ON train_queue (state, position);

PRAGMA user_version = 20;
