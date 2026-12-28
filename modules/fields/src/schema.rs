pub const MIGRATIONS: &[&str] = &[r#"
-- Rolling back: the previous version does not know these tables and leaves them alone, so what was
-- filled in shows again after the next upgrade. An issue or a project deleted meanwhile takes its
-- rows along, by the foreign keys.

-- A field a project's administrator defined. `key` names it in the query language (`cf.<key>`) and
-- where values are sent, so saved filters contain it: it never changes, and neither does `type`
-- (text, number, date or select; `types::CustomFieldType`).
CREATE TABLE fields_field (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    name TEXT NOT NULL,
    type TEXT NOT NULL,
    position INTEGER NOT NULL,
    archived INTEGER NOT NULL DEFAULT 0,
    UNIQUE (project_id, key)
);

-- What a field of the type select can be set to.
CREATE TABLE fields_option (
    id INTEGER PRIMARY KEY,
    field_id INTEGER NOT NULL REFERENCES fields_field (id) ON DELETE CASCADE,
    name TEXT NOT NULL COLLATE NOCASE,
    position INTEGER NOT NULL,
    archived INTEGER NOT NULL DEFAULT 0,
    UNIQUE (field_id, name)
);

-- The value of a field on an issue; no row when it has none. A text and a date (YYYY-MM-DD) are in
-- `text`, with `folded` beside it as the query language compares it (`hub_core::text::fold`).
CREATE TABLE fields_value (
    issue_id INTEGER NOT NULL REFERENCES issue (id) ON DELETE CASCADE,
    field_id INTEGER NOT NULL REFERENCES fields_field (id) ON DELETE CASCADE,
    text TEXT,
    folded TEXT,
    number REAL,
    option_id INTEGER REFERENCES fields_option (id),
    PRIMARY KEY (issue_id, field_id)
);
CREATE INDEX fields_value_field ON fields_value (field_id);
CREATE INDEX fields_value_option ON fields_value (option_id);
"#];
