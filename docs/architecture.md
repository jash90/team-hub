# Architecture

```
crates/hub-core     rules and types: no network, no disk
crates/hub-app      SQLite, sign-in, the services that change things, the module host
crates/hub-server   the HTTP API (axum), the live stream, the built web interface
modules/<id>/       one optional feature each: a Rust crate (src/) and its screens (web/)
web/                the interface: React, TypeScript, Vite
integrations/       packages for other tools (the e2e reporter)
e2e/                end-to-end tests of team-hub itself
scripts/            new-module.sh: the skeleton of a module
```

## Small units

Each layer is cut by what it is about, one file per thing, behind a stable entry point:

- `hub-server/src/api/`: one file per resource (`issues`, `comments`, `sprints`,
  `project_config`, …), each exporting `routes()`; `api/mod.rs` merges them and
  `api/shared.rs` holds what several of them use.
- `web/src/components/ui/` and `components/issue-bits/`: one file per component or tight
  family. `ui.tsx` and `issue-bits.tsx` re-export them, and that is what views and modules
  import.
- `hub-app/src/services/issues/`: one file per thing that happens to an issue (`create`,
  `update`, `moving`, `comments`, `links`, `worklogs`, `attachments`, `import`, …);
  `issues/mod.rs` re-exports what is public, so callers write `services::issues::create_issue`.
- `web/src/views/<feature>/` for the large views (the issue page, search, project settings):
  the frame, and a file per part or tab. `views/<feature>.tsx` re-exports the view.

Dependencies point one way: `hub-core` ← `hub-app` ← modules ← `hub-server`, and in the
interface `web/src` ← module screens, with `web/src/modules.ts` the only place that names a
module. Tests and a build step enforce this (see "Boundaries" in [modules.md](modules.md)).

## What is built, what is fetched

- **The server.** Each module is a Cargo feature of `hub-server`, all on by default.
  `cargo build -p hub-server --no-default-features` is the tracker alone;
  `--no-default-features --features github,wiki` picks modules. A module that is left out
  has no tables, no routes and no entry in Settings.
- **The interface** is built once, with every module, and split into chunks:
  - the shell (`index`): React, the building blocks, sign-in, navigation;
  - one chunk per core view (`board`, `backlog`, `issue`, `search`, …; `views/lazy.ts`);
  - one chunk per module (`module-<id>`), holding its screens, Polish and styles;
  - the Markdown renderer, shared by the views and modules that show formatted text.

  At the start the browser fetches the shell, then, side by side, the bootstrap and the view
  in the address, then the chunks of the modules that are switched on; it shows the shell
  when those are here, so the first paint is complete. The remaining core views are fetched
  when the browser is idle, so moving between pages does not wait. A module that is off, or
  not in the build, is never fetched; one switched on in Settings is fetched at that moment.

## One core, shared

`hub-core` holds every rule as a function of its arguments: the query language parser, issue
keys and how they are found in commits and branches, ranks for ordering, workflow checks,
commit-message commands, drift between an issue's status and its code, text diff, release
notes. The server, every module and the tests use the same definitions, and the types that
cross the API are declared here once; `cargo test` generates their TypeScript counterparts
into `web/src/bindings/`, so the interface cannot drift from the server.

## Where work runs

- **Requests run on blocking threads.** A request handler does nothing itself: `App::run`
  moves the work onto one of Tokio's blocking threads and awaits the answer, so the async
  runtime only does I/O. That thread may wait for the writing connection.
- **Rayon is for parallel work**, and its workers never wait for the writing connection
  (`Db` refuses that in debug builds). Whoever holds the connection may therefore hand work
  to the pool: were the workers requests waiting for it, neither would go on and the server
  would stop answering, as it did on 2026-12-01.
- **Reads are parallel.** Every thread has its own read-only SQLite connection (WAL), so
  independent reads of one request fan out with `rayon::join` / `par_iter`: an issue page
  reads comments, history, links, children, attachments and module panels at once; the
  backlog reads each sprint at once; "My work" its four lists; search counts while it
  fetches.
- **Batch computation is parallel**: keys extracted from every commit of a push, drift for
  every issue of a project, report series, pages converted during an import.
- **Writes are serial.** One writing connection; `App::write` runs a transaction on behalf
  of an actor (a person, or a system such as "GitHub") and collects events. Never on a Rayon
  worker: write from the request's thread or from a thread of your own.
- **Calls to other systems never run on the pool**; they block, so they get a thread.
- **The schedule has a thread of its own.** Once a minute it asks which slots are due and
  starts their tasks; a task started from its button gets a thread too. What a module does
  to start a task is its own business, so it never happens on the pool.

## Events

Every change emits an event inside its transaction (`issue.transitioned`, `comment.created`,
`sprint.completed`, `github.pr`, …). The `event` table is an append-only journal. After the
commit the events go to the enabled modules (`on_event`) and to the live stream
(`GET /api/stream`, server-sent events), which the interface uses to refresh what is on
screen. A person only receives events of projects they may see.

