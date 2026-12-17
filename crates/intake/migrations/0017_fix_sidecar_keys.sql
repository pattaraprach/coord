CREATE TABLE release_history_new (
    pr INTEGER NOT NULL,
    at INTEGER NOT NULL,
    body TEXT NOT NULL,
    PRIMARY KEY (pr, at)
) STRICT;

INSERT INTO release_history_new (pr, at, body)
SELECT pr, at, body
FROM release_history;

DROP TABLE release_history;
ALTER TABLE release_history_new RENAME TO release_history;

CREATE INDEX IF NOT EXISTS idx_release_history_at
    ON release_history (at DESC, pr DESC);

PRAGMA user_version = 17;
