-- Native SQLite PR CI/merge-state watches evaluated on synced tracker_prs rows.
-- Replaces manual gh pr view polling loops and throwaway sleep-enqueue scripts.
CREATE TABLE pr_watches (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    project            TEXT NOT NULL CHECK (length(trim(project)) > 0),
    pr                 INTEGER NOT NULL CHECK (pr > 0),
    expected_head_sha  TEXT NOT NULL DEFAULT '',
    on_green           TEXT NOT NULL DEFAULT 'notify' CHECK (on_green IN ('notify', 'enqueue')),
    require_clean      INTEGER NOT NULL DEFAULT 0 CHECK (require_clean IN (0, 1)),
    note               TEXT NOT NULL DEFAULT '' CHECK (length(note) <= 240),
    status             TEXT NOT NULL DEFAULT 'watching' CHECK (
        status IN ('watching', 'triggered', 'enqueued', 'failed', 'head_moved', 'closed', 'cancelled')
    ),
    last_checks        TEXT NOT NULL DEFAULT '',
    last_merge_state   TEXT NOT NULL DEFAULT '',
    last_head_sha      TEXT NOT NULL DEFAULT '',
    outcome_message    TEXT NOT NULL DEFAULT '' CHECK (length(outcome_message) <= 300),
    notified_at        INTEGER NOT NULL DEFAULT 0 CHECK (notified_at >= 0),
    created_at         INTEGER NOT NULL DEFAULT 0 CHECK (created_at >= 0),
    updated_at         INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0)
) STRICT;

CREATE UNIQUE INDEX idx_pr_watches_active_pr
    ON pr_watches (project, pr)
    WHERE status = 'watching';

CREATE INDEX idx_pr_watches_project_status
    ON pr_watches (project, status, id DESC);

PRAGMA user_version = 27;
