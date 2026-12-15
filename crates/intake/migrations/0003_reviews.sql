CREATE TABLE artifacts (
    sha256 TEXT NOT NULL PRIMARY KEY CHECK (length(sha256)=64),
    environment TEXT NOT NULL,
    deliverable TEXT NOT NULL,
    criteria_json TEXT NOT NULL
);

CREATE TABLE accepted_results (
    request INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    deliverable TEXT NOT NULL,
    sha256 TEXT NOT NULL REFERENCES artifacts(sha256),
    PRIMARY KEY (request,revision,deliverable)
);

CREATE TABLE waivers (
    request INTEGER NOT NULL,
    revision INTEGER NOT NULL,
    deliverable TEXT NOT NULL,
    reason TEXT NOT NULL,
    withdrawn INTEGER NOT NULL DEFAULT 0 CHECK (withdrawn IN (0,1)),
    PRIMARY KEY (request,revision,deliverable)
);

CREATE TABLE cancellations (
    request INTEGER PRIMARY KEY REFERENCES requests(id),
    revision INTEGER NOT NULL,
    reason TEXT NOT NULL
);

PRAGMA user_version = 3;
