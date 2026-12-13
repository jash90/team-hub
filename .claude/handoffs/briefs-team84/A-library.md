## PR A: TEAM-84: Exploration steps are saved to a project step library, without duplicates, with history
Slug team84-library, branch feature/TEAM-84-library, from origin/main 4643870. FIRST read
/Users/bartlomiejzimny/Projects/team-hub/.claude/handoffs/briefs-team84/00-shared.md (facts, secret rule, login step, decisions).
A parallel lane (PR R, slug team84-runner) builds the runner side and also appends one e2e migration; do not touch its scope
(job kinds, scaffold, runner crate, generator).

### Data (append to e2e MIGRATIONS; org_tables + export fill; delete with project)
- `e2e_library_step(id INTEGER PK, project_id, kind TEXT 'act'|'sign_in', title, instruction, version INTEGER,
  source_run_id NULL, source_step_index NULL, created_by, created_at, updated_by, updated_at)`; at most one `sign_in` per project
  (partial unique index). Cap e.g. 1000 steps per project; title ≤200, instruction ≤2000 (same as report-v1 exploreStep).
- `e2e_library_step_revision(step_id, version, kind, title, instruction, author_id, author_label, created_at,
  UNIQUE(step_id, version))` — every create/update writes one (wiki_revision pattern). Delete removes revisions.
- The built-in login step is created idempotently (on library read or save) when missing.

### Server (new file e.g. `modules/e2e/src/library.rs`; routes wired like the other e2e routes)
- Project access: viewers read, editors write; other org → 404 (follow existing e2e route checks).
- `GET /projects/{key}/library/steps` (list, `q` search), `GET/PUT/DELETE /library/steps/{id}`, `POST /projects/{key}/library/steps`,
  `GET /library/steps/{id}/revisions`; restore = PUT with an old revision's text (new version). The `sign_in` step cannot be
  deleted and keeps its kind.
- `POST /projects/{key}/library/steps/similar` body `[{title, instruction}]` → per candidate up to 3 matches
  `{stepId, title, instruction, score}`; plus the login step when the text looks like a login (zaloguj/zaloguj się/log in/sign in/
  `<secret:*.password>`). Pure Rust scoring, no model: normalize (lowercase, strip diacritics and punctuation, collapse spaces),
  score = max(token Jaccard of titles, char-trigram Dice of instructions), threshold ~0.55 (constant, unit-tested on Polish and
  English pairs).
- `POST /runs/{id}/library-steps` body `[{stepIndex, decision: 'existing'|'merge'|'new', targetStepId?, title?, instruction?}]`:
  run must be an exploration of a project the caller edits; reads the steps from `e2e_run.explore`; `new` inserts (with source
  run/index), `merge` writes a new version of the target with the given text, `existing` changes nothing; all in one transaction;
  returns the resulting step ids and notices.
- Secret normalisation on every save path (create, update, merge, from exploration): `<secret:NAME>` → `{{NAME}}`; literal values
  of project secrets (decrypt with the existing settings helpers; ≥6 chars; skip secrets used as an account's usernameSecret) →
  `{{NAME}}`, reported as notices (by name only, never the value). Unknown `{{NAME}}` (no such project secret) is allowed but
  returned as a warning.
- Steps never store secret values; add a test that saves text containing a project secret's value and asserts the DB row and
  the response do not contain it.

### Web (modules/e2e/web)
- Exploration report: action "Zapisz kroki do biblioteki" with its own checkboxes (passed steps with an instruction; separate from
  TEAM-30's scenario selection and the findings boxes; editors only). Dialog: per chosen step the matches from `similar` and a choice
  "Użyj istniejącego" / "Scal" (shows an editable merged text prefilled from the existing step) / "Zapisz jako nowy" (default when
  no match); confirm → one call; show notices ("Wartość sekretu X zastąpiono {{X}}").
- New tab "Biblioteka" in the e2e module: step list with search, kind badge for the login step, editor (title, instruction;
  `{{NAME}}` shown as chips, warning for unknown names, and the accepted-limit warning "Sekret wpisany w zwykłe pole tekstowe
  widać na zrzutach ekranu i nagraniu"), history (versions with author/time, restore as new version), delete (not for login step).
- Polish copy in `modules/e2e/web/pl.ts`; server texts translated in `web/src/i18n/server.pl.ts`.

### Tests
Rust: similarity scores (duplicates found, unrelated not), login suggestion, `<secret:X>`→`{{X}}`, literal value replaced and absent
from DB/response, username secret value NOT replaced, revisions written and restore, built-in login step idempotent and
undeletable, save-from-exploration decisions in one transaction (bad target → nothing saved), viewer 403, other org 404, export
includes the tables, project deletion removes them. Web node tests: selection helpers, decision defaults, chip parsing, Polish
phrase checks.
