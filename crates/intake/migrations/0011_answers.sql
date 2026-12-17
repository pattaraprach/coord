-- Single-DB owner answer batches, items, event history, and source receipts (replaces .answers.sqlite).
CREATE TABLE answer_batches (
    id TEXT PRIMARY KEY,
    digest TEXT NOT NULL,
    target TEXT NOT NULL,
    state TEXT NOT NULL,
    created INTEGER NOT NULL
) STRICT;

CREATE TABLE answer_items (
    batch TEXT NOT NULL REFERENCES answer_batches(id),
    ref TEXT NOT NULL,
    revision TEXT NOT NULL,
    question TEXT NOT NULL,
    choice TEXT NOT NULL,
    note TEXT NOT NULL,
    stage TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (batch, ref)
) STRICT;

CREATE UNIQUE INDEX answer_items_once
    ON answer_items (ref, revision)
    WHERE stage <> 'conflict';

CREATE TABLE answer_events (
    id INTEGER PRIMARY KEY,
    batch TEXT NOT NULL,
    ref TEXT NOT NULL,
    stage TEXT NOT NULL,
    at INTEGER NOT NULL,
    detail TEXT NOT NULL,
    FOREIGN KEY (batch, ref) REFERENCES answer_items(batch, ref)
) STRICT;

CREATE INDEX answer_events_by_item ON answer_events (batch, ref);

CREATE TABLE answer_review_outcomes (
    batch TEXT NOT NULL,
    ref TEXT NOT NULL,
    revision TEXT NOT NULL,
    evidence TEXT NOT NULL,
    PRIMARY KEY (batch, ref),
    FOREIGN KEY (batch, ref) REFERENCES answer_items(batch, ref)
) STRICT;

CREATE TABLE answer_source_decisions (
    ref TEXT PRIMARY KEY,
    observed INTEGER NOT NULL
) STRICT;

CREATE TABLE answer_source_reopened (
    ref TEXT PRIMARY KEY,
    observed INTEGER NOT NULL
) STRICT;

PRAGMA user_version = 11;
