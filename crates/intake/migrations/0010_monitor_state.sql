CREATE TABLE tracker_tasks (
    project TEXT NOT NULL,
    id TEXT NOT NULL,
    title TEXT NOT NULL,
    lane TEXT NOT NULL DEFAULT '',
    who TEXT NOT NULL DEFAULT '',
    next TEXT NOT NULL DEFAULT '',
    waits TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL,
    eta TEXT NOT NULL DEFAULT '',
    created TEXT NOT NULL DEFAULT '',
    touched TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (project, id)
) STRICT;

CREATE TABLE tracker_prs (
    project TEXT NOT NULL,
    n INTEGER NOT NULL CHECK (n > 0),
    task TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL,
    draft INTEGER NOT NULL DEFAULT 0 CHECK (draft IN (0, 1)),
    merge_state TEXT NOT NULL DEFAULT '',
    checks TEXT NOT NULL DEFAULT '',
    branch TEXT NOT NULL DEFAULT '',
    base TEXT NOT NULL DEFAULT '',
    pushed TEXT NOT NULL DEFAULT '',
    merged_sha TEXT NOT NULL DEFAULT '',
    merged_at TEXT NOT NULL DEFAULT '',
    live TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (project, n)
) STRICT;

CREATE INDEX idx_tracker_prs_project_task ON tracker_prs(project, task);
CREATE INDEX idx_tracker_tasks_project_state ON tracker_tasks(project, state);

CREATE TABLE status_clocks (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    observed INTEGER NOT NULL,
    body TEXT NOT NULL CHECK (json_valid(body))
) STRICT;

CREATE TABLE check_digest (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version TEXT NOT NULL,
    target TEXT NOT NULL,
    observed INTEGER NOT NULL,
    body TEXT NOT NULL CHECK (json_valid(body)),
    seen INTEGER,
    attempted INTEGER,
    delivery TEXT NOT NULL CHECK (delivery IN ('pending', 'uncertain', 'sent', 'clear'))
) STRICT;

CREATE TABLE check_receipt (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    target TEXT NOT NULL,
    body TEXT NOT NULL CHECK (json_valid(body))
) STRICT;

CREATE TABLE check_followup (
    id TEXT PRIMARY KEY,
    original TEXT NOT NULL,
    acknowledged INTEGER,
    first_seen INTEGER NOT NULL
) STRICT;

CREATE TABLE topic_reports (
    digest TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    topic TEXT NOT NULL,
    revision INTEGER NOT NULL,
    actor TEXT NOT NULL,
    reference TEXT NOT NULL,
    summary TEXT NOT NULL,
    at INTEGER NOT NULL
) STRICT;

PRAGMA user_version = 10;