A tab left open keeps up by itself (TEAM-195, `web/src/live.ts`). Beside `change` the stream has three
messages for the page, with no JSON in them, so that desktop apps and runners skip them:

- `alive`, at first and every 15 seconds while nothing changes. A page that has heard one and then nothing for 45
  seconds takes the connection for dead.
- `gap`, when the listener could not keep up and lost events. The stream keeps 256 for whoever is
  behind, those of all organizations together, so a large change of one can cost another its own.
- `reload`, when the administrator asks everybody to load the page again (`POST /api/admin/reload`, the
  button beside the version in Settings). Said once: a tab that is away does not hear it.

After an error the page closes the stream and comes back in growing, partly random pauses of up to
30 seconds. First it asks `GET /api/org` how its session stands, because an `EventSource` does not say
why it was refused: it goes on through a proxy's 502 and stops when the server says that nobody is
signed in or that the session acts in another organization. Back again, or after a `gap`, everything on
screen that follows changes is loaded again with ordinary requests. Events are never sent again from the
`event` table: it does not say which were for owners only, and the requests check access themselves.

While changes keep coming (a bulk edit, Jira taking one), what is on screen is not asked for after each:
the first change shows after 200 ms, the next ones at most once a second, lists of issues once in three
seconds, and once more after the last (`web/src/pace.ts`). What a person did themselves in another place
shows within a second, unless the list was loaded less than a second before: then it waits like the rest.

What refreshes by itself is what one takes in at a glance: statuses, people, titles, lists. A long text
(an issue's description, a wiki page) stays as it is while somebody reads it, and a notification offers
the newer version (`web/src/held.ts`). What somebody types is never replaced, and the page never loads
again by itself. `vite build` writes the name of the build into `index.html`; `/api/bootstrap` says which
one the server serves (`webBuild`), and a tab loaded from another one offers to load again.

## Data

SQLite in one file under the data directory, with FTS5 for text search (text is folded, so
`zolta` finds `żółta`). Each issue change is recorded twice: as what a person reads (a status
name) and as the id behind it, which reports use. Relations between kinds of things that the
core does not know about (page ↔ issue) live in one `link` table, so a new kind of relation
needs no new table.

### What is kept, and for how long

Issue history (`change`) and the journal of events (`event`) are kept forever. What only piles
up is removed once it is older than a fixed period, set in one place
(`crates/hub-app/src/services/retention.rs`) and the same for every organization: read
notifications 90 days after they were read, unread ones after a year, the entries of an
organization's audit log a year after they were written, the GitHub delivery log
after 30 days, the record of a GitHub App installation 30 days after it was disconnected or uninstalled, or
after GitHub last reported one nobody has connected, a CSV file uploaded from Jira after 7 days, the
transcript of a finished agent run 90 days after it ended (the run and its
summary stay), and the recordings of test runs 30 days after they were uploaded, from disk too
(the run, its results, screenshots and other files stay; its page says the recording was
removed), the log of a project's automation rules 30 days after each run, an organization's archive 7 days
after it was ready, and what an identity provider said of somebody who came back from it and never said yes, once
the 10 minutes of that sign-in are over. A thread of its own looks once an hour, organization by organization, and deletes in
batches of 500 rows, each in a transaction of its own, so it never holds the writing connection
for long. It logs what it removed. The same thread deletes the organizations whose week is over, and after
them the accounts nobody has claimed ("Sign-in and safety") that no organization has any more
(`crates/hub-app/src/services/org_deletion.rs`). Mail in the outbox goes 30 days after it was sent or given up.

The server copies the database into `backups/` under the data directory by itself
(`crates/hub-app/src/services/backups.rs`; the README's "Copies of the database"): a start that has
migrations to run does so first, and the same thread makes one a day at the end of its round, on a reading
connection, so that no write waits. At most three copies from before a migration and
`TEAM_HUB_BACKUPS` daily ones stay, none longer than 30 days. A copy belongs to no organization and
holds the rows of all, so what was deleted in any of these ways, or with its organization, may be in
one for up to 30 days more. One made by hand (`team-hub backup`) stays until somebody deletes it.

### How much an organization may store

The files people upload count against their organization's storage quota
(`crates/hub-app/src/services/storage.rs`): attachments of issues and the files of test runs.
Files a Jira import brings (TEAM-87, `modules/jira/src/import.rs`) are attachments like any
other: at most 25 MB each and within the quota. One that is larger, or finds no room, stays in
Jira, linked from the issue's description on the Jira site and named in the import's report. The
quota is 5 GB unless the instance sets another default (`TEAM_HUB_ORG_QUOTA`, or its operator in
Settings → Limits, which holds at once for every organization without a quota of its own); the
operator raises or lowers it per organization (Settings → Storage, `PUT /api/admin/orgs/{id}/quota`),
owners see their usage on the organization's page (`GET /api/org/storage`), and whoever founds an
organization sees the default on the founding form. An upload that would go past the quota is
refused with 413 before its bytes are kept, and nothing is ever deleted to make room. A lower quota
deletes nothing either, nor does a lower default. What an organization uses is the sum of running
totals kept by triggers on the rows that name files: `org_storage.attachment_bytes` for
attachments, and one table per module that keeps files (`e2e_storage`: the files of test runs and
the test files of projects). Each row keeps its
organization, so a total also goes down when the row goes with its issue, project or run, or with
the cleanup above; a check reads a row per total, never walks the disk. The cleanup counts every
total again from the rows at the end of each round.

Inside an organization the operator can limit each project (`modules/e2e/src/limits.rs`). A
project's files are its test runs' artifacts and its test files; `e2e_project_storage` keeps their
running total with triggers on `e2e_artifact` and `e2e_test_file` beside the organization's (the
artifact keeps its project in `project_id`, as it keeps its organization, since its run is gone by
the time it goes with it), and the cleanup counts it again with the rest. Attachments of issues
count only toward the organization. The limits (`e2e_project_limit`, each `NULL` for none of its
own):

- a project's own quota: without one a project is limited only by its organization's quota; with
  one an upload must fit both;
- what one artifact and the artifacts of one run may take: the instance's defaults (200 MB and
  2 GB unless the operator sets others, kept in `setting` as `e2e:max_file_bytes` and
  `e2e:max_run_bytes`), or the project's own. The runner that claims a job is handed the
  project's (`artifactLimits`, docs/e2e-jobs.md) and leaves out what would be refused. A test file
  keeps its own limit of 25 MB.

