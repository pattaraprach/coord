CREATE TABLE independent_work (
  item TEXT PRIMARY KEY REFERENCES work_items(id)
) STRICT;
CREATE TABLE dispatch_hosts (
  host TEXT PRIMARY KEY,
  observed_at INTEGER NOT NULL CHECK(observed_at >= 0),
  slots INTEGER NOT NULL CHECK(slots BETWEEN 0 AND 1024),
  free_mb INTEGER NOT NULL CHECK(free_mb >= 0),
  cpu_idle INTEGER NOT NULL CHECK(cpu_idle BETWEEN 0 AND 100)
) STRICT;
CREATE TABLE dispatch_queue (
  id TEXT PRIMARY KEY REFERENCES work_items(id),
  queued_at INTEGER NOT NULL,
  allowed_host TEXT,
  memory_mb INTEGER NOT NULL CHECK(memory_mb BETWEEN 1 AND 1073741824),
  cpu INTEGER NOT NULL CHECK(cpu BETWEEN 1 AND 90)
) STRICT;
CREATE TABLE dispatch_attempts (
  attempt INTEGER PRIMARY KEY,
  id TEXT NOT NULL REFERENCES dispatch_queue(id),
  generation INTEGER NOT NULL CHECK(generation > 0),
  host TEXT NOT NULL REFERENCES dispatch_hosts(host),
  worker TEXT NOT NULL,
  action TEXT NOT NULL UNIQUE,
  state TEXT NOT NULL CHECK(state IN ('claimed','running','result','absent','held')),
  deadline INTEGER NOT NULL,
  text TEXT,
  sha256 TEXT,
  environment TEXT,
  UNIQUE(id,generation),
  CHECK((state='result')=(sha256 IS NOT NULL AND environment IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX reserved_worker ON dispatch_attempts(worker) WHERE state IN ('claimed','running','held');
CREATE UNIQUE INDEX reserved_item ON dispatch_attempts(id) WHERE state!='absent';
CREATE TABLE dispatch_actions (
  action TEXT PRIMARY KEY,
  recorded_at INTEGER NOT NULL,
  body TEXT NOT NULL,
  reply TEXT NOT NULL
) STRICT;
CREATE TABLE dispatch_control (
  singleton INTEGER PRIMARY KEY CHECK(singleton=1),
  paused INTEGER NOT NULL CHECK(paused IN (0,1)),
  clock INTEGER NOT NULL
) STRICT;
INSERT INTO dispatch_control(singleton,paused,clock) VALUES(1,0,0);
CREATE INDEX milestone_history ON dispatch_actions(json_extract(body,'$.attempt'))
  WHERE json_extract(body,'$.kind')='progress';
PRAGMA user_version=7;

ALTER TABLE coordinator_terms ADD COLUMN retired INTEGER NOT NULL DEFAULT 0 CHECK(retired IN (0,1));
