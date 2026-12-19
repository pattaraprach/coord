-- Multi-coordinator registry, per-coordinator ledger relay cursors, and
-- study/question coordinator attribution.

CREATE TABLE coordinators (
    project        TEXT NOT NULL CHECK (length(trim(project)) > 0),
    name           TEXT NOT NULL CHECK (length(trim(name)) > 0 AND name = lower(trim(name))),
    role           TEXT NOT NULL CHECK (role IN ('primary', 'secondary')),
    host_server_id TEXT NOT NULL DEFAULT '',
    session_id     TEXT NOT NULL CHECK (length(trim(session_id)) > 0),
    active         INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    updated_at     INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0),
    PRIMARY KEY (project, name)
) STRICT;

CREATE TABLE ledger_relay_cursors (
    project           TEXT NOT NULL CHECK (length(trim(project)) > 0),
    coordinator_name  TEXT NOT NULL CHECK (length(trim(coordinator_name)) > 0 AND coordinator_name = lower(trim(coordinator_name))),
    last_ledger_id    INTEGER NOT NULL DEFAULT 0 CHECK (last_ledger_id >= 0),
    last_sent_at      INTEGER NOT NULL DEFAULT 0 CHECK (last_sent_at >= 0),
    last_attempt_at   INTEGER NOT NULL DEFAULT 0 CHECK (last_attempt_at >= 0),
    last_error        TEXT NOT NULL DEFAULT '' CHECK (length(last_error) <= 300),
    sent_count        INTEGER NOT NULL DEFAULT 0 CHECK (sent_count >= 0),
    consecutive_fails INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_fails >= 0),
    updated_at        INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0),
    PRIMARY KEY (project, coordinator_name)
) STRICT;

INSERT OR IGNORE INTO ledger_relay_cursors (
    project,
    coordinator_name,
    last_ledger_id,
    last_sent_at,
    last_attempt_at,
    last_error,
    sent_count,
    consecutive_fails,
    updated_at
)
SELECT
    project,
    'main',
    last_ledger_id,
    last_sent_at,
    last_attempt_at,
    last_error,
    sent_count,
    consecutive_fails,
    updated_at
FROM ledger_relay_state;

ALTER TABLE studies ADD COLUMN owner_coordinator TEXT;
ALTER TABLE studies ADD COLUMN owner_coordinator_session TEXT;
ALTER TABLE owner_questions ADD COLUMN owner_coordinator TEXT;
ALTER TABLE owner_questions ADD COLUMN owner_coordinator_session TEXT;

PRAGMA user_version = 28;