An upload is checked in this order, and the 413 names the first limit it would pass, with the
numbers: the limit per file ("An artifact can be at most 50 MB: the limit per file"), the limit per
run, the project's quota ("Project WEB has used up its storage limit of 1 GB (1 GB used)…", code
`project_quota`), the organization's quota ("…its storage quota of 5 GB (5 GB used)…", code
`storage_quota`). The free disk kept for the database (507, below) comes before all of them:
raising a limit does not help when the disk is short. Lowering a limit deletes nothing, as lowering
a quota does not.

Only the operator sets them, in Settings → Storage: per organization a list of its projects with
what each takes and its limits (`GET /api/m/e2e/admin/orgs/{id}/projects`, which says of a project
only its key, name, usage and limits and opens nothing else of it; `PUT
/api/m/e2e/admin/orgs/{id}/projects/{key}/limits` with `{ quotaBytes, maxFileBytes, maxRunBytes }`,
`null` for none of its own), and the instance's defaults (`GET`/`PUT /api/m/e2e/admin/limits` with
`{ maxFileBytes, maxRunBytes }`). A change of a project's limits is in its organization's audit log
(`project.storage_limits_changed`); a change of the defaults in every organization's
(`storage.defaults_changed`), as a module switched for the instance is. Owners see their projects'
usage and limits read-only on the organization's Storage card (`GET /api/m/e2e/org/storage`);
members see none of it.

The database and the files share one disk. The instance keeps room on it for the database
(`TEAM_HUB_DISK_RESERVE`, 2 GB): once a file would leave less free than that, every upload is
refused with 507, whatever the quotas say, while everything else goes on writing. The daily copies
of the database do not count: they go, the oldest first, when a file that every check let in needs
their room. The others are part of the disk that is kept, up to half of it, and never of what a
migration takes. The Jira CSV
export, which waits in the database for a few days, is refused then too, but counts against no quota.

Recordings of test runs need not stay on that disk. The instance's operator can add **storage
nodes**, Linux servers the e2e module reaches over SSH (Settings → Storage; `docs/e2e-jobs.md` →
"Where the bytes are"), and choose one for every organization or per organization. A recording is
still uploaded to the data directory and checked against the reserve and the quota there, then moved
to its node within a minute and served from it; screenshots, text, downloads, attachments and test
files always stay under the data directory. The quota does not change with it: it counts rows, not
where their bytes are.

### The audit log of an organization

Each organization has an append-only log (`org_audit`, `crates/hub-app/src/services/audit.rs`) of
who changed its people (roles, switching off and on, adding, removing, leaving, invitations, links
to set a new password an owner sends, requests to join, the join code), its founding and its name,
its storage quota and the storage limits of its projects, the archives of its data an owner asks for, its settings and keys, its
connections to Atlassian and GitHub, the modules, API tokens, and the administration of its projects (their settings, statuses, issue types, components,
members, transitions and modules). What belongs to an account rather than to an organization
(registering, confirming an address, a person changing their own address) is in no organization's
log, nor is a message that the daily limits on invitations refuse. An entry is written in the
transaction of the change it describes, so a change that is rolled back leaves none, and only for a
real change. It names whoever acted (a person, or a system such as `GitHub`), what was changed, by
id and by its name at the time, and what changed by name; a key is named with whether it was set,
rotated or removed, never its value nor its hint. The owners of the organization and the
administrator of the instance acting in it read it (`GET /api/org/audit`, newest first, by kind and
by person; Settings → Audit log); members cannot, and no organization reads another's. A module
switched for the whole instance is in every organization's log; one the administrator is not in
reads that the administrator of the instance did it, not which account; so does a storage quota the
administrator changes, and suspending the organization or restoring it, with the reason
(`org.suspended`, `org.restored`), or the account of one of its people, without it
(`member.suspended`, `member.restored`).

