-- Structured Generative UI explainer (`coord.question_explainer.v1`) rendered on Owner Board Questions.
-- Empty string means no explainer attached (legacy prose / comparison rendering applies).
ALTER TABLE owner_questions ADD COLUMN explainer_json TEXT NOT NULL DEFAULT ''
    CHECK (explainer_json = '' OR (json_valid(explainer_json) AND json_type(explainer_json) = 'object'));

PRAGMA user_version = 22;
