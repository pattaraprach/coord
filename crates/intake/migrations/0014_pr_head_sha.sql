ALTER TABLE tracker_prs ADD COLUMN head_sha TEXT NOT NULL DEFAULT '';

PRAGMA user_version = 14;
