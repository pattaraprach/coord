CREATE TABLE IF NOT EXISTS answer_notices (
    batch TEXT NOT NULL,
    token TEXT NOT NULL,
    at INTEGER NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (batch, token)
) STRICT;

CREATE TABLE IF NOT EXISTS briefings (
    slot TEXT PRIMARY KEY,
    snapshot TEXT NOT NULL,
    summary TEXT NOT NULL,
    saved_at INTEGER NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_briefings_saved_at
    ON briefings (saved_at DESC, slot DESC);

CREATE TABLE IF NOT EXISTS release_history (
    pr INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    body TEXT NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS idx_release_history_at
    ON release_history (at DESC, pr DESC);

PRAGMA user_version = 16;