### A suspended organization

The instance's operator suspends an organization, with a reason, and restores it (Settings →
Organizations, `POST /api/admin/organizations/{id}/suspend` `{ reason }` and
`POST /api/admin/organizations/{id}/restore`, in the browser alone;
`crates/hub-app/src/services/suspension.rs`). Suspended, it is frozen as one that is to be deleted
is (`services::org_deletion::is_frozen` knows both causes, and work in the background picks from
`WORKING_ORGS`): its people read everything and see the reason at the top of every page, its owners
are mailed it too, every write answers 423 `org_frozen` (the browser, API tokens and the tools of the
agents' endpoint alike), its runners are given nothing, its schedule and its syncs with Jira, GitHub,
GitLab and Confluence stop, webhooks are acknowledged and ignored, and nobody joins it. Each person still
changes their own account and leaves, and its owners still download an archive of its data and ask
for its deletion; a deletion asked for before goes on, and is touched neither by the suspension nor
by restoring.

What is under way stops at its next step: an import from Jira ends as failed and says why, with what
it had stored; a read or a push of the worker, and a synchronisation with GitHub, store and send
nothing more and note no error (a read from Jira that stops still links the issues it had stored to
each other); a run of the server's agent goes back to the queue. A run or a test job on somebody's
runner is not reached: what it reports is refused, and once it has been silent for its usual time the
run is queued again and the test job ends as failed. Restored, the organization works again by itself,
but for an import, which an owner starts again, and a test job that ended so. Mail queued before, the
cleanup of old data and an archive being made go on.

The first organization of the instance is never suspended. A suspension closes no account: its
founder can delete the organization and, once it is gone, found another while registration is open.
Stopping abuse usually takes suspending their account too.

### A suspended account

The instance's operator suspends an account by its exact address, with a reason that the operators read
and the person is mailed, and restores it (Settings → Organizations,
`POST /api/admin/accounts/find` `{ email }`,
`POST /api/admin/accounts/suspend` `{ email, reason }`, `GET /api/admin/accounts/suspended` and
`POST /api/admin/accounts/{id}/restore`, in the browser alone;
`crates/hub-app/src/services/accounts.rs`). Suspended is `user.active = 0`, which every way in asks
for: the sessions are deleted, the live streams end, and API tokens, the access and refresh tokens of
connected apps, the agents' endpoint and the person's runners answer 401. Links to set a password and
to confirm the address are deleted, none is made (`team-hub reset-password` says so), and an
invitation, which stays the organization's, works for nobody until the account is restored. Signing in
says "Wrong e-mail or password"; asking for a new password is answered as for any address, and the
mailbox alone is told that the account is suspended. The address cannot be registered again, also for
an account that nobody has claimed yet.

Nothing is begun in the person's name meanwhile: no runner and no agent of the server takes their
queued runs, no runner their test jobs, which wait; their scheduled tasks fail and say why. Of what is
under way, a run of the server's agent goes back to the queue, an import from Jira ends as failed and a
push to Confluence sends nothing more, each saying why; a run or a test job that somebody else's runner
already holds goes on to its end, but what the agent proposes waits for a person even where the project
trusts it, and the pull request of verified tests is opened by the GitHub App, not with the person's
GitHub account. In a project whose changes go to Jira because the person switched that on, nobody's
changes are sent there nor Jira's read, until the account is restored or another owner switches sending
on again; what was not sent waits, and a new issue still gets its key from Jira. A project only read
from Jira is read in the name of another owner who imported it or connected the organization to
Atlassian, and not at all while there is none. Its Jira settings say why in either case. A request of the
person to join an organization is withdrawn. Restored, the person signs in again, their tokens, apps and
runners work, and what waited goes on. A password changed in the profile leaves the tokens, apps and
runners' credentials as they are; one set through a link ("Forgot your password?", "Send password link",
`team-hub reset-password`) ends them, which is what an account somebody else got into needs once it is
restored.

Every organization the person is one of the people of learns that the operator suspended or restored
them, by the live event `member.suspension`, on People and in its audit log, and never why: that is
mailed to the account's address alone. The others learn nothing: an invitation to the address is
answered as for any, and a request to join reads as withdrawn by the person. An organization whose
only owner is suspended has none who can sign in; the operator is shown which ones before suspending.
The operator's own account and another operator's are refused.

### A deleted account

