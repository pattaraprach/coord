-- Zero-prose coordinator rolling intent, handoff state machine, and ordered profile failover ring.
-- Single writer: crates/intake/src/execution/handoff_store.rs.

CREATE TABLE coordinator_checkpoint (
    project         TEXT PRIMARY KEY CHECK (length(trim(project)) > 0),
    focus_now       TEXT NOT NULL DEFAULT '' CHECK (length(focus_now) <= 200),
    watching_for    TEXT NOT NULL DEFAULT '' CHECK (length(watching_for) <= 200),
    standing_orders TEXT NOT NULL DEFAULT '' CHECK (length(standing_orders) <= 300),
    next_action     TEXT NOT NULL DEFAULT '' CHECK (length(next_action) <= 200),
    updated_by      TEXT NOT NULL DEFAULT '',
    updated_at      INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0)
) STRICT;

CREATE TABLE coordinator_handoffs (
    id                    INTEGER PRIMARY KEY AUTOINCREMENT,
    project               TEXT NOT NULL CHECK (length(trim(project)) > 0),
    generation            INTEGER NOT NULL DEFAULT 0 CHECK (generation >= 0),
    operation_id          TEXT NOT NULL UNIQUE CHECK (length(trim(operation_id)) > 0),
    from_session          TEXT NOT NULL DEFAULT '',
    to_session            TEXT NOT NULL DEFAULT '',
    to_runtime_id         TEXT NOT NULL DEFAULT '',
    from_profile          TEXT NOT NULL DEFAULT '',
    to_profile            TEXT NOT NULL DEFAULT '',
    trigger               TEXT NOT NULL DEFAULT 'owner' CHECK (
        trigger IN ('owner', 'quota_limit', 'error', 'age_hygiene')
    ),
    phase                 TEXT NOT NULL DEFAULT 'active' CHECK (
        phase IN (
            'queued',
            'spawning',
            'booting',
            'awaiting_accept',
            'flipping',
            'active',
            'failed'
        )
    ),
    auto_enabled          INTEGER NOT NULL DEFAULT 1 CHECK (auto_enabled IN (0, 1)),
    hygiene_interval_secs INTEGER NOT NULL DEFAULT 86400 CHECK (
        hygiene_interval_secs >= 1800 AND hygiene_interval_secs <= 86400
    ),
    force_immediate       INTEGER NOT NULL DEFAULT 0 CHECK (force_immediate IN (0, 1)),
    lease_owner           TEXT NOT NULL DEFAULT '',
    lease_until           INTEGER NOT NULL DEFAULT 0 CHECK (lease_until >= 0),
    attempt               INTEGER NOT NULL DEFAULT 1 CHECK (attempt >= 0),
    problem               TEXT NOT NULL DEFAULT '',
    created_at            INTEGER NOT NULL DEFAULT 0 CHECK (created_at >= 0),
    updated_at            INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0)
) STRICT;

CREATE INDEX idx_coordinator_handoffs_project_id
    ON coordinator_handoffs (project, id DESC);

CREATE INDEX idx_coordinator_handoffs_project_phase_updated
    ON coordinator_handoffs (project, phase, updated_at DESC);

CREATE UNIQUE INDEX idx_coordinator_handoffs_inflight
    ON coordinator_handoffs (project)
    WHERE phase IN ('queued', 'spawning', 'booting', 'awaiting_accept', 'flipping');

CREATE TABLE coordinator_profiles (
    id             TEXT PRIMARY KEY CHECK (
        length(trim(id)) > 0 AND length(id) <= 48
    ),
    label          TEXT NOT NULL CHECK (length(trim(label)) > 0 AND length(label) <= 80),
    provider       TEXT NOT NULL CHECK (length(trim(provider)) > 0),
    model          TEXT NOT NULL DEFAULT '',
    thinking       TEXT NOT NULL DEFAULT '',
    mode_id        TEXT NOT NULL DEFAULT 'bypassPermissions',
    priority       INTEGER NOT NULL CHECK (priority >= 1),
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    cooldown_until INTEGER NOT NULL DEFAULT 0 CHECK (cooldown_until >= 0),
    last_error     TEXT NOT NULL DEFAULT '' CHECK (length(last_error) <= 240),
    updated_at     INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0)
) STRICT;

CREATE INDEX idx_coordinator_profiles_ring
    ON coordinator_profiles (enabled, priority ASC);

INSERT OR IGNORE INTO coordinator_profiles
    (id, label, provider, model, thinking, mode_id, priority, enabled, cooldown_until, last_error, updated_at)
VALUES
    ('claude-m', 'Claude Max (M)', 'claude', 'claude-opus-4-6', 'high', 'bypassPermissions', 1, 1, 0, '', 0),
    ('claude-p', 'Claude Pro (P)', 'claude', 'claude-opus-4-6', 'high', 'bypassPermissions', 2, 1, 0, '', 0),
    ('claude',   'Claude Fallback', 'claude', 'claude-opus-4-6', 'high', 'bypassPermissions', 3, 1, 0, '', 0);

PRAGMA user_version = 25;
