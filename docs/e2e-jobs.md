# Test jobs: running a repository's e2e suite from team-hub

The `e2e` module so far only received reports. A **job** asks a runner to produce one: check
a repository out, run its [e2e](https://github.com/e2e-inc/e2e) suite with recording on, and
send back the report with its videos and screenshots, which the module then shows as a
session a person can watch. All routes are under `/api/m/e2e`; shapes are camelCase JSON.

## Project settings

`GET /projects/{key}/settings` (anyone who sees the project; secrets by name only),
`PUT /projects/{key}/settings` (project administrators):

```ts
type E2eSettings = {
  repo: string | null;          // "owner/name"; null: no jobs for this project
  ref: string;                  // branch, tag or commit run by default; saved empty: the default branch of the repository tested when it is one of the project's, else "main"
  directory: string;            // narrows where runners look for suites (see "Finding the suites"); "" for the whole repository
  installCommand: string;       // "" (the default): picked from the lockfile, see "Finding the suites"
  runArgs: string;              // extra arguments for `e2e run`, e.g. "--workers 2"
  video: 'on' | 'retain-on-failure' | 'on-first-retry' | 'off';   // default "on"
  trace: 'on' | 'retain-on-failure' | 'off';                       // default "on"
  env: Record<string, string>;  // plain variables for the suite, e.g. the address of the app under test
  secretNames: string[];        // names of stored secrets; values are write-only
  timeoutMinutes: number;       // a job is stopped after this long; default 30, at most 240 (an exploration whose own
                                // time limit and 15 minutes are longer gets those: see "Exploring the app")
  scenarioBatchSize: number;    // tests made from an exploration one run verifies; default 10, 1 to 100 (see "Scenarios from an exploration")
  appUrl: string | null;        // the app an exploration opens (see "Exploring the app"); null: no explorations
  accounts: { name: string; login: string; hasPassword: boolean }[];   // test accounts (see "Without a suite in the repository")
  formerAccountSecrets: string[]; // read-only: secrets an account named before TEAM-89, still there
  mayNeedOwnSuite: boolean;     // read-only: an exploration may need team-hub's own suite (see "Who gets the job")
  repoUnreachable: boolean;     // read-only: no GitHub App installation reaches the repository tested (`repo`, or projectRepo when empty) in this project (see "A repository no installation reaches")
};
// PUT takes the same, with `secrets?: Record<string, string | null>` (null removes one) instead of secretNames;
// `accounts?: { name: string; login: string; password?: string | null; previousName?: string | null }[]`,
// when sent, replaces them all (a password left out or empty keeps the stored one);
// `ownRunnersOnly?: boolean` keeps a new `repo` no installation reaches (see below).
```

A field `PUT` leaves out keeps what is stored (`repo: null` takes the repository away), and a
secret it does not name is left alone. Names of variables and secrets are what a shell can
export (letters, digits, `_`), and one name is not both.

Secret values are encrypted at rest with the instance key and leave the server in one place
only: the answer to the runner that claims a job. A secret whose name starts with `E2E_USER_` (in
any case) is refused (400): a runner gets the test accounts' logins and passwords in such variables.
Nor is a secret named as a property of `Object.prototype` (`__proto__`, `constructor`, `toString`
and the others, `settings::OBJECT_PROPERTIES`; TEAM-93): the settings page keeps what a save does to
the secrets by name in a plain object. One stored before still goes with a removal.

**A repository no installation reaches** (TEAM-96). A runner nobody sits at clones a job's
repository with a token of the GitHub App when it is shared, or when the job is somebody else's
(`docs/runners.md` → "Git access per runner kind"), and the App gives one only for a repository
connected to the project in its GitHub settings and reached by an active installation of the
project's organization. A job in any other repository fails when such a runner claims it. So a
`PUT` that sets `repo` to a new repository the stored installations say no such token can be
given for (`App::repository_reachable`, GitHub is not asked) is refused (400, code
`repo_unreachable`): "No GitHub App installation of the organization reaches {repo} in this
project, so a shared runner gets nothing to clone it with; connect the repository in the
project's GitHub settings, or leave the field empty". Being connected is not enough (TEAM-103):
a repository connected to the project (`App::project_repositories`) that no installation reaches is
refused too, under the same code, with what is missing instead: "{repo} is connected to this
project, but no GitHub App installation of the organization reaches it, so a shared runner gets
nothing to clone it with; install the organization's GitHub App on the repository, or lift the
installation's suspension". Without the GitHub module switched on for
the project, no repository is reached. Such a repository is still a working setup for people's
own runners and the desktop app, which clone it as a person (their linked GitHub account, their
own git sign-in): `ownRunnersOnly: true` keeps it, and the settings page offers that after the
refusal ("Save anyway"), which it shows at the field and toasts too, since the Save button is far
below it. An empty `repo` (the project's own repository) is never refused, even while no
installation reaches that one (a job in it then fails at claim on a shared runner), nor one saved
before that the `PUT` leaves as it is; `repoUnreachable` says whether the repository tested (the
saved one, or with an empty field `projectRepo`) is reached, and the page warns while it is not, naming what a shared runner needs: the organization's GitHub
App installed on it and not suspended, and the repository connected in the project's GitHub settings.

`GET /projects/{key}/suites` (anyone who sees the project) gives what `directory` can be picked
from: the folders the project's runners found suites in, in its latest 50 lists (see "Listing a
branch's tests"), by folder, each with the ref and time of the newest list it was in. Every list
counts, not only the newest, since a list made while `directory` names a folder holds only that
folder's suites. A suite at the repository's root is left out: an empty `directory` already
means the whole repository. Any other folder can still be typed.

```ts
type E2eSuiteFolders = { folders: { dir: string; gitRef: string; listedAt: string }[] };
```

## Jobs, for people

```ts
type E2eJobState = 'queued' | 'claimed' | 'running' | 'succeeded' | 'failed' | 'cancelled';
// succeeded: the suite ran and a report arrived (its tests may have failed: see the run).
// failed: the suite could not be run (clone, install, no report, timeout).
type E2eJob = {
  id: number; projectKey: string; state: E2eJobState;
  kind: 'run' | 'list' | 'explore';   // run the suite, only list its tests (see "Listing a branch's tests"), or explore the app (see "Exploring the app")
  repo: string; ref: string; commit: string | null;
  branch: string | null;        // the branch asked for, when `ref` is the commit it pointed at
  filter: string | null;        // test files or a --grep pattern, as typed
  goal: string | null;          // an exploration's goal, as typed; null for the other kinds
  appUrl: string | null;        // the address an exploration opens, as the settings had it when it was asked for
  suite: string | null;         // the folder of the suite a run is for ("" for the root); null: the runner finds it
  video: string; trace: string;
  requestedBy: number;
  onRunner: string | null;      // the runner the job was sent to by name (docs/runners.md); null: any that fits
  onRunnerName: string | null;  // the name that runner had then
  runnerName: string | null;
  runId: number | null;         // the stored run, once the report has arrived
  error: string | null; cancelRequested: boolean;
  step: string | null;          // what the runner is doing: "cloning", "installing", "running" (or "listing", or "exploring"), "uploading"
  createdAt: string; startedAt: string | null; finishedAt: string | null;
};
type E2eJobDetail = { job: E2eJob; log: { seq: number; text: string }[]; logTruncated: boolean };
// logTruncated: the job's first lines are no longer kept (only the newest 2000 are).
```

| Request | Answer |
|---|---|
| `POST /projects/{key}/jobs` `{ ref?, branch?, filter?, suite?, video?, trace?, taskId?, onRunner? }` | `E2eJob` (members; 409 when the project has no `repo`). `branch` names the branch `ref` was taken from when `ref` is a commit; the run its report makes is shown under that branch. `suite` runs that suite's folder (a path inside the repository, `""` for the root; 400 otherwise, and 400 with an `onRunner` that does not find suites itself); `filter` is then relative to it. With `onRunner` the job waits for that runner (`docs/runners.md` → "Sending work to one runner": 400 for a runner this module has not heard from or one that does not work for the project, 403 for somebody else's computer) |
| `GET /projects/{key}/jobs?limit=` | `E2eJob[]`, newest first |
| `GET /projects/{key}/jobs?panel=true&limit=&before=` | The Tests panel (TEAM-136): `E2eJob[]`, newest first. Up to `limit` finished jobs with an id below `before` (successful `list` jobs left out; the run dialog shows them), and, without `before`, every queued, claimed and running job however many there are. The panel asks for one more finished job than it shows to know whether there is an older page |
| `GET /jobs/{id}?after=<seq>` | `E2eJobDetail`; `log` holds the lines after `after` (the last 2000 lines are kept) |
| `POST /jobs/{id}/cancel` | `E2eJob` (members); a queued job is cancelled at once, a running one when the runner next looks |

A job a runner holds is only marked (`cancelRequested`) by a cancel. It becomes `cancelled`
with the runner's next `PATCH` (whose answer then says `state: "cancelled"`), or with its
`finish`, whichever comes first.

Every change announces `e2e.job` `{ jobId, state }` with the project, so pages follow a job
live without polling; new log lines announce `e2e.job.log` `{ jobId, seq }` at most once a
second (the last lines of a burst are announced when that second has passed). An uploaded
file announces `e2e.artifact` `{ runId, artifactId, path }`, saved settings `e2e.settings`.

## Jobs, for runners

A runner is whoever's API token it sends; it must be able to edit the project. A shared runner with a
credential of its own is nobody, and takes the jobs of every project of its organization
(`docs/runners.md` → "A shared runner's own credential").

| Request | Answer |
|---|---|
| `POST /jobs/claim` `{ runnerId, runnerName, projects?, interactive?, version?, pinnedOnly?, shared?, kinds?, codexLimitedUntil? }` | The job the caller takes next, now `claimed`, as `{ job: E2eJob, settings: E2eSettings & { secrets: Record<string, string> }, credentials?: { githubToken?: string, githubTokenExpiresAt?: string, gitBase?: string }, model?: … \| null, scaffold?: { folder, files }, testFiles?: { id, name, size, sha256 }[], brief?: string, artifactLimits: { maxFileBytes, maxRunBytes } }` (`model` only for an `explore` job, and `null` for one on its requester's own Codex sign-in or Claude subscription: "Exploring the app"; `brief` only for an `explore` job, to a runner that names `"explore-brief"`: "What the next exploration starts with"; `scaffold` for an `explore` or `scenarios` job: "Without a suite in the repository", and for a `scenario-run` job with the scenario's test among its files: "Running a scenario"; `testFiles` only for a `scenario-run` job whose upload steps use test files: "Test files"; `artifactLimits`, what one file of the run and its files together may take in the job's project: "Artifacts" below; no `credentials` for a job without a `repo`); `null` when there is none. A job whose requester left the organization, is switched off there, or is suspended by the instance's administrator is handed to nobody meanwhile, nor is one asked for in a session of the organization's identity provider once that provider is gone |
| `PATCH /jobs/{id}` `{ state?: 'running' \| 'failed', step?, commit?, error?, suiteModel?, repoSuite?, briefDropped? }` | `E2eJob`; read `cancelRequested` from it. `suiteModel: true`: an exploration was handed the organization's model, or was to run on its requester's Codex sign-in or Claude subscription, but the suite's own runs (see "Exploring the app"). `repoSuite: true`: an `explore` or `scenarios` job was handed team-hub's suite, but runs in the repository's (see "Who gets the job"). `briefDropped: true`: an exploration's suite explored without the brief it was handed, and the job keeps none (see "What the next exploration starts with") |
| `POST /jobs/{id}/log` `{ lines: string[] }` | `{ seq }`; lines are cut at 2000 characters |
| `POST /projects/{key}/runs?job={id}` (the report, as today) | `E2eIngestResult`; the run is tied to the job |
| `PUT /runs/{runId}/artifacts?path=<path>` (raw body, `content-type` set) | `{ id }` — `path` is the artifact's path exactly as the report names it |
| `POST /jobs/{id}/catalog` `{ suites, pairs }` (see "Finding the suites") | `{ tests }` — only for a `list` job, after its `commit` was sent; at most 16 MB |
| `POST /jobs/{id}/scenarios-report?suite=<dir>` (the report of `e2e run`, raw JSON) | `{ verified, rejected }` — only for a `scenarios` job (see "Scenarios from an exploration"); at most 64 MB |
| `GET /jobs/{id}/test-files/{fileId}` | The bytes of a test file the job hands over (`testFiles` of its claim), for the runner that holds it while it has not ended: 403 for another token, 404 for a file the job does not hand over, 409 once it has ended (see "Test files") |
| `POST /jobs/{id}/finish` `{ error? }` | `E2eJob`: `succeeded` when a run is tied to it (a `list` job: when its tests arrived) and no error is given, else `failed` (`cancelled` when a cancel was asked for). A job that has already ended is answered as it ended, so a runner may always finish |
| `POST /jobs/{id}/release` `{ reason, until? }` | `E2eJob`, `queued` again: the runner gives back an exploration on its requester's own sign-in (`modelSource` `"codex-login"` or `"claude-login"`), or a batch of the tests made from one verified on the requester's Claude subscription (TEAM-163), that the sign-in cannot carry out now, its usage limit reached before a report came (TEAM-156, "The model and its key"). A `scenarios` job keeps the commit it was checked out at, and its next claim hands the same batch again; the give-backs count for each batch alone (`releasedCount` is 0 again once a batch is verified), since a long job on a subscription may meet its limit at more than three batches. The job keeps `onRunner`, `model` and `modelSource`, and waits for the same runner; what the claim set (`runnerName`, `startedAt`, `step`, the brief) goes. `waitingReason` and `waitingUntil` (RFC 3339 in UTC, when `until` was given) show why and until when, until a runner claims it again; `releasedCount` counts the give-backs, and the third one fails the job with `reason` instead. A log line says "[server] Given back by <runner>: <reason>". 400 for any other job, without a `reason`, or with an `until` that is no RFC 3339 time; 403 for any token but the one of the runner that holds the job (so also once it is queued again); 409 once the job has ended, and once its report has arrived (finish it then). A job somebody asked to cancel ends `cancelled` instead. An older server answers 404: finish the job as before |

Every claim also says "this runner is here" (`docs/runners.md`): `interactive` (default
true), `version` (default `""`) and `pinnedOnly` (default false) are kept with the runner's
id, name and `projects`, and shown in `GET /api/runners`. A runner id belongs to its organization,
and in it to the person whose token used it first: 409 for anybody else there (TEAM-62). A runner is offered the jobs sent to it by
name before older ones from the queue, never a job sent to another runner, and with
`pinnedOnly` nothing from the queue at all.

`kinds` (default `["run"]`) says what the runner can do: `"run"` runs the suite, `"list"`
lists a branch's tests, `"suites"` says it finds the suites on the commit itself and runs
the one a job names ("Finding the suites"), and `"explore"` explores an app ("Exploring the
app"). An `explore` job is handed only to a runner that names `"explore"`: an older one would
take it for a run of the whole suite. A `list` job is handed only to a runner that names
`"list"` and `"suites"`, and a `run` job with a `suite` only to one that names `"suites"`: a
runner from before list jobs would take a list job for a run of the whole suite, and one from
before suites were found would list or run the folder of `directory` instead. A run without a
`suite` goes to any runner that runs. `"org-model"` says an exploring runner builds the
organization's model it is handed and starts signed in as the job's `session` (TEAM-27): an
exploration that names a `session` or a `model` is handed only to such a runner, and sending one
to an older runner by name is refused (400 "That runner is from an older desktop app or runner: it
cannot start signed in or use the organization's model…"), since an older one would drop both and
explore signed out with the suite's own model. Only such a runner is handed the organization's key.
`"scenarios"` says it verifies the tests made from an exploration ("Scenarios from an
exploration"): a `scenarios` job is handed only to a runner that names it, which an older one would
take for a run of the whole suite, and sending one by name to a runner that does not is refused (400).
`"own-suite"` says it explores and verifies in team-hub's own suite where the repository has none,
or the project has none ("Without a suite in the repository"): an exploration or a `scenarios` job
that may need it (`own_suite`) is handed only to a runner that names it, and sending one by name to a
runner that does not is refused (400 "That runner is from an older desktop app or runner: it cannot
test this project without an e2e suite in its repository…").
`"scenario-run"` says it runs a scenario composed in team-hub of the steps of the project's library in
team-hub's own suite ("Running a scenario"): a `scenario-run` job is handed only to a runner that
names it, which an older one would take for a run of the suite, and sending one by name to a runner
that does not name it and `"own-suite"` is refused (400).
`"scenario-files"` says it downloads the test files a scenario's upload steps use before it runs the
scenario ("Test files"): a `scenario-run` job with test files (`e2e_job_test_file`) is handed only to
a runner that names it beside `"scenario-run"` and `"own-suite"`, which an older one would run without
them, and sending one by name to a runner that does not is refused (400 "That runner is from an older
desktop app or runner: it cannot hand a scenario the test files its upload steps use…").
`"explore-brief"` says it hands an exploration's agent what earlier runs of the project left ("What
the next exploration starts with", TEAM-29): only such a runner is handed a brief with the claim. An
older one still takes explorations; it is handed none, and the job keeps none.
`"explore-budgets"` says an exploring runner passes the steps and the time limit a job names
(`maxSteps`, `timeoutMs`) to `e2e explore` ("Exploring the app", TEAM-133): an exploration that names
either is handed only to a runner that names it beside `"explore"`, and sending one by name to a
runner that does not is refused (400 "That runner is from an older desktop app or runner: it cannot
set an exploration's steps or time limit…"), since an older one would drop both and explore with
e2e's defaults, 8 steps and 10 minutes. An exploration that names neither goes to any runner that
explores, as before.
`"explore-codex-login"` says a person's own desktop app holds their Codex (ChatGPT) sign-in and
explores on it ("Exploring the app" → "The model and its key", TEAM-134). The desktop app names it
only while it is signed in to Codex (the same moment it announces the `codex-login` engine for agent
runs, `docs/runners.md`); a runner nobody sits at and the team's runner never do. An exploration on
the requester's sign-in (`modelSource: "codex-login"`) is handed only to the runner it was sent to,
when that is the requester's own (`interactive`, not `shared`, its person the job's requester) and
names `"explore-codex-login"` beside `"explore"`; signed out, the job waits for it. Sending one
anywhere else is refused when it is asked for (400, below). While the sign-in is at its usage limit
(TEAM-156) the desktop app stops naming `"explore-codex-login"`, so the explorations sent to it wait,
and says until when in `codexLimitedUntil` (RFC 3339); each claim says it anew, and one without it
(the limit reset or was lifted by hand, or an older app) clears it. A time that cannot be read counts
as none. Meanwhile the app still holds the sign-in: a new exploration sent to it on that sign-in is
taken, and waits; `GET /api/runners` shows the time on the runner's e2e work (`codexLimitedUntil`),
to the runner's own person only, while it is ahead.
`"explore-claude-login"` says a person's own desktop app explores on their Claude subscription, the
Claude Code login of that computer ("Exploring the app" → "The model and its key", TEAM-157). The
desktop app names it only while that login is a subscription, not an API key; a runner nobody sits at
and the team's runner never do. The same rule as for Codex holds: an exploration on it
(`modelSource: "claude-login"`) is handed only to the runner it was sent to, when that is the
requester's own and names `"explore-claude-login"` beside `"explore"`; otherwise the job waits for
it. A Codex sign-in does not carry a Claude exploration, nor the other way round: each waits for the
kind of its own source. `GET /api/runners` lists `"claude-login"` among the `engines` of the runner's
e2e work while its claims name it, which is what "Explore the app" goes by.
`"scenarios-claude-login"` says the same app also verifies the tests made from an exploration on that
subscription (TEAM-163, "Scenarios from an exploration" → "The model"): desktop 0.7.8 and newer name it
beside `"scenarios"` and `"explore-claude-login"`, under the same rule. A `scenarios` job with
`modelSource: "claude-login"` is handed only to the requester's own app that names it; 0.7.7 names
`"explore-claude-login"` alone and would verify such tests with no model at all, leaving every one out,
so it does not get them. `GET /api/runners` then lists `"scenarios-claude-login"` among the `engines`
too, which is what "Create scenarios" goes by.

`shared: true` (default false) announces the team's runner (`docs/runners.md` → "Shared
runners, people's own keys and git access"). It is accepted only with `interactive: false` and from a
runner's own credential or the token of an owner or of the instance's administrator: 403
otherwise. The answer to the claim of any runner that is not `interactive`
carries `credentials: { githubToken, githubTokenExpiresAt?, gitBase? }` for that job's clone
and fetch only (`docs/runners.md` → "Git access per runner kind"): on a shared runner, and
for anybody else's job on a runner of somebody's own, a token of the GitHub App for the
job's repository alone; for the owner's own job on their runner, the owner's own token from
their linked GitHub account. When none can be given the claim answers 409 and the job fails
with the reason (no App installation reaches the repository, or the owner's account is not
linked). An interactive runner (the desktop app) gets no `credentials` field: it uses the
person's own git sign-in. The token is made when the claim is answered; it is not kept on
the job and no other route returns it.

A claimed or running job whose runner has not been heard from for ten minutes fails with
"the runner stopped answering" (any write to the job counts as an answer: a `PATCH`, log
lines, the report, an upload to its run). Only the runner that claimed a job may write to
it: 403 for any other token. `PATCH` and `log` on a job that has ended answer 409, which
tells a runner that came back late to stop. A log line is stored without terminal escape
sequences.

Artifacts: at most 200 MB each and 2 GB per run, unless the instance's operator set other defaults
or limits for the project (docs/architecture.md → "How much an organization may store"). The claim
hands the runner the job's project's (`artifactLimits: { maxFileBytes, maxRunBytes }`), and the
runner leaves out a file larger than one may take, or one past what the run may hold with what it
sent before, with a line in the job's log that says which ("[runner] a/video.webm is left out: 250
MB is more than one file may take (200 MB)"); a server from before sends none, and the runner keeps
200 MB and 2 GB. An upload past a limit is refused with 413 naming it (the limit per file, the limit
per run, the project's quota, the organization's quota), and every byte of a run's files counts
toward its project's total and its organization's quota. Kinds by extension (`.webm`/`.mp4` video,
`.png`/`.jpg` screenshot, `.md`/`.txt`/`.json`/`.log` text, anything else a download).
`GET /artifacts/{id}` serves one to whoever can see the project, with `Range` support so a
video can be seeked, `content-disposition: inline` for media and `attachment` plus
`x-content-type-options: nosniff` for the rest. Deleting a run deletes its files. A recording
(`video`) of a test run goes 30 days after it was uploaded, from disk too (TEAM-63,
`services::retention`); screenshots, text and downloads stay, and so do the run and its results.
The recordings of an exploration of the app (a run listed among the explorations: `IS_EXPLORATION`
in `modules/e2e/src/model.rs`; a run of the suite whose report also explored what a change affects
stays a run of the suite) do not expire (TEAM-161): they go only with their run. Each removed path is
noted (`e2e_artifact_removed`), and the sessions mark those files `removed: true`; a file the
runner never sent stays `removed: false`.

Once the run's job has ended (`succeeded`, `failed`, `cancelled`), `PUT /runs/{runId}/artifacts`
still takes a recording (`.webm`/`.mp4`) from the person whose runner carried the job out
(`e2e_job.runner_user_id`), within the same limits, so that the desktop app can send one it kept
on its computer afterwards (TEAM-161); the job's log gets a line saying who sent which file, how
large, and when ("[server] Robert Runner sent the recording recordings/812/1.webm (3.2 MB) after the
job ended, at 2026-12-14T19:02:11.000Z"). Anyone else is refused with 403, and any other kind of
file with 409. While the job is at work, and for a run no job produced, nothing changes.

A headless runner sends each WebM recording as a lighter copy made with ffmpeg, under the same
path (docs/cloud-runner.md → "Recordings"); the server cannot tell it from the original. The
server may keep a recording on a storage node instead of under its data directory ("Where the bytes
are", below).

The desktop app (an interactive runner, not a headless one) keeps the original videos (TEAM-137).
It copies each video the report names into `recordings/<job id>/<n>.<ext>` in its data folder
(folders `0700`, files `0600`; a file already there is never overwritten, the next free `n` is
taken) and puts that relative path in the report in place of the suite's own. The original never
joins the uploads, even when saving it fails. After the report and the other files, it sends a
lighter copy of each kept video to the run under that same relative path (TEAM-161,
`apps/desktop/core/src/recording_upload.rs`), unless *Also send recordings to the server* is off in
its settings (on by default; then the log says the recordings stay only on the computer). A WebM is
compressed as the headless runner compresses it (the original goes when ffmpeg is missing or makes
nothing smaller); a copy still larger than `artifactLimits.maxFileBytes`, or one the server refuses
as too large (413), is made again harder, at half the width and height and at most 10 frames a
second, and is left out with a line in the log only when even that is too large.  An MP4 goes as it
is; a `.mov` or another kind stays only on the computer (the server would keep it as a download).
Each file sent is noted in `recordings/<job id>/.sent`, and each that can never go (too large even
compressed harder, or its job has no run) in `.left-out`; neither is offered again. Before each
compression the app sends a log line at once ("Compressing … to send a copy"), so the server keeps
hearing from the job however many recordings it has. Recordings that did not go (kept before
0.7.7, or while sending was off) go afterwards with `hub recordings upload <job>` or `--all`, or
*Send recordings to the server* in the app's *Recordings* card: once the job has ended, and only from
the person whose app ran it (see the rule above); the job's log then says who sent each and when. Videos are kept safe while they are recorded (TEAM-155): while
the job's main command runs, every 10 seconds and once more when it ends, each `.webm`, `.mp4` or
`.mov` below `<output>/results` (four folders deep, 5000 entries at most) is hard-linked into
`recordings/<job id>/.staging-<pid>/`. Only a regular file of the runner's own user that is really
below the results folder and has no other name is linked (the rules for a named artifact, and
stricter); where no link can be made it is copied, once its size and time held still between two
looks. At the end the link of a video the report names is renamed into `recordings/<job id>/<n>.<ext>`
instead of copying the file, so it takes no more disk. A video the results folder lost meanwhile is
kept from its link, and the log says so ("was no longer in the results folder; kept from the copy
made while it recorded"). Staged videos the report does not name are deleted; when no report came
(a crash, a timeout, a cancel) or it could not be read or sent, every staged video is kept as a
recording, with a log line. A `scenarios` job stages its videos too, and keeps them only when its
verification left no report. A staging
folder that a desktop app which died left is kept the same way when the app next starts, once no
process holds the job's lock. When a file the report names is missing, the log gets, once per job,
what was there: whether the job's folder and its results folder are, and up to 50 of its files with
their sizes. Such an artifact has a `path` under `recordings/` and neither
`url` nor `artifactId`, and the web says it is saved on the runner computer and where
(`localRecording` in `modules/e2e/web/recordings.ts`). It stays there until the person removes it.
Once a copy of it has been sent under that same path, it has an `artifactId`: the web plays the copy
and says the original is on the runner computer, and where (`originalOnComputer`).
Before sending, the desktop app also replaces unpaired UTF-16 surrogate escapes in the report
(`\uD800`–`\uDFFF` without their other half, left by JS cutting a string inside an emoji) with
U+FFFD, which no Rust JSON parser accepts otherwise.

- `path` is relative, with `/` between its parts: the report's artifact paths are, being
  relative to `<output>/results`. One that is absolute, has `..` or a `\` is refused (400);
  it names the file and is never a place on the server's disk.
- The media type is decided by the extension, not by the `content-type` sent.
- Too large is 413, for the file and for the run. Uploading a path again replaces the file
  under a new id.
- **Trace pages** are not among the report's artifacts. The runner uploads each test's
  `trace.md` under the path it has below `<output>/results`, e.g.
  `checkout-applies-the-coupon-1a2b3c4d5e6f7a8b/trace.md`; the module finds the result by
  the end of the directory's name, which is the start of the report's result id.

### Where the bytes are: the data directory and storage nodes

Every upload is written under the data directory, `e2e-artifacts/<run id>/<stored>` with a name
made by the server, and is checked there against the disk reserve (507) and the organization's
quota (413) as before. A **recording** may then move to a **storage node**: a Linux server the
instance's operator added, reached over SSH and written with SFTP (`modules/e2e/src/storage_nodes.rs`,
`node_transfer.rs`, `sftp.rs`). Screenshots, text and downloads always stay under the data
directory: the expected-result check reads downloads from there (`result_check.rs`).

- **Which node.** The operator picks a default node for every organization (none: the data
  directory, as before nodes existed), and may give an organization a choice of its own: another
  node, or the data directory whatever the default (`e2e_org_storage_node`: no row follows the
  default, a row without a node keeps recordings local). A choice made for one organization goes to
  its audit log as the operator's (`settings.changed`, "Storage of test recordings"). Recordings
  already on a node stay where they are when the choice changes.
- **Moving.** A thread of the module (`e2e-storage-nodes`, every 30 s) takes recordings still
  under the data directory whose organization's node is switched on and not backing off, 20 at a
  time: each is copied to `<root>/<run id>/<stored>.part` on the node, renamed into place, its size
  checked, then its row gets `e2e_artifact.node_id` and the local file goes. A row deleted
  meanwhile leaves its copy to the removal journal. When the node's SFTP server says what is free
  (`statvfs@openssh.com`, as OpenSSH does), nothing moves that would leave less than the node's
  reserve.
- **Serving.** `GET /artifacts/{id}` of a recording on a node reads it over SFTP and streams it with
  the same headers as a local file, whole or one byte range (`bytes=a-b`, `a-`, `-n`; 206 with
  `content-range`, 416 past the end).
- **Removing.** However a row goes (the cleanup after 30 days, a replaced upload, a run, project
  or organization deleted), a trigger notes the file of a recording on a node in
  `e2e_storage_node_removal`; the same thread removes it there (a file already gone counts as
  removed) and the run's folder once empty. None of the ways of deleting knows about nodes.
- **A node that is down.** Uploads go on as before and recordings wait under the data directory,
  counted as "waiting to move"; files to remove wait in the journal; a recording on the node is
  answered with 503 `storage_node_unreachable`, "The recording is on storage node <name>, which
  cannot be reached now", which the player shows instead of a broken video. A node that failed is
  left alone for five minutes (`retry_after`), then tried again; its last error is on the
  operator's list.
- **The quota** is a sum of rows, so a recording counts the same wherever its bytes are.
- **SSH.** The server signs in with an ed25519 key it makes when the node is added (or one the
  operator pastes, OpenSSH form without a passphrase), sealed with the instance key
  (`e2e_storage_node:<id>:key`) and never answered by any route; the operator puts its public half
  into the node user's `authorized_keys`. Before saving a node the operator probes it and confirms
  the fingerprint of its host key; every connection checks that key and refuses another, and the
  node shows "host key changed" until the operator confirms the new one. A node's connection is
  kept and used again until it breaks or goes unused for five minutes.
- **Routes** (the operator's alone, 403 for everyone else): `GET /admin/storage-nodes` (the nodes with
  their public keys, status, what they hold and what waits; the default; each organization's
  choice), `POST /admin/storage-nodes/probe { host, port }` → `{ hostKeySha256 }`, `POST /admin/storage-nodes`,
  `PUT /admin/storage-nodes/{id}` (any of name, host, port, username, rootPath, hostKeySha256,
  reserveBytes, enabled, privateKey), `POST /admin/storage-nodes/{id}/check` (writes and removes a file
  there; `{ ok, error, freeBytes }`), `DELETE /admin/storage-nodes/{id}` (409 while recordings are on it
  or files wait to be removed: switch it off instead), `PUT /admin/storage-nodes/default { nodeId }`,
  `PUT /admin/storage-nodes/orgs/{orgId} { followDefault, nodeId }`. The web has them on Settings →
  Storage.

## What a run remembers for the session view

From the report, per test result and attempt: the steps (index, api, label, source line,
status, start and duration, error, the engine actions and navigations under it, capped),
the app log lines with their step, the error and the screen text at failure, and the
artifacts the report names (kind, path, `startedAt` for recordings). `GET /results/{id}`
returns that as `E2eSession`; each artifact in it carries the id of the uploaded file when
it has arrived.

```ts
type E2eSession = {
  run: E2eRun; result: E2eRunResult; tags: string[];
  attempts: E2eSessionAttempt[];        // empty for a JUnit run, or a test that never started
  traceArtifactId: number | null;       // the uploaded trace.md
  jobId: number | null; jobActive: boolean;   // a file not here yet may still arrive
  canEdit: boolean; bugTypeId: number | null;
};
type E2eSessionAttempt = {
  index: number; status: string; startedAt: string | null; durationMs: number;
  error: E2eSessionError | null; alsoFailed: E2eSessionError[];
  steps: E2eSessionStep[]; moreSteps: number;         // more…: how many the report had beyond those kept
  appLog: { level: string; text: string; at: string | null; step: number | null }[]; moreAppLog: number;
  failure: { url, screenshot, screen, nodes, candidates } | null;   // screenshot and screen: an artifact's `ref`
  artifacts: { ref: string; kind: string; path: string | null; url: string | null; startedAt: string | null;
               artifactId: number | null; size: number | null;
               removed: boolean }[];                    // a recording sent, then removed after 30 days
  environment: Record<string, string>;
};
type E2eSessionStep = {
  index: number; api: string; label: string; status: string; startedAt: string | null; durationMs: number;
  file: string | null; line: number | null; phase: string | null; error: E2eSessionError | null;
  explanation: string | null;
  events: { kind: 'engine' | 'navigation' | 'poll'; detail: string; failed: boolean; durationMs: number }[]; moreEvents: number;
  location: string | null; changes: string[]; moreChanges: number;
  artifacts: string[];                  // `ref`s of what the step produced, such as a screenshot
};
type E2eSessionError = { code, message, locator, expected, observed, file, line };
```

A step is at `step.startedAt − artifact.startedAt` in a recording. What a result keeps is
bounded (about 1 MB): past that, what steps did and saw goes first, then the later steps.
`E2eRunResult` says, for lists, how many `videos` and `screenshots` the report names and
whether the result `hasSession`; `E2eRunDetail.jobId` is the job that produced the run.

## Listing a branch's tests

"Run tests" starts with a branch, not with the tests a report once named: those may be on
another branch, and a `file:line` there may be another test here. The tests are found on the
branch itself, by the suite's own `e2e list` (e2e 0.23 or newer), and kept per commit.

```ts
type E2eBranches = { available: boolean; reason: string | null; defaultBranch: string | null;
  branches: { name: string; sha: string }[]; truncated: boolean };
type E2eCatalogTest = { suite: string | null;        // the suite's folder ("" for the root); null in a list from a runner before suites were found
  file: string;                                       // relative to the suite's folder
  title: string;                                      // the describe blocks and the test's own, joined by " > " as in reports
  line: number | null; tags: string[]; setup: boolean; targets: string[];
  skipped: string | null;                             // why, when it is skipped on every target
  status: E2eStatus | null };                         // how it ended the last time a report named it, on any branch
type E2eCatalog = { gitRef: string; commit: string; listedAt: string;
  suites: string[];                                   // the suites the tests are in, in order
  tests: E2eCatalogTest[] };                          // a test is its suite, file and title
type E2eCatalogState = { catalog: E2eCatalog | null; job: E2eJob | null; runnerReady: boolean };
```

| Request | Answer |
|---|---|
| `GET /projects/{key}/branches` | `E2eBranches`: every branch of `repo` (up to 3000), the default first. GitHub is asked through the GitHub App, the same for anybody who can see the project; when no App installation reaches the repository, or it is not connected to the project, `available: false` with the `reason`, and the ref is typed |
| `POST /projects/{key}/catalog` `{ ref?, sha?, onRunner?, fresh? }` | `E2eCatalogState` (members). With `sha`, the kept list of that commit when there is one; otherwise the open `list` job for it and the same `onRunner`, or a new one at `sha` (or at `ref` when no `sha` is given). `fresh` lists the commit again |
| `GET /projects/{key}/catalog?sha=&job=&onRunner=` | `E2eCatalogState` as it stands: the list of commit `sha`, or the one job `job` delivered |

`runnerReady` says whether a connected runner that can list (`"list"` and `"suites"`) works for
the project (or is `onRunner`); a runner that cannot is shown without "test lists" in
`GET /api/runners`, and "Run tests" says it is from an older desktop app or runner. A list is kept per project, commit and suite `directory`; it never touches the
project's tests, which come from reports only. Storing one announces `e2e.catalog`
`{ jobId, commit, tests }`. The run that follows is asked for at the listed commit, with
`branch` set, so what was ticked is what runs: one job per suite something was ticked in, with
`suite` set and the ticked tests of that suite as its filter (every suite, whole, when nothing
was ticked). "Run tests" shows the tests of each suite under its folder.

A `list` job: clone and check out as below, report `commit`, find the suites, run
`installCommand` where each needs it, then `npx e2e list --reporter json` in each suite's
folder with the same environment (no browser, no recording, no `runArgs`). Its stdout is the
list and goes to `POST /jobs/{id}/catalog`, not to the log; its stderr goes to the log. Steps:
`cloning`, `installing`, `listing`, `uploading`. What is sent is every suite's pairs, each with
the folder of its suite, and the suites found:

```ts
{ suites: { directory: string; config: string }[];   // e.g. { directory: "apps/e2e", config: "e2e.config.ts" }
  pairs: (ListedPair & { suite: string })[] }        // the pairs `e2e list --reporter json` printed, as they are
```

A body without `suites`, and pairs without `suite` (what `e2e list` prints, sent by a runner from
before suites were found), is still taken: its tests have `suite: null`, and a run picked from
them names no suite.

## Finding the suites

Repositories keep their suites in different places, and one repository may move its suite from
one branch to the next. So a runner does not take the suite's folder from the settings: it
finds the suites on the commit it checked out, by their files.

- **A suite** is a folder whose `e2e.config.ts`, `.mts`, `.js` or `.mjs` (the first of these
  the folder has, in that order, as `e2e` takes them) imports the framework: `e2e`, or a
  package of `@e2e-dev/*` (`import … from`, `import '…'`, `import('…')`, `require('…')`, or a
  path inside them; commented-out imports do not count). The file and its imports decide; only
  then is its folder taken. A Playwright project (`playwright.config.ts`) is not one, nor is an
  `e2e.config.ts` of another tool.
- **Not searched**: `node_modules`, `.git`, `.e2e` and the folders builds and test runs leave
  (`dist`, `build`, `coverage`, `out`, `.nx`, `.next`, `.turbo`, `.cache`, `test-results`,
  `playwright-report`). Links are not followed, and the search stops 12 folders deep.
- **`directory`** narrows the search: when that folder is on the commit and holds a suite,
  only the suites in it count. When it is not on the commit, or holds no suite, the whole
  repository is searched and the job's log says so (`[runner] The test settings name the folder
  "…", which is not on this commit: looking in the whole repository.`). Empty: the whole
  repository.
- **Where the dependencies go**: `installCommand` runs in the nearest folder, from the suite's
  own up to the repository's root, whose `package.json` declares `e2e` or `@e2e-dev/*` (in any
  kind of dependencies); failing that, the nearest with a lockfile; failing that, the suite's
  own folder. A monorepo that declares the framework at its root installs once, there, for all
  its suites. With `installCommand` empty, the command comes from that folder's lockfile, or else
  from the nearest workspace root's above it (a `package.json` naming `workspaces`, or a
  `pnpm-workspace.yaml`); a lockfile above that is no workspace's belongs to another package and
  does not count. The first of `LOCKFILES` in `apps/desktop/core/src/suites.rs` a folder has decides:
  `package-lock.json` or `npm-shrinkwrap.json` → `npm ci`, `pnpm-lock.yaml` →
  `pnpm install --frozen-lockfile`, `yarn.lock` → `yarn install --immutable` beside a
  `.yarnrc.yml` (Yarn 2+) and `yarn install --frozen-lockfile` otherwise, `bun.lock` or
  `bun.lockb` → `bun install --frozen-lockfile`, `deno.lock` → `deno install --frozen`; no
  lockfile → `npm install`. The log names the command and the file. The claim says so with
  `installAuto: true`, and sends `installCommand: "npm ci"` for a runner too old to pick.
  `e2e` itself runs in the suite's folder, so `npx` finds it wherever it was
  installed above.
- **No suite** fails the job: `No e2e suite at <commit>: no e2e.config.ts, .mts, .js or .mjs
  imports e2e or @e2e-dev/* (…)`.
- **Several suites**: a list job lists them all. A run job runs one: the one its `suite` names
  (which must be a suite on the commit), or the one found. A run without a `suite` on a commit
  with several (a scheduled task, a typed filter, the tests the reports know) fails and names
  them, since a job sends one report; set `directory` to the one meant, or pick the tests in
  "Run tests", which starts a job per suite.

## Exploring the app

An exploration (TEAM-25) asks a runner to explore the project's app toward a goal a person types,
with the suite's own [`e2e explore`](https://e2e.com/docs/explore): an AI agent plans a step, does
it, reports findings, and ends with an assessment. It is a job of kind `explore`; everything else
about jobs (claiming, the log, cancelling, the report and its files, a runner going quiet) is as
for a run. Any project with a repository and an app to explore has it; nothing names a site.

- **The app to explore** is `appUrl` in the project's settings, which project administrators set
  (`PUT /projects/{key}/settings` `{ appUrl }`; `null` or blank takes it away). An `https://` address,
  or an `http://` one of the runner's own computer (`localhost`, `127.0.0.1`, `[::1]`), the only plain
  http `e2e` opens; without `?` or `#`, one line, at most 2000 characters, never with a user name or
  password in it (400). One stored before that rule is refused when the work is started (409, TEAM-232).
  It is shown with the settings, kept with each job and written to the audit log, where a
  change is `settings.changed` on `e2e` like every other test setting. Sign-in data belongs in the
  project's secrets, which the suite reads as for a run. The agent clicks freely and can change data,
  and the video is not masked: point it at a test or staging copy, not production.
- **Starting one**: `POST /projects/{key}/jobs` `{ kind: "explore", goal, model?, modelSource?, session?, withoutBrief?, maxSteps?, timeoutMs?, video?, trace?, onRunner? }`
  by a member who can edit the project (403 for a viewer). The goal is some text (400 when blank),
  at most 2000 characters as `e2e explore` takes it (400), and cannot start with `-`, which `e2e`
  would read as an option (400); lines are kept, other control characters dropped. 409 "This project
  has no app to explore…" without `appUrl`. A project without a repository can still be explored:
  the job is queued with `repo` and `ref` `""` and goes only to a runner that names `"own-suite"`
  ("Without a suite in the repository"). The job keeps the goal and the address as they were then
  (`goal`, `appUrl`); `filter` and `suite` are null. An
  exploration is one attempt, so a `video` of `on-first-retry` records it (`on`). Sent to a runner by
  name, that runner has to have said it explores (400 otherwise). "Explore the app" picks where it
  goes as "Run tests" does, from the runners that say they explore: inside the desktop app its own
  runner first (it takes only what is sent to it), else one's own runners and connected services,
  or the queue, with a warning when no connected runner that takes the queue explores.
  `modelSource` (TEAM-134) is `"org"` (left out: the same), the organization's model as below, or
  `"codex-login"`, the requester's own Codex (ChatGPT) sign-in, or `"claude-login"` (TEAM-157), the
  requester's own Claude subscription ("The model and its key"); any other value is refused (400 "An
  exploration runs on the organization's key ("org"), on your own Codex sign-in ("codex-login") or on
  your own Claude subscription ("claude-login")"). Only an exploration keeps it, and the tests made
  from one (`POST /runs/{id}/scenarios`, TEAM-163); another kind of job drops it.
- **The hint about the file chooser** (TEAM-88, `modules/e2e/src/file_chooser.rs`). In the
  runner's headless browser a tap on a control that opens the system file chooser shows nothing:
  the chooser is a native window, so the agent gets no signal and reports that the button does
  nothing. e2e's `upload` attaches a file to such a control without the chooser, with the `sample:`
  files it ships (`docs/reference/agent.mdx` of the e2e package). So the claim of an exploration
  hands the runner the goal with one fixed sentence after it, on a paragraph of its own: "If a
  control opens the system file chooser, do not tap it: use upload with a test file instead. A tap
  shows nothing here, as the chooser is a native window." The runner needs no update for it.
  - Only the claim carries it: the job keeps the goal as typed (`GET /jobs/{id}`), so a claim
    after a runner went quiet does not add it twice.
  - It is not counted against the person's 2000 characters. `e2e explore` refuses a goal past
    2000 UTF-16 code units (`MAX_GOAL_CHARS` of its `dist/explore/index.js`), so a goal too long to
    take the hint goes alone, whole.
  - `e2e explore` echoes the goal it was given as the record's `goal` and as the title of the
    exploration's result. When team-hub reads a report it takes the hint off both, before the
    title is cut, so the explorations, their results, the tests and pull requests made from them
    (their heads, titles and bodies) and a `scenarios` job show the goal as typed.
  - The job's log does show it: the runner logs the `e2e explore` command line it runs, with the
    goal as it was handed, hint included. Taking it out there would need a runner update.
- **The model and its key** (TEAM-27) are the organization's: the provider an owner chose in
  Settings → AI agents (the agents module's settings, `docs/agent-runs.md`), its key, its API
  address, and the model. The suite needs no model of its own, nor the `ai` package; a suite that
  sets one keeps it.
  - An owner may give explorations a provider and model of their own (TEAM-12, the activity
    `explore` in "Model for each activity", `docs/agent-runs.md`): every job handed the
    organization's model (an exploration, the tests made from one, a scenario's run) then gets that
    provider, its key and that model, and a job's `model` is checked against that provider's models.
    When that provider's key is removed, explorations fall back to the organization's default. What
    the job cost is priced at the provider actually handed, and counts toward the same monthly cap.
  - The key goes to runners only once an owner turns on "Hand the {provider} key to the runners
    of explorations" on the Explorations row of "Model for each activity" in Settings → AI agents
    (`exploreKeyToRunners` of the agents settings), which is off until then, also for a key set
    before explorations took it: the key then reaches, in plain text, the computer of any member
    who can edit a project (`docs/runners.md`), and the setting says so. While it is off the
    organization has no key for explorations, as if none were set.
  - The consent is for the key of the provider explorations ask when it is given, which the
    setting names (TEAM-12). Agreed while they ask the organization's default, it follows the
    default, as before; agreed while they ask a provider of their own, it is for that provider.
    Once explorations ask another provider (assigned one, or falling back to the default when
    their provider's key is removed), `exploreKeyToRunners` reads false and no key goes until an
    owner agrees again.
  - `model` names one of the chosen provider's models (400 for any other, or for one of another
    provider); left out, the provider's default model. Naming one when the organization has no key
    for explorations is refused (400): leave it out, and the suite's own model is used.
  - When a runner claims the exploration, the claim carries
    `model: { provider, providerName, wire, apiUrl, model, apiKey, systemRole?, maxTokensField? }`:
    `wire` is `messages` (the Anthropic Messages API) or `chat` (OpenAI Chat Completions), and for
    `chat` the provider's role of the instructions and field that caps an answer where they differ
    from a plain request (OpenAI: `developer`, `max_completion_tokens`; OpenRouter and Z.AI take
    the plain `system` and `max_tokens`). Since TEAM-115 the runner builds OpenAI's model
    (`provider: "openai"`) for its Responses API instead, though the server still sends `chat` for
    it (so that older runners still build one): OpenAI refuses function tools beside a reasoning
    effort on Chat Completions. Without a key for
    explorations, or for a runner that does not name `"org-model"` (it would drop the key, and its
    job would be charged for a model that never ran), `model` is `null`, nothing is in the audit
    log, nothing is charged, and the runner leaves the model to the suite. Only an exploration's claim carries it, so
    only a runner whose person can edit the project, in its organization, gets it; it is in no other
    answer (the job, the list, events, the log) and stored nowhere but as the organization's sealed
    secret. The job then shows the model it went with (`model`) and whose key (`modelProvider`, the
    provider's id; `null` while no key went with it, and once the runner said the suite's own model
    ran instead). A model named before an owner chose another provider is that provider's default
    by then.
  - Each handover is in the organization's audit log: `secret.handed` on the job, in its project,
    naming the provider, the model, the job and the runner, never the key.
  - What the model cost counts toward the organization's monthly cap, with the server's own runs:
    the tokens the report gives for the steps on the model that went with the job (input, output,
    cache reads and writes), at the provider's prices. e2e prices only what a gateway or OpenRouter
    bills, never a direct call with a key, so the report's own estimate counts only for a provider
    whose prices team-hub does not know; steps on another model (the suite's own) count nothing. The
    run shows that cost where its report gave none. An exploration that ends with no report after
    it got to `exploring` (cancelled, stopped at the job's limit, its runner gone, e2e or the browser
    crashed) used the key all the same, and nothing says how much: it counts as an estimate of
    50,000 tokens in and 2,500 out for each step it may take (`maxSteps`, else e2e's 8: 400,000 in and
    20,000 out) at the model's prices (`e2e explore` has a budget of steps, not of tokens), and
    nothing for a model whose prices team-hub does not know. The tests made from one, and a
    scenario's run, count as 8 steps. When the runner says the
    suite's own model ran instead (`suiteModel`: the organization's could not be added, or the
    suite's config has one), the job counts nothing and shows the suite's own, `modelProvider`
    `null`: the runner has the key in plain text, so the cap holds against honest runners, not
    against one that means to get around it. Once the cap is reached, starting an exploration
    is refused (409 "The organization has spent this month's budget for the model…") while the
    organization has a key, and a runner claiming one that was asked for before is refused the same
    way, which fails the job with that reason.
  - **On the requester's own Codex (ChatGPT) sign-in** (TEAM-134): with `modelSource: "codex-login"`
    the exploration runs on the sign-in the requester's desktop app holds (TEAM-100, Settings →
    Codex; `docs/runners.md`), on their ChatGPT plan, with `chatgpt(model)` of e2e
    (`e2e/oauth/chatgpt`). Nothing of the organization's is used: no key is needed or handed, no
    owner's switch applies, nothing is written to the audit log (`secret.handed` is for the
    organization's key), and nothing is charged or counted toward the monthly cap, which does not
    refuse it either (`modelProvider` stays `null`, which every charge goes by). `model` is a Codex
    model id, `gpt-6.3-astra` when left out: 1 to 64 characters of lowercase letters, digits, `.` and
    `-`, starting with a letter (400 "A Codex model is named like gpt-6.3-astra…" otherwise), checked
    against no list, since the person's plan decides what it serves (`e2e models openai` lists it).
    `onRunner` is required and must be the requester's own desktop app whose last claim named
    `"explore-codex-login"` (400 "An exploration on your Codex sign-in goes to your own desktop app:
    pick it…" without one, or for somebody else's computer, a service or the team's runner; 400 "Your
    desktop app is not signed in to Codex: sign in under Settings → Codex (an older app: update it
    first)…" for one that is signed out or from before TEAM-134). A scheduled exploration never runs on it (400
    for a job with a task, and "On the schedule" carries no `modelSource`). The job keeps the model
    and the source (`model`, `modelSource`); the claim's `model` is `null`. The tests made from such
    an exploration, and a scenario's run, still go by the organization's model. The dialog offers
    "Model: the organization's key / my Codex (ChatGPT) sign-in" only when the job goes to one's own
    desktop app whose agent work announces the `codex-login` engine in `GET /api/runners` (the agents
    run picker's rule), with suggestions of `gpt-6.3-astra`, `gpt-6.2-astra`, `gpt-6.2-sol` and
    `gpt-6-luna`; the job's page shows "<model> (Codex sign-in)". When the suite brings its own model
    the runner says so (`suiteModel`), and the job forgets the source (`modelSource` `null`) and
    shows the suite's own.
    When the sign-in reaches its ChatGPT usage limit before the report came (TEAM-156), the desktop
    app gives the job back (`POST /jobs/{id}/release`, "Jobs, for runners") instead of failing it: it
    is queued again for the same app, on the same sign-in and model, and is taken once the limit
    resets; the third give-back fails it. An exploration on the organization's key is never given
    back, since its key would be charged twice. An app at its limit names no `"explore-codex-login"`
    until then, but is still taken as signed in when an exploration is asked for, which then waits.
    The job list shows "waits for <desktop> · Codex usage limit until 09:20" (the time the app says
    now, else the one it gave with the job), the job's page why its runner gave it back
    (`waitingReason`), and the dialog keeps offering the sign-in and says the exploration waits until
    then.
  - **On the requester's own Claude subscription** (TEAM-157): with `modelSource: "claude-login"` the
    exploration runs on the Claude Code login of the requester's desktop app, on their Claude
    subscription, the same way as on a Codex sign-in: nothing of the organization's is used, handed,
    audited or charged, and the monthly cap does not refuse it (`modelProvider` stays `null`, the
    claim's `model` is `null`). `model` is a Claude model id, `claude-sonnet-5-5` when left out: 1 to
    64 characters of lowercase letters, digits, `.` and `-`, starting with a letter (400 "A Claude
    model is named like claude-sonnet-5-5…" otherwise), checked against no list, since the
    subscription decides what it serves. `onRunner` is required and must be the requester's own
    desktop app whose last claim named `"explore-claude-login"` (400 "An exploration on your Claude
    subscription goes to your own desktop app: pick it…" without one, or for somebody else's
    computer, a service or the team's runner; 400 "Your desktop app does not see a Claude
    subscription: sign in to Claude Code with your Claude account on that computer (an older app:
    update it first)…" for one whose login is no subscription, or that is from before TEAM-157). A
    scheduled exploration never runs on it (400 "A scheduled exploration runs on the organization's
    key: an exploration on your Claude subscription is started by you, on your desktop app"). The
    login stays in the desktop app, which runs the model for the job; the suite's code can still ask
    the model through it while it explores. The dialog offers "my Claude subscription" beside the
    organization's key (and the Codex sign-in, when the app holds that too) only when the job goes to
    one's own desktop app whose e2e work lists `"claude-login"` in its `engines` in `GET
    /api/runners`, with a model field suggesting `claude-sonnet-5-5`, `claude-opus-5-5` and
    `claude-haiku-5-5`; the job's page shows "<model> (Claude subscription)". When the suite brings
    its own model the runner says so (`suiteModel`), and the job forgets the source. A job that hits
    the subscription's usage limit before its report came is given back as one on Codex is
    (`POST /jobs/{id}/release`): it is queued again for the same app, on the same subscription and
    model, and is taken once the app names `"explore-claude-login"` again; the third give-back fails
    it. The server keeps no time for a Claude limit: while the app withholds the kind, a new
    exploration sent to it on the subscription is refused as not signed in.
- **Starting signed in**: `session` names a session a setup test of the suite saves (e2e's
  `--session`, [authentication](https://e2e.com/docs/authentication)): letters, digits, `.`, `_`
  and `-`, at most 64, starting with a letter or a digit (400 otherwise), so no option can pass for
  it. The job keeps it (`session`); only an exploration takes one. A password belongs in the
  project's secrets, never in the goal: the model reads the goal, and the job list shows it.
- **Steps and a time limit** (TEAM-133): `maxSteps` is the most steps the agent takes, a whole
  number from 1 to 100 (400 "An exploration takes 1 to 100 steps" for one outside), and `timeoutMs`
  the exploration's time limit in ms, a whole number from 180000 to 7200000, 3 minutes to 2 hours
  (400 "An exploration's time limit is 3 minutes to 2 hours (180000 to 7200000 ms)" for one
  outside): what e2e's `--max-steps` and `--timeout` take (`dist/explore/bounds.js` of e2e 0.26). A
  value that is not a whole number (`8.5`, `"8"`) is refused before that, as a body of the wrong
  shape (422). e2e keeps the last minute of the time limit for its closing assessment. Left out,
  e2e's defaults: 8 steps, 600000 ms.
  The job keeps them (`maxSteps`, `timeoutMs`, null when left out); only an exploration takes them.
  The dialog asks for the time limit in whole minutes (3 to 120) and sends it in ms; the job's page
  shows both. Only a runner that names `"explore-budgets"` is handed such a job ("Jobs, for
  runners").
- **The runner** (steps `cloning`, `installing`, `exploring`, `uploading`) checks out and installs
  as for a run and finds the suite the same way, writes `e2e.team-hub-explore.config.ts` beside the
  suite's config (through no link the repository or its install command put on the way: a runner
  that is root writes it, and gives it to the job's user), and runs, in the suite's folder:

  ```
  npx --no -- e2e explore <goal> --config e2e.team-hub-explore.config.ts --output .e2e [--session <session>] --video=<video> --trace=<trace> [--max-steps <maxSteps>] [--timeout <timeoutMs>]
  ```

  The goal is one argument, before the options. `runArgs` are `e2e run`'s and are not passed. That
  config imports the suite's own and points its first target, the one `e2e explore` opens, at the
  job's `appUrl`, with no `app.command` or `app.readyUrl` of its own: so the exploration opens the
  address it was asked for whatever the suite's config says, and keeps the suite's agents, models
  and secrets. (`e2e explore` has no option for the address: it opens the first target's `app.url`,
  `docs/reference/cli.mdx` → `e2e explore` in the `e2e` package.) Its budgets are the job's
  `maxSteps` and `timeoutMs`, passed only when the job names them (the runner checks them against
  e2e's bounds again and fails the job with the reason when they are outside), else `e2e explore`'s
  defaults: 8 steps, 10 minutes. The job as a whole stops at the project's `timeoutMinutes` (clone and
  install included); for an exploration with a `timeoutMs` whose whole minutes, rounded up, and 15
  more for cloning, installing and uploading are longer than that, at those minutes instead, and the
  reason says so ("Stopped after 135 minutes, the exploration's time limit of 120 minutes plus 15 for
  cloning, installing and uploading."). It exits 1 when it found an issue; the report is sent all the
  same, and the job succeeds when it arrived. No report: the job fails with the last line `e2e
  explore` printed that names one of e2e's error codes (`MODEL_UNAVAILABLE: …`), or, when e2e did not
  know the command, the reason that exploring needs an `e2e` with the `explore` command, or, when it
  did not know `--max-steps` or `--timeout`, the reason that exploring with steps or a time limit
  needs an e2e in the suite whose explore command takes them.

  With the organization's model, that config also sets `agents.default.model`, unless the suite's own
  `agents.default` has a model or an executor (decided when the config loads; the suite's own wins):
  `createAnthropic({ apiKey, baseURL: "<apiUrl>/v1" })(model)` from `@ai-sdk/anthropic` for
  `messages`, `createOpenAICompatible({ name: <provider>, apiKey, baseURL: "<apiUrl>" }).chatModel(model)`
  from `@ai-sdk/openai-compatible` for `chat` (with `transformRequestBody` renaming the role and the
  cap where the provider's differ). OpenAI's model goes through the Responses API since TEAM-115:
  `createOpenAI({ apiKey, baseURL: "<apiUrl>" }).responses(model)` from `@ai-sdk/openai`, with no
  name (so that e2e's own hints for `openai*.responses` providers, `store: false` and a prompt cache
  key, still apply) and nothing rewriting the request, and the default agent gets
  `providerOptions.openai.store: false`, merged under the suite's own `providerOptions` (the suite's
  win). No reasoning effort is set: the runner is not told one, and OpenAI's default serves. The key is read from `TEAM_HUB_MODEL_KEY`, which only the
  `e2e explore` process has in its environment (not the install command, not the browser's install),
  never from a file; the log masks it, and the config prints which model it took:
  `[runner] Model: <provider> / <model> (the organization's key)` or `(the suite's own model)`, which
  the runner passes on to the server (`suiteModel`). The config also registers the key as one of the run's e2e secrets
  (`secrets: { ...config.secrets, TEAM_HUB_MODEL_KEY: key }`, merged into the suite's own, left out
  when it is shorter than e2e's 6 characters): e2e redacts the key variables of the providers it
  knows, but not a key passed in code (`docs/reference/security.mdx` of the e2e package → "Provider
  keys"), so a key that showed on a page or in a tool result would otherwise reach the report and the
  trace as it is (TEAM-84). The same goes for the config of a `scenarios` job and of a scenario's run. That process runs the repository's own code:
  the suite's config (imported by the runner's), its setup tests and fixtures, and whatever e2e
  starts for it. That code can read the key, and send it anywhere, also when the suite brings its
  own model (the key is in the environment before the config decides). Masking covers the log, not
  the network or the files the suite writes. So an exploration with the organization's key belongs
  on a ref whose code the organization trusts: the requester picks the ref, and anyone who can push
  to the repository can put code on one. The packages it needs the suite may not have: the runner
  installs `ai`, `@ai-sdk/anthropic`, `@ai-sdk/openai-compatible` and `@ai-sdk/openai`, pinned to the versions e2e
  0.26.1 is built with, once into a folder of its own (`<data>/model-packages`, with npm, without
  running their scripts; while that install runs the job is `installing`, and a cancel, the job's
  time limit and the runner stopping end it). Two runner processes that share one data folder (the
  daemon and `hub tests run --here`) may install at once: each puts its install in place holding a
  lock in that folder (`.lock`, which only the runner can open), so the first complete folder put
  in place stays and the other install is dropped, and a folder an install cut short left is moved
  aside before it is deleted, never deleted where it is. Where jobs run as another user (a runner that is root,
  with `RUNNER_JOB_USER`, as the cloud runner image does), that folder is readable by the job's user
  and not writable by it; where they run as the runner's own user (the desktop app, a runner that is
  not root), a job can change it, as it can everything else of the runner's. The runner links the
  packages where Node finds them for the file that imports each, following links to real paths as
  Node does: the provider's package, which the config imports, into the `node_modules` of the
  nearest folder from the suite up that has `e2e`; `ai`, which e2e's core imports
  (`@e2e-dev/core/dist/agent/ai-sdk.js`), into the `node_modules` that holds core's real folder.
  With npm's hoisted layout that is the same folder; with pnpm and bun's isolated linker it is the
  folder beside core in their store (`node_modules/.pnpm/@e2e-dev+core@…/node_modules`,
  `node_modules/.bun/…`), which the suite's folders are not above. Where the suite or e2e already
  finds one of them, it is left alone; a link that leads out of the checkout (a global store) is an
  error, and the suite's own model is used (not Yarn Plug'n'Play either). The suite's package.json
  and lockfile are not touched; the links go with the job's folder. The runner needs the npm
  registry for that first install.

  On the requester's Codex sign-in (`modelSource: "codex-login"`, TEAM-134), only the desktop app
  that holds it explores, and before anything runs it reads the app's sign-in
  (`<state>/codex-login/auth.json`, TEAM-100; read as it is, nothing lent or written back). The
  exploration fails at once, with nothing run, when there is none ("This computer is not signed in to
  Codex…") or when its access token (a JWT whose `exp` the runner reads) runs out before the job's
  time limit would ("Your Codex sign-in expires before this exploration would end: open a Codex thread
  in the desktop app to renew it, or sign in again under Settings → Codex."). Otherwise
  `E2E_OAUTH_CREDENTIALS`, which e2e reads in place of its `oauth.json`, holds e2e's ChatGPT login:

  ```json
  {"openai":{"access":"<tokens.access_token>","refresh":"","expires":0,"accountId":"<tokens.account_id>","residency":"<chatgpt_compute_residency>"}}
  ```

  `residency` only when the access token's `chatgpt_compute_residency` claim is there and not
  `no_constraint`, as e2e's own login takes it. The refresh token is never handed (`refresh` empty,
  `expires` 0), so e2e never renews the login: a renewal replaces the refresh token Codex keeps, and
  spends the one the app holds for good ("refresh_token_reused"), while e2e keeps a renewal of a login
  from the environment in that process alone. Codex renews the app's sign-in itself, during a Codex
  thread's turn (TEAM-100); an access token that runs out during an exploration ends it with e2e's
  `LOGIN_REQUIRED`. Like `TEAM_HUB_MODEL_KEY`, the variable is in the environment of `e2e explore`
  alone (not the install command, not the browser's install; on Linux, inside the sandbox, in the
  environment only), never in a file; the log masks the whole value and the access token, and the
  config registers the access token as one of the run's e2e secrets (`TEAM_HUB_CODEX_ACCESS_TOKEN`,
  beside the suite's own, when it has at least 6 characters), whichever model runs, so that e2e
  redacts it in the report and its files from the start (`chatgpt()` registers it itself only at its
  first request). `TEAM_HUB_MODEL_KEY` is not set. The config, for a suite
  that brings no model or executor of its own, sets `agents.default.model` to `chatgpt(model)` of a
  guarded `await import("e2e/oauth/chatgpt")` (no `providerOptions`: `chatgpt()` keeps no copy on
  the server already), and prints `[runner] Model: chatgpt / <model> (your Codex sign-in)`, or the
  suite's own, which the runner passes on (`suiteModel`). An e2e in the suite from before
  `e2e/oauth/chatgpt` (0.25) cannot load that config: it prints so, and the job fails with
  "Exploring on a Codex sign-in needs an e2e in the suite that has e2e/oauth/chatgpt (0.25 or
  newer)." The packages are `ai` and `@ai-sdk/openai`, the latter linked where e2e itself finds it
  (`e2e/oauth/chatgpt` imports it): beside e2e's real folder, which with pnpm and bun is in their
  store. What reaches the suite's code is the person's ChatGPT access token, valid for days: the
  suite's config, its setup tests and fixtures can read it and send it anywhere, as they can the
  organization's key, also when the suite brings its own model (the token is in the environment
  before the config decides), so explore on it only a ref whose code the person trusts, which the
  dialog says. For that process the variable also stands in for e2e's own `oauth.json`, so a suite
  whose own model is an e2e OAuth login stored on that computer does not find it there. Outside the
  Linux sandbox (macOS, Windows, Linux without bwrap) a test job runs as the person's own user with
  the app's state readable, so a job's code can also read the sign-in file itself,
  `<state>/codex-login/auth.json`, refresh token included; this was so of every desktop test job
  before TEAM-134.

  When the sign-in reaches its ChatGPT usage limit (TEAM-156), the desktop app pauses it, and gives
  the job back when no report came. The config wraps `doGenerate` and `doStream` of the model of
  `chatgpt(model)`, on the model itself (no copy and no `Proxy`, so that its other methods, private
  fields and the symbols `chatgpt()` sets still work): an error answered 429 whose body mentions a
  usage limit makes it print, once per process, `[runner] Codex usage limit; resets at <seconds since
  the epoch, or unknown>`, and the error goes on as it was. The time comes from the body's `resets_at` or `resets_in_seconds` (at its top or under
  `error`), else from `x-codex-…-reset-after-seconds` headers: these names are read loosely and are not
  verified against a real answer yet. The runner also takes e2e's `MODEL_PROVIDER_FAILED` line that
  mentions a usage limit, which carries no time (e2e passes on the provider's message alone). The
  sign-in is paused until the reset; when the time is unknown, in the past or more than a week away,
  for an hour, then two, then four for each limit in a row without one (work done without the limit
  starts that over). Without a report the job goes back to the queue (`POST /jobs/{id}/release`,
  "Jobs, for runners", with that time as `until`); a server from before (404), or one that will not
  take it back, has it finished with the reason, as before. A report that came is sent as usual, and
  the job ends with what it found. Either way, until then the app names no `"explore-codex-login"`,
  says until when in its claims (`codexLimitedUntil`), announces no `codex-login` engine (at once,
  not at the next heartbeat), and Settings → Codex says "Usage limit reached: explorations and Codex
  threads resume at <time>" with "Resume now". The pause is kept in
  `<state>/codex-login/limited-until`, so the app started again keeps it; signing out or in again
  ends it. A Codex thread whose turn fails for the limit ("try again at Dec 19th, 2026 9:20 AM", read
  in the computer's time) pauses the same sign-in. A suite's own model at a limit of its own pauses
  nothing.

  **On the requester's own Claude subscription, in the desktop app** (TEAM-157,
  `apps/desktop/core/src/claude_login.rs`). The login stays out of the job. A job's environment is
  emptied and its home is the job's folder, so Claude Code started inside it would not find the
  person's login (on macOS it is in the keychain), and the suite would have to install the Agent SDK
  and its program (about 350 MB); a token of the login handed to the job would reach the repository's
  code. So the desktop app runs a helper of its own for the job, `claude-explore-main.ts`, shipped
  beside the agent's helper in the agent runtime (`apps/desktop/sidecar/src/claude-explore.ts`), with
  the person's own environment minus every variable that would put something in the login's place
  (`ANTHROPIC_*`, `CLAUDE_CODE_*`, `CLAUDECODE`, `AWS_BEARER_TOKEN_BEDROCK`, and the job's `E2E_*` and
  the app's `TEAM_HUB_*`; `CLAUDE_CONFIG_DIR` stays, as it says where the login is). The helper listens
  on `127.0.0.1` on a free port and takes only requests with a random bearer token of its own; only
  `e2e explore` is given both, as `TEAM_HUB_CLAUDE_BRIDGE=<url>|<token>`, the token is masked in the
  log and registered as one of the run's secrets (`TEAM_HUB_CLAUDE_BRIDGE_TOKEN`) so that e2e redacts
  it, and the helper ends with the job. The helper decides everything but the text: no built-in tool,
  none of the person's settings, hooks, plugins or MCP servers (`settingSources: []`,
  `strictMcpConfig`), `permissionMode: "dontAsk"`, an empty working folder, and the model the job
  names. The job's code can still ask the model through it while it explores, as it can use the
  organization's key; it cannot read the login. (Passing the job a few variables that point to the
  person's Claude config was the other route; it would hand the login, refresh token included, to the
  repository's code, and does not work where the login is in the keychain.) e2e's own Claude executor,
  `claudeCode()` of `@e2e-dev/acp`, is not used: it starts Claude Code inside the job, which then has
  no login, needs the adapter and the SDK in the suite, takes no images in an answer, and says nothing
  of the usage limit.

  The runner writes `team-hub-claude-executor.mjs` beside the config (its source is
  `apps/desktop/core/src/claude_executor.mjs`): an e2e `StepExecutor` with `extend` and `answer`, so
  that `e2e explore` runs it with its own rules and `report_finding`. For a suite that brings no model
  and no executor the config makes it the default agent, `agents.default = { ...own, executor }`, and
  hands the agent's instructions (the suite's, with team-hub's brief) and its tools to the executor,
  since e2e refuses `system` and `tools` beside one; it prints `[runner] Model: claude / <model> (your
  Claude subscription)`. Each step is one query of the helper: the executor sends the rules, the
  step's opening screen and the JSON Schemas of its tools (`createGrammarTools`, `complete_step`,
  `createProjectTools` with explore's tools), the helper offers them to Claude as an in-process MCP
  server and hands each call back (`/steps/next`), and the executor runs it on the job's browser and
  counts each model call (`recordModelCall`, provider `claude-code`). `complete_step` ends the turn.
  An `answer` is one query with no tools and its screenshots. The helper tells an extraction (explore's
  planner asks one per step) by the response schema e2e appends, or, when the suite has no AI SDK to
  project that schema, by e2e's request text; it says plainly that the reply is `{ found, value,
  missing }`, and puts a reply of the value alone into that envelope, so a plan costs one call, not two
  (e2e still checks the value against the planner's own schema). The executor refuses `navigate` to another origin than the app's, and its rules tell the model
  to go back at once from a page of another site; e2e gates no navigation by origin and an executor
  sees a page's path only, so a click that lands on another site is held by those rules alone. It needs
  e2e 0.26 or newer in the suite: an older one cannot load that config, which says so, and the job
  fails with "Exploring on a Claude subscription needs e2e 0.26 or newer in the suite (…)".

  The app names `"explore-claude-login"` only while a probe of the helper finds a subscription: Claude
  Code's account says no API key (`apiKeySource` absent or `"none"`), the provider `firstParty`, and a
  `subscriptionType`. The probe asks for the account without sending a message, so it costs nothing;
  it runs at the start and every 30 minutes, never on a runner nobody sits at nor the team's. When
  Claude answers a `rate_limit_event` with `status: "rejected"`, the helper tells the app with
  `resetsAt`, the executor prints `[runner] Claude usage limit; resets at <seconds since the epoch, or
  unknown>`, and the run ends. The app pauses the subscription as it pauses a Codex sign-in (until then,
  or an hour, two, four), kept in `<state>/claude-login/limited-until`, and gives the job back when no
  report came (`POST /jobs/{id}/release` with that time as `until`); a report that came is sent first.
  The tests made from an exploration are verified the same way (TEAM-163, desktop 0.7.8): a `scenarios`
  job on the subscription starts the helper, the runner writes the executor beside
  `e2e.team-hub-scenarios.config.ts`, which makes it the default agent of a suite that brings no model
  or executor (it keeps the model on the origin of the suite's first target, the app the tests run
  against, else the job's `appUrl`), and
  `e2e run` gets `TEAM_HUB_CLAUDE_BRIDGE` as `e2e explore` does. `e2e run` takes the executor through
  `runStep` (`act`, `assert`) and `answer` (`waitFor`, `extract`); the helper takes steps of several
  tests at once. When the limit came during the batch, its report is not sent: tests that failed for
  it would be left out for good, so the job is given back and the same batch is handed again once the
  limit resets. The app names `"scenarios-claude-login"` exactly while it names `"explore-claude-login"`.
  Until then the claims name no `"explore-claude-login"` and say no time (the server keeps none for a
  Claude limit). Settings shows one line, "Claude subscription for explorations: available (<plan>)",
  "not signed in" (with why) or "limited until <time>" with "Resume now".
- **The report** is `.e2e/report.json`, sent with `POST /projects/{key}/runs?job={id}` as for a run.
  Its one result is under the virtual file `explore`, titled by the goal, and its files (the
  recording, a finding's screenshot) are uploaded as for a run, so the session view shows it; it is
  no test of the project's, so the project's tests, their counts and its failing tests leave it out
  (a result under `explore` of a run that explored nothing is a test as any other). The
  report's `run.explore` (goal, budgets, why it ended, the agent's summary, steps and findings, each
  finding with its severity, expected and actual behaviour and the steps to reproduce it) is kept with
  the run as it came, at most 2 MB (past that the steps go first, then the least severe findings:
  the findings are kept issues first, then warnings, the most severe first, and the record gets
  `"trimmed": {"steps": n, "findings": m}`, how many of each it lost),
  and `GET /runs/{id}` returns it as `explore` (`null` for a run that explored nothing). Any report
  that carries `run.explore` keeps it, posted by a runner or by CI. An issue key in the goal does not
  link the exploration's result to that issue: the goal names what was explored, not what a test
  verifies; nor can it be linked by hand (400), so it never counts among an issue's tests. Each
  result of `GET /runs/{id}` and of `GET /results/{id}` says so as `exploration: true` (the same
  test the link is refused by, in a run that explored only or in a run of the suite that also
  explored), and "Create bug", which links the issue it makes, is not offered for it.
- **Among the runs**: a run is an exploration when its report carries `run.explore` and either an
  `explore` job produced it, or none of its results is outside the virtual file `explore` but a
  setup test (`kind: "setup"` in the report, kept as `e2e_result.setup`; a result stored before
  that by `.setup.` in the name of its file, as JUnit tells it too): an exploration started signed
  in runs the suite's sign-in before it explores (TEAM-28 follow-up). This is asked when a run is
  read, so a run stored earlier is placed by the same rule. A run of the suite whose report also
  carries `run.explore` (the framework explored what a change affects beside the tests), and no job
  of kind `explore` explains, stays a run of the suite. The sign-in of an exploration is no test of
  the suite: a test only explorations ran is not among the project's tests (nor in its counts or
  `list_failing_tests`), its issue keys link nothing, and a test the suite shares with an exploration
  takes its `last_*` result from the newest run of the suite (a stale one from before this is set
  right once when the server starts, `ingest::refresh_explored_tests`). The project's runs list an exploration, with `explored: true` (an "exploration" tag), but
  it is never the project's `latestRun` (the Tests page, `list_failing_tests`): that is the newest
  run of the suite, and a project with only explorations has none. A test's history is
  read from the runs of the suite alone, and an issue shows the tests panel only once its project
  has received one.
- **The report** (TEAM-28) is the run's page: the goal, why it ended, the agent's summary, the
  budgets (steps run of `maxSteps`, the run's time of `timeoutMs`) and the cost; the steps the agent
  ran (index, title, instruction, status, summary, `errorCode`, duration: the record names no
  address, action or screenshot for a step), each of which seeks the recording of the exploration's
  result to its `startedAt`; and the findings, issues before warnings and the most severe first,
  each with what was expected and what happened, the steps to reproduce it, its page (`path`), its
  step and its screenshot. A finding's `artifactId` is the report's id of an artifact of the
  exploration's result (what `e2e explore` registers its evidence as, `@e2e-dev/core`
  `agent/act.js` → `attachScreenshot`), which `GET /results/{id}` names `ref`, with the uploaded file
  as `artifactId` once the runner has sent it.
- **Findings filed as issues** (TEAM-28 follow-up): whoever may edit the project files a finding
  ("Create bug" on it), or several at once ("Create issues for all (N)" over the findings without
  an issue, or for those ticked), with
  `POST /runs/{id}/finding-issues` `{ typeId?, findings: [{ finding, summary, description }] }`.
  `finding` is the finding's key: its `id` in the record, else `#` and its `index` (else its place
  in the list), of a finding of kind `issue` or `warning`. The web app writes each description as
  the dialog shows it (expected, actual, the steps to reproduce, the page, the run and the
  screenshot). The run and the screenshot are whole links to this instance (`baseUrl` of the
  project's Tests page, which also gives `orgId`), the run's naming the organization (`&org=`), so
  that they open from wherever the issue is read; the screenshot needs a member signed in to that
  organization (TEAM-63). Each issue is made and linked to its finding (`e2e_finding_issue`, one issue per
  finding of a run) in a transaction of its own, so one that fails leaves the others; a finding that
  has its issue already, or is asked for twice, gets none. It answers
  `{ created: E2eFindingIssue[], skipped: string[], failed: [{ finding, error }] }`. Refused: a
  viewer (403); another organization (404); no findings in the run, none asked for, more than 200,
  a key the run does not have, an empty summary, a type of another project or not of the standard
  level (400). `GET /runs/{id}` returns `findingIssues` (`finding`, the issue's `key`, `summary`,
  `status` and its `category`), of the issues the viewer may see, and the report shows "Created
  WEB-12" with its status in place of the button, also after a reload. A deleted issue takes its
  link with it, and the finding can be filed again. The issue is linked to no test, since an
  exploration verifies none.
- **Past explorations**: `GET /projects/{key}/explorations?before=&limit=` lists the project's
  explorations as the runs list orders them (newest `startedAt` first), `limit` of them (40 unless
  asked, 1 to 100), those after the run `before` names when it is given, with `more` when older ones
  are left. Each says its run's `id`, `startedAt`, `goal`, `ended`, how many `issues` and `warnings`
  the record keeps, `findingsNotKept` (of a record over 2 MB, of no known kind), how many `steps`
  the agent ran (also those not kept), the run's `status`, `durationMs`, `costUsd`, and
  `newFindings` and `repeatedFindings` ("Exploration metrics" below); a record of another shape
  than the schema's counts what it cannot read as nothing. Anyone who sees the project reads it; for
  another organization the project is not found (404). The Tests page lists them in its
  "Explorations" tab, and under its empty state when the project has received only explorations,
  with the trend above them.
- **The trend** (TEAM-29): `GET /projects/{key}/explorations/trend?limit=` answers
  `{ explorations }`, the project's `limit` newest explorations (10 unless asked, 1 to 50, a number
  outside clamped), oldest first, each as in the list. Read as the list is (another organization: 404).
  Above the list, from two explorations on, "How explorations change" ("Jak zmieniają się
  eksploracje") shows them as a table: when each started (opening its report), its steps, time,
  cost, and new against repeated findings, each number with a bar against the largest in the table.
- **For AI agents** (TEAM-29): five read-only MCP tools (`/api/m/agents/mcp`, beside
  `get_issue_tests` and `list_failing_tests`) let the next agent start from what earlier
  explorations found. `list_explorations { projectKey, limit?, runIds?, beforeRunId? }` lists the project's explorations
  newest first (`limit` 1 to 50, 20 unless given; 400 otherwise), each with its `runId`, the `jobId`
  of the `explore` job that produced it (null for a report posted without one), `startedAt`,
  `finishedAt` (when the job ended, else the start plus the run's `durationMs`), the run's `status`,
  the `goal`, the `account` it started signed in as (the job's `session`: a name only), how many
  `steps` it ran (also those not kept), how many `findings` the record keeps, `findingsNotKept`,
  `findingsWithIssue`, how many of them were filed as an issue the caller can see, `costUsd`, and
  `newFindings` and `repeatedFindings` ("Exploration metrics" below).
  `get_exploration { projectKey, runId }` (`runId` a number, or text that is one) returns the same
  fields but `steps`, `findings`, `findingsNotKept` and `findingsWithIssue`, plus `ended`, the agent's
  `summary`, `trimmed`, every `steps` entry
  (`index`, `title`, `instruction`, `status`, `summary`, `errorCode`), every finding as the report
  orders them (`key`, `kind`, `severity`, `title`, `expected`, `actual`, `reproduction`, `path`,
  `step`, `issueKey`, the issue it was filed as when the caller sees it, and `repeated`, whether an
  earlier exploration of the project reported it already), and `librarySteps`,
  the library steps first saved from its steps (`id`, `kind`, `title`, `version`, `stepIndex`).
  To select a batch, supply `runIds` with 1 to 50 positive integers. Duplicates collapse and
  only matching explorations in this project appear. Pass `nextBeforeRunId` as `beforeRunId`
  with the same filters to read older pages until the returned cursor is null. Ties in start
  time use descending run ID. Null optional parameters behave like omitted parameters.

  Three focused tools take the same `{ projectKey, runId }` as `get_exploration`.
  `list_findings` returns the findings and `findingsNotKept`. `list_scenarios` lists verification
  jobs newest first with test verdicts, omission reasons and pull request numbers.
  `get_exploration_artifacts` lists stored artifacts with their path, kind, size and relative
  download URL. Downloads require authentication.

  All five read as the run's page does: whoever sees the project in their own organization (another
  organization's project, also one of the same key, and a private project the caller is not in,
  are not found, 404), and nothing in a project that has the e2e module switched off. A run that is
  not an exploration of that project (one of the suite, one of another project, an unknown id) is
  "Exploration not found" (404). Secret values are named, by the rule of a saved library step
  (`library::redact`): every text of the record (goal, summary, a step's title, instruction and
  summary, a finding's texts and path, a library step's title) goes out with each value of the
  project's secrets written as `{{NAME}}` and each test account's password as
  `<secret:ACCOUNT.password>`, a value found when it has 6 characters or more (ASCII letters in any
  case, other letters only as written); what e2e redacted itself (`<secret:NAME>`) stays a name. A
  shorter value, which e2e does not redact either, and a value that is a test account's login are not
  looked for and reach the agent as the record has them.
- **Organizations**: an exploration is a job of its project; another organization neither sees nor
  claims it, and posts no report to it (404). While an organization is to be deleted, starting one,
  claiming one, changing the app and posting a report are refused (423), as every write is.

### What the next exploration starts with

An exploration starts with what earlier runs of its project left (TEAM-29,
`modules/e2e/src/brief.rs`), so that a path an earlier agent worked out is followed instead of
discovered again, and a finding already reported is not reported again.

- **What it holds**, in plain English, at most 4000 characters: a short note that it is what earlier
  runs gathered and may be out of date, then
  - **known paths**: the titles of the project's library steps ("The step library"), the most
    recently changed first, with the instruction to follow one where it fits and to report as a
    finding one that no longer works. Not the built-in login and upload steps every project has: no
    run learned them, and their titles are templates;
  - **known findings**: the findings (kind `issue` or `warning`) of the project's 20 newest
    explorations, the newest run first and each run's in the order its report lists them, each once
    by its title and page (`Cart total does not update (at /cart)`), with the instruction not to
    report them again unless their behaviour has changed.

  Each part takes half the room while the other has items, then what the other left; a part that
  does not fit whole ends with `- and N more steps not listed` (or findings). Each item is one line of
  at most 200 characters, control characters and line breaks made spaces, so a title a model wrote
  while reading the app cannot start a section of its own. Every value of a project's secret and every
  test account's password is written as its name, as the step library writes them (`{{NAME}}`,
  `<secret:ACCOUNT.password>`; `library::redact`). Only the project's own steps and explorations are
  read, never another project's or organization's. Nothing known yet: no brief.
- **Made at the claim**, not when the job is queued: it holds the project's steps and explorations as
  they are when a runner takes the job, redacted with its secrets as they are then; a claim after a
  runner went quiet makes it anew. The claim of an exploration carries it as `brief`, beside `job`,
  only to a runner that names `"explore-brief"`; the job keeps it as handed (`e2e_job.brief`), and
  `GET /runs/{id}` answers it as `brief` for the run the job produced (null for a run posted without
  a job, or a job handed none). It is in no answer about the job (the job, the list, events). Made
  in the claim's write transaction, it reads of each exploration only the findings of its record
  (`$.findings`, read out by SQLite, TEAM-101): the rest of a record of up to 2 MB is never copied
  out of SQLite nor made into JSON values in the server.
- **Never in the goal.** The runner puts it in the config it explores with, after the suite's own
  instructions of its default agent: `agents.default.system`, of which e2e says "How the acting agent
  should work, appended to the built-in rules. Only the act loop reads it." (`docs/reference/config.mdx`
  of the e2e package), and which `e2e explore` joins before its own rules (`dist/explore/executor.js`).
  The goal, the job, the run's record and its result keep the person's goal. A suite whose default
  agent has an executor of its own keeps it as it is (e2e refuses `system` beside `executor`,
  `INVALID_CONFIG`), and the config says in the job's log that it explores without the brief. The
  runner reads that line and tells the server (`PATCH /jobs/{id}` with `briefDropped: true`, by the
  step to `uploading` at the latest), which clears `e2e_job.brief`: the report never shows knowledge
  the agent did not have.
- **Opting out**: "Without knowledge from earlier runs" ("Bez wiedzy z poprzednich przebiegów") in
  the explore dialog and on a scheduled exploration's form, unticked by default, sends
  `withoutBrief: true`: the job remembers it (`e2e_job.without_brief`), and its claim carries no
  brief. Only an exploration takes it.
- **In the report**: the run's page shows it folded under "Knowledge from earlier runs" ("Wiedza z
  poprzednich przebiegów"), as plain text, to anyone who sees the project.
- **Paths that may be broken**: a known path whose last use failed ("Known paths that may no longer
  work" below) ends with ` (may be broken: it failed the last time it was used)`, after the cut of its
  title to 200 characters, so the agent tries it knowing it may fail, and reports it if it does.

### Exploration metrics

How explorations of a project change from run to run (TEAM-29, `modules/e2e/src/metrics.rs`): each
exploration in the list, the trend and the MCP tools says

- **`steps`**: the steps the agent ran, those a record over 2 MB did not keep included;
- **`durationMs`**: how long the run took;
- **`costUsd`**: what its model cost: what its job's model cost the organization
  (`e2e_job.model_cost_usd`, the report's tokens at the provider's prices, `jobs::charge_model`),
  else what the report says (`e2e_run.cost_usd`), else nothing; a charge of nothing (no step ran on
  the organization's model, the suite's own did) gives way to the report's figure. The job's charge
  comes first because e2e reads the cost of an OpenRouter call from `usage.cost` alone (`readCost`,
  `dist/agent/model/sdk.js` of `@e2e-dev/core` 0.26.1), while OpenRouter counts a call made with the
  customer's own key at the provider (BYOK, `is_byok: true`) as that cost plus
  `upstream_inference_cost` (https://openrouter.ai/docs/cookbook/evaluate-and-optimize/replay-production-prompts;
  the usage object's fields: https://openrouter.ai/docs/cookbook/administration/usage-accounting), so
  the report's figure can leave the provider's charge out. The run's own page still shows the run's
  `costUsd` (the report's figure, else the charge, `jobs::tie_run`);
- **`newFindings` and `repeatedFindings`**: of the findings the record keeps (kind `issue` or
  `warning`), those no earlier exploration of the project reported and those one did. A finding is
  known across runs by its title and its path (`brief::finding_identity`), each as one line, secrets
  named, case aside, and never cut as the brief cuts a long line, so the same title at another path
  is another finding, however long the title. Earlier is by when the runs started (`started_at`, then id), whatever
  order their reports arrived in, and covers every earlier exploration of the project, not only the
  20 the brief reads nor those on a page. The two add up to the kept findings: one without a title,
  which nothing can match, is new, and so is one a run reported twice that no earlier run had;
  findings a record over 2 MB did not keep are neither. A run posted late, or deleted, changes the
  counts of those after it. Counted once and kept in the server's memory (TEAM-101), per project, while
  its explorations (which runs, when each started and was stored, the report's run id) and its
  secrets stay the same, and counted anew on the first read after either changed: the list and the
  trend are asked for together and again on every live event of the module, and counting reads the
  findings of every exploration the project ever had. A run's record never changes once stored.

## Scenarios from an exploration

An exploration's steps that worked and its findings can become e2e tests of the suite (TEAM-30):
team-hub writes them, a runner verifies them once, and those that verify go to the repository as a
pull request in the requester's name.

- **What becomes a test.** Each step of the record (`run.explore.steps`) whose `status` is `passed`
  becomes a *regression* test; each finding (kind `issue` or `warning`, by its key as for filing it)
  a *repro* test. The person picks them on the report ("Create scenarios (N)", for those who may edit
  the project): the dialog ticks every step that worked and every finding of kind `issue` first, has
  a selection of its own (the findings' ticks on the report stay for "Create issues"), the folder,
  and shows the code before anything starts.
- **The code.** `POST /runs/{id}/scenarios/preview` `{ steps: number[], findings: string[], folder? }`
  answers `{ folder, files: [{ path, content }], tests }` for an editor of the run's project.
  Regression tests go to `<folder>/exploration-<run>.e2e.ts`, repro tests to
  `<folder>/exploration-<run>.bugbash.e2e.ts` (two files: the repro tests can go once their defects
  are fixed, and `--exclude-tag bugbash` keeps them out of gating runs, the e2e package's
  `docs/explore.mdx` → "Repro tests"). A later scenarios job of the same exploration names its files
  apart, `exploration-<run>-<n>.e2e.ts` for the run's n-th, so that its pull request adds tests next
  to those an earlier one may have merged instead of replacing them. Each file starts with a comment that names the run, the
  project, the day and the goal, then `import { test } from 'e2e';` (the framework's own `test`,
  whatever engine the suite runs). Each test is at the top level (no `describe`), so its result's
  title is its own; titles are in NFC, as e2e registers them, at most 200 characters and 480 UTF-8
  bytes (e2e takes 512), and unique in their file (`Title (2)`). A regression test replays its
  step's instruction and asserts nothing more: `agent.act` fails (`ACTION_FAILED`) when the agent
  does not get it done, which is what the step's verdict judged. The step's summary is not
  asserted (TEAM-63): the record of a step carries no expected outcome of its own (`exploreStep` in
  e2e's `schema/report-v1.schema.json`: index, title, instruction, status, summary, `errorCode`), and
  its summary is the agent's account of all it did and saw, with details the step never checked and
  claims a finding of the same exploration contradicts. On AT's run 15 no regression test made that
  way verified (0 of 7, most on `ASSERTION_FAILED`). What a finding says is its repro test's to assert:

  ```ts
  test("Cart quantities", { session: "owner", tags: ["exploration"] }, async ({ app, agent }) => {
    // Step 1 of the exploration: it fails when the agent does not get the step done.
    await app.open();
    await agent.act("Change the quantities in the cart");
  });

  test("Cart total does not update", { session: "owner", tags: ["bugbash", "exploration"] }, async ({ app, agent }) => {
    // Finding finding-1 of the exploration: fails until it is fixed.
    await app.open("/cart");
    await agent.act("Open /cart");
    await agent.act("Raise the quantity of the first line to 3");
    await agent.assert("The total follows the quantity");
  });
  ```

  A test opens the app first (`app.open()`: a test opens no page by itself), at the finding's `path`
  when that is a path of the app (`/…`), and starts signed in as the session the exploration started
  with (`session` of its `explore` job), which a setup test of the suite saves. A regression test
  replays its step on its own, not after the steps before it: one that cannot stand alone does not
  verify. A repro test acts out the finding's steps to reproduce (at most 20) and asserts what was
  expected (when the record says nothing, that what happened does not). Every text from the record
  is a JSON string literal (with U+2028 and U+2029 escaped too) or a comment of one line, so nothing
  a model or a person wrote can end a string or a comment and become code.
  Refused (400): nothing chosen, more than 100 tests, more than 1 MB of files, a step the record does
  not have or that did not pass, a step without an instruction, a finding it does not have, a run
  that is no exploration (by the rule the runs list uses, so one started signed in is one), and a
  folder outside the suite, hidden (`.e2e`), starting with `-`, or longer than 200 characters. A viewer
  gets 403. The folder is relative to the suite's folder; without one it is the folder that holds most
  of the project's known test files (setups and explorations do not count), else `tests`.
- **Starting it.** `POST /runs/{id}/scenarios` `{ steps, findings, folder?, onRunner?, modelSource?, model? }` queues a job of
  kind `scenarios` and answers `E2eScenarioJob` (`job`, `folder`, `tests` with their `verdict` and
  `reason`, and the pull request's `pullRequestState`, `pullRequestUrl`, `pullRequestNumber`,
  `pullRequestBranch`, `pullRequestError`, `pullRequestRetry`). The job checks out the commit the exploration ran on (its
  job's `commit`, else the run's), in the repository the project tests, keeps the exploration's run as
  `sourceRunId` and its goal as `goal`, and the branch the exploration was asked for as `branch` (the
  pull request's base; else the ref of the project's test settings, and the repository's default
  branch when that is a commit too). It records nothing
  (`video` and `trace` are `off`): nothing of the verification is uploaded. `POST /projects/{key}/jobs`
  does not start one (400). `GET /runs/{id}/scenarios` answers `{ defaultFolder, jobs }` (newest first)
  to anyone who sees the project, `GET /jobs/{id}/scenarios` one job's.
- **The model.** The tests take agent steps, so their runner is handed the organization's model as an
  exploration's is ("Exploring the app" → "The model and its key"): the same owner switch, the same
  `secret.handed` audit entry, and what its steps cost on that model counts toward the monthly cap,
  from the report the runner sends; one that ends without a report after it got to `verifying` (which
  the runner reports right before `e2e run`, once the files are written and listed) is charged the
  same estimate as an exploration of 8 steps. Starting one once the cap is reached is refused (409).
  - **On the requester's own Claude subscription** (TEAM-163): with `modelSource: "claude-login"` the
    tests are verified on the Claude Code login of the requester's desktop app, as an exploration on it
    is ("Exploring the app" → "The model and its key"): nothing of the organization's is used, handed,
    audited or charged, and neither the monthly cap nor a missing key refuses it (an instance whose
    administrator turned the organization's AI off does). `model` is a Claude model id,
    `claude-sonnet-5-5` when left out, checked as for an exploration (400 "A Claude model is named
    like…"). `onRunner` is required and must be the requester's own desktop app whose last claim named
    `"scenarios-claude-login"` (400 "Tests verified on your Claude subscription go to your own desktop
    app: pick it under Where they are verified…" without one, or for somebody else's computer, a
    service or the team's runner; 400 "Your desktop app cannot verify tests on a Claude subscription:
    sign in to Claude Code with your Claude account on that computer and update the app to 0.7.8 or
    newer…" for one whose login is no subscription, or that is older). `"org"`, or nothing, is the
    organization's key; any other value is refused (400 "Tests made from an exploration are verified
    on the organization's key ("org") or on your own Claude subscription ("claude-login")"): a Codex
    sign-in cannot verify them, only the Claude helper runs their executor. Every batch keeps the
    source, the model and the runner: each claim of the job goes to that app alone (and waits while it
    is not on the subscription), and hands no key; `suiteModel` does not clear the source of a
    `scenarios` job, whose next batch would otherwise be handed the organization's key; it clears its
    `model` instead, so that the job shows the suite's own model. A batch that
    meets the subscription's usage limit is given back (`POST /jobs/{id}/release`), never reported:
    tests that failed for the limit would be left out for good. "Create scenarios" offers "my Claude
    subscription" beside the organization's key when one's own desktop app lists
    `"scenarios-claude-login"` in its `engines`, with the same model field as "Explore the app" and the
    app to verify on ("Where they are verified") when there is more than one; the job's page shows
    "<model> (Claude subscription)".
- **The runner** (steps `cloning`, `installing`, `verifying`, `uploading`) checks out and installs as
  for a run and finds the suite on the commit. The claim carries
  `scenarios: { folder, files: [{ path, content }] }`, each `path` relative to the suite's folder; the
  runner refuses a path that is not a `.e2e.ts` file inside it, hidden or starting with `-`, and more
  than 16 files or 1 MB. It writes `e2e.team-hub-scenarios.config.ts` beside the suite's config (the
  suite's own config, with the organization's model where the suite brings none, as an exploration's
  config builds it, and no other address: the tests run as they will once merged), then each file,
  making the folders it needs, each opened as itself from the one before (never through a link the
  repository or its install put there). `npx --no -- e2e list --reporter json` has to list every file
  (the suite's config finds tests there), else the job fails with "The suite's test files do not
  include …: pick a folder its config finds tests in." It then runs, in the suite's folder:

  ```
  npx --no -- e2e run <files> --config e2e.team-hub-scenarios.config.ts --output .e2e --retries 0 --video=off --trace=off
  ```

  The files alone (the setups their sessions need come along: e2e imports every test file to find
  them), one attempt each, repro tests included. It sends `.e2e/report.json` to
  `POST /jobs/{id}/scenarios-report?suite=<the suite's folder>`, takes the files away, and finishes.
- **Batches** (TEAM-162). A setup test signs in once and saves the session, and every test of the run
  starts from that saved copy (the e2e package's `docs/authentication.mdx`: a session lasts one run,
  and e2e 0.26 has no way to refresh or save it again). An app with a short-lived access token and
  rotated refresh tokens then signs the run out: on AT's run 42 (job 183) the token lived 15 minutes,
  the first test after that refreshed it, the next one restored the saved, already used refresh token,
  the API revoked the whole family, and the 37 tests after it found the sign-in page. So the tests
  are verified in batches, in their order: each batch is a claim of the job and an `e2e run` of its
  own, whose setup signs in anew. A batch holds `scenarioBatchSize` tests of the project's test
  settings (Project settings → Tests, "Tests per verification run"; 1 to 100, 10 by default: on job
  183 a test took 7 to 75 seconds, about 22 on average, so ten fit well within 15 minutes, and 75
  tests sign in 8 times; signing in before each test was refused with 429 on AT's DEV). The batch of
  each test is set when the job starts (`e2e_scenario.batch`). A claim hands the files of the first
  batch with a test not verified yet, and only its tests (`e2e_job.scenario_batch` keeps which); with
  more than one batch the log says "[server] Batch k of n: …". The report records the verdicts of
  that batch alone, once (a second one is refused, 409 "The report of this batch of tests has arrived
  already"), and its model cost adds to the job's. The runner's `finish` then puts the job back in
  the queue while a batch is left ("[server] <runner> verified its batch; batch k of n is queued…"),
  sent where it was sent before, with what the claim set cleared, as a give-back does, and its ref
  set to the commit the batch before verified on (so every batch, and the pull request built on that
  commit, see the same code while the branch moves); a report in another suite than the first
  batch's is refused (409). A batch that ends without its report adds the estimate of
  `charge_unreported` to what the batches before it cost. The last
  batch's `finish` ends the job, and the pull request holds what every batch verified. A runner
  needs nothing new for this: each claim is a job it has not run, in a folder of its own, so it
  checks out and installs anew. A `finish` with an error, or one asked to cancel, ends the job as
  before, with the verdicts the batches before it recorded and no pull request.
- **Verdicts.** Each test's results are found by its file and title (one result per target and agent
  it ran on). A regression test is verified when every one *passed*; a repro test when every one
  *failed* with `ASSERTION_FAILED` (an `agent.assert` judged false, the e2e package's
  `docs/reference/errors.mdx`): the defect it reproduces. Anything else leaves it out, with why: not
  in the run ("The run did not include it: …"), skipped, passed only on a retry, did not pass (with
  e2e's code and message), a repro test that passed, or one that failed some other way (blocked,
  `ASSERTION_INCONCLUSIVE`, an environment that is down: not the finding). A test that failed signed
  out, with `AUTH_CREDENTIAL_UNAVAILABLE` (its agent found a sign-in page and had no credentials) or
  `SESSION_EXPIRED`, on any target, is neither: its verdict is `inconclusive` ("to verify again"), "The
  run lost its signed-in session, a problem of the run and not of the test: verify it again" with
  e2e's code and message. It is not in the pull request, whose description lists it apart ("To verify
  again"). This is a backstop: the batches are what keeps a run signed in, and a test that passed on
  the sign-in page (one whose step only describes the screen) cannot be told apart from the report.
  The job succeeds once the report of its last batch arrived; without one it fails ("the runner
  finished without sending the report of the tests it verified").
- **The pull request.** Once the job has succeeded the server opens it, only once: the write that
  ends the job marks it `opening` and plans it, so the runner's `finish` is answered at once
  (`opening`, or `none`, or `failed` when what it needs is missing), and GitHub is asked in the
  background, never inside a write nor before the runner is answered (a few calls of up to 20
  seconds each, longer than the runner waits). The files hold the verified tests
  alone (a file none of them is in is not there), at their repository paths (the suite's folder the
  runner named, then the file). Through the GitHub App's Git database (`Module::open_files_pull_request`
  of the GitHub module): a tree on top of the checked-out commit's, a commit of it with that commit as
  parent, a branch `team-hub/exploration-<run>-scenarios` (`…-scenarios-<job>` when that exists: a
  422 from GitHub counts as "exists" only when the branch is there; the branch is removed again when
  GitHub then refuses the pull request), and
  the pull request into the base, titled "e2e scenarios from exploration run <run> (<goal, 60
  characters>)": no `#<run>`, which GitHub would link to an issue or pull request of the repository. It is opened in the requester's name when their GitHub account is linked, else by the
  App; GitHub refusing the requester is the answer, not tried again as the App. For a confined job, or
  opened again in a confined session (`AuthUser::confined`), it is in the requester's name only where an
  installation of the organization reaches the repository. The description names
  the exploration and the job, lists the regression tests (with their steps) and the repro tests
  (with their findings and the issues filed from them), what was left out and why, and how to run them
  (`npx e2e run <files>`, `npx e2e run --exclude-tag bugbash`); an `@` from the record starts no
  mention and a `#<n>` links nothing (a zero-width space follows each). `pullRequestState` is then `opened` (with its URL, number and branch), `none` ("No test was
  verified, so no pull request was opened"), or `failed` with the reason (no App connection reaches the
  repository, GitHub refused, the runner named no commit's full id or no suite). The report and the job's page show
  each test's verdict and the pull request. The module's background thread opens the pull request of
  a job that succeeded a minute ago or more without one claimed (only a job that ended before the
  write that ends it claimed it, TEAM-63), and marks one still `opening` 15 minutes after its job
  ended as `failed` ("The server stopped while it
  was opening the pull request: …"), not opened again: it may exist already. One the server is still
  opening (one opened again long after its job ended) is left alone.
- **Opening it again** ("Ponów pull request" beside why it failed, for those who edit the project).
  `POST /jobs/{id}/scenarios/pull-request` answers `E2eScenarioJob` with the pull request `opening`
  and asks GitHub in the background, as above, with the same branches (the run's, else the job's
  own). 404 for a job of another organization or of another kind, 403 for a viewer, 409 unless it
  `failed` ("Only a pull request that failed to open can be opened again"; a second click finds it
  `opening`), and 409 when the attempt that failed may have opened it after all
  (`pullRequestRetry` false): the server stopped in the middle (also right after the job ended, before
  GitHub was asked), GitHub did not confirm a call it may have carried out, or it took the pull
  request without saying which. Opened again, it would take the job's own branch and open a second one.
- **The claim** of a scenarios job whose exploration has since been deleted ends the job as failed
  ("This job was made from an exploration that has since been deleted"), so that it does not stay
  first in the queue.
- Out of scope: tests that do not verify are not fixed, nor offered again; scenarios on a schedule.

## The step library

Each project keeps a library of steps (TEAM-84): steps of explorations saved once, without
duplicates, each change kept as a version. Scenarios are composed of them (see "Running a scenario"). The server is
`modules/e2e/src/library.rs`, the screens `modules/e2e/web/library.tsx` (the "Library" tab of the
Tests page, and the save dialog of an exploration's report).

- **Tables.** `e2e_library_step` (`kind` `act` or `sign_in`, `title`, `instruction`, `version`
  from 1, the exploration step it was first saved from as `source_run_id`/`source_step_index`, who
  made and last changed it) and `e2e_library_step_revision` (every version, the first included,
  `UNIQUE (step_id, version)`, with its author). Both go with the project (FK cascade) and are in
  the organization's export. A library holds at most 1000 steps; a title at most 200 characters
  and one line, an instruction at most 2000 (as `exploreStep` of e2e's `schema/report-v1.schema.json`).
- **The built-in steps.** Every project has one step of kind `sign_in` and one of kind `upload`
  (TEAM-89, "Test files"), made the first time its library is read or written
  (`library::ensure_built_in`, a partial unique index keeps each one; not while the organization is
  to be deleted and may only be read). `e2e_library_step.kind` has no CHECK constraint, so `upload`
  needed no rebuild of the table. The login step has
  the title "Zaloguj jako {konto}" for people, the instruction "Sign out if someone is signed in,
  then sign in with the given user name and password" for the model, with a test account's login
  and password as parameters. The upload step has the title "Wczytaj plik {plik}" and the
  instruction "Upload the given file into the page's file input". The text of either can change (as
  a version) and it keeps its kind; neither is ever deleted (409 "The login step cannot be deleted…",
  "The upload step cannot be deleted…"). The list shows the login step first, the upload step second.
- **Routes.** Who sees the project reads; who edits it writes; another organization gets 404.
  `GET /projects/{key}/library/steps?q=` lists the steps (login step first, `q` finds those with
  every word in title or instruction, folded as below) with the project's secret names and
  `canEdit`. `POST /projects/{key}/library/steps` `{ title, instruction }` adds one;
  `GET/PUT/DELETE /library/steps/{id}` reads, changes (a new version, unless the text is the same;
  `{ title, instruction, version? }`, where `version` is the version the text was written over: a
  change over one that is no longer the latest is refused with 409 "This step was changed meanwhile
  and is at version N now…", the change made meanwhile and every version before it staying, TEAM-93;
  the editor sends the version it opened at and says when another is saved meanwhile, a restore the
  version it showed; left out, the text goes over the latest) and deletes one (with its versions; 409 for the login step, and 409 "This step is used in
  scenarios of the library (N)…" while a scenario uses it); each step says in `usedIn` how many
  scenarios use it, which the editor warns of ("Used in N scenarios"), and in `staleAt` and
  `staleRunId` whether its last use failed ("Known paths that may no longer work" below); `GET /library/steps/{id}/revisions`
  lists its versions, newest first. Restoring a version is a `PUT` of its text: it becomes the newest.
  A change emits `e2e.library` to the project's open pages.
- **Duplicates, without a model.** `POST /projects/{key}/library/steps/similar` `[{ title,
  instruction }]` answers for each candidate up to three steps `{ stepId, version, title,
  instruction, score }`, most alike first, and `signIn`, the login step, when the candidate signs in (the words
  zaloguj, zalogować, log in, sign in, login, or an account's password `<secret:NAME.password>`).
  Texts are folded (lowercase, no diacritics, `ł` as `l`, every run of punctuation and spaces one
  space); the score is the higher of the Jaccard overlap of the titles' words and the Dice
  coefficient of the instructions' character trigrams, and a step is offered from 0.55
  (`library::SIMILAR_AT_LEAST`). Both leave out the project's boilerplate (`library::Boilerplate`,
  TEAM-93): the title words and instruction trigrams that more than half of the other texts at hand
  share (the library's steps but the login step, and the candidates of the request, less the two
  compared; told from 4 other texts on), such as "Open the page https://…, upload the sample file,
  click … and check that the downloaded file …", which made different steps of one project score
  about 0.6. Two texts 0.9 alike or more as they are (`library::NEAR_COPY_AT_LEAST`, such as two
  steps that differ by a number) are near copies and keep that score, so near copies never make
  their own wording boilerplate, however many of the texts they are; variants that differ more and
  are most of the texts can still lose their shared wording, as words alone cannot tell them from a
  project's. Where leaving it out would
  leave a text empty, the whole sets are compared, so a text is always like itself. Each answer also
  holds `alikeInRequest`: up to three candidates before it in the same request that are alike
  (`{ index, score }`, `index` counted from 0 in the request), which saved side by side would be near
  duplicates. A candidate is read up to the longest title and instruction a step can have. Each
  text is made ready once, into the sorted ids of its words and trigrams, each marked as its own
  wording, the project's, or its own only when the other text has it too (TEAM-101), so scoring a
  pair is one walk along both and allocates nothing: a request at the caps (1000 steps, 200
  candidates) scores about 220,000 pairs on one blocking thread.
- **Saving an exploration's steps.** On the report, those who edit the project tick steps that
  passed and have an instruction (a selection of its own, apart from "Create issues" and "Create
  scenarios") and press "Save steps to the library (N)" (all such steps when none is ticked). The
  dialog asks `similar` and proposes, per step, "Use the existing step" (the most alike, or the
  login step for a step that types an account's password), "Merge" (an editable text, prefilled
  from the step merged into, becomes its new version, with the same secret warnings as the editor)
  or "Save as new" (when nothing is alike). A step alike another of the same save, before or after
  it, says so ("Like step N of this save (P% alike)…"), both of the two do, and either can be left
  out ("Leave it out": nothing is sent for it; the dialog saves at least one step).
  `POST /runs/{id}/library-steps` `[{ stepIndex, decision: existing|merge|new, targetStepId?,
  title?, instruction?, targetVersion? }]` reads the steps from the run's `explore` record (the run must be an
  exploration, `model::IS_EXPLORATION`, and each step must have passed) and saves them all in one
  transaction: one that cannot be saved (a target of another project, a merge without its text, a
  step chosen twice) saves none. A merge's `targetVersion` is the `version` of the step merged into
  as `similar` found it, which the dialog sends: once another version is saved meanwhile, the save
  is refused with a 409 that names the step of the exploration and the step merged into, by its
  title now ("Step N is merged into "…", which was changed meanwhile and is at version V now: open
  the dialog again…"), and nothing of it is kept; a merge earlier in the same request is no change of it, and left out the
  text goes over the latest. A step saved as new whose folded title and instruction are those of
  a step the library has (one saved earlier in the same request included: an exploration that
  repeats a step, or two people saving the same exploration at once) is not saved again; that step
  is used, and its `decision` comes back `existing`. A step without a title gets the first line of
  its instruction as saved (secrets already named), cut at 200 characters but never inside a
  `{{NAME}}`. It answers `{ saved: [{ stepIndex, decision, stepId }], notices }`.
- **Secrets.** A step never holds a secret's value: a secret is named `{{NAME}}` (a scenario
  types it with `secrets.get("NAME")`, so the model sees only the name). Every save (add, change,
  merge, from an exploration) turns e2e's redacted `<secret:NAME>` into `{{NAME}}`, and the value of
  a project secret (without the spaces around it, 6 characters or more, ASCII letters in any case,
  every place of every value found first, so two values that overlap are both named) into its name,
  also where it is written as `{{VALUE}}` or inside `<secret:…>`: only `{{NAME}}` of a secret of the
  project is left as it is;
  a value that is some test account's login stays plain (also when a secret still holds it, as the
  user name secret of an account from before TEAM-89 does), as logins are visible to the model and
  in reports. An account's password, `<secret:NAME.password>`, is kept as it is, with a notice to use
  the login step; so is an account's password typed in (TEAM-89: it is the account's own, none of the
  project's secrets), which becomes `<secret:NAME.password>`, and wins over a secret holding the same
  value. Notices name a secret or an account, never a value: `secret_marker`, `secret_value`,
  `unknown_secret` (`{{NAME}}` names no secret of the project; it is allowed, but a scenario with it
  will not run) and `sign_in`. The editor
  shows `{{NAME}}` as a chip and warns that a secret typed into a plain text field shows in
  screenshots and the recording.

### Known paths that may no longer work

A step of the library whose last use failed is marked, until a later use passes (TEAM-29,
`modules/e2e/src/stale.rs`).

- **A use** is a step that ran as the library step: each step of a scenario's run, by the library
  step it ran as (`e2e_library_run_step.step_id`, noted when the run's report arrives,
  `library_scenarios::record_step_results`); and a step of an exploration whose title, folded as the
  library compares texts (`library::fold`, its secrets named first), is that of one of the project's
  own steps (kind `act`), noted when the exploration's report is stored. The planner of `e2e explore`
  names each step "the area or flow as a heading of two to five words" (`dist/explore/plan.js`) and
  reads no instructions of team-hub's, so the title is all that links one of its steps to a library
  step; a step only like one is no use of it, since a wrong mark would tell the next agent that a
  working path is broken. The built-in login and upload steps are marked by scenarios' runs only:
  their titles are templates.
- **Only a verdict on the path counts**: `passed` clears the mark and `failed` sets it (for an
  exploration's step, "a charter the application would not let you carry out at all",
  `dist/explore/executor.js`). `blocked` (a credential, the environment or a limit stopped the step
  before a product verdict, e2e's `docs/agent-steps.mdx`), `exhausted`, `timed-out`, `cancelled` and
  `not-run` change nothing. Each use counts at the time it started (else its run's or job's start),
  and one older than the newest verdict kept changes nothing, so a report that arrives late cannot
  undo a newer one.
- **Before the marks were kept**: the migration that adds them marks each step by the newest use of
  it in a scenario's run that passed or failed (`stale::BACKFILL`); explorations from before are not
  read again.
- **Kept on the step**: `e2e_library_step.verdict_at` (the newest verdict's time), `stale_at` (when
  the failed use was, while it is the newest) and `stale_run_id` (its run; `ON DELETE SET NULL`: the
  mark stays when the run goes). The mark is no change of the step: its `version` and `updatedAt`
  stay, and changing its text keeps the mark; only a use that passes clears it. A mark set or cleared
  emits `e2e.library`.
- **Shown** in the library as "stale" ("nieaktualny") with when it failed and a link to that run,
  and in the brief of the next exploration ("What the next exploration starts with").

## Test files

A project keeps files its scenarios upload into the app, such as an invoice or a spreadsheet
(TEAM-89): Project settings → Tests → "Test files" lists them (name, size, who uploaded it and when,
how many scenario steps use it), uploads several at once and deletes one no step uses. The built-in
upload step of the library ("The step library") names one in a scenario, and the runner of the
scenario's run downloads it into team-hub's own suite. The server is `modules/e2e/src/test_files.rs`,
the screen `modules/e2e/web/test-files.tsx`.

- **Table.** `e2e_test_file` (`project_id`, `org_id`, `name`, `mime`, `size`, `sha256`, `stored`, who
  uploaded it and when, `UNIQUE (project_id, name COLLATE NOCASE)`). The bytes are on disk under
  `<data>/e2e-test-files/<project id>/<stored>`, a name made by the server; nothing of the uploaded
  name reaches the file system. Triggers keep `e2e_storage.used_bytes` (the organization's running
  total of the module's files, beside its artifacts) and `e2e_project_storage.used_bytes` (the
  project's) as rows come and go, and `Module::recount_stored_bytes` counts them again. A test file
  counts toward its project's quota, when the operator set one, and its organization's; its own
  limit stays 25 MB, whatever the limit per file of the project's artifacts. Test files never expire.
- **Routes.** Who sees the project lists and downloads; who edits it uploads and deletes; a file of a
  project the caller does not see is 404 "Test file not found". `GET /projects/{key}/test-files`
  answers `{ files: [{ id, name, mime, size, sha256, uploadedBy, createdAt, usedBy, expectedBy }],
  maxBytes, canEdit }`, by name (`expectedBy`: the scenarios that expect it as their result, see
  "Expected result"). `POST /projects/{key}/test-files` takes the file as the raw body, its name
  percent-encoded in `x-filename` and its type in `content-type` (as an attachment), and answers 201
  with the file. `GET /test-files/{id}` serves it as a download (`application/octet-stream`,
  `content-disposition: attachment` with `filename*`, `nosniff`, a sandbox CSP). `DELETE
  /test-files/{id}` deletes it and its bytes; 409 `test_file_in_use` while a scenario step uploads it
  ("This test file is uploaded by steps of scenarios (N)…"), while a scenario expects it as its result
  ("This test file is the expected result of scenarios (N)…"), or while a run that has not ended
  hands it over or a run's download has not been compared with it yet.
  The runs that have ended keep its name on their steps. An upload or a deletion is written to the
  organization's audit log as `settings.changed` of the project's `e2e` settings, `{ "changes": {
  "testFiles": { "added" | "removed": [name] } } }`, and emits `e2e.test_file`.
- **What a file may be.** At most 25 MB (an attachment's limit), said by `content-length` or found
  while the body streams to disk; and no more than the room left in the organization's storage quota
  (413 `storage_quota`), checked before a byte is taken and again when the row is written. No limit
  per project. A name is the uploaded file name, trimmed, 1 to 128 characters, not starting with a
  dot (e2e's upload tool refuses hidden paths), with no `/`, `\`, `..` or control character, and not
  the name of another file of the project in any case of its letters (409). A refused upload leaves
  nothing on disk.
- **The upload step of a scenario.** `e2e_library_scenario_step.test_file_id` names the file (no ON
  DELETE: a file in use is not deleted, and deleting the project takes both). Saving a scenario
  refuses an upload step without a file ("Step N uploads a file: pick the test file it uploads"), with
  a file of another project, and a file on any other step. `GET /projects/{key}/library/scenarios`
  lists the project's `testFiles` (`{ id, name }`) for the composer's picker; each step says its
  `testFileId` and `testFile`; the step's title names the file in place of `{plik}`.
- **The test.** An upload step is `agent.act("<instruction> The file is fixtures/<name>.")`, its
  instruction "Upload the given file into the page's file input" unless the step says otherwise. The
  path is added after the step's secrets are named, so a file's name is never read as `{{NAME}}`.
- **The run.** `start_scenario_run` records the files the steps use, as they are then, in
  `e2e_job_test_file` (`job_id`, `file_id`, `name`, `size`, `sha256`; the rows of an ended job go
  when its file is deleted), and the copy of each step keeps its file's name
  (`e2e_library_run_step.test_file`). A file the project no longer has is refused (400 "The test file
  NAME is not among the project's test files…"). The claim carries `testFiles: [{ id, name, size,
  sha256 }]`, and the runner downloads each from `GET /jobs/{id}/test-files/{fileId}`. Both tables go
  with the project and, when the organization is deleted, in batches (the steps of its scenarios
  before its files, each file noted to go from disk with its batch); both are in the organization's
  export, and the files with their bytes as `files/e2e-test-files/<id>/<name>` (`archive_path` of
  `e2e_test_file.json`; `Module::org_files`).
- **The runner** (`apps/desktop/core`, `"scenario-files"`) makes team-hub's own suite, then, before it
  says `running`, downloads each file (at most one byte more than the claim's size is read), checks
  its size and SHA-256, and writes it to `fixtures/<name>` of the suite, the job's user's like the
  rest of it and never through a link. A name that is not a plain, visible file name is refused. A
  file that does not come fails the job with "The test file NAME could not be downloaded: …", one with
  other bytes with "The test file NAME that came is not the one team-hub keeps: its size or its SHA-256
  differs.", and nothing runs. A runner from before announces no `"scenario-files"` and is never handed
  such a job; it waits for one that does, which the run dialog says.

## Without a suite in the repository

An exploration, and the tests made from one, need no e2e suite in the repository, nor a repository
(TEAM-24): an app in Laravel and Vue, or only an address, is explored as one with a suite is. The
runner then works in **team-hub's own suite**, which tests the app by its address and needs nothing
of the app's code or dependencies.

- **The scaffold.** The claim of an `explore` or `scenarios` job carries
  `scaffold: { folder, files: { path, content }[] }` (`modules/e2e/src/scaffold.rs`): the folder of
  the repository the suite goes into (the project's `directory` when one is set and none of its parts
  is hidden or starts with `-`, else `e2e`) and its
  files, each relative to it: `package.json` (pinned `e2e` 0.26.1, `@e2e-dev/web` 0.17.2, `ai`
  7.0.186, `@ai-sdk/anthropic` 4.0.112, `@ai-sdk/openai-compatible` 3.0.97, `@ai-sdk/openai` 4.0.126; scripts `e2e` and
  `explore`), `e2e.config.ts`, a setup test per test account in `tests/setup/<name>.setup.e2e.ts`,
  `README.md` (how to run it, the variables it reads, the `bugbash` tag) and `.gitignore`. Nothing
  secret is in them: the config reads the app's address from `APP_URL` (`http://localhost:3000`
  without it, so that it still loads) and each account's login and password from
  `E2E_USER_<NAME>_USERNAME` and `E2E_USER_<NAME>_PASSWORD` (`<NAME>` the account's name in capitals,
  every other character `_`: the variables e2e itself reads a credential from), and declares only the
  accounts whose two values are both there and whose password has at least 6 characters (e2e refuses
  a config with a password missing or shorter). No login is written in the files either. It
  finds tests in `tests/**/*.e2e.ts`, and in the folder the tests of a `scenarios` job go into when
  that is another.
- **Test accounts** (TEAM-89). Each has a name, a login and a password. The name is also a
  session's name (letters, digits, `.`, `_`, `-`, at most 64, starting with a letter or a digit), and
  no two map to the same `E2E_USER_<NAME>_*` variables of e2e; at most 20. The login is plain text,
  one line of at most 256 characters, which people, the model and the reports see. The password is
  write-only: sealed in the core's `secret` table as `e2e-account:<project id>:<name>`, outside the
  project's secrets (`e2e:<project id>:…`), so it is neither listed with them nor picked from them;
  `GET` says only `hasPassword`. `e2e_settings.accounts` and `e2e_job.scaffold_accounts` hold
  `[{ name, login }]`, never a password. A save refuses a new account without a login or a password
  (400 "Type the login…", "Type the password of the test account NAME") and a password shorter than
  6 characters (code points; e2e's `MIN_SECRET_LENGTH`), and an emptied login; the whole save then
  keeps nothing. `previousName` is the name an account was stored under, renamed or not (the form
  sends it for every saved row); an account sent without it is new and takes nothing stored before,
  even under the name of an account removed in the same save. A password left out keeps the stored
  one of the account `previousName` names, and moves with it when it is renamed (all are read before
  any is written, so two accounts may swap names); an account no longer sent takes its password
  with it, and so does the project's deletion (and so the organization's). The audit log shows the
  accounts by name and login in `SettingsChanged`, and a password set, replaced or removed as
  `SecretSet`/`SecretRotated`/`SecretRemoved` of `account <name>`, never a value. Since
  `e2e explore --session <name>` starts signed in from a setup test that saves that session
  (`docs/explore.mdx` of the e2e package → "Start signed in"), the scaffold has one per account: it
  opens the app, signs in with one agent step given the login and password (`agent.act` with
  `params`: the model sees the password only as a handle and the runner types it), asserts that a
  user is signed in and saves the session. That costs a few model steps before the exploration.
  "Explore the app" offers "bez logowania" and the project's accounts, nothing typed by hand (the
  server still takes any `session` a setup test may save, `jobs::checked_session`); for a project
  with a repository it says that its suite must save the session under the account's name. A
  repository's own suite keeps its own credentials and sessions, but the variables below reach every
  job: for a credential of the same name they win over the suite's config value, and e2e ignores
  them for a name its config does not declare (`docs/reference/environment.mdx` of the e2e package).
  A scenario that signs in as an account cannot name a secret whose value its login holds (400 "The
  secret NAME holds the login of the test account…"): the run would register the secret, and e2e
  would hide the login in the sign-in's own params.
- **Accounts from before TEAM-89.** They named two of the project's secrets
  (`{ name, usernameSecret, passwordSecret }`). Reading takes either shape, entry by entry (one that
  is neither is left out and logged, and never empties the list), and writes nothing.
  `settings::migrate_accounts` turns them, once: the login is the user name secret's value, the
  password a copy of the password secret's value (not when it is shorter than 6 characters), one
  `SettingsChanged` entry by the system says "accounts migrated". An account whose secret is gone
  keeps an empty login or no password: a save may keep it so, and a scenario that signs in as it is
  refused ("The test account NAME has no login…"). A save in which it turns them takes an empty
  login sent for one of them as its new login (the form read it before, without one). A secret that
  is there but cannot be opened with the instance key fails it, and nothing is written: the project
  keeps the old shape (start-up logs it; a save or a claim of the project fails) until the key is
  the right one again. It runs when the module starts, for every project
  with such an account, and in a save, a claim and the start of a scenario's run before they read
  the accounts. The old secrets are never deleted: a suite in the repository may read them (the
  `e2e.config.ts` the scenario pull requests of TEAM-30 committed reads `process.env.<NAME>`).
  `e2e_former_account_secret` (project, name) records them, and the settings list such a secret that
  is still there in `formerAccountSecrets`, which "Sekrety" marks "nieużywany przez konta"; removing
  the secret removes its row. A run signs in with the account's own login and password: for a
  credential of the account's name the `E2E_USER_*` variables win, so such a secret matters only in
  that an old committed config declares the credential while it is there, never by its value (the
  badge's tooltip says so). The table goes with the project and into the organization's export.
- **When the runner uses it.** A job without a repository (an exploration of a project that has only
  an app: `repo` and `ref` are `""`, and there is no commit, branch or `--changed-since`), or an
  exploration or `scenarios` job whose commit has no suite while the claim carries a scaffold. A run
  or list job still needs the repository's suite. The suite is made in the job's folder beside the
  checkout (`<job>/suite`), its `node_modules` a link to the runner's own install of the packages
  above, made once per runner as the model's packages are; nothing of the repository is installed.
  The browser is installed into the browsers' folder. `APP_URL` is the address the job was asked
  for (the exploration's, or, for a `scenarios` job, the one its exploration opened) unless the
  project's variables set it; a suite of the repository's own never gets it from the runner, so the
  suite once merged reads it from the project's variables. The claim hands each account with a login
  and a password as `E2E_USER_<NAME>_USERNAME` and `E2E_USER_<NAME>_PASSWORD` among `settings.secrets`
  (over a secret of that name stored before such names were refused), so they are in the environment
  as every secret is, masked in the log (the login too, in the runner's own log). To e2e only the
  password is a secret: the login is a plain string, so it is in the report and trace the runner uploads, and the explorer and
  the agent steps read it (`docs/reference/security.mdx` of the e2e package). An exploration runs `e2e explore` there with
  `e2e.team-hub-explore.config.ts` over its config, with the organization's model as for any
  exploration (the suite has no model of its own: without the organization's key it stops with e2e's
  `MODEL_UNAVAILABLE`).
- **Who gets the job.** The server cannot see the checkout, so it marks a job that *may* need the
  suite (`own_suite`): every exploration of a project without a repository, and an exploration or
  `scenarios` job of a project with nothing that shows the repository it tests has a suite: no listing
  of its tests, no test reported from a job of it that is neither an exploration's nor a setup, and no
  job of it that succeeded in the repository's own suite. Each sign counts only for the repository its
  job checked out, so a project pointed at another repository starts again with none; a report
  posted without a job (from CI) names no repository and does not count. Only a runner that names
  `"own-suite"` claims those; the settings say so in `mayNeedOwnSuite`, and "Explore the app" offers
  and counts only such runners then. One that finds a suite after all runs it and says so with each
  step from installing on (`repoSuite`); such a job that succeeds, or a `scenarios` job whose tests
  were verified in the repository's suite (no `scaffold=1`), is a sign too. A repository whose
  suite was removed after it was listed still goes to any runner, and fails on one from before.
- **Scenarios.** They go to the repository as a pull request, so a project without a repository makes
  none (409 "Tests made from an exploration go to the project's repository as a pull request, and
  this project has none…"; the report disables "Create scenarios" with that hint, from
  `E2eRunScenarios.hasRepository`). A `scenarios` job keeps the address the exploration opened
  (`appUrl`). Where the commit has no suite, the runner refuses when the repository already has a file
  of the scaffold in its folder ("…name another folder for it in Project settings → Tests"), makes
  the suite as above, writes the tests into it, verifies them, and posts the report with
  `?suite=<folder>&scaffold=1`, which must be the folder its claim handed. The job keeps the folder
  and the accounts of the scaffold its last claim handed (`e2e_job.scaffold_folder`,
  `scaffold_accounts`), so settings changed while it runs, or before a failed pull request is opened
  again, change nothing of what it adds. The pull request then adds the suite's files before the tests, says
  so ("A new e2e suite"), and tells how to run it. Once merged, runners find it as the repository's
  suite (its config imports e2e), install it with `npm install` (it has no lockfile), and later
  scenarios go into it like into any suite. An exploration made before the project had a repository
  makes tests for the settings' ref.
- Out of scope: a suite for apps that are not web apps; another engine than `@e2e-dev/web`; the
  browser a project names in `CHROMIUM_EXECUTABLE` (the scaffold's config uses the downloaded one).

## Running a scenario

A scenario is composed in team-hub of the steps of the project's library (TEAM-84), on the
"Scenarios from steps" tab of the Tests page (`modules/e2e/src/library_scenarios.rs`, the screens
`modules/e2e/web/library-scenarios.tsx`; the tab is there before anything has run, like the
explorations and the library). It never goes to the repository: a runner runs it in team-hub's own
suite against the project's app, and its run is reported like any run.

- **Tables.** `e2e_library_scenario` (name, description, who made and last changed it) and
  `e2e_library_scenario_step` (`position` 1..n, rewritten whole on every save, the library step and,
  for the login step, the test `account`). Its `step_id` has no ON DELETE (the default NO ACTION):
  `library::delete_step` refuses a step a scenario uses, and unlike RESTRICT, NO ACTION is checked at
  the end of a statement, so deleting the project takes its scenarios and its library together. A
  run is `e2e_library_scenario_run` (job, scenario) and `e2e_library_run_step`, the copy of the steps
  when the run started (library step, version, title, account; `step_id` set to NULL when that step
  is deleted later, the title stays) with each one's result once the report arrives. All four go with
  the project, the job-keyed two with the job and, when the organization is deleted, with its jobs
  in batches; all four are in the organization's export. A library holds at most 500 scenarios; a
  name at most 200 characters and one line, a description at most 2000, at most 200 steps.
- **Routes.** Who sees the project reads; who edits it writes and runs; a scenario of a project the
  caller does not see is 404 "Scenario not found". `GET /projects/{key}/library/scenarios` lists the
  scenarios, newest first, each with its steps (the library step as it is now: kind, title,
  instruction, version) and its latest run, with the project's test accounts, secret names,
  `hasAppUrl` and `canEdit`. `POST /projects/{key}/library/scenarios` and `PUT
  /library/scenarios/{id}` take `{ name, description?, steps: [{ stepId, account? }] }`: a name and a
  description without the value of a project secret or a test account's password (read as a step's
  text is, `library::Secrets::values_in`; 400 "The name of a scenario cannot hold the value of the
  secret NAME…" or "…the password of the test account NAME…", naming never the value, TEAM-93: they
  are shown to everyone who sees the project, and the name goes into the test; `{{NAME}}` there is no
  secret typed in, which the composer says), every step
  of the project's library (400 "Step N is not in the library of this project"), the login step with
  one of the project's test accounts (400 otherwise) and no other step with one (400 "Step N takes
  no test account…"). `GET/DELETE /library/scenarios/{id}` reads and deletes one (its runs stay with
  their jobs). `GET /library/scenarios/{id}/code` answers `{ code, secretNames, problem }`: the test
  the scenario becomes now (`library_test`, from the latest version of each step), or in `problem`
  the text its run would be refused with; never a value. A change emits `e2e.library`.
- **A run.** `POST /library/scenarios/{id}/runs` `{ runner? }` answers 201 `{ jobId }`: it takes the
  latest version of each step (the login step's title names its account in place of `{konto}`),
  queues the job (`start_scenario_run`, refused as below with nothing left behind), and writes the
  copy of its steps, each waiting for its result. `runner` sends it to that runner by name
  (`library_test::PinnedRunner`): one the caller may send work to that announces `scenario-run` and
  `own-suite`; any other is refused (400 "That runner is from an older desktop app or runner: it
  cannot run a scenario composed in team-hub…"), since it would never be handed the job. Such a
  runner is listed with the work "scenario runs" (`GET /api/runners`), which the run dialog offers.
- **History.** `GET /library/scenarios/{id}/runs` lists the runs, newest first (at most 50): the job's
  state, error, who started it and on which runner, the run its report became and the result of the
  scenario's test in it (`runId`, `resultId`, for the links to the report and the player), and each
  step with its status, start, duration and error. The report is read when it is posted
  (`routes::post_run` → `library_scenarios::record_step_results`): the result of `tests/scenario.e2e.ts`
  that is no setup (team-hub's suite also reports the setup of each account it signs in as) gives each
  step its result (`step_results`); a report without it ran none of them. A step with no result in a
  job that has ended (cancelled, failed, no report) is `not-run`; while the job is under way it has
  none (`waiting`).
- **Not a suite's test.** The scenario's test does not count toward the folder new tests from an
  exploration go to (`scenarios::default_folder`) unless a run of the suite has it too.

- **The test** (`modules/e2e/src/library_test.rs`, `library_test`). One file,
  `tests/scenario.e2e.ts`, with one test named after the scenario that opens the app and runs each
  step, in the order of its position, as `test.step("<n>. <title>", …)`, `n` counting from 1. The
  hint about the file chooser an exploration's goal gets ("Exploring the app", TEAM-88) is not in
  the test: the config of the suite the claim hands the runner gives it to the acting agent as
  `agents.default.system` (`scaffold::for_scenario_run`), which only the act loop reads, never a
  judge, a step's label, the report or the trace page (e2e's `docs/agents.mdx`: "Keep instructions out
  of `agentContext`: it reaches the judges too", where TEAM-88 first put it; TEAM-29 moved it). The
  runner's own config keeps that entry and adds the organization's model to it, so no runner update
  is needed. It is not added after an instruction, as e2e reports an `agent.act` step under the
  instruction it was given and quotes it in the step's errors, so the result page would show the
  hint under every step. The tests made from an exploration's steps and findings do not get it. An agent step is
  `agent.act(<instruction>)`. A sign-in step is
  `const account = credentials.user("<account>"); await agent.act("<instruction>", { params: { username: account.username, password: account.password } })`,
  its instruction "Sign out if someone is signed in, then sign in with the given user name and
  password" unless the step says otherwise; a scenario may sign in several times, as different
  accounts. Every text is a string literal. Refused, with a message the scenarios page shows: no
  steps, an agent step without an instruction, a sign-in that names no account, one the project does
  not have, or one without a login or a password ("The test account NAME has no login…", "…has no
  password…"; an account from before TEAM-89 whose secret was gone).
- **Secrets.** A step names one of the project's secrets as `{{NAME}}`. In the test that is the text
  `the secret NAME` and the param `NAME: secrets.get("NAME")`, once per step: a handle e2e resolves
  only when it types into a field, so the model reads the name alone, and report.json, trace.md, the
  AI trace and the console show `<secret:NAME>` (`docs/reference/security.mdx` of the e2e package).
  The generator never sees a value, only what `SecretFacts` knows of each secret: whether it is at
  least 6 characters (code points; e2e's `MIN_SECRET_LENGTH`). Refused: a secret the project does not
  have, and a shorter one (e2e could not hide it and refuses the config). A test account's login is
  no secret of the run (registering it would redact it inside the sign-in's own params), nor its
  password, which the suite declares as a credential. A secret an account named before TEAM-89 is a
  secret like any other. Not hidden: a secret typed into a plain input shows in screenshots (also the
  model's) and in the video, as a login does.
- **The job** (`kind: "scenario-run"`). `start_scenario_run` refuses a project without an app's
  address (409), an organization without a model key for its runners or with its month's budget
  spent (409: every step is an agent step), and whatever the generator refuses (400), and queues
  nothing then. Otherwise it queues a job with `repo` and `ref` `""`, the app's address, video and
  trace on, `own_suite`, and keeps with it, in `e2e_job_file`, the test and `secret-names.json`, the
  JSON list of the secrets its steps name (no value in either). The table goes with the job, the
  project and the organization, and into the organization's export. `POST /projects/{key}/jobs` with
  this kind is refused (400). A job goes only to a runner that names `"scenario-run"` and
  `"own-suite"`, with the organization's model as an exploration's (`"org-model"`); whatever it spent
  is charged to the monthly cap, and one that ends without a report once at `running` is charged as an
  exploration that did ("Exploring the app").
- **The claim** carries `scaffold`: team-hub's own suite for the project's accounts as they are then
  ("Without a suite in the repository"), with the scenario's test among its files and an
  `e2e.config.ts` that also registers exactly the secrets the steps name,
  `secrets: { "NAME": process.env.NAME, … }`, read from the variables the runner fills from the
  project's secrets. No other secret is registered, and the config of an exploration and of a
  `scenarios` job stays as it was. A job whose test is gone fails on its claim (409 "The test of this
  scenario's run is gone…"). A secret removed after the run was started leaves its variable unset, and
  e2e refuses the config (`INVALID_CONFIG: secret "NAME" must be a non-empty string…`), which the job's
  error then shows.
- **The runner** (`apps/desktop/core`) checks out nothing, makes the suite (its allow-list of the
  suite's files takes `tests/scenario.e2e.ts` and no other test), and with step `running` runs
  `npx --no -- e2e run tests/scenario.e2e.ts --config e2e.team-hub-scenario-run.config.ts --output .e2e --retries 0 --video=on --trace=on`,
  that config being the suite's with the organization's model ("Exploring the app"), the key only in
  that process's environment as `TEAM_HUB_MODEL_KEY` and registered as a secret. One attempt: the
  steps are reported as they went. It sends the report to `/projects/{key}/runs?job=<id>` with its
  artifacts, then finishes like a run job; a job that came without the suite or its test fails with
  "Update team-hub", one that left no report with e2e's line where it printed one.
- **The run** is listed with the project's runs (`E2eRun.scenarioRun`), but it is never the latest
  run of the suite, its test is none of the project's tests (no counts, history, catalog status or
  failing tests for agents) unless a run of the suite has it too, and then the suite's result is the
  test's. A key in the scenario's name links it to no issue, it cannot be linked by hand (400 "The
  test of a scenario run in team-hub is no test of the suite and verifies no issue"), and "Create bug"
  is not offered for it.
- **The result of each step** (`step_results`): in the last attempt of the test's result, the n-th
  entry of kind `step` with no `parent` (a `test.step`; calls inside one name it as their `parent`) is
  step n, with its status (`passed`, `failed`, `blocked`, `timed-out`, `cancelled`), start and
  duration; a step the attempt never reached (an attempt stops at the step that fails) is `not-run`.
  A step that did not pass takes its own error, else that of the first call inside it that failed
  with one, else the attempt's. The scenarios page keeps them per run ("History" above).

## Expected result

A scenario may expect a result (TEAM-89): one of the project's test files, which the file the app
offers for download in a run is compared with, by content. The scenario editor has "Plik oczekiwany"
(a select of the project's test files, none by default) and, once one is picked, "Krok, który pobiera
wynik" (one of the scenario's steps, "Ostatni krok" by default). The pure comparison is
`modules/e2e/src/compare.rs`, the check of a run `modules/e2e/src/result_check.rs`.

- **Tables.** `e2e_library_scenario.expected_file_id` (a test file of the project, `ON DELETE SET NULL`
  so that an organization's deletion can take its test files before its scenarios; a file a scenario
  expects is not deleted, 409 `test_file_in_use`) and `download_position` (from 1; NULL: the last
  step). `e2e_scenario_run_check` (`job_id` PK, `expected_file_id` `ON DELETE SET NULL`,
  `expected_name`, `expected_sha256`, `expected_stored`, `download_position`, `download_path`,
  `download_redaction`, `outcome`, `differences` as a JSON list of texts, `download_artifact_id`,
  `checked_at`, `compare_started_at`). Both go with the project, with the organization (the checks in
  batches before the jobs) and into its export (`expected_stored`, where the server keeps the bytes,
  and `compare_started_at` left out). A test file a check without an outcome names is not deleted
  either: 409 "A scenario's run that has not ended yet needs this test file…" while the run goes on,
  "A scenario run's result is still being compared with this test file: try again in a moment" once
  it has ended.
- **Saving.** `expectedFileId` and `downloadPosition` in the scenario's input. Refused: an expected file
  that is not one of the project's test files, and a step outside the steps ("The step that
  downloads the result is step N, but the scenario has M steps…"). Without an expected file a step
  sent is dropped. The scenario answers `expectedFileId`, `expectedFile` (its name) and
  `downloadPosition`. In the editor, moving steps keeps the step that downloads; removing it puts the
  last step back in its place and says so ("The step that downloaded the result was removed…").
- **The test.** Only the step that downloads changes: its agent action runs inside
  `browser.waitForDownload(() => agent.act(...), { timeout: 0 })` (`library_test_downloading`), and the test takes
  `browser` beside `app` and `agent`. e2e registers the file the app offers while the action runs as
  a `download` artifact of the attempt (the trigger is any async function, and the wait covers its
  whole time; the listener is on the page before the trigger runs). The wait's own budget is
  `actionTimeout` (30 s) unless the call names one, shorter than an `agent.act` may take
  (`config.timeout`, 120 s): `timeout: 0` lets it last until the test's deadline, as the action alone
  would. A step that ends without a download then waits for the rest of that deadline before it
  fails. This was tried on e2e 0.26.1 with
  `@e2e-dev/web` 0.17.2, the click made by the agent inside `agent.act`. The steps are numbered as
  before, so their results read the same. The expected file is never handed to the runner: the model
  does not see it.
- **The run.** Starting it notes the expected file as it is then (`result_check::snapshot`): its name,
  SHA-256 and stored name, and the step that downloads. When the report arrives
  (`library_scenarios::record_step_results`), the last artifact of kind `download` in the last attempt
  of the scenario's result is noted by its path (`download_path`) and its `redaction`. The runner
  uploads every artifact under the report's path, after the report and before it finishes the job,
  so the download is found as `e2e_artifact (run_id, path)`. `e2e_artifact.kind` comes from the
  extension and cannot say which files were downloads.
- **The comparison.** Once the job has ended (`jobs::end`). Without a report the outcome is `missing`
  at once ("The run ended without a report…"). With one, the files are compared on a thread of
  their own after the finish has committed (`compare_in_background`), and again by the module's
  background thread for any check of an ended job still without an outcome (after a restart, or a job
  ended for a runner gone quiet). A check is compared once: the comparison first notes when it starts
  (`compare_started_at`), and one already started is not started again. A check started and still
  without an outcome when the server starts was being compared when the server stopped, perhaps taken
  down by the files: it is `unreadable` ("The comparison of the files did not finish…",
  `abandon_unfinished`, before the module's thread starts), never compared again. A check is written
  once (`WHERE outcome IS NULL`) and emits `e2e.library`. Outcomes:
  - `missing`: no download in the report ("The app downloaded no file in the run"), a download that
    never reached team-hub, or a stored file that is gone;
  - `unreadable`: a file that is not what its first bytes say, past a limit (of the comparison, or of
    the child process below), a reader that fails (a panic in it is caught), or the expected file
    deleted before the comparison (it keeps its name in the check);
  - `matches` or `differs`, with what differs.
- **In a child process** (TEAM-92, `modules/e2e/src/compare_process.rs`). The server never reads the
  two files itself: it only checks that both are still there, then starts its own binary again as
  `team-hub compare-files` (a command for this alone, so the image needs no other program), with an
  empty environment. On Linux the binary is started from `/proc/self/exe` (`compare_process::own_binary`,
  TEAM-97): the very file the server runs, even when a deploy has replaced or removed the file at its
  path since the server started; elsewhere from `current_exe()`. The child is told both paths, the
  download's name, whether e2e masked it and the server's process id, as one JSON line on stdin, and
  answers the comparison as one JSON line on stdout; it runs before the server's log and threads are
  set up. Its limits (`compare_process::LIMITS`):
  - **memory: 2 GB of address space** (`RLIMIT_AS`, soft and hard, which the child sets on itself
    before it reads the files). An allocation past it fails and the child aborts: "The files could
    not be compared: reading them needed more than 2048 MB of memory". Some allocations may fail
    without an abort (`try_reserve`: lopdf then reads on with a stream cut short), so the binary's
    global allocator notes every one that fails (`WatchedAllocator`), and a child that saw one gives
    the same answer, whatever it compared. 2 GB leaves room for what the
    budgets above let a comparison legitimately hold at once (the two files, up to 100 MB and 25 MB;
    two 50-megapixel images decoded to RGBA, some 400 MB with their decoding; PDF and ZIP content
    within their 500 MB budgets) and stops a PDF whose object streams lopdf would decode to many
    gigabytes as it loads. Linux only: macOS does not enforce `RLIMIT_AS`, so there only the time is
    limited.
  - **time: 60 seconds**, then the server kills it: "The files could not be compared: comparing them
    took longer than 60 seconds".
  - **processor time: 70 seconds** (`RLIMIT_CPU`, soft; the hard limit 5 seconds later), which the
    child sets on itself with the memory limit (TEAM-97). The child compares on one thread, so while
    the server waits for it the 60 seconds above always come first; the processor limit stops a child
    nobody waits for any more (the server stopped mid-comparison) on every Unix. Stopped by it
    (`SIGXCPU`), a child reads "…took longer than 70 seconds". Core dumps are off (`RLIMIT_CORE` 0),
    so neither `SIGXCPU` nor an abort for memory writes one the size of the memory limit.
  - **it dies with the server** (Linux, TEAM-97): before it reads anything the child asks the kernel
    for `SIGKILL` when its parent exits (`PR_SET_PDEATHSIG`); then, from the request, it checks that
    its parent is still the server that started it, and stops if not (the server went before it
    asked). Not "is the parent process 1": in the container the server is process 1. The kernel
    sends the signal when the parent's *thread* that started the child exits, so the server starts and
    waits for each child on one thread (`compare_in`).
  - A child that cannot be started ("…the comparison could not be started"), that fails otherwise or
    answers what cannot be read ("The files could not be compared: reading one of them failed") makes
    the check `unreadable` too. At most 1 MB of its answer is read.
  Every comparison has a child of its own, and comparisons of runs that end at the same time run at
  the same time, **at most `TEAM_HUB_COMPARISONS` at once** (default 2; `Config::comparisons_at_once`,
  `result_check::gate`, TEAM-97). The memory limit is each child's, so the cap decides what they take
  together: 2 x 2 GB = 4 GB at most. Railway lets the team-hub service use 32 GB
  (`serviceInstanceLimits` of its production instance: `memoryBytes` 32000000000, 32 vCPU, 1000
  processes, read on 2026-12-10), and the server itself used at most 787 MB in the week before
  (`railway metrics --memory --since 7d`), so two comparisons at their limit take an eighth of it; 2
  also fits a self-hosted server of 8 GB. Raise it on a large machine, lower it to 1 on a small one: N
  x 2 GB plus the server's own memory must fit. A comparison takes its place before it notes that it
  started (`compare_started_at`), so one waiting for a place is not "stopped while it compared" after
  a restart. The comparison when a job ends waits for a place on its own thread (a job with nothing
  to compare takes none, `compare_job_through`). The module's
  background pass never waits: it starts as many waiting checks as there are free places, each on a
  thread of its own, and leaves the rest for its next pass 30 seconds later; before TEAM-97 it compared
  up to 20 checks one after another on the module's thread, up to 20 minutes during which stale jobs
  were not failed. Under `cargo test` the child is the test binary itself, restricted to one test that
  calls `compare_process::serve_in_test`.
- **By type** (told by the first bytes, never the name; files of two types differ by that alone,
  "file type: ZIP instead of PDF"; the same bytes always match):
  - PDF (lopdf): the number of pages ("pages: 2 instead of 3", the pages both have still compared),
    the text of each page, whitespace collapsed ("page N: the text differs (expected "…", got
    "…")", up to 80 characters of each from a little before the first difference), and the images
    and form XObjects each page's resources name (what it can draw with `Do`; pages that share
    resources share the set), by the SHA-256 of their decoded content (as stored when it does not
    decode here, a JPEG, or past 16 MB), whatever their names, forms opened up to 32 deep ("page N: the
    images or forms it draws differ"). lopdf reads text only from a page's own content, so a form's
    text counts through its digest. Not compared: what a page draws with its own operators besides
    text (lines, shapes, inline images). Metadata is ignored. One that does not open with an empty
    password is "the PDF is encrypted". At most 2000 pages; each stream, and the content of each
    page, decoded to at most 16 MB; and the pages of all the PDFs of one comparison decode to at most
    500 MB, a page's content and the `ToUnicode` CMaps of its fonts charged for each page (those
    many pages share too; a CMap that fails to decode charged what it may have decoded first,
    16 MB, once for the file: it is not decoded again, and lopdf reads the font by its `/Encoding`
    on every page, as it does after the failure); their images and forms, each decoded once, to at most another 500 MB; the pages of all
    the PDFs of one comparison name at most a million images and forms, counted for each page and
    form that names them; and the fonts they name have at most 20 million entries, each font and
    each entry of its `/Differences`, counted for each page that names it.
    Not bounded by these: as it loads, lopdf decodes a PDF's object streams and cross-reference
    streams, each to at most 16 MB, and their number is bounded only by the file's size, so a PDF
    built for it would use up memory while it loads; the child process's memory limit (above) stops
    it, and the server's own memory is not touched.
  - Image (PNG, JPEG, GIF, WebP; any two compared by pixels): the size ("size WxH instead of WxH"),
    then each pixel as RGBA: one differs when a channel is off by more than 8 ("N pixels differ
    (P%)"). At most 50 megapixels, checked from the header before decoding.
  - ZIP: missing and extra files by name, and each file both have compared by its own type ("file
    a/b.pdf: …"). At most 2000 files a ZIP, 3 levels of ZIP inside ZIP, and 500 MB unpacked in all
    for one comparison, each file read through `take()` so a ZIP bomb stops at the limit. In an Office
    document the part that holds its metadata, with the time it was saved, is left out: in an OOXML
    package (`[Content_Types].xml`: XLSX, DOCX) `docProps/core.xml` and `docProps/app.xml`, in an ODF
    one (`mimetype`: ODS, ODT) `meta.xml`. In any other ZIP those are files like the rest.
  - Anything else byte for byte ("the content differs (A bytes instead of B)"). For a `.txt`, `.csv`,
    `.json`, `.html` or `.htm` download that e2e scanned for secrets (`redaction: "complete"`) or
    that holds its `<secret:` mark, "e2e may have masked secrets in the downloaded text file" is added.
  - At most 20 differences, the last saying how many more. A downloaded file over 100 MB is not read.
- **History.** `GET /library/scenarios/{id}/runs` gives each run of a scenario with an expected result
  its `resultCheck`: `{ outcome, differences, expectedName, expectedFileId, downloadArtifactId,
  downloadPosition }` (`outcome` null until compared). The job's state stays as the runner left it;
  the history shows the scenario's verdict beside it: failed when a step did not pass or the outcome
  is anything but `matches`, "Sprawdzanie wyniku…" while it is compared, and the check with what
  differs (the server's texts, put into Polish by `web/src/i18n/server.pl.ts`) and links to the
  downloaded artifact and the expected file.

## On the schedule

The project's schedule (`docs/schedule.md`) runs three kinds of the e2e module (TEAM-26), in its
two daily slots or from a task's button; there is no other cadence. A job a task starts is the job a
person would start by hand, asked for by the person the task runs as (the journal says
"Schedule"), with the same checks, the same report, and the same cost: the organization's monthly
cap stops it as it stops a manual one (the task fails with the reason). The job remembers its task
(`e2e_job.task_id`), and when the job ends the task ends with it: well with a summary and a link,
or failed with the job's error (`The browser crashed`, a cancellation). A task that is switched off
is left out when its group runs.

- **`e2e.job`**, "Run the test suite": the branch, a filter, the recording and the runner. Ends with
  how many tests failed, linked to the job.
- **`e2e.explore`**, "Explore the app": the goal (required, at most 2000 characters), "Start signed
  in as" (one of the project's test accounts, or no sign-in), the model (one of the organization's
  provider's models by name while it has a key runners may have, or the provider's default),
  "Without knowledge from earlier runs" (a `boolean`, unticked: "What the next exploration starts
  with") and the runner, as the explore dialog offers them. When it runs, the account must still be one of the project's
  (it is renamed or removed in Project settings → Tests), else the task fails and says so. Ends
  with the findings of the report, `6 findings: 4 issues, 2 warnings` (with `, N more not kept` for
  a record trimmed past 2 MB; `The exploration found nothing to report` for none), the findings of
  this exploration as the explorations list counts them, linked to the report, the run's page
  (`/p/{key}/tests?run={id}`).
- **`e2e.scenario`**, "Run a scenario": a scenario picked from the project's list (the field is a
  `choice`; `GET /api/projects/{key}/task-kinds/e2e.scenario/fields/scenario/options` answers the
  project's scenarios by name, their ids as the values, to anyone who reads the project) and the
  runner. Only a scenario of the task's project runs: one of another project, or one deleted since,
  is not found and the task fails. The run is the scenario's as "Run the scenario" makes it (its history shows
  it, with the copy of its steps and the expected result's check), and ends with how many of its
  steps passed, `1 of 3 steps passed`, linked to the session of its test (else its run, else its job).
  A run whose steps failed is still a result: the task fails only when the job does.

## What the runner does with a job

1. Clone or fetch `repo`, check `ref` out into a directory of its own; report `commit`. Find
   the suite: the job's `suite`, or the one on the commit ("Finding the suites"); team-hub's own
   where an exploration or `scenarios` job finds none, or has no `repo` ("Without a suite in the
   repository"), and always for a scenario's run ("Running a scenario").
2. `installCommand` where the suite's dependencies go, then, in the suite's folder, the browser
   the suite's engine wants (`npx e2e-web install chromium`), with a browser cache that survives
   between jobs.
3. `npx e2e run <filter> --video=<video> --trace=<trace> <runArgs>` with the settings' `env`
   and `secrets` and nothing else of the runner's environment, as an unprivileged user,
   stopped after `timeoutMinutes`. Its output goes to the job's log as it comes.
4. Send `.e2e/report.json` (below the suite's folder), then every artifact the report names that is on disk and every
   `.e2e/results/*/trace.md` (see Artifacts), then `finish`. No report: `finish` with the
   reason.
