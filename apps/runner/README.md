# The cloud runner

A runner without a person at it: a container that holds repositories and carries out, for
one team-hub instance, the two kinds of work that need code on disk.

- **Agent runs** ("Implement in code", "Review the pull request", a custom task): claimed
  like the desktop app claims them, carried out as a thread in a working tree and branch of
  its own. Nobody sits at this machine, so its pushes and pull requests are decided **on the
  web**: the run shows the commits and the diff, a person approves, and the runner pushes
  exactly the commit that was shown, or has the server open the pull request.
- **Test jobs**: a project's e2e suite is checked out and run with recording on, and the
  report, the videos, the screenshots and the trace pages go back to the project's Tests page.

It is the desktop app's core (`apps/desktop/core`) started headless (`hub-runner`), with the
agent helpers (`apps/desktop/sidecar`) beside it: Claude Code's, and Codex's with the Codex CLI.
It connects outwards only: to the team-hub server, to GitHub, to the model provider. What it is built to is in
[`docs/cloud-runner.md`](../../docs/cloud-runner.md), [`docs/agent-runs.md`](../../docs/agent-runs.md)
§ Headless runners, [`docs/e2e-jobs.md`](../../docs/e2e-jobs.md) and [`docs/runners.md`](../../docs/runners.md).

## Variables

