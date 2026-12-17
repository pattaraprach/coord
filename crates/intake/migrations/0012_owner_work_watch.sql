-- Single-DB structured owner-work links, owner questions, pending worker launches,
-- and tracker task notes (eliminating Markdown/TSV prose checks and migrating legacy SQLite state).
CREATE TABLE owner_work_links (
    task_id TEXT NOT NULL,
    source_ref TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    linked_at INTEGER NOT NULL,
    PRIMARY KEY (task_id, source_ref)
) STRICT;

CREATE INDEX idx_owner_work_links_task ON owner_work_links (task_id);

CREATE TABLE owner_questions (
    ref TEXT PRIMARY KEY,
    task_id TEXT NOT NULL DEFAULT '',
    prs TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open', 'answered', 'closed')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_owner_questions_status ON owner_questions (status);

CREATE TABLE pending_launches (
    worker_label TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    brief_path TEXT NOT NULL DEFAULT '',
    queued_at INTEGER NOT NULL,
    deadline_secs INTEGER NOT NULL CHECK (deadline_secs > 0),
    started_at INTEGER,
    host TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN ('queued', 'started', 'cancelled')),
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_pending_launches_task ON pending_launches (task_id);
CREATE INDEX idx_pending_launches_status ON pending_launches (status);

CREATE TABLE tracker_task_notes (
    project TEXT NOT NULL,
    task_id TEXT NOT NULL,
    at TEXT NOT NULL,
    text TEXT NOT NULL,
    PRIMARY KEY (project, task_id, at, text)
) STRICT;

CREATE INDEX idx_tracker_task_notes_task ON tracker_task_notes (project, task_id, at DESC);

PRAGMA user_version = 12;
