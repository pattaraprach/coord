CREATE TABLE IF NOT EXISTS staff_copy (
    project TEXT NOT NULL,
    task_id TEXT NOT NULL,
    source_hash TEXT NOT NULL,
    staff_title TEXT NOT NULL,
    staff_update TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (project, task_id)
) STRICT;

PRAGMA user_version = 15;
