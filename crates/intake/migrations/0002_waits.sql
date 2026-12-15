CREATE TABLE work_items (
    id TEXT PRIMARY KEY NOT NULL,
    request INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    deliverable TEXT NOT NULL,
    subject TEXT NOT NULL,
    repo TEXT NOT NULL,
    note TEXT NOT NULL,
    check_at INTEGER NOT NULL CHECK (check_at > 0),
    released INTEGER NOT NULL DEFAULT 0 CHECK (released IN (0,1)),
    UNIQUE (request, revision, deliverable, subject)
);

CREATE TABLE prerequisites (
    item TEXT NOT NULL REFERENCES work_items(id),
    pr INTEGER NOT NULL CHECK (pr > 0),
    PRIMARY KEY (item, pr)
);

CREATE TABLE pr_observations (
    repo TEXT NOT NULL,
    pr INTEGER NOT NULL CHECK (pr > 0),
    seq INTEGER NOT NULL CHECK (seq > 0),
    state TEXT NOT NULL CHECK (state IN ('open','closed','merged')),
    PRIMARY KEY (repo, pr, seq)
);

CREATE TABLE approvals (
    item TEXT NOT NULL,
    revision INTEGER NOT NULL,
    subject TEXT NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK (revoked IN (0,1)),
    PRIMARY KEY (item, revision, subject)
);

PRAGMA user_version = 2;
