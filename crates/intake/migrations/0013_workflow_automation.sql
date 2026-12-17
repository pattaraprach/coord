-- Structured workflow automation tables eliminating Main coordinator routine token burn:
-- 1. stack_slots: deterministic per-host dev-stack FIFO with bug-first priority (Main 1c).
-- 2. playbook_runs: live Paseo rsh-pr playbook run/step/gate/provider state across hosts (Main 2).
-- 3. launch_retry_specs: retry metadata for pending_launches so Coord retries launch-worker itself (Main 1e).
CREATE TABLE stack_slots (
    host TEXT NOT NULL,
    worker TEXT NOT NULL,
    task_id TEXT NOT NULL DEFAULT '',
    priority TEXT NOT NULL CHECK (priority IN ('bug', 'normal')),
    status TEXT NOT NULL CHECK (status IN ('held', 'queued', 'released')),
    requested_at INTEGER NOT NULL,
    granted_at INTEGER,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (host, worker)
) STRICT;

CREATE INDEX idx_stack_slots_host_status ON stack_slots (host, status, priority, requested_at);

CREATE TABLE playbook_runs (
    run_id TEXT PRIMARY KEY,
    host TEXT NOT NULL,
    playbook TEXT NOT NULL,
    worker TEXT NOT NULL DEFAULT '',
    task_id TEXT NOT NULL DEFAULT '',
    pr_number INTEGER,
    status TEXT NOT NULL,
    current_step TEXT NOT NULL DEFAULT '',
    head_sha TEXT NOT NULL DEFAULT '',
    provider TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL DEFAULT '',
    waiting_question TEXT NOT NULL DEFAULT '',
    failure_class TEXT NOT NULL DEFAULT '',
    evidence_path TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_playbook_runs_status ON playbook_runs (status, host);
CREATE INDEX idx_playbook_runs_pr ON playbook_runs (pr_number);

CREATE TABLE launch_retry_specs (
    worker_label TEXT PRIMARY KEY REFERENCES pending_launches(worker_label) ON DELETE CASCADE,
    title TEXT NOT NULL,
    class_name TEXT NOT NULL DEFAULT 'claude',
    account TEXT NOT NULL DEFAULT 'claude-m',
    thinking TEXT NOT NULL DEFAULT 'high',
    preferred_host TEXT NOT NULL DEFAULT '',
    attempts INTEGER NOT NULL DEFAULT 0,
    last_attempt_at INTEGER,
    last_error TEXT NOT NULL DEFAULT ''
) STRICT;

PRAGMA user_version = 13;
