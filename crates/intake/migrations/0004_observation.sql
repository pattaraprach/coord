CREATE TABLE feed_checkpoints (
    source TEXT NOT NULL PRIMARY KEY,
    epoch TEXT,
    through INTEGER NOT NULL DEFAULT 0 CHECK(through >= 0),
    position INTEGER NOT NULL DEFAULT 0 CHECK(position >= 0),
    observed_at INTEGER NOT NULL,
    activity_at INTEGER,
    state TEXT NOT NULL,
    backlog INTEGER NOT NULL DEFAULT 0 CHECK(backlog IN (0,1))
);

CREATE TABLE due_snapshot (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    checked_at INTEGER NOT NULL,
    items TEXT NOT NULL
);

PRAGMA user_version = 4;
