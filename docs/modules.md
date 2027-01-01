# Writing a module

Everything beyond the tracker's core lives in a module: one folder under `modules/<id>/`
holding a Rust crate (`Cargo.toml`, `src/`) and, when it has screens, a `web/` folder.
A module can be switched off at runtime (Settings → Modules); while off, its routes answer
404 and it receives no events. A module that is on can also be switched off in one project
(Project settings → Modules); see "Per project" below.

`scripts/new-module.sh <id> "<Name>"` creates the skeleton described here (a crate with one
tested route, a `web/` folder with one page) and prints the lines that register it.

## Registering a module

A module is named in two places, once for each half; nothing else in the workspace knows it.

- **The server**, `crates/hub-server`: a Cargo feature named by the module's id, the
  optional dependency behind it, and its line in `modules()`.

  ```toml
  [features]
  default = ["github", "wiki", …, "notes"]        # to have it in the usual build
  notes = ["dep:hub-mod-notes"]                    # plus the ids it depends on: ["dep:…", "wiki"]

  [dependencies]
  hub-mod-notes = { path = "../../modules/notes", optional = true }
  ```

  ```rust
  #[cfg(feature = "notes")]
  modules.push(Arc::new(hub_mod_notes::NotesModule));
  ```

- **The interface**, `web/src/modules.ts`: one line in `SCREENS`.

  ```ts
  notes: () => import('../../modules/notes/web/index.tsx'),
  ```

A module folder that is not registered fails `cargo test -p hub-server` and `npm run build`,
each with the line to add.

**Choosing modules at build time.** `cargo build -p hub-server` has every module of `default`;
`--no-default-features` builds the tracker alone, `--no-default-features --features github,wiki`
picks. A build tells the interface which modules it has (the bootstrap lists them), and the
interface fetches the screens of those only, so one built `web/dist` serves any selection.

## The crate

- Package name `hub-mod-<id>`; depends on `hub-core` and `hub-app` (workspace dependencies).
- `src/lib.rs` exports one unit struct, e.g. `pub struct WikiModule;`, implementing
  `hub_app::Module` (`crates/hub-app/src/module.rs` documents every hook).
- `hub-server/src/lib.rs::modules()` lists the modules compiled into the build, each under
  its Cargo feature (see "Registering a module").
- `ModuleMeta::depends_on` names the modules this one needs, written as a plain list
  (`depends_on: &["wiki"]`): the boundary test reads it from the source, so that it can check
  a module the build leaves out.

## Optional capabilities

When migrating a module, move its optional methods from the Module implementation
to the corresponding trait and return self from the matching Module accessor.
The pairs are AiModels / ai_models, Repositories / repositories, SearchFields /
search_fields, IssuePresentation / issue_presentation and ScheduledTasks /
scheduled_tasks. The default accessor returns an empty implementation. Implementing
the trait alone does not register it. The host still decides which modules are
available in each organization or instance. See crates/hub-app/tests/capabilities.rs
for the difference between an unsupported operation, an empty result and an error.

## What the host gives a module

