-- Curated Research, Audits & Architecture Plans registry with GenUI visual payloads.
-- Single writer: crates/intake/src/execution/studies.rs.

CREATE TABLE studies (
    id TEXT PRIMARY KEY CHECK (
        id GLOB 'AUD-[0-9][0-9][0-9]*'
        OR id GLOB 'PLN-[0-9][0-9][0-9]*'
        OR id GLOB 'RES-[0-9][0-9][0-9]*'
    ),
    project TEXT NOT NULL CHECK (project != ''),
    kind TEXT NOT NULL CHECK (kind IN ('audit', 'plan', 'research')),
    domain TEXT NOT NULL CHECK (domain IN (
        'ci', 'architecture', 'tooling', 'database',
        'security', 'performance', 'product', 'ux'
    )),
    status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN (
        'queued', 'in_progress', 'ready_for_review',
        'accepted', 'in_execution', 'completed',
        'superseded', 'archived'
    )),
    title TEXT NOT NULL CHECK (length(trim(title)) > 0 AND length(title) <= 160),
    executive_summary TEXT NOT NULL DEFAULT '' CHECK (length(executive_summary) <= 280),
    recommendation TEXT NOT NULL DEFAULT '' CHECK (length(recommendation) <= 220),
    owner_request TEXT NOT NULL DEFAULT '',
    assigned_worker TEXT NOT NULL DEFAULT '',
    reviewer TEXT NOT NULL DEFAULT '',
    artifact_path TEXT NOT NULL DEFAULT '',
    artifact_file_id TEXT NOT NULL DEFAULT '',
    visual_json TEXT NOT NULL DEFAULT '' CHECK (
        visual_json = ''
        OR (json_valid(visual_json) AND json_type(visual_json) = 'object')
    ),
    html_digest TEXT NOT NULL DEFAULT '',
    superseded_by TEXT NOT NULL DEFAULT '',
    linked_tasks_json TEXT NOT NULL DEFAULT '[]' CHECK (
        json_valid(linked_tasks_json) AND json_type(linked_tasks_json) = 'array'
    ),
    linked_prs_json TEXT NOT NULL DEFAULT '[]' CHECK (
        json_valid(linked_prs_json) AND json_type(linked_prs_json) = 'array'
    ),
    linked_issues_json TEXT NOT NULL DEFAULT '[]' CHECK (
        json_valid(linked_issues_json) AND json_type(linked_issues_json) = 'array'
    ),
    linked_adrs_json TEXT NOT NULL DEFAULT '[]' CHECK (
        json_valid(linked_adrs_json) AND json_type(linked_adrs_json) = 'array'
    ),
    linked_questions_json TEXT NOT NULL DEFAULT '[]' CHECK (
        json_valid(linked_questions_json) AND json_type(linked_questions_json) = 'array'
    ),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    reviewed_at INTEGER
) STRICT;

CREATE TABLE study_findings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    study_id TEXT NOT NULL REFERENCES studies(id) ON DELETE CASCADE,
    code TEXT NOT NULL CHECK (length(trim(code)) > 0),
    severity TEXT NOT NULL CHECK (severity IN ('critical', 'high', 'medium', 'low', 'info')),
    title TEXT NOT NULL CHECK (length(trim(title)) > 0 AND length(title) <= 140),
    evidence TEXT NOT NULL DEFAULT '' CHECK (length(evidence) <= 320),
    proposed_fix TEXT NOT NULL DEFAULT '' CHECK (length(proposed_fix) <= 320),
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'accepted', 'tasked', 'fixed', 'wontfix')),
    linked_task_id TEXT NOT NULL DEFAULT '',
    linked_pr INTEGER,
    linked_question_ref TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL,
    UNIQUE(study_id, code)
) STRICT;

CREATE INDEX idx_studies_project_status
    ON studies (project, status, updated_at DESC);

CREATE INDEX idx_studies_project_kind_domain
    ON studies (project, kind, domain, updated_at DESC);

CREATE INDEX idx_study_findings_study
    ON study_findings (study_id, severity, status);

CREATE INDEX idx_study_findings_task
    ON study_findings (linked_task_id) WHERE linked_task_id != '';

PRAGMA user_version = 24;
