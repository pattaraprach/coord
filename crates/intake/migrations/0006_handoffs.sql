CREATE TABLE coordinator_terms (
    generation INTEGER PRIMARY KEY CHECK (generation > 0),
    session TEXT NOT NULL,
    nominated INTEGER NOT NULL,
    activated INTEGER,
    rotate_after INTEGER NOT NULL CHECK (rotate_after > 0),
    expires_after INTEGER NOT NULL CHECK (expires_after > rotate_after),
    reason TEXT
) STRICT;

CREATE TABLE coordinator_notes (
    id TEXT PRIMARY KEY,
    generation INTEGER NOT NULL REFERENCES coordinator_terms(generation),
    recorded INTEGER NOT NULL,
    kind TEXT NOT NULL,
    body TEXT NOT NULL
) STRICT;

CREATE TABLE tracker_view (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    observed INTEGER NOT NULL,
    healthy INTEGER NOT NULL CHECK (healthy IN (0, 1)),
    last_good INTEGER,
    tasks TEXT
) STRICT;

PRAGMA user_version = 6;