| Need | Use |
|---|---|
| Tables | `fn migrations()`: SQL strings, applied once each, in order. Prefix tables with the module id. Only ever append. |
| Routes for signed-in people | `fn routes() -> Router<App>`, mounted at `/api/m/<id>`. Take `AuthUser` as an extractor. A route a shared runner calls with a credential of its own (`docs/runners.md`) takes `RunnerOrMember` instead, says itself what of the organization that runner reaches there, and is listed in `crates/hub-server/tests/runner_routes.rs`; every other one answers 401 to it. |
| Routes other systems call | `fn hooks()`, mounted at `/hooks/<id>`. The module authenticates the caller (signature, token). |
| Reacting to changes | `fn on_event(&App, &Event)`, called after the transaction committed. |
| A project being deleted | `fn project_deleting(&Tx, project_id)`, in its transaction. Rows with a foreign key to the project go by themselves; this is for the rest, or to refuse. |
| A project started from a built-in template | `fn template_applied(&Tx, &ProjectAccess, &ProjectTemplate, DemoLanguage)`, in its transaction, for each module switched on for the project, after the core has made the types, statuses and sample issues. Make what the module keeps of the template (the wiki: the sample pages, in a space of the project's own) and write each piece down with `services::templates::mark_example`. An error refuses the project. |
| "Remove examples" on a project | `fn examples_removing(&Tx, project_id)`, in its transaction, for switched-off modules too, before the core removes its sample issues, sprints and versions. Delete the examples of the kinds the module made that are still in the project and that nothing people made hangs on; what is kept stops being an example afterwards. |
| A person joining an organization, or founding one (TEAM-220) | `fn member_joined(&Tx, org_id, user_id)`, in its transaction, whichever way they came in, for switched-off modules too: remove what the module keeps of theirs that must not serve them there (github: the account linked in a session another organization's identity provider let in). An error refuses the joining. |
| A person leaving an organization, or removed from it | `fn member_removed(&Tx, org_id, user_id)`, in its transaction, for switched-off modules too: delete what the module keeps of theirs in that organization that lets them act in it (agents and e2e: their runners there). Nothing of other organizations. An error refuses the removal. |
| A person deleting their account (TEAM-184) | `fn account_deleting(&Tx, &User) -> Option<AfterDeletion>`, in its transaction, with the person as they were, before they are taken out of each organization (`member_removed`), for switched-off modules too: delete what is theirs alone, call off what they asked for and is not done (agents, e2e), and put `account_deletion::DELETED_NAME` where the module copied their name into a text (found by an id beside it, or by the name in `account_deletion::THEIR_ORGS` alone). What names them by id stays. Answer what another system is to be told (github: end the grant) as `AfterDeletion`, which runs once the transaction has committed. `crates/hub-server/tests/account_deletion.rs` walks every table with a foreign key to `user` and every text: a new one has to go with the account or be written there as kept. |
| An owner disconnecting the organization from Atlassian | `fn atlassian_disconnecting(&App, org_id)`, before the write that forgets the connection, outside any transaction, while its tokens still work, for switched-off modules too: remove at Atlassian what the module registered through the connection (Jira: its webhooks), since nothing can once the tokens are gone. What it answers (a lock, say) is held until the connection is gone. A failure is logged, not an error: Atlassian lets it run out. |
| Old data going (TEAM-63) | `fn clean_up(&App, Option<org_id>, now)`, at most once an hour, for every organization and once with `None` for rows of no organization, for switched-off modules too: delete what of that organization is older than its period in `services::retention` (the periods are fixed there, in one place), through `retention::in_batches` so that no transaction holds the writing connection for long; remove files only after their rows have gone, and only inside the module's folder under the data directory. Answer what went (`Removed`). Nothing of another organization; issue history and events are never removed. |
| An organization being deleted (TEAM-63) | `fn org_deletion_refused(&Connection, org_id)`: an error, with the reason, holds an owner's request to delete it back, and the deletion itself until the next round (jira: an import running, or a project sending changes to Jira). `fn org_deleting(&App, org_id)`, once the week of grace is over, after the organization's people are gone and before its projects go, for switched-off modules too: delete what the module keeps of the organization, a batch at a time through `org_deletion::in_batches`, and note each file or folder a batch takes with `org_deletion::remove_file_later` in the same transaction (it is removed from disk once that commits). It may run again after a restart with part of it done. Every row left in a column named `org_id` is deleted by the core afterwards, so a new table of the organization's needs nothing here if it has one; what refers to the organization some other way (a full-text index, a `link`, a file) is the module's to remove here (the wiki: its pages' index entries and links). Answer what went (`Removed`). Nothing is deleted on the other system's side but what the module itself put there to be told of changes (gitlab: its webhooks); a failure there is logged and stops nothing. |
| Files counted against an organization's storage quota (TEAM-63) | A module that keeps uploaded files on disk gives each row that names one an `org_id`, filled in when it is written, and keeps a running total per organization in a table of its own, with triggers that add the row's size on insert and take it off on delete (`OLD.org_id`: by the time a row goes with its project, the project is gone); see the e2e module's `e2e_artifact` and `e2e_storage`. Its own table, so its migrations need no table of a newer core. `fn stored_bytes(&Connection, org_id)` reads that total; `fn recount_stored_bytes(&Connection)` counts it again from the rows (the cleanup calls it hourly). Before taking bytes the module calls `services::storage::check_upload` (the free disk kept for the database, then the quota) and again, inside the transaction that records the file, `check_quota`. |
| An organization's settings or keys an owner saves (TEAM-63) | Take `audit::Snapshot::take(tx, org_id, "<id>")` before the save and call `audit::settings_changed(tx, &user.actor(), org_id, before)` after it, in the same transaction: the audit log then says which settings (`org_setting` keys `<id>:…`) changed and which keys (`org_secret` named `<id>.…`) were set, rotated or removed, by name only. Never put what a request sent into an entry yourself. |
| An organization's archive (TEAM-63) | `fn org_tables() -> Vec<OrgTable>`, for switched-off modules too: every table the module's migrations make, once, each either with a query of one organization's rows (`?1` is its id; `OrgTable::of_org`, `of_projects` and `of_issues` cover most tables, others select through their parent) or left out with the reason (`OrgTable::left`). Credentials, digests of links and tokens, and sealed secrets are left out; a column whose name looks like a secret (`exports::secret_looking`: `*_hash`, `token`, `secret`, `password`, …) must not be selected, or the export fails. A module that puts its own kind of thing at an end of a core `link` names it with `fn org_link_ends()` (the wiki: `page`, with the ids of the organization's pages), so that those links go too. `crates/hub-server/tests/org_export.rs` checks that every table of the database is named once, that every query runs, and, with a row of two organizations in every table, that each query selects all of one organization's rows and none of the other's (a new table needs a row in its `fill`). A module's files on disk stay out unless it names them in `fn org_files(&App, &Connection, org_id) -> Vec<(archive path, disk path)>`, read in the same snapshot as the rows: each goes into the archive under its path (`files/<the module's folder>/…`, as a column of its rows says), and one missing from disk is listed in the manifest. The e2e module names its projects' test files (TEAM-89); the files of test runs stay out. |
| Badges on issue cards and rows | `fn decorate_issues`: put a JSON value into `row.ext["<id>"]`. |
| A panel on the issue page | `fn issue_panel` → JSON, delivered as `issue.panels["<id>"]`. |
| Values of its own on an issue, set in the same change as the issue (TEAM-217) | `fn write_issue(&Tx, project_id, issue_id, &Value) -> Vec<ModuleChange>`, in the transaction that creates or changes the issue, after the core's fields. It gets what the request put under the module's id in `ext` (`{ "summary": "…", "ext": { "<id>": … } }`, when creating an issue, changing one and in a bulk edit) and answers what changed: a name, the old and the new value as a person reads them, nothing for a value that stays as it was. On a changed issue the host writes each into the history as `ext:<name>` and names the module in the one `issue.updated` event, so the module emits none. An error refuses the whole change. `ext` for a module that is not there, is switched off in the project or has no such values is refused. The work may run twice (a rehearsal, `App::write_creating`): do nothing outside the transaction. |
| Query language fields | `fn query_fields` (for the editor) and `fn compile_field` (SQL on the issue aliased `i`). When the fields depend on the projects a person sees, `fn query_fields_for(&Connection, &AuthUser)` lists them for the editor instead; a field that holds a day reads its value with `services::search::day_value`, as the core reads `due`. |
| Global quick search | `fn quick_search` → `QuickHit`s. |
| A section of "My work" | `fn dashboard`. |
| Projects kept in step with a system that numbers their issues (TEAM-85) | `fn key_source() -> Option<&dyn KeySource>`. `KeySource::gives_keys`: the other system makes an issue first and gives its number (`App::write_creating`; Jira: a project synced both ways). `KeySource::numbers_elsewhere`: the other system goes on numbering its own issues while those made here are not made there (Jira: a project that only reads Jira, or one synced both ways while the module is switched off for the instance or the project); an issue made here then takes its number from `SEPARATE_RANGE` up (KEY-100000, KEY-100001, ...), never the next of the other system's, which that system would give one of its own. That holds while the other system's own numbers stay below `SEPARATE_RANGE`. It is asked for switched-off modules too, since the tie stays. The range follows the project's `issue_seq`, raised in the transaction that makes the issue, so a number is never given twice, also not one of a deleted issue. Jira's issues that a read left out because an issue made here before has their key are listed in the project's sync status (`GET /api/m/jira/write-back` → `clashes`, from what waits to be read again in `jira_pending`), whoever read the project: a person's import, the worker, or a delivery of Jira's webhooks. |
| A knowledge base space that sends its changes back to the system it mirrors (TEAM-58) | `fn writes_back(&Connection, space_id)` → true for a space the module syncs both ways (Confluence: two-way sync switched on). The wiki asks through `App::writes_back`: in such a space a mirrored page deleted here is remembered so that a sync does not bring it back, and its delete dialog offers to move it to that system's trash. |
| Tools for AI agents (MCP) | `fn tools` + `fn call_tool`. |
| Work on a schedule | `fn task_kinds` (what it can run, with the form for it), `fn start_task` (run one) and `fn task_field_options` (the project's options of a `choice` field). See below. |
| Background work | `fn start(&App)`: called once, when the server starts or when the module is switched on later; spawn a plain thread; never block the Rayon pool on the network. `fn stop(&App, within)`: the process is asked to stop; take nothing new and return within `within`, sooner once the work in progress is over (the server calls it once, at the signal, with 9 s, and waits for it once requests are answered; it exits 10 s after the signal). |
| Demo data | `fn seed_demo(&App, DemoLanguage)`. See below. |

### Rebuilding a table

SQLite cannot add or drop a constraint (UNIQUE, NOT NULL) on a table that exists: the table is
made again under another name, its rows are copied with their ids, the old one is dropped and
the new one renamed. With foreign keys on, `DROP TABLE` first deletes every row, and
`ON DELETE CASCADE` takes the rows of every table pointing to it, in the core and in every
module; and `PRAGMA foreign_keys` does nothing inside the transaction a migration runs in.

So a migration (of the core or of a module) whose SQL starts with the line
`-- foreign_keys: off` runs differently (`Db::migrate`):

1. foreign keys are switched off on the writing connection, before its transaction begins, and
   `legacy_alter_table` is switched on: otherwise the final `RENAME` fails on any trigger whose
   body names the table while it is gone (jira's name `project`);
2. in one transaction: the SQL up to the line `-- indexes and triggers come back here` (or all
   of it); then every index and trigger that was there before and went with a table that
   exists again, from its statement in `sqlite_master`, so the triggers other modules put on
   the table come back too; then the rest of the SQL, which may drop or change them;
3. `PRAGMA foreign_key_check` must find nothing: a row pointing to a row that does not exist
   rolls the whole migration back, and the error names its table. Only then is the version
   written down and the transaction committed;
4. foreign keys are on again, however this ended.

Write `REFERENCES <table>` with the table's own name in the new table (not `<table>_next`),
copy the columns by name, and keep the columns in their order. The core's version 17 (`project`
and `issue`) and the wiki's version 4 (`wiki_space`) are examples.

A module does nothing for the way back. A start that has any migration to run, of the core or of a
module, of this kind or not, first copies the whole database (`services::backups`, TEAM-175): one copy
for all of them, made before the first and outside any transaction. It takes free disk of three
times the size of the database: once for the copy, and twice for a migration that rebuilds its
tables, which writes them to the write-ahead log and from there to the database, next to the old
ones. Without that, or when SQLite finds a fault in the copy, the start stops before any migration
runs; `TEAM_HUB_MIGRATION_COPY=off` leaves the copy out.

An older version still starts on a database a newer one has migrated, and says so in its log. A
migration therefore says in a comment what the version before it does with the new tables
("Rolling back: …", as in `crates/hub-app/src/schema.rs`).

### Work on a schedule

The core owns the schedule ([schedule.md](schedule.md)): tasks, the two daily slots, the
page. A module owns the *kinds* of task. `task_kinds()` lists them: each a `TaskKind` with
the id `"<module id>.<name>"`, `module` set to the module's id (the host leaves out a kind
that is not named after its module), a name and a description, and the `fields` of its
form. The host draws the form, checks what is saved against it (required, the right type,
one of the options, a query the tracker understands) and stores it as the task's `config`;
what the values mean is the module's to check when the task runs. A field whose options
depend on the project (its scenarios, its test accounts) is of type `choice`: the module
lists them in `task_field_options(app, connection, viewer, project, kind, field)` (answer
`None` for a field that is not yours), the form reads them, and a saved value must be one
of them (TEAM-26).

`start_task(app, task, actor)` runs one: answer `None` for a kind that is not yours. It is
called outside any transaction, on a thread of the schedule's, never while the module is
off for the instance or for the task's project. `actor` is the person the task runs as,
already acting through the module, so `project_access`, `issue_access` and
`visible_projects` say what they may do; scope the work to `task.project_key` yourself,
whatever the task's settings say. Answer quickly:

- `Ok(TaskStarted::Done { summary, link })` when the work is over or handed on;
- `Ok(TaskStarted::Running { summary })` when it goes on. The task then stays `running`
  until the module calls `hub_app::services::schedule::finish(tx, task.id, outcome)` in the
  transaction in which the work ends: `Ok(Outcome { summary, link })`, or `Err(reason)`.
  Keep `task.id` with whatever you started (a column on your job's row). `finish` does
  nothing for a task that was deleted meanwhile, and a task nobody finishes is marked
  failed after six hours;
- `Err(…)` when it cannot start; the error's message is what the page shows.

Summaries, reasons, and the names, labels and hints of a kind are English, like everything
the server says, with their Polish in `web/src/i18n/server.pl.ts`. The build finds the
texts written in place (`TaskKind { name: "…" }`, `TaskStarted::Done { summary: format!(…) }`,
an `ApiError`'s message) and fails when one has no Polish; for a text that reaches `finish`
some other way, add the entry all the same. `modules/agents/src/scheduled.rs` is the
reference: one kind, its form, its start, and its example tasks for the demo.

### Demo data

The example data of a new instance comes in English and in Polish, and whoever sets the
instance up gets it in the language of their interface. It is one data set: the same
projects, issue keys, statuses, people's roles, dates, numbers and commit SHAs in both, so
only what a person reads differs. `seed_demo(app, language)` therefore keeps one structure
and writes every text as a pair, `DemoText::new("Password reset", "Reset hasła")`
(`hub_core::demo`), picked with `.pick(language)`; `DemoText::same("seo")` is a text that
reads the same in both. Long texts (a page's body) are written out in full in each language.

Names that seeds share have to agree in each language: a branch a test run names is the
branch of the demo's pull request, a `[[link]]` in a page names the title of the page in the
same language. An id nobody reads (a commit's SHA, a test's id) is made from one of the two
texts, always the same one, so it does not depend on the language.
`crates/hub-server/tests/demo_languages.rs` seeds both and compares them, and fails when the
English demo has a Polish word in it: when a seed gets a new text, add the places it is
shown to the walk in that test if they are not there yet.

## Per project

A project administrator can switch a module off for their project
(`PUT /api/projects/{key}/modules/{id}` with `{ "enabled": false }`); the project then lists
it in `disabledModules`. The module is not asked and does not have to know:

- the host drops the module's `ext` entry from that project's issue rows and does not call
  `issue_panel` for its issues;
- a request inside the module's routes (`/api/m/<id>/…`) does not see the project: the user
  it is given carries the module (`AuthUser::through`), and `access::project_access`,
  `issue_access` and `visible_projects` treat a project that has switched the module off
  as one that is not there. The same user is handed to `call_tool`, `dashboard` and
  `quick_search`, so whatever they look up with the usual access checks leaves the project
  out too;
- the module's query-language fields match nothing in that project;
- `on_event` is not called for events about that project;
- the interface leaves the module out of that project: its project navigation, its pages
  under `/p/:key/…`, its tab in the project's settings, its panel and its badges.

All of this follows from using the host's access checks, which a module does anyway. What
the host cannot see is left to the module: a query over its own tables that never asks
about access, work it starts itself (`start`), and calls from other systems (`hooks`),
which carry no user. There the module adds
`hub_app::services::project_modules::on_in_project("<id>", "<project id column>")` to its
query, or reads `project_modules::disabled_modules(connection, project_id)`: the code
module does both, so a project that switched it off takes no webhook deliveries and is not
polled. A module that authenticates callers itself wraps the user in `.through("<id>")`.

Every open browser learns of a switch at once: it is announced as `project.updated`, and the
interface then asks for the list of projects again.

## Rules

- **Handlers are thin.** `app.run(move |app| …).await` moves the work onto a blocking thread;
  inside, `app.read(|connection| …)` reads (any number at once, each thread has its own
  connection) and `app.write(actor, |tx| …)` runs one transaction. `tx` dereferences to the
  connection and `tx.emit(kind, project_id, issue_id, payload)` announces what happened.
- **Inside `app.write`, read through `tx`**, never through `app.read` (it would not see the
  write). Rayon work started there may only compute: it cannot use `tx`, and must not write.
- **Rayon is for computation** (`par_iter`, `rayon::join` over independent reads). Never write
  from a Rayon worker (`app.write`, `app.db.write`): the pool's workers must not wait for the
  writing connection, and debug builds refuse it. Calls to other systems are blocking I/O: run
  them with `tokio::task::spawn_blocking` or on a thread.
- **Access**: `hub_app::access::project_access(connection, &user, key)` returns the caller's
  role or "not found"; call `.require_edit()` / `.require_admin()` before changing things.
  An organization's settings and connections need `user.require_owner()`: its owners
  (`org_member.role`) run it, and own every project in it. What is every organization's at
  once (switching modules, sending mail, the GitHub App's registration, every organization's
  storage use and quota) needs `user.require_operator()`: the instance's administrator
  (`user.role`), who owns nothing in an organization for being it (TEAM-62). Work in the background acts as a person through
  `hub_app::auth::acting_in(connection, user_id, org_id)`, with their role in the project's
  organization. Whether somebody is active is their membership's (`org_member.active`), each
  organization's own; the account's `user.active` is no organization's to change. A person
  removed from an organization keeps their account, and issues keep naming them (the bootstrap
  lists them as `formerUsers`); nothing may be assigned to them there any more.
- **Secrets** go through `hub_app::secrets` (encrypted at rest) and are never returned by a
  route; show `secret_hint` instead. A blank field in a settings form means "keep what is stored".
- **Changing issues** goes through `hub_app::services::issues` (`create_issue`, `update_issue`,
  `add_comment`, …), so history, notifications, search and events stay right. A system acting
  on its own uses `Actor::system("GitHub")`; a matched person uses `Actor::user_via(id, label)`.
- **Relations between kinds of things** (page ↔ issue, pull request ↔ issue) go into the
  shared `link` table (`from_kind, from_id, to_kind, to_id, relation`).
- **Types that cross the API** derive `serde::Serialize` with `rename_all = "camelCase"` and
  `ts_rs::TS` with `#[ts(export)]`; `cargo test` writes them to `web/src/bindings/`.
- **Requests to an address an organization or the administrator sets** (an integration's base
  URL, a provider's API address) go through an agent made by `app.config.outbound.agent(…)`,
  never `ureq::Agent::new…`: it refuses a host that leads to the server's own network (loopback,
  private, link-local) at every connection, redirects included. A save of such an address calls
  `app.config.outbound.check_url(…)` before its transaction, and the module's mapping of
  `ureq::Error` asks `hub_app::outbound::refusal` first, so the owner reads one clear message. Only
  the operator allows such hosts (`TEAM_HUB_ALLOWED_PRIVATE_HOSTS`).
- **Every other HTTP request** goes through `app.config.outbound.unguarded_agent(…)`. It judges no address,
  so it is only for one that the operator alone sets, in the environment (Resend, Atlassian's sign-in). Both
  agents trust the company's own certificate authority (`TEAM_HUB_CA`) beside the public ones, and go out
  through the proxy the environment names (`HTTPS_PROXY`), if it names one. A test
  (`crates/hub-server/tests/boundaries.rs`) fails where a client is made in any other way.
- **Tests use no network**: build the app with `App::new(Config::for_tests(dir), vec![…])`,
  serve fake upstreams from `127.0.0.1:0` (`Config::for_tests` allows this machine; a test of
  the refusal sets `outbound: Outbound::strict()`).

## The web half

The default export of `modules/<id>/web/index.tsx` is one `WebModule` (the type, with a
comment on every field, is in `web/src/modules.ts`, where the module is also listed). It only
shows up where it has something: project navigation, full pages, badges on issue cards, a
panel on the issue page, a section of "My work", tabs in project and instance settings.
`modules/github/web/index.tsx` uses every one of these and is the reference. Inputs for values
of its own (`write_issue`) in the form for a new issue and in the bulk edit are `issueInputs`;
`modules/fields/web/form.tsx` has the example.

A module's screens, its Polish and its styles are a chunk of their own
(`assets/module-<id>-….js` and `.css`). The browser fetches the chunks of the modules that
are switched on, side by side, right after the bootstrap and before it shows anything; a
module that is off, or not in the build, costs the browser nothing, and one switched on later
is fetched then, without a reload. What `index.tsx` imports at the top is therefore what
every page waits for: keep a heavy part that only one page needs behind `lazyView` from
`@/lazy.tsx`.

- **Imports**: `react`, and the application through the `@/` alias (`web/src`). Nothing else
  resolves from a module folder, so no extra packages: charts are hand-drawn SVG.
  - `@/api.ts`: `api.get/post/patch/put/del/upload`, `query()`, `errorMessage()`.
  - `@/session.tsx`: `useSession()` (user, people, `moduleEnabled`), `useRemote(load, deps, live?)`
    (data that reloads when the server announces a change the predicate accepts, and when changes
    may have been missed; give `live` to whatever should not go stale in an open tab). Such a reload
    comes at any time: a form filled from the data keeps what somebody typed, and a long text is
    held with `useHeld` from `@/held.ts` until they ask for the newer version,
    `useProject()` inside project pages, `useStored()` for per-browser interface state.
  - `@/shell.ts`: `useShellProject(key)`, for a page outside `/p/:key/…` that belongs to a
    project all the same (a knowledge-base space bound to one): the shell then shows that
    project's navigation instead of the last one used.
  - `@/components/ui.tsx`: `Button`, `Dialog`, `ConfirmDialog`, `Picker`, `Menu`, `Popover`,
    `Tabs`, `Tag`, `Field`, `Empty`, `Working`, `ErrorNote`, `ProgressBar`, `Avatar`,
    `InlineEdit`, `SettingsCard`, `attempt()`, `useBusy()`, `toast()`, `copyText()`, and the
    skeleton placeholders for a first load (`Skeleton`, `SkeletonGroup`, `SkeletonText`,
    `SkeletonRows`, `SkeletonCard`, `SkeletonCards`, `SkeletonTable`, `SkeletonForm`, and the
    page-sized `SkeletonPage`, `SkeletonBoard`, `SkeletonDetail`: shown on `!data && !error`,
    never on `loading`, with an error branch beside them, and also for the app's boot, a
    redirect in flight (the shape of where it leads) and a labelled wait on a remote service
    (its words beside the shape); nothing spins: work in progress with nothing to sketch shows
    `Working`, a pulsing dot beside its words, and `web/tests/no-spinner.test.ts` keeps the
    spinner out; a page returning early keeps the `.view` / `.view-head` frame its lazy fallback showed, so
    it does not change shape on the way in). Each lives
    in its own file under `components/ui/`; import them from `ui.tsx`, which is what stays
    stable.
  - `@/components/icon.tsx` (`Icon`, the names are the keys of its table),
    `@/components/issue-bits.tsx` (`IssueLine`, `IssueKey`, pickers for issue fields),
    `@/components/markdown.tsx` (`Markdown`, `MarkdownEditor`), `@/router.tsx` (`Link`,
    `navigate`, `useSearchParams`, `setParam`).
  - `@/modules.ts`: the `WebModule` type, and `useModules(project?)` for the rare module that
    renders what other modules contribute.
  - `@/bindings/*`: the types generated from Rust. Never write those shapes by hand.
- **Routes**: a pattern starting with `/p/:key/` renders inside the project (so `useProject()`
  works); anything else is a top-level page, which can still name its project with
  `useShellProject()`.
- **Text**: English in place through `t('…', { name })`; `modules/<id>/web/pl.ts` holds the
  Polish for every phrase the module uses (the key is the English text). Dates and durations
  come from `@/i18n/index.ts` (`formatDate`, `formatDateTime`, `timeAgo`, `countOf`).
- **What the server says**: a module's Rust half writes English too (error messages,
  notification texts, status lines). The interface translates them on arrival with
  `translateServer` from `@/i18n/server.ts`; errors from `api` already are. The Polish for
  them is in `web/src/i18n/server.pl.ts`, and `npm run build` fails when a message in the
  Rust sources has no entry there, or an entry has no message. Wrap in `translateServer`
  only what the server wrote, never what a person did.
- **Looks**: reuse the application's classes (`view`, `view-head`, `panel`, `panel-head`,
  `table`, `tag`, `form`, `inline-form`, `muted`, …) and its CSS variables (`--surface`,
  `--sunk`, `--ink`, `--muted`, `--line`, `--accent`, `--green`, `--amber`, `--red`,
  `--blue`, `--purple` and their `-soft` variants), which follow the light and dark themes.
  A module's own rules go in `modules/<id>/web/styles.css`, imported from its `index.tsx`,
  with class names prefixed by the module id.
- **Check**: `cd web && npx tsc --noEmit && npm run build`, then look at it in a browser in
  both themes and both languages.

## Boundaries

Shared web controls in web/src/components/ui receive view and session state through
props. The build checks their direct imports. CI also checks for copied blocks of
15 significant lines across production files with node scripts/architecture.mjs.

The rules about who may depend on whom are checked, not just written down:

- `cargo test -p hub-server --test boundaries` reads the manifests and the sources of every
  folder under `modules/`, whether or not the build has that module. A module may depend on
  another module's crate only when its `ModuleMeta::depends_on` names it; no module depends
  on `hub-server`; every module is a feature of `hub-server` that switches on its crate and
  the features of what it depends on; `hub-app` depends on no module; `hub-core` depends on
  nothing that touches the network, the disk or a runtime.
- `npm run check:boundaries` (part of `npm run build`) reads the imports. A file under
  `modules/<id>/web/` imports `react`, `@/…` and its own files, never another module's folder
  and never a package of its own; under `web/src/` only `modules.ts` names a module's folder,
  it lists every module that has screens, and it fetches each with `import()`.

A module that needs something from another one declares it in `depends_on` and uses its
crate on the server; in the interface it goes through what the host offers (`useModules()`,
the issue's `panels` and `ext`), not through the other module's files.