Every variable, with what the image sets, is in one table:
[`docs/cloud-runner.md` → Configuration](../../docs/cloud-runner.md#configuration-environment).
The ones a deployment usually sets:

| Variable | Meaning |
|---|---|
| `TEAM_HUB_URL` | The server: its private address (`http://team-hub.railway.internal:8080`) or the public one |
| `TEAM_HUB_TOKEN` | What the runner signs in with. A shared one: a credential of its own (`thr_…`, team-hub → Runners). Somebody's own: their API token (`th_…`, team-hub → Settings → API tokens), made for the runner alone |
| `RUNNER_NAME` | Shown on runs, jobs and the Runners list; default `Cloud runner` |
| `RUNNER_ENGINES` | The agent engines it announces, comma-separated (`claude-code`, `codex`); default: every one it can run here (below) |
| `RUNNER_SHARED` | `1`: the team's runner (below); the default when no model key is set, and with a credential always. `0`: somebody's own, the only one that takes agent runs without the instance's administrator |
| `ANTHROPIC_API_KEY` | Only for a runner that is not shared (`RUNNER_SHARED=0`): its own model key |

A runner needs only `TEAM_HUB_URL`, `TEAM_HUB_TOKEN` and a volume at `/data`. It has no GitHub token of its
own: git access, and where the work's repository is cloned from, come from team-hub with
each run and job, through the instance's GitHub App (see below). `GITHUB_TOKEN` is not read
any more: one left in the environment is removed from it all the same, and the log says to
remove it.

With `TEAM_HUB_URL` or `TEAM_HUB_TOKEN` missing the runner stays up, says once a minute what
is missing and does nothing else; a credential beside `RUNNER_SHARED=0` is said the same way. A value it cannot use (a number that is not one, a kind it
does not carry out) is replaced by the default and named in the log.

## Engines

The image has Codex (the Codex CLI at the one version the Codex helper accepts) and, when you build it
yourself, Claude Code. The published one fetches Claude Code from the npm registry into the volume on its
first start, and announces it once it is there: [how, and what happens when it
cannot](../../docs/cloud-runner.md#claude-code-in-the-published-image).

A shared runner announces Claude Code, and Codex wherever the sandbox works: Codex
reads and writes only through it, so on a platform without user namespaces (Railway, at the time
of writing) the runner carries Codex and does not announce it. A runner of somebody's own has
only its Anthropic key and announces Claude Code alone. `RUNNER_ENGINES` narrows what it
announces and never widens it; a name it does not know is refused at start, and the log says so.
At start the log says `Engines announced: …` and why an engine is left out. Details, and how to
update the Codex CLI: [`docs/cloud-runner.md` → Engines](../../docs/cloud-runner.md#engines).

## Shared, or somebody's own

**Shared** (the default, with no model key in its environment): the runner is the team's.
It has no model key; each person stores their own in team-hub (Settings → My keys), and the
runner is handed the requester's with every run it claims, together with a GitHub App token
for that work's repository alone ([`docs/runners.md`](../../docs/runners.md) → Git access per
runner kind). It uses them for that work only: the model key in the environment of that one
helper process, the token for that work's git commands. It writes neither to disk; they are
dropped when the work is over.

- It signs in with **a credential of its own**, which an owner of the organization makes on the Runners
  page. With it the runner works in nobody's name, in every project of that organization. It takes
  test jobs, and agent runs once the **instance's administrator** lets the credential take them. When it
  is revoked the runner says so and stops what it is doing
  ([`docs/runners.md`](../../docs/runners.md) → A shared runner's own credential).
- An API token still works: the administrator's for both kinds of work, an owner's for test jobs alone
  (agent runs answer 403; the runner says so in its log and asks again with each heartbeat). To give such
  a runner a credential, update it first and switch it while it carries out nothing, as it becomes a new
  runner: [the steps](../../docs/runners.md#a-shared-runners-own-credential).
- Clones are shared between people. Before each use the runner fetches with the token that
  came with the work, and when that token cannot read the repository the work fails with the
  reason; an older clone is not used instead. The thread's working tree is made after one more
  fetch, so its branch is continued as origin has it; when only that one fails, the thread says
  so and goes on.
- A branch that has diverged from origin's (force-pushed, or started again) is not refused as
  on the desktop app, since nobody is at the runner to bring the two together: the local tip,
  and the uncommitted changes of a tree taken over, are kept under `refs/teamhub/backup/<branch>/`
  and the branch continues from origin's; the thread names the refs. Find them in the clone
  under `RUNNER_DATA_DIR/repos/<owner>/<name>` with `git for-each-ref refs/teamhub/backup/` and
  `git log <ref>`. An old push approved later is blocked, never forced
  ([`docs/cloud-runner.md`](../../docs/cloud-runner.md)).
- When the runner restarts, the keys it held are gone. A run it was working on fails with
  "the runner restarted and no longer holds your keys; start the run again".
- Two runners side by side are two services, each with a volume and a `RUNNER_NAME` of its
  own ("Cloud runner 1", "Cloud runner 2"). A runner's id is made once and kept on its volume; one
  with a credential has the id the server gave that credential, so each needs its own.

**Not shared** (`RUNNER_SHARED=0`, or `ANTHROPIC_API_KEY` set): the runner is its owner's,
takes their runs and those marked as shared, and uses `ANTHROPIC_API_KEY` from its
environment. For git, team-hub gives it the owner's own token, from their linked GitHub
account (Settings → Profile), with the owner's own work, and a GitHub App token for that
repository alone with anybody else's: the owner's token never goes to somebody else's
machine, and nobody else's to theirs. Without a linked account the owner's own work fails
with where to link it. After a restart it continues its threads in the same session and
asks team-hub for a new git token for each.

## On Railway, next to the server

1. In the project that runs team-hub: **New → GitHub Repo**, the same repository again. That
   is a second service; call it `runner`.
2. Service → Settings → Build: **Dockerfile path** `apps/runner/Dockerfile`. The root
   directory stays the repository's root: the build needs the whole workspace.
3. Service → **Volumes**: one volume mounted at `/data`. (The image declares none: Railway
   attaches volumes itself.) Without it every deploy clones again, downloads the browsers
   again, and forgets the threads it was working on.
4. Service → **Variables**: `TEAM_HUB_URL=http://${{team-hub.RAILWAY_PRIVATE_DOMAIN}}:8080`
   (the server's service name in place of `team-hub`; the port is the one the server listens
   on) and `TEAM_HUB_TOKEN` (for a shared runner a credential from the Runners page), plus `RUNNER_NAME` and
   whatever else from the table in `docs/cloud-runner.md`. `ANTHROPIC_API_KEY` only for a runner that is not shared;
   no `GITHUB_TOKEN`.
   Private networking keeps the traffic inside the project; the public address works too.
5. No domain and no port: the runner listens on nothing. One replica: two would share
   nothing and each be a runner of its own, which is fine, but each then needs its own volume.

An API token is a person's: a runner with one sees and may edit what that person may, so make one
for the runner and for nothing else. A credential is nobody's. For
GitHub nothing goes in the runner's environment: the instance's GitHub App has to reach the
repositories and they have to be connected to their projects (Settings → GitHub). Pull
requests are opened by the server, in the name of the person who requested the run when
their GitHub account is linked, and through the App otherwise and always for a runner with a credential.

## For one organization on somebody else's instance

A runner works for the organization of its token and for no other (`docs/runners.md` → The
list), and only the instance's administrator lets a shared one take agent runs. An
organization on an instance that somebody else administers therefore runs a container of its own,
not shared, with its own model key. For test jobs alone a shared one will do (step 4). Nothing of it is shared with another organization's. The
Runners page shows the same steps, with the server's address filled in.

1. **An API token** of an owner of the organization, made for the runner alone (Settings → API
   tokens). The runner works as that person, so an owner's reaches every project; anybody else's
   the projects they can edit.
2. **GitHub.** The token's person links their own GitHub account (Settings → Profile): their own
   runs and test jobs clone and push with it. Everybody else's use the instance's GitHub App: an
   owner has it installed on the organization's repositories (Settings → GitHub), and each
   repository is connected to its project.
3. **The image** is `ghcr.io/jash90/team-hub-runner`, for amd64 and arm64, published with every version of
   the server from 1.0.0 on and under the same number. Without a number it is the newest. For an instance
   that is behind, add the one at the bottom of its Settings: `ghcr.io/jash90/team-hub-runner:1.0.0`.
4. **The settings**, in a file `runner.env` that nobody else can read (`chmod 600 runner.env`).
   Docker takes each value as it is written: no quotes, and no comment after it.

   ```
   TEAM_HUB_URL=https://hub.example.com
   TEAM_HUB_TOKEN=th_…
   RUNNER_SHARED=0
   ANTHROPIC_API_KEY=sk-ant-…
   ```

   For test jobs alone, a shared runner works in nobody's name. An owner makes a credential for it on the
   Runners page, step 1 falls away and so does the linked account of step 2, and the file is:

   ```
   TEAM_HUB_URL=https://hub.example.com
   TEAM_HUB_TOKEN=thr_…
   ```

   The file keeps the token and the key out of the shell's history. Whoever may use Docker on
   that machine can still read them (`docker inspect`).
5. **Start it**, in the folder with that file:

   ```bash
   docker run -d --name team-hub-runner --restart unless-stopped --env-file runner.env -v team-hub-runner:/data ghcr.io/jash90/team-hub-runner
   ```

   `docker logs team-hub-runner` says when Claude Code is there. Until then it takes test jobs only.

It takes every test job of the organization that was not sent to another runner, except those on
somebody's own Claude or Codex sign-in; its person's agent runs; and other people's agent runs
that were sent to it by name or let anyone's runner take them. Every agent run there is Claude
Code with Anthropic on the key in the container, whoever asked for it. TeamHub never sees that
key and does not count what it costs, so set a limit at Anthropic. Without `ANTHROPIC_API_KEY`
such a runner takes test jobs only.

To update it: `docker pull ghcr.io/jash90/team-hub-runner`, `docker rm --force team-hub-runner`, and start
it as in step 5. The volume keeps its id, its clones, its threads and the Claude Code it fetched. A runner
started from an image you built keeps all of that too when you start this one on its volume.

### An image of your own

Built from the repository, the image has Claude Code in it and fetches nothing at its start (three minutes on
ten processor cores of an x86-64 machine):

```bash
docker build -f apps/runner/Dockerfile -t team-hub-runner https://github.com/jash90/team-hub.git
```

In a clone of the repository, from its root, `.` in place of the address does the same. Start it as in step 5,
with `team-hub-runner` at the end. Do not pass that image on: Claude Code is Anthropic's, and
its licence does not say that you may.

## Anywhere else

It is the same container: the [published image](#for-one-organization-on-somebody-elses-instance) or one of your
own, a volume at `/data`, the variables. The process ends within ten
seconds of `SIGTERM`; runs it was working on stay its own and continue when it is back (the
server gives them to another runner if it stays away for ten minutes).

### Without a container

```bash
(cd apps/desktop/sidecar && npm ci --omit=dev)
cargo build --release -p hub-desktop-core --bin hub-runner
TEAM_HUB_URL=http://localhost:8080 TEAM_HUB_TOKEN=thr_… \
RUNNER_DATA_DIR=$HOME/.team-hub-runner target/release/hub-runner        # shared; or with an API token (th_…) and a model key of its own:
# ANTHROPIC_API_KEY=sk-ant-… (then RUNNER_SHARED is 0 by itself)
```

Needs git and Node 22.18 or newer on the PATH. Not being root, it runs test jobs as itself
and says so. For Codex as well: the Codex CLI the helper pins
(`npm install --global @openai/codex@<version>`, with the version `ARG CODEX_CLI_VERSION` in
`apps/runner/Dockerfile` names, or `TEAM_HUB_CODEX_CLI` naming it) and a working
bubblewrap.

## Safety

- **An agent thread's file tools stay in its working tree.** Reading, searching and writing
  are refused outside it by the agent's own permission rules and again by the helper before
  each call: not `/proc`, not the runner's state, not another repository's clone or another
  thread's tree. A file named in an issue's text (`@/some/path`) is not attached either. No
  web tools, no sub-agents.
- **No shell unless it can be confined.** At start the runner tries bubblewrap, and for Claude Code
  the second namespace its own sandbox makes inside it ([what that takes](../../docs/cloud-runner.md#a-shell-for-claude-code)).
  Where that works (the platform lets the container make namespaces), a thread's shell has no network
  and writes only in its tree; where it does not (most hosted platforms, Railway among them
  at the time of writing), threads work without a shell: they read and edit files and commit
  through the runner, and cannot run the project's tests. `RUNNER_ALLOW_SHELL=1` gives them
  an unconfined shell instead. Such a shell runs as the runner's user with the network on:
  whatever the agent reads (an issue's text, a file in the repository) could talk it into
  sending the model key, or the code, somewhere. Turn it on only for repositories and people
  you trust.
- **The helper holds the model key and none of the runner's tokens.** Its environment is
  made from nothing: where programs are, proxy and certificate settings, a home of its own,
  and the model key of that run: `ANTHROPIC_API_KEY` (on a shared runner: the key of the person
  that run is for), or `CODEX_API_KEY` for a Codex run. The runner removes `TEAM_HUB_TOKEN`, `GITHUB_TOKEN` (not used, but removed should one be set) and
  `ANTHROPIC_API_KEY` from its own environment at start, also from what the kernel shows of
  it, and closes itself to inspection by its children.
- **The GitHub token that came with the work goes to git for one command at a time**, through that command's
  environment, and is offered only to the host it is for. It is in no git config, no remote
  address, and no file under `/data`.
- **A test job runs a repository's own code**, so it is kept apart: a folder of its own with
  a repository that holds one commit and no way back to the runner's clone; an environment
  of `PATH`, a home in that folder, the browsers' folder, `CI=1` and what the project's test
  settings list (variables and secrets); a process group that is ended as a whole; and the
  user `job`, who can read neither the runner's state nor its clones and cannot gain rights.
  One job runs at a time. What the suite prints goes to the job's log with the settings'
  secret values masked.
- **What needs a second look is not pushed.** A push that changes CI or build files, adds
  something that reads like a secret, a binary, a link or an executable is refused with the
  reason on the run, where the diff is: apply it by hand if it is wanted.

## What it does not do

- It does not open pull requests itself: the server does, with its GitHub App's installation token.
- No shell for agents on platforms without user namespaces, unless you switch it on (above).
- Jobs of the organization's different projects share the browsers' folder and the `job` user. A suite could
  leave something there for the next project's suite to run into: give projects that must not
  trust each other runners of their own (`RUNNER_PROJECTS`).
- It installs a suite's dependencies fresh for every job (`npm ci`); only browsers are kept.
- It runs `npx --no -- e2e run …`: the suite's own `e2e`, never one fetched from a registry.
  The report is read from `<directory>/.e2e/report.json`, or from the folder `--output` names
  in the project's run arguments; an `output` set only in the suite's config file is not seen.
- Checked without a container: the two build steps of the image (the release build with
  `--locked`, `npm ci --omit=dev` for the helper and a start of it), the runner as a process
  against a real team-hub server (a real suite with a real Chromium, as another user, its
  report and files arriving; a shared runner taken by the server), and everything else
  against stand-ins (`cargo test -p hub-desktop-core`). The image itself was built and started
  with TEAM-40 (the Codex CLI in it, and what it announces with and without a sandbox), and the
  Codex helper passes the security suite with the pinned CLI (`scripts/codex-security-suite.sh`).
  Not checked: a real model, real GitHub, Railway.
