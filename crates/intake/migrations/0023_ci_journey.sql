-- CI Journey budget readings and structured journal entries.
-- Single writer: crates/intake/src/execution/ci_journey.rs.
CREATE TABLE ci_budget_readings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project TEXT NOT NULL CHECK (project != ''),
    ended_at TEXT NOT NULL CHECK (ended_at != ''),
    runner_min INTEGER NOT NULL CHECK (runner_min >= 0),
    merged_prs INTEGER NOT NULL CHECK (merged_prs >= 0),
    min_per_merged INTEGER,
    cancel_pct REAL NOT NULL CHECK (cancel_pct >= 0.0 AND cancel_pct <= 100.0),
    backend_queue_p90 REAL NOT NULL CHECK (backend_queue_p90 >= 0.0),
    status TEXT NOT NULL DEFAULT 'OK' CHECK (status IN ('OK', 'RED')),
    source TEXT NOT NULL DEFAULT 'cli',
    recorded_at INTEGER NOT NULL,
    UNIQUE(project, ended_at)
) STRICT;

CREATE INDEX idx_ci_budget_readings_project_end
    ON ci_budget_readings (project, ended_at);

CREATE TABLE ci_journey_entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project TEXT NOT NULL CHECK (project != ''),
    entry_date TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL CHECK (title != ''),
    body TEXT NOT NULL CHECK (body != ''),
    category TEXT NOT NULL DEFAULT 'note' CHECK (category IN ('record', 'benchmark', 'change', 'decision', 'incident', 'note')),
    prs TEXT NOT NULL DEFAULT '',
    task_id TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT 'main',
    dedup_key TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_ci_journey_entries_project_id
    ON ci_journey_entries (project, id);

PRAGMA user_version = 23;
