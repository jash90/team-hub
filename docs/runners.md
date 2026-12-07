# Runners: where the work is carried out

Two kinds of work need a repository on disk: **agent runs** (`docs/agent-runs.md`) and
**test jobs** (`docs/e2e-jobs.md`). The server never does either. A **runner** does: a
machine that has signed in with somebody's API token, holds the repositories, and asks the
server for work.

| Runner | What it is | `interactive` | Whose resources |
|---|---|---|---|
| The desktop app | Somebody's computer, with the person at it | `true` | That computer's CPU, memory and disk; the person's own model sign-in |
| The cloud runner (`docs/cloud-runner.md`) | A container, e.g. a service next to the server | `false` | The container's; the model key set on it |

A runner has one stable id (per installation) and uses it for both kinds of work. The web
interface and the desktop app show the same list and the same runs and jobs: both read the
server, and the server announces every change.

## Being there

| Work | How a runner says it is there |
|---|---|
| Agent runs | `POST /api/m/agents/runners/heartbeat` (as before) with `interactive`, `pinnedOnly` |
| Test jobs | Every `POST /api/m/e2e/jobs/claim` counts; it carries `runnerId`, `runnerName`, `interactive`, `version`, `pinnedOnly` |

`pinnedOnly: true` means "give me only what was sent to me by name". The desktop app takes
test jobs this way unless its owner turns on taking the team's queue: running a suite is
running a repository's code on that person's computer, so it happens when they asked for it.

A runner is **online** while it was heard from in the last two minutes.

## The list

`GET /api/runners` (any signed-in person): your own runners, and other people's while they
are online, of the organization you are signed in to. Modules contribute what they know
(`Module::runners`); the core merges by id.

**A runner works for one organization:** the one of the API token it signs in with. Each
heartbeat and claim records it again, so a runner moved to a token of another organization
becomes that organization's. It is listed, can be named in `onRunner`, and counts as able to
list a project's tests only in that organization; elsewhere, naming it in `onRunner` answers
like naming a runner that never connected. Its claims are offered work in that
organization's projects only. Runner ids are still the instance's: an id another person's
runner uses is refused (409) whichever organization it works for. A
company that wants a cloud runner gets one of its own (`apps/runner/README.md` → One runner
per organization).

```ts
type Runner = {
  id: string; name: string; userId: number;
  interactive: boolean;         // somebody's computer (true) or a service (false)
  shared: boolean;              // a service that works for everyone, with each person's own keys
  online: boolean; lastSeenAt: string; version: string | null;
  work: RunnerWork[];           // one entry per module that knows it
};
type RunnerWork = {
  module: string;               // "agents" | "e2e"
  what: string[];               // agents: the run kinds it takes; e2e: ["tests"], plus "test lists" for a runner that
                                // lists a branch's tests and finds its suites itself (claim `kinds` with "list" and "suites")
  projects: string[] | null;    // project keys it works for; null: any it may edit
  pinnedOnly: boolean;
  online: boolean; lastSeenAt: string;
  active: { title: string; href: string }[];   // what it is carrying out now, with a page to open
};
```

## Sending work to one runner

Both `POST /api/m/agents/issues/{key}/runs` and `POST /api/m/e2e/projects/{key}/jobs` take an
optional **`onRunner`**: a runner's id. The run or job then waits for that runner and is
offered to nobody else; without it, any runner that fits takes it, as before.

- The runner must be known to that module and take that work in that project, else 400.
- A person's computer (`interactive`) takes work by name only from its owner: 403 for
  anyone else. A service takes it from anyone who may start that work in the project.
- The runner being offline is not an error: the work waits, and the page says for whom.
- A run or job pinned to a runner stays pinned when the runner stops answering and it is
  queued again. To move it, cancel it and start another.

`AgentRun.onRunner` / `E2eJob.onRunner` hold the id (`null` when not pinned), and
`onRunnerName` the name it had when the work was sent.

This is how a person chooses whose resources are used: "this computer" in the desktop app
pins to the app's own id; "Cloud runner" pins to the service; "any" leaves it to the queue.

## Shared runners and people's own keys

