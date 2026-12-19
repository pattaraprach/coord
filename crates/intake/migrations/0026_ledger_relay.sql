-- Native SQLite ledger_entries -> Main coordinator push relay state.
-- Tracks the last delivered ledger_entries.id cursor, delivery counters, and retry backoff per project.
CREATE TABLE ledger_relay_state (
    project           TEXT PRIMARY KEY CHECK (length(trim(project)) > 0),
    last_ledger_id    INTEGER NOT NULL DEFAULT 0 CHECK (last_ledger_id >= 0),
    last_sent_at      INTEGER NOT NULL DEFAULT 0 CHECK (last_sent_at >= 0),
    last_attempt_at   INTEGER NOT NULL DEFAULT 0 CHECK (last_attempt_at >= 0),
    last_error        TEXT NOT NULL DEFAULT '' CHECK (length(last_error) <= 300),
    sent_count        INTEGER NOT NULL DEFAULT 0 CHECK (sent_count >= 0),
    consecutive_fails INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_fails >= 0),
    updated_at        INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0)
) STRICT;

PRAGMA user_version = 26;
