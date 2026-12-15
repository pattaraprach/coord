-- Messaging owns source cursors, immutable inbound events, receipts and identity conflicts.
CREATE TABLE sources (
    name TEXT PRIMARY KEY,
    last_position INTEGER NOT NULL DEFAULT 0 CHECK (last_position >= 0),
    contiguous_position INTEGER NOT NULL DEFAULT 0 CHECK (contiguous_position BETWEEN 0 AND last_position)
);

CREATE TABLE receipts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL REFERENCES sources(name),
    event_id TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 1),
    text TEXT NOT NULL,
    UNIQUE (source, event_id),
    UNIQUE (source, position),
    FOREIGN KEY (id) REFERENCES intake_state(receipt_id) DEFERRABLE INITIALLY DEFERRED
);

CREATE TRIGGER start_empty BEFORE INSERT ON sources
WHEN NEW.contiguous_position != 0 OR NEW.last_position != 0
BEGIN
    SELECT RAISE(ABORT, 'a new source must start empty');
END;

CREATE TRIGGER protect_cursor BEFORE UPDATE ON sources
WHEN NEW.contiguous_position < OLD.contiguous_position
  OR NEW.last_position < OLD.last_position
  OR NEW.last_position != (SELECT max(position) FROM receipts WHERE source = NEW.name)
  OR NEW.contiguous_position - OLD.contiguous_position != (
    SELECT count(*) FROM receipts WHERE source = NEW.name
    AND position > OLD.contiguous_position AND position <= NEW.contiguous_position
  )
BEGIN
    SELECT RAISE(ABORT, 'source cursor skips a missing receipt or regresses');
END;

CREATE TRIGGER immutable_event BEFORE UPDATE ON receipts
BEGIN
    SELECT RAISE(ABORT, 'immutable receipt');
END;

CREATE TABLE source_conflicts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL,
    event_id TEXT NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 1),
    text TEXT NOT NULL,
    existing_receipt INTEGER NOT NULL REFERENCES receipts(id),
    reason TEXT NOT NULL,
    UNIQUE (source, event_id, position, text, reason)
);

-- Requests owns intake state, dispositions, requests, revisions, deliverables, changes and resolution conflicts.
CREATE TABLE intake_state (
    receipt_id INTEGER PRIMARY KEY REFERENCES receipts(id),
    version INTEGER NOT NULL DEFAULT 0 CHECK (version >= 0)
);

CREATE TABLE requests (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    current_revision INTEGER NOT NULL CHECK (current_revision >= 1),
    created_receipt INTEGER NOT NULL REFERENCES receipts(id)
);

CREATE TABLE revisions (
    request_id INTEGER NOT NULL REFERENCES requests(id),
    revision INTEGER NOT NULL CHECK (revision >= 1),
    title TEXT NOT NULL,
    receipt_id INTEGER NOT NULL REFERENCES receipts(id),
    base_revision INTEGER,
    PRIMARY KEY (request_id, revision)
);

CREATE TABLE deliverables (
    request_id INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    position INTEGER NOT NULL CHECK (position >= 1),
    name TEXT NOT NULL,
    criteria_json TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (request_id, revision, position),
    UNIQUE (request_id, revision, name),
    FOREIGN KEY (request_id, revision) REFERENCES revisions(request_id, revision)
);

CREATE TABLE dispositions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    receipt_id INTEGER NOT NULL REFERENCES receipts(id),
    change_id TEXT NOT NULL,
    actor TEXT NOT NULL,
    seq INTEGER NOT NULL CHECK (seq >= 1),
    kind TEXT NOT NULL CHECK (kind IN ('new', 'amend', 'pending', 'no_work')),
    passage TEXT NOT NULL,
    start_byte INTEGER NOT NULL CHECK (start_byte >= 0),
    end_byte INTEGER NOT NULL CHECK (end_byte > start_byte),
    request_id INTEGER REFERENCES requests(id),
    revision INTEGER,
    title TEXT,
    deliverables_json TEXT,
    criteria_json TEXT,
    reason TEXT,
    UNIQUE (receipt_id, change_id, seq)
);

CREATE TABLE changes (
    change_id TEXT PRIMARY KEY,
    actor TEXT NOT NULL,
    input_json TEXT NOT NULL,
    outcome_json TEXT NOT NULL,
    receipt_id INTEGER NOT NULL REFERENCES receipts(id)
);

CREATE TABLE resolution_conflicts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    receipt_id INTEGER NOT NULL REFERENCES receipts(id),
    change_id TEXT NOT NULL,
    actor TEXT NOT NULL,
    reason TEXT NOT NULL,
    detail_json TEXT NOT NULL,
    UNIQUE (receipt_id, change_id, reason)
);
