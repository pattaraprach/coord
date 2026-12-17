-- Owner questions carry the decision the owner board renders: context, kind, choices and the
-- asker's recommendation. Existing rows keep working: they become choice-less `q` questions.
-- `choices_json` holds a JSON array of `{key, label, detail?, benefit?, cost?}` objects.
ALTER TABLE owner_questions ADD COLUMN body TEXT NOT NULL DEFAULT '';
ALTER TABLE owner_questions ADD COLUMN kind TEXT NOT NULL DEFAULT 'q' CHECK (kind IN ('q', 'later'));
ALTER TABLE owner_questions ADD COLUMN choices_json TEXT NOT NULL DEFAULT '[]'
    CHECK (json_valid(choices_json) AND json_type(choices_json) = 'array');
ALTER TABLE owner_questions ADD COLUMN rec TEXT NOT NULL DEFAULT '';
ALTER TABLE owner_questions ADD COLUMN why TEXT NOT NULL DEFAULT '';