A cloud runner is the team's, not one person's: it carries out work for anyone, and it has
no model key and no GitHub token of its own. Each person stores **their own** in team-hub,
and a shared runner works on a person's run or job with that person's keys.

**A person's keys** (Settings → My keys; `GET /api/me/keys`, `PUT` / `DELETE
/api/me/keys/{name}`). Modules say which keys exist (`Module::personal_keys`); today:

| Name | Used for |
|---|---|
| `anthropic_api_key` | The model, for that person's agent runs on a shared runner. Their runs are billed to them |
| `github_token` | Cloning, fetching and pushing for that person's runs and test jobs on a shared runner |

A key is encrypted at rest with the instance key. No route gives it back: a page sees
whether it is set and its last four characters. It leaves the server in one place only,
the answer to a shared runner that claims that person's work. Keys are set and removed in
a signed-in browser session, not with an API token.

**A shared runner** is one that says `shared: true` when it announces itself (heartbeat,
and the test-job claim) and is not `interactive`. The server accepts that only from an
instance administrator's token: whoever operates the instance operates its runners.
For such a runner:

- It is offered anyone's queued runs and jobs in the projects it works for, not only its
  owner's and the ones marked as shared, and it can be named in `onRunner` by anyone who
  may start that work.
- An agent run is offered to it only when its requester has an `anthropic_api_key`.
  Naming it in `onRunner` without one is refused (409) with where to set the key.
- The claim's answer carries `credentials: { anthropicApiKey?: string, githubToken?: string,
  githubTokenExpiresAt?: string, gitBase?: string }`. `gitBase` is where the work's
  repository is cloned from as `<gitBase>/owner/name.git`: the GitHub address the instance's
  app was made on, absent when no app was made. The runner gives the token to that address
  alone; without `gitBase` it uses its own `RUNNER_GIT_BASE`, as before servers said one.
  The model key is the requester's (for a scheduled task: of the person the task runs as). The GitHub token is, when the GitHub App of the project's
  organization reaches the work's repository and that repository is connected to the
  project, an installation token for that one repository with `contents: write`, which
  runs out at `githubTokenExpiresAt` (about an hour); otherwise the requester's own
  `github_token`, with no expiry. The runner uses them for that run or job only: the model
  key in that one helper process's environment, the token for that run's git commands. It
  writes neither to disk.
- `POST /api/m/agents/runs/{id}/git-token` gives the shared runner holding an unfinished run a
  new `{ githubToken, githubTokenExpiresAt? }` the same way; the runner asks when the one it
  holds runs out within ten minutes, before a fetch or a push. Any other caller is refused,
  and a runner that is not shared too (409): it uses keys of its own.
- A repository's clone is shared between people on the runner. Before each use the runner
  fetches with the requester's token, and the work fails with the reason when that token
  cannot read the repository, so a clone made with one person's token is never a way for
  another to read a repository they have no access to.

`Runner.shared` says so in the list, and the pages show it.

Not built: a runner identity of its own. A shared runner signs in with an administrator's
API token, so that token should be one made for it and for nothing else.

## What the desktop app does with this

The app's window shows the server's web interface (the tracker) beside the app's own panel
of threads, so the pages below are the same pages there. Inside the app the web interface
knows which runner the app is (`web/src/desktop.ts`): where a runner is picked, this
computer comes first and is called "this computer".

- **Runs started in the app are carried out by the app**, on the computer: an agent thread
  is created already claimed by the app's runner id (as before), and a test run is a job
  pinned to it. Nothing of that uses the server's or the cloud runner's CPU; the server
  only stores what comes back (events, the report, videos, screenshots).
- The app can also hand either to another runner: the same `onRunner`, picked from the
  list. It then follows the run or job like the web does.
- The app's bar has Tracker, Threads and Repositories. **Runners** and **Tests** are the
  web's own pages inside the Tracker tab, with this computer marked and offered first; *Run
  tests* there asks for a branch, has its tests listed by a runner, then runs the ones ticked
  (`docs/e2e-jobs.md` → "Listing a branch's tests").
- The work queue shows runs wherever they are carried out, each with its runner's name.
