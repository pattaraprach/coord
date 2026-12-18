-- Scheduled Owner Summary Page editions (06:00, 12:00, 21:00 Asia/Bangkok).
-- Single writer: crates/intake/src/execution/owner_summary.rs.
CREATE TABLE IF NOT EXISTS owner_summaries (
    edition_id   TEXT PRIMARY KEY,
    project      TEXT NOT NULL,
    date         TEXT NOT NULL,
    slot         TEXT NOT NULL CHECK (slot IN ('06:00', '12:00', '21:00')),
    status       TEXT NOT NULL DEFAULT 'published' CHECK (status IN ('published', 'missed')),
    shipped      INTEGER NOT NULL DEFAULT 0,
    takeaway     TEXT NOT NULL DEFAULT '',
    search_text  TEXT NOT NULL DEFAULT '',
    body         TEXT NOT NULL,
    published_at INTEGER NOT NULL,
    read_at      INTEGER,
    UNIQUE(project, date, slot)
);
CREATE INDEX IF NOT EXISTS idx_owner_summaries_proj_date ON owner_summaries(project, date DESC, slot ASC);
CREATE INDEX IF NOT EXISTS idx_owner_summaries_proj_pub ON owner_summaries(project, published_at DESC);

PRAGMA user_version = 21;
