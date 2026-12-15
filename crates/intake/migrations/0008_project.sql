CREATE TABLE project_binding (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    binding TEXT NOT NULL CHECK (json_valid(binding))
) STRICT;

PRAGMA user_version = 8;
