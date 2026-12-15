CREATE TABLE suggestions (
    source TEXT NOT NULL,
    topic TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    body TEXT NOT NULL CHECK(json_valid(body)),
    PRIMARY KEY (source, topic, revision)
);

PRAGMA user_version = 5;
