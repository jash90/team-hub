pub const MIGRATIONS: &[&str] = &[r#"
-- A rule of a project: what wakes it (`trigger`, with the status or the fields it waits for in
-- `trigger_config`), which issues it takes (`condition`, a query; empty for all of them) and what
-- it does to them (`actions`). It acts with the rights `run_as`, whoever last saved it, has when
-- it runs. `seen_event` is the last event of the journal the rule has dealt with: it moves in the
-- transaction that acts on the event, so each event is acted on once, also when the server stops
-- in between.
--
-- Rolling back: drop the triggers automation_* and both tables; nothing else refers to them. With
-- the tables left in place, a server without the module leaves `seen_event` where it was: before
-- the module comes back, UPDATE automation_rule SET seen_event = (SELECT max(id) FROM event), or
-- the rules act on everything that happened in the meantime.
CREATE TABLE automation_rule (
    id INTEGER PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    trigger TEXT NOT NULL,
    trigger_config TEXT NOT NULL DEFAULT '{}',
    condition TEXT NOT NULL DEFAULT '',
    actions TEXT NOT NULL,
    run_as INTEGER NOT NULL REFERENCES user (id),
    seen_event INTEGER NOT NULL,
    -- Failures since the last run that worked; at five the rule goes off and `off_reason` says why.
    failures INTEGER NOT NULL DEFAULT 0,
    off_reason TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX automation_rule_by_project ON automation_rule (project_id, id);

-- What a rule did: `done`, or `failed` with the reason in `message`. Kept 30 days.
CREATE TABLE automation_run (
    id INTEGER PRIMARY KEY,
    rule_id INTEGER NOT NULL REFERENCES automation_rule (id) ON DELETE CASCADE,
    issue_id INTEGER REFERENCES issue (id) ON DELETE CASCADE,
    event_id INTEGER NOT NULL,
    at TEXT NOT NULL,
    state TEXT NOT NULL,
    message TEXT
);

CREATE INDEX automation_run_by_rule ON automation_run (rule_id, at);
CREATE INDEX automation_run_by_issue ON automation_run (issue_id);

-- What happened while the rules did not act is never caught up on: the moment the module comes
-- back on (in the project, in its organization, on the instance), the project out of the archive
-- or the organization out of its freeze, their rules start from the newest event. In the
-- transaction that does it, whoever does it.
CREATE TRIGGER automation_on_in_project AFTER DELETE ON project_module_off WHEN OLD.module_id = 'automation' BEGIN
    UPDATE automation_rule SET seen_event = (SELECT coalesce(max(id), 0) FROM event) WHERE project_id = OLD.project_id;
END;

CREATE TRIGGER automation_on_in_org AFTER UPDATE ON org_setting
WHEN OLD.key = 'operator:modules_off' AND OLD.value LIKE '%"automation"%' AND NEW.value NOT LIKE '%"automation"%' BEGIN
    UPDATE automation_rule SET seen_event = (SELECT coalesce(max(id), 0) FROM event)
    WHERE project_id IN (SELECT id FROM project WHERE org_id = OLD.org_id);
END;

CREATE TRIGGER automation_all_on_in_org AFTER DELETE ON org_setting
WHEN OLD.key = 'operator:modules_off' AND OLD.value LIKE '%"automation"%' BEGIN
    UPDATE automation_rule SET seen_event = (SELECT coalesce(max(id), 0) FROM event)
    WHERE project_id IN (SELECT id FROM project WHERE org_id = OLD.org_id);
END;

CREATE TRIGGER automation_on_in_instance AFTER UPDATE ON setting
WHEN NEW.key = 'module:automation' AND NEW.value = 'true' AND OLD.value != 'true' BEGIN
    UPDATE automation_rule SET seen_event = (SELECT coalesce(max(id), 0) FROM event);
END;

CREATE TRIGGER automation_project_unarchived AFTER UPDATE OF archived ON project WHEN OLD.archived = 1 AND NEW.archived = 0 BEGIN
    UPDATE automation_rule SET seen_event = (SELECT coalesce(max(id), 0) FROM event) WHERE project_id = NEW.id;
END;

CREATE TRIGGER automation_org_unfrozen AFTER UPDATE OF delete_after, suspended_at ON organization
WHEN (OLD.delete_after IS NOT NULL OR OLD.suspended_at IS NOT NULL) AND NEW.delete_after IS NULL AND NEW.suspended_at IS NULL BEGIN
    UPDATE automation_rule SET seen_event = (SELECT coalesce(max(id), 0) FROM event)
    WHERE project_id IN (SELECT id FROM project WHERE org_id = NEW.id);
END;

-- The ids of the newest events are given out again once those events are deleted (with their
-- organization): a rule that had seen them would take the next ones for seen.
CREATE TRIGGER automation_newest_event_gone AFTER DELETE ON event WHEN OLD.id > (SELECT coalesce(max(id), 0) FROM event) BEGIN
    UPDATE automation_rule SET seen_event = (SELECT coalesce(max(id), 0) FROM event)
    WHERE seen_event > (SELECT coalesce(max(id), 0) FROM event);
END;
"#, r#"
ALTER TABLE automation_run ADD COLUMN delivery TEXT;
ALTER TABLE automation_run ADD COLUMN lease_until INTEGER NOT NULL DEFAULT 0;
CREATE INDEX automation_pending ON automation_run(lease_until) WHERE delivery IS NOT NULL;
"#];
