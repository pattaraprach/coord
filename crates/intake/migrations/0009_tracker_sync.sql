CREATE TABLE tracker_sync_state (
    project TEXT PRIMARY KEY,
    last_success_at INTEGER,
    last_attempt_at INTEGER NOT NULL CHECK (last_attempt_at > 0),
    last_status TEXT NOT NULL CHECK (last_status IN ('ok', 'failed')),
    last_error TEXT NOT NULL DEFAULT '',
    open_pr_count INTEGER NOT NULL DEFAULT 0 CHECK (open_pr_count >= 0),
    updated_at INTEGER NOT NULL CHECK (updated_at > 0)
) STRICT;

PRAGMA user_version = 9;