A person deletes their own account (Settings → Profile, or the lobby; `GET /api/me/deletion` for the
plan and `POST /api/me/deletion` `{ password, organizations }`, in the browser alone;
`crates/hub-app/src/services/account_deletion.rs`). The plan says of each organization that the
person leaves it, that it is deleted with the account, or why the account cannot go yet, with the
reasons `org_deletion::request` would give. The request names the organizations the person read
would go; when they are others by then, it is refused and nothing changes. Somebody who can sign in
nowhere asks the operator (`POST /api/admin/accounts/delete` `{ email, organizations }`), who is
refused for anybody who can. An operator could suspend somebody first: each of the person's
organizations reads that in its log.

The row of `user` stays, emptied (`deleted_at`, no password, inactive, "Deleted account", an address
in `deleted.invalid`, which `users::clean_email` refuses to everybody): issues, comments, tasks,
runs and jobs point at it, and SQLite would give its number to somebody else. An organization that
goes with the account waits its week like any other. What the core wrote with the name in it is
written again without it, found by the ids beside it (the history of assignees, other people's
notifications, a task's last failure), and each module does the same (`Module::account_deleting`),
which also calls off runs and jobs that are not over. Where nothing but the name tells whose it is (an
agent's proposal to change an assignee, a page's history, an import's report), it is looked for in the
person's organizations alone, present and former (`account_deletion::THEIR_ORGS`), so that somebody of
the same name elsewhere keeps it. The names of their runners stay on what those did. The organization's log keeps the name until
its entries go, a year later; the entry of the deletion itself has "Deleted account" already. The
live event is `member.suspension`, so that open pages load the people again.

The connection of an organization to Atlassian that the person made, and an API token for Jira or
Confluence entered beside their address (`atlassian::tokens_of`), act there as the person, and go, from
organizations they left before too: the plan says when one that it does not list is among them. While
the instance sends mail, an address the account has not confirmed counts only in the organizations it
owns, or anybody could take the token of an organization they were in by giving their account the
address it uses. The address of an account deleted while it is
suspended leaves a keyed digest (`user.barred_address`): it is not registered again, nor taken by
another account, and an invitation to it makes an account that is suspended from the start; the address
is mailed that and why, and whoever sent the invitation cannot tell.

Mail about a suspension (`outbox::ACCOUNT_SUSPENDED`, `ORG_SUSPENDED`) goes through the queue, which does
not hold the reason: the letter reads it as it goes out, and only while the suspension it is about lasts.
Unlike the rest of the queue it also goes to an account that cannot sign in. Nobody chooses it off;
without mail, or for an address on the list of those not written to, nothing goes and the suspension is
the same.

### A message to every account

The operator writes to every account, to the owners of all organizations or to those of one (Settings →
Organizations, `POST /api/admin/messages/preview`, `POST /api/admin/messages` and
`GET /api/admin/messages`, in the browser alone; `crates/hub-app/src/services/messages.rs`). Who gets it is
settled when the operator confirms: one transaction stores the message (`instance_message`) and a row of
`mail_outbox` for each account, unique by message and account. The page sends a key of its own with the
request, so that one sent twice makes one message. The queue of all mail sends the rows, after any other mail
that is due, so it goes on after a restart. The function that writes the letter also writes the preview.

The rows are the record as well: `address` is where the mail went, `sent_at` when the mail server took it,
`given_up_at` and `error` that it did not. They go after 30 days as other mail does, or with the account, and
the message goes with the last of them. A refusal of an SMTP
server that is not about the address, such as a daily limit, never uses up the tries of such a row. Each mail
to Resend carries a tag made of the row's idempotency key, and the webhook's events name it: a permanent
bounce (`email.bounced`), `email.suppressed` and `email.failed` set `bounced_at` on that row alone,
beside `sent_at`. `email.complained` does not: that mail arrived. The operator sees numbers alone, so that
this makes no list of accounts.

### An organization's archive

An owner downloads an archive of everything the organization keeps (Settings → Organization →
Export, `POST /api/org/export`, `GET /api/org/export`, `GET /api/org/export/{id}/download`;
`crates/hub-app/src/services/exports/`: `mod.rs`, `tables.rs`). It is made on a thread of its own, never in the
request, and at most one of an organization is being made at a time (409 otherwise). Asking for one
is written to the audit log (`org.exported`); an ask that is refused is not. It is a zip
with `data/<table>.json` for every table that holds the organization's rows, the core's and every
module's (`Module::org_tables`), read in one snapshot of the database; the files attached to its
issues under `files/attachments/`, and the files a module keeps with their bytes (`Module::org_files`:
the test files of its projects under `files/e2e-test-files/<id>/<name>`, TEAM-89); and
`manifest.json`, which lists the tables left out and why, and counts the files (`attachments`,
`moduleFiles`, and the ones `missing` from disk).
Its audit log goes in. Sign-in sessions, API tokens, digests of links, password hashes and sealed
secrets never go in, nor any other organization's rows; the files of test runs neither (their rows
do). Nor does what is a person's own, which no page shows an owner either: filters nobody shared,
each person's notifications, and the address and language of a former member's account (only
their name and colour, as the pages show them; the audit log, which goes in whole as its page shows
it to the owners, still names the address an invitation was sent to). The archive lies in
`exports/<org>/` under the data directory, counts against no quota, and is not started while the
disk would keep less than the room for the database once the attachments are copied (507). It can
be downloaded for 7 days after it is ready; then the cleanup above deletes it, and a newer archive
of the organization replaces it once that one is ready (until then, and if it fails, the earlier
one stays downloadable). The download is not compressed again on the way, so that it has its length
and can resume. Only members who are owners ask for, see and download it. An archive whose making
stops on an error, or a panic, is marked failed; one that was being made when the server stopped is
marked failed when it starts again, and one still being made after a day by the cleanup.

## Sign-in and safety

- Browser sessions are an HttpOnly cookie plus a CSRF token required on every write; API
  tokens are Bearer tokens, stored hashed and shown once.
- Passwords are hashed with Argon2; sign-in attempts are rate limited.
- An account is claimed once it has a password, or an identity at the identity provider of an
  organization (`user_identity`, found by issuer and subject, never by address): one rule,
  `membership::CLAIMED`. A link handed to an owner sets no password of a claimed account, an invitation
  does not move its address, and it is never dropped as one nobody came for. Without a password a person
  sets the first one through a link to their own address alone. When the organization with the identity is
  deleted the account stays its owner's, with a hash that fits no password.
- A session the identity provider of an organization let in (`session.sso_org_id`) is confined to that
  organization, since the provider vouches for the person there alone (`AuthUser::confined`): it acts in no
  other, founds and joins none, sees none of the person's others with their invitations, requests, tokens and
  apps, and changes neither the address nor the password, nor deletes the account. The name, the person's own
  keys, their choices of mail and their GitHub account serve all their organizations, so it changes them only
  for somebody who is in no other. Keys and a GitHub account saved in it are marked (`confined_to`) and removed,
  with a notice, in the transaction in which the person joins another organization, whichever way they join
  (`orgs::add_member`, `Module::member_joined`); saved again with a password they are the person's own. API tokens, desktop apps, connected apps and scheduled tasks made in it are
  confined as it is. A runner gets the person's own GitHub token only when neither the session that asked for
  the run or test job nor the one the runner works in is confined, otherwise a token for its repository alone;
  with that account a confined session, run or test job comments, reviews and opens pull requests only in a
  repository an installation of the organization reaches (`client::as_person_fits` of the GitHub module);
  the address GitHub sends an owner to after installing the app only notes the installation in it, and a button
  finishes, so that no link connects one;
  a shared runner gets their model key for a confined run only while they are in no other organization
  (`agent_run.confined`, `e2e_job.confined`). Who runs the instance is not let in this way, nor from the moment
  they are given the role. Checked with the row `authenticate` reads anyway, so it costs no query. While single
  sign-on is off, such a session and what was made in it are refused, and a scheduled task last saved in one
  does not run.
- An organization's identity provider and its domains (`services::sso`) are set up by an owner who signed in in
  the browser with a password: not with an API token, and not by somebody the provider let in, who could widen
  their own limits. All of it is there only with `TEAM_HUB_SSO` on; off, its routes answer 404 and neither a
  provider nor a resolver is asked, whatever is stored. The provider's addresses, also those it names itself,
  go through `Outbound::agent`. An ID token counts only signed with RS256 or ES256 by a key the provider
  publishes for that algorithm, and only for this issuer, client, trip and time (`services::sso::oidc`). Trying
  the provider out makes no session, account or identity, and what went wrong is said in words of this server's
  own, never the provider's. Another issuer, or none, ends what the previous one let in: identities, sessions
  and the tokens, desktop apps, connected apps and runners' credentials made in them; scheduled tasks last
  saved in them are switched off, live streams of such sessions close, and runs and test jobs asked for in them
  are offered to no runner until the person has an identity in the organization again (`sso::still_lets_in`), as
  those of somebody who left it; what was sent by name to a runner whose credential went too ends as failed
  (docs/runners.md). A domain is proven by a TXT record, or by the word of the instance's
  administrator, for one organization at a time (`org_domain_proven`). The resolver (`TEAM_HUB_DNS_URL`) is the
  operator's choice, so it may be inside the network.
- Signing in through that provider (`services::sso::sign_in`) starts with an address, of which only the domain is
  looked up: the organization that proved it says where the browser goes. What comes back is believed only about
  addresses in the domains that organization proved, and decided in one place, `decide`, once on the return and
  again when the person says yes on `/sso/finish`. Known by issuer and subject, an active member goes in, whatever
  address the provider gives: also after the organization gave its domain up, when they start with an address in
  another domain it has proven, and with none left no address leads there (`domains::remove`; at Google the
  Workspace's own domain has to stay proven too). By address the rules are stricter than what the provider vouches
  for, since it may vouch for another person than the one whose account this is:
  1. A member's account is connected by its address only when that address is proven (`user.email_proven`), or when
     nobody can sign in to it: nobody has claimed it yet, or an earlier provider of this very organization, now
     removed, let it in (`auth::no_password_fits`). Anybody can type a colleague's address into an account with a
     password of their own. Otherwise whoever has the account connects it in their profile, with the password
     (`sso::link`).
  2. An account made for an invitation and not claimed yet is not let in, whatever the organization allows: the
     link in the invitation proves the address and carries the role, so it is what lets the person in. One that has
     run out stands in the way too, until an owner sends another or withdraws it.
  3. An account outside the organization joins only with a proven address, and by an invitation of that
     organization that still holds, or where the owners let anybody from the provider join (`org_sso.jit`). An
     invitation gives its role and is used up in the same transaction. Somebody who left, was removed or was
     switched off needs the invitation in either case. All of them come in through `orgs::add_member`.

  Nobody who runs the instance gets in this way, nor an account another subject of the provider is connected to.
  Why somebody is refused is written to the log without saying who; the page says the same to all of them, and only
  after the provider has vouched for the address, never when the sign-in starts. What is left: whoever runs the
  provider can have it vouch for any address in their own proven domains, and learn from the answer which of them
  have an account on this instance. The browser is held to its trip by a cookie of its own (`th_sso`), as there is
  no session yet (`sso_sign_in`).
- An organization may let its members in only through its provider (`org_sso.required`, `services::sso::required`):
  an owner switches it on with their password typed again, while people sign in there and the last test went
  through, and it goes with the switch for signing in, with the provider and with another issuer or client. One
  rule, `password_enters`, then says that a member's password opens no session there, whereas an owner's and the
  instance's administrator's do. `authenticate` asks it with the row it reads anyway, so sessions that were open
  are refused there too, until the rule goes; the live stream asks it with each event. Every place that makes a
  session or moves one asks it as well (`auth::create_session`, `orgs::switch`, `invitations::accept`,
  `membership`, `org_deletion`): it picks an organization the password opens, and with none left the answer is
  `403 sso_required`, which names the organizations. Only a right password gets it, so it tells nobody else that
  the account exists, and an invitation is accepted all the same. `POST /api/sso/required` then takes the password
  once more and sends the browser to the provider; on the return the account is connected to the subject, unless
  either has another or the password was changed meanwhile, and the session is confined like any other of that kind.
  An owner's or administrator's password that opens such an organization is recorded there (`member.password_used`).
  API tokens, desktop apps, connected apps and runners do not ask the rule. While single sign-on is off on the
  instance, what is stored locks nobody out.
- Somebody no organization of theirs lets in with a password still has an account of their own. When they ask for it
  (`POST /api/login` with `ownAccount`; without it the answer stays `403 sso_required`) they get a session that acts
  in no organization, as a newcomer's does (`auth::create_account_session`, `auth::Newcomer`). It reaches their name,
  address and password, the deletion of the account, their invitations, and asking to join or founding an
  organization; every other route answers `no_organization`, and
  `crates/hub-server/tests/sso_own_account.rs` asks all of them. It goes into an organization only where a password
  does: by joining one (`orgs::adopt_newcomer_sessions`, `invitations::move_in`), or, when an owner lets passwords in
  again, once the person says so (`orgs::switch`, `Lobby::opens`). The answer to a request to join is not told in an
  organization that wants a company account, where whoever runs its provider could read it. A confined session is
  told to sign in with a password only where that helps: not for the company account itself while it is the only way
  in (`sso::link`), nor for what serves all organizations of somebody no password lets into any of them
  (`orgs::refuse_shared`).
- A trip to GitHub, Atlassian or an identity provider and back is finished only in the browser session it was
  started in, while that acts in the same organization (`auth::session_hash`, `gh_oauth_state`,
  `atlassian_oauth_state`, `sso_state`).
- Tokens of other systems (GitHub, GitLab, Confluence) are encrypted at rest with the instance key and
  never returned by any route; forms show a hint and treat a blank field as "keep it".
- Webhooks are only read when signed with the configured secret, and each delivery once.
- The webhook of a GitLab project (`modules/gitlab/src/webhook.rs`) only wakes a read: nothing in the body it sends
  is stored or acted on, not even once its signature held, and what changed is asked of GitLab. Its signing key
  is made from a secret of the organization's (encrypted like the tokens above), the repository's id and the
  project's number on GitLab, so it is stored nowhere and is good for that one project. A GitLab older than 19.0
  does not sign; it sends a token made the same way. A delivery that does not hold (no signature, a wrong one, one
  more than five minutes old) gets the same 401 as one for a project that does not exist. However many hold, the
  project is read at most once in 30 seconds.
- The module `gitlab` is off until the instance's administrator switches it on (`default_enabled: false`), and while
  it is off, for the instance, an organization or a project, no request goes to any GitLab, not even to remove a
  webhook.
- The instance's GitHub App (Settings → GitHub) is registered from a manifest; its private key,
  webhook secret and client secret are stored like the tokens above, and installation tokens
  live only in memory, for at most an hour. An installation number GitHub puts in a browser
  address can be forged, and GitHub lists an installation to everybody who reaches one of its
  repositories, so an organization's owner claims an installation only with the GitHub account
  linked in their profile, and only when that account manages it. GitHub is asked with the token
  of the authorization that ends the installation, which must be the linked account's (a GitHub
  organization with SAML single sign-on shows itself only to a token made in a session with
  single sign-on, which the token stored with the link may not have been): GitHub lists the installation
  to it, and it is the GitHub user the installation is for, or an owner (`admin`) of that GitHub
  organization (`GET /user/memberships/orgs/{org}`, which needs the App's organization permission
  Members: read; an App registered before it asked for it is given that permission by hand in
  its settings on GitHub, and each installation accepts it). An installation another
  organization here has claimed stays its own until it disconnects it. A new key cannot be
  pasted in yet: removing the app here and registering it again makes a new app, which every
  account then installs again.
- The instance's operator (its administrator) sees of every organization when it was made, how many
  people it has, and the names and e-mail addresses of its owners and of nobody else in it
  (Settings → Organizations, `GET /api/admin/organizations`), so that there is somebody to write
  to, and suspends it or restores it there (above). An account they find by its exact address alone,
  to suspend it, or to delete it for somebody who cannot sign in, and see its name and organizations only when it owns one; there is no list of
  accounts, but for the suspended ones. They also see which versions of the terms the account accepted and
  when (`terms_acceptance`), and the text of each as it was (`terms_text`,
  `GET /api/admin/terms/{version}/{en|pl}`). The operator also sees the name and storage use of
  every organization and sets its quota (Settings → Storage), and the key, name, storage use and limits
  of each of its projects, and limits what costs (Settings → Limits, `services::limits`,
  `/api/admin/limits` and `/api/admin/orgs/{id}/…`):
  - for the whole instance, without a restart: agent runs the server carries out at once,
    comparisons at once, the most tokens of a run and of one answer and the most steps of a run,
    whether anybody may register, mails a second, invitations a day for each organization, and
    the storage quota and the most people and projects of an organization without ones of its own.
    Each is the environment's value until the operator sets it (`setting`, `limits:…`); the free
    disk kept for the database stays the environment's alone and is only shown;
  - for each organization, overriding what its owners chose: its AI turned off (no runs, no
    explorations, no key to any runner), the providers and the models of each it may use, a
    ceiling on its monthly spending (its owners' cap is held under it), and modules switched off
    for it alone (kept in `org_setting` under `operator:…`, which the owners' saves never touch).
    The owners' own settings are never rewritten: what points outside the limits stays and is
    refused, with the reason, when a run would use it. Every such change is written to that
    organization's audit log, by "the administrator of this instance" unless the operator is one
    of its people;
  - for each organization as well, how many people and projects it may have, 0 (out of the box) for
    no limit. People are its active members (`org_member.active`), the number the operator sees;
    projects are all of its own, archived ones included. The two checks
    (`limits::refuse_if_people_full`, `limits::refuse_if_projects_full`) stand where people and
    projects come in (`orgs::add_member`, `membership::set_active`, `invitations::join`,
    `projects::create_project`), inside the transaction that adds, so a limit lowered below what
    there is takes nothing away. An invitation is refused before it goes out, and an import from Jira
    before it starts, when there is no room for its project. The accounts such an import makes are
    switched off from the start and take no place.

  The operator sees an organization's AI settings without any key (whether each provider has
  one, yes or no, never the key or its last characters), and nothing of its content: an
  organization's projects, issues, pages and members' work are only its members', and the
  operator's own rights inside an organization are only those their membership gives. The
  owners' `PUT /api/m/agents/settings` stays theirs alone.
- A private project is indistinguishable from a missing one for people outside it.
- Attachments are served so that nothing in them can run script.

## Modules

See [modules.md](modules.md). A module adds tables, routes, webhooks, query-language fields,
badges on cards, a panel on the issue page, a section of "My work", tools for AI agents,
kinds of task for [the schedule](schedule.md) and its own screens, and can be switched off at runtime: for the whole instance, for one
organization by the instance's operator (`operator:modules_off` in `org_setting`: the module's routes answer 404 for it,
`ModuleInfo::off_in_org` hides its screens, and it counts as off in every one of its projects; its routes under
`/api/m/<module>/admin/`, about the whole instance, stay for the operator even when it is off for the operator's own
organization, and so do the screens' pieces for them, `useInstanceModules`), or for one
project (the `project_module_off` table lists what is off where; the host then leaves the
module's badges and panel out of that project's issues, and the interface its navigation).
