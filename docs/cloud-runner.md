# The cloud runner

A runner without a person at it: a container that holds repositories and carries out, for a
team-hub instance, the two kinds of work that need code on disk.

- **Agent runs** (`docs/agent-runs.md`): it claims runs like the desktop app does, works in a
  working tree and branch of its own, and proposes. Nobody sits at it, so what leaves the
  machine is decided on the web (below).
- **Test jobs** (`docs/e2e-jobs.md`): it checks a repository out, runs its e2e suite with
  recording on, and sends the report, the videos and the screenshots back. (The desktop app keeps
  the original videos on its computer and sends lighter copies: `docs/e2e-jobs.md`, TEAM-137 and
  TEAM-161.)

It is the desktop app's core (`apps/desktop/core`) run headless, packaged by
`apps/runner/Dockerfile` and published as `ghcr.io/jash90/team-hub-runner` with every version of the
server (`docs/server-releases.md`). It connects outwards only: to the team-hub server, to GitHub, to
the model provider, to the npm registry (a suite's install, once the AI SDK packages an
exploration with the organization's model needs, kept in `RUNNER_DATA_DIR/model-packages`, and once
Claude Code, for the published image: below), to where
Playwright downloads its browsers from, and to whatever a suite's own tests open.

## Configuration (environment)

Every variable the runner reads, in one table; "In the image" is what `apps/runner/Dockerfile`
sets. `apps/runner/README.md` points here.

| Variable | Meaning | In the image |
|---|---|---|
| `TEAM_HUB_URL` | The server, e.g. `http://team-hub.railway.internal:8080` or the public address. Required | |
| `TEAM_HUB_TOKEN` | What the runner signs in with. A shared one: a credential of its own, `thr_…`, which an owner of the organization makes on the Runners page and the instance's administrator lets take agent runs (`docs/runners.md` → A shared runner's own credential). With `RUNNER_SHARED=0`: anybody's API token, `th_…` (Settings → API tokens), made for the runner alone. A shared runner takes an API token too: the instance administrator's, or an organization owner's for test jobs alone. The runner works for the token's organization only (`apps/runner/README.md` → For one organization on somebody else's instance). Required | |
| `RUNNER_SHARED` | Not needed with a credential, which makes the runner shared. `1` (the default when `ANTHROPIC_API_KEY` is not set): the runner is the team's and works with each person's own model key (`docs/runners.md` → Shared runners). `0`: it is its owner's and uses the key below | |
| `ANTHROPIC_API_KEY` | Only for a runner that is not shared: the model key for agent runs; without it such a runner takes test jobs only | |
| `RUNNER_ENGINES` | The agent engines it announces, comma-separated: `claude-code`, `codex`. Default: every engine it can run here (Engines, below). It only narrows that list: a name it does not know is refused at start, with a line in the log saying so, and an engine it cannot run is not announced for being named | |
| `RUNNER_NAME` | Shown on runs and jobs; default `Cloud runner` | |
| `RUNNER_KINDS` | Agent run kinds it takes, comma-separated; default `implement,review,custom` | |
| `RUNNER_PROJECTS` | Project keys it works for, comma-separated; default: every project the token's person can edit, or with a credential every project of the organization | |
| `RUNNER_MAX_RUNNING` | Agent threads at once (1–16); default 2 | |
| `RUNNER_TEST_JOBS` | `0` to take no test jobs | |
| `RUNNER_ALLOW_SHELL` | `1` lets agent threads use a shell where no OS sandbox is available. Off by default: see Safety | |
| `RUNNER_DATA_DIR` | Clones, working trees, browsers, state; default `/data` (mount a volume) | `/data` |
| `GIT_AUTHOR_NAME`, `GIT_AUTHOR_EMAIL` | Whom every commit made here is by, author and committer, when it is not to be whoever asked for the run (`docs/runners.md` → Whose the commits are). Both or neither | |
| `RUNNER_JOB_USER` | The user test jobs run as when the runner is root; default `job`. Root without such a user runs no jobs | `job` |
| `TEAM_HUB_FFMPEG` | The ffmpeg that compresses recordings before they are sent (Recordings, below); default `ffmpeg` on the `PATH` | |
| `RUNNER_GIT_BASE` | Where `owner/name` is cloned from when the server says no address with the work; default `https://github.com` | |
| `TEAM_HUB_SIDECAR` | The default engine's (`claude-code`) helper: the program, then its arguments. The bundled Codex helper is looked for beside the `main.ts` it names (`codex-main.ts`) | `node /app/sidecar/src/main.ts` |
| `TEAM_HUB_SIDECAR_<ENGINE>` | The helper program of another agent engine, e.g. `TEAM_HUB_SIDECAR_CODEX`: the program, then its arguments. A run for an engine the runner has no helper for is refused with the reason. A helper named this way is used as it is: for Codex, the runner then skips its own checks of the CLI's version and of the sandbox. Only a shared runner announces Codex: one that is not shared (`RUNNER_SHARED=0`) announces Claude Code alone, whatever helpers it has (Engines, below; `docs/runners.md`). See `docs/sidecar-protocol.md` | |
| `TEAM_HUB_CODEX_CLI` | The Codex CLI the bundled Codex helper runs, when it is not `codex` on PATH. The helper needs the Codex CLI version it pins (below, Updating the Codex CLI): a runner whose CLI says another version, or none, does not offer Codex and says why | `codex` on PATH, the version `ARG CODEX_CLI_VERSION` names |
| `ANTHROPIC_BASE_URL` | Where Claude Code reaches Anthropic instead of its own address (a proxy); handed to the helper | |
| `OPENAI_BASE_URL` | Where the Codex helper reaches OpenAI instead of `https://api.openai.com/v1` (a proxy); handed to the helper like `ANTHROPIC_BASE_URL` | |
| `HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY` (and their lowercase forms), `SSL_CERT_FILE`, `SSL_CERT_DIR`, `NODE_EXTRA_CA_CERTS` | Proxy and certificate settings, handed to the helper as they are. The runner's own git goes by `SSL_CERT_FILE` and `SSL_CERT_DIR` too: a file there takes the place of the public authorities, so it holds those as well as your company's | |
| `GIT_SSL_CAINFO`, `GIT_SSL_CAPATH` | The certificates for the runner's git alone, when they are not to be those of `SSL_CERT_FILE` and `SSL_CERT_DIR` | those |
| `GITHUB_TOKEN` | Not read any more (below); one that is set is removed from the environment all the same, and the log says to remove it | |

A runner needs only `TEAM_HUB_URL`, `TEAM_HUB_TOKEN` and a volume. It has no GitHub token of
its own: git access, and where the work's repository is cloned from, come from the server
with each run and job, through the instance's GitHub App (`docs/runners.md` → Git access per
runner kind). `GITHUB_TOKEN` is not read any more; one left in the environment is removed
from it all the same, and the log says to remove it.

Missing `TEAM_HUB_URL` or `TEAM_HUB_TOKEN`: the runner says so once a minute and does nothing
else, so a half-configured service stays up and readable instead of crash-looping. A value
that cannot be used is replaced by its default and named in the log. A credential together with
`RUNNER_SHARED=0` starts nothing either: the runner says once a minute which of the two to change.
A credential the server refuses, or a server too old to know credentials, is said once, and the
runner asks again every half minute. A shared runner whose API
token is not the instance administrator's gets no agent runs (403): it says so and asks again
with each heartbeat. With an organization owner's token it goes on taking test jobs.

The runner's id is made once and kept in `RUNNER_DATA_DIR/state`, so a runner is the same
one after a restart on the same volume, and two runners with a volume each are two. With a
credential the server says the id, so two runners need a credential each.

## Engines

The runner has both agent engines (`docs/engines-and-providers.md`): Claude Code, through the
sidecar, and Codex, through the Codex helper with the Codex CLI at the version the helper pins.
An image you build carries both; the published one fetches Claude Code when it first starts (below).
What the runner announces with its heartbeat decides which runs it is offered:

- **Claude Code** wherever it is in the image or has been fetched, with Anthropic, Z.AI and
  OpenRouter on a shared runner.
- **Codex**, with OpenAI, on a shared runner, where shell commands can be confined: Codex reads
  and writes only through its sandbox (bubblewrap, tried at start). Where the platform gives a
  container no user namespaces (Railway, at the time of writing), the image carries Codex and
  does not announce it. Under plain Docker the runner, as root, gets a working bubblewrap with
  `--privileged`, not with the default profile (checked with TEAM-40). A runner of somebody's own has only its own Anthropic key, so it
  announces Claude Code alone.
- `RUNNER_ENGINES` narrows that list, e.g. `RUNNER_ENGINES=claude-code` for a runner that should
  take no Codex runs although it could, or `codex` for one that takes Codex runs only. It never
  widens it. A name the runner does not know is refused at start and named in the log; a runner
  left with no engine announces none and is offered no agent runs (it still takes test jobs).

At start the runner says what it announces (`Engines announced: claude-code, codex.`) and, for
an engine it leaves out, why: `Codex is not announced: there is no working sandbox here, …`,
`… the Codex CLI at … is version …`, `RUNNER_ENGINES names codex, but this runner is not shared …`,
`Claude Code is not announced: it is being fetched from the npm registry`.

### Claude Code in the published image

The licence of the Claude Agent SDK, which contains Claude Code, does not say that others may pass it on. So
`ghcr.io/jash90/team-hub-runner` has it in none of its layers (it is built with
`--build-arg CLAUDE_CODE=fetched`), and the runner fetches it from the npm registry when it first starts
(`apps/desktop/core/src/claude_code.rs`), under Anthropic's terms with whoever runs it. An image built without that
argument, Railway's among them, has it and fetches nothing.

- **What it fetches**: `npm ci --omit=dev --ignore-scripts` with the lock file in the image, so exactly the versions
  TeamHub was released with, each checked against its hash there, and no package's own script is run. It starts after
  the runner has taken its secrets out of its environment, so npm sees none. Proxy settings (`HTTPS_PROXY`,
  `NO_PROXY`) and npm's own as variables (`npm_config_…`) reach it.
- **Where it goes**: `RUNNER_DATA_DIR/agent-runtime`, on the volume and not in the container, because an upgrade
  or `docker compose up` makes a new container: with the volume kept, those starts need no network and fetch
  nothing. It takes about 1 GB while npm works and 400 MB afterwards. The folder gets its name, a hash of the lock
  file, only once all of it is there. An image with other versions fetches those and then removes the old ones.
- **Who can change it**: only the runner. The folder is closed to every other user, the one of the test jobs
  included. An agent's shell with `RUNNER_ALLOW_SHELL=1` and no sandbox runs as the runner and can change all of the
  volume, this too.
- **Meanwhile** the runner works: it takes test jobs, and Codex runs where it can, and announces Claude Code as soon
  as it is there, without a restart. Until then the server offers it no runs for Claude Code. A run of its own that
  it was working on before it was stopped waits for it.
- **When it cannot be fetched**, the log says why (`Claude Code is not announced: it could not be fetched: the npm
  registry could not be reached …`), with npm's last lines; all of them are in `agent-runtime/install.log`. The runner
  stays up and tries again every 15 minutes and at each start. Stopped halfway, it leaves within ten seconds, and
  the next start begins again.
- **When it is not needed**, with `RUNNER_ENGINES=codex` or on a runner that takes test jobs only, it is not fetched.

The image has the licences of what it does contain in `/app/licenses` (`apps/runner/licenses/README` says where each
one is).

### Updating the Codex CLI

The Codex helper accepts one Codex CLI version, the one its settings were checked against, and
refuses a turn on any other. The version is written in four places, and a test
(`the_runner_image_installs_the_pinned_codex_cli_beside_the_sidecar` and
`the_pinned_codex_version_is_the_helpers` in `apps/desktop/core/src/helpers.rs`) fails until
they agree:

1. `CODEX_VERSION` in `apps/desktop/sidecar/src/codex.ts`;
2. `CODEX_CLI_VERSION` in `apps/desktop/core/src/helpers.rs`;
3. `ARG CODEX_CLI_VERSION` in `apps/runner/Dockerfile`;
4. `apps/runner/licenses/README`, with `LICENSE` and `NOTICE` in `apps/runner/licenses/codex` copied from
   the tag it names: the npm package has neither, and the published image passes the CLI on.

Nothing else needs the new number: the sidecar's stand-in CLI (`test/fixtures/fake-codex.mjs`)
says `CODEX_VERSION`, the Rust tests make their other versions from `CODEX_CLI_VERSION`, and
the other docs point here. Only the notes of what was checked with a
version name it (the suite's last run below, `docs/engines-and-providers.md` § Engine: Codex
CLI, "As built", and `docs/sidecar-protocol.md` § Testing a helper): update them once the
suite has passed with the new one.

Then read the new version's release notes for changes to `codex exec`, its JSON events, its
configuration keys and its sandbox (`docs/engines-and-providers.md` § Engine: Codex CLI), and
run the security suite against it: `scripts/codex-security-suite.sh` on a Linux machine with
Docker. It builds the suite in a Debian 12 container with bubblewrap, installs the sidecar's
dependencies and the pinned CLI, and runs every Codex check with
`HELPER_SUITE_REQUIRE_EVERY_HELPER=1`, so that a check that cannot run fails instead of being
skipped. With Codex CLI 0.175.0 it passed all ten Codex checks, none skipped (TEAM-40). No CI
workflow runs it: no workflow has the CLI or a sandbox. No bot proposes the bump either: the
repository has no Dependabot or Renovate configuration.

## Recordings

Before sending a WebM recording, the runner makes a lighter copy of it with ffmpeg, which the image
carries, and sends the copy under the report's path for the original
(`apps/desktop/core/src/recording_compression.rs`): repeated frames are dropped (`mpdecimate`, at
least one kept a second) and the rest encoded as VP9 at constant quality (`-crf 30`), with a key frame
at least every two seconds so that the player seeks close. Measured on e2e's recordings: about a
tenth of the size at SSIM 0.992–0.996, text still readable. ffmpeg reads the recording from a file
the runner opened and checked (never a path the job's code could swap), told that it is Matroska, and
writes to a file of the runner's own in the temporary folder, removed once sent.

It never fails a test: when ffmpeg is missing, fails, runs past its time (a minute and three seconds
per megabyte, at most five minutes, below the ten the server waits before failing a quiet job), writes nothing or nothing smaller, the original goes and
the job's log says `[runner] <path> sent uncompressed: <reason>`; otherwise it says
`[runner] <path> compressed from X MB to Y MB`. The size limits (200 MB a file, 2 GB a run) hold for
what is sent, so a recording past them may still go once compressed. `TEAM_HUB_FFMPEG` names another
ffmpeg than the one on the `PATH`. The desktop app keeps its original recordings on its computer
and sends the same lighter copy of each, compressed harder when one is still too large
(`docs/e2e-jobs.md` → "Artifacts", TEAM-161).

## Repositories

A run or a job names its repository as `owner/name`. The runner keeps one clone per
repository under `RUNNER_DATA_DIR/repos/<owner>/<name>` (cloned on first use, fetched before
each use) and maps it to the project by itself. It clones `<address>/owner/name.git`, where the
address is the one that came with the work (`gitBase`), and without one `RUNNER_GIT_BASE`. The token is
the one that came with the claimed work: on a shared runner, and for anybody else's work on a
runner of somebody's own, a token the server makes for that one repository through the GitHub
App; for the owner's own work on their runner, the owner's own token from their linked GitHub
account. It is renewed before it runs out, passed to git for that one command, and is in no
git config, no remote address, no file and no child process's environment. Work that came
with no token fails with the reason before git is asked; when the fetch fails with the token
the work fails with the reason: an older clone is not used instead. A thread's working tree is
made after one more fetch with the same token, so its branch is continued as origin has it (a
local branch behind origin's is fast-forwarded); that second fetch only brings the clone up to
date, and when it fails the thread says so and goes on.

A local branch that has diverged from origin's (somebody force-pushed it, or started it again)
is not refused on a runner as it is on the desktop app, where a person brings the two together:
nobody is at a runner to do that. The runner keeps the local tip under
`refs/teamhub/backup/<branch>/<unix time>` (`-1`, `-2` … for a second one in the same second),
and when the thread takes over a tree at rest that has uncommitted changes, tracked or not,
those too, as a commit on top of that tip under `…/<unix time>-changes` (no `git stash`: its ref
is shared by every tree of the clone). Ignored files go into that commit only when origin's
commit would overwrite or remove them (it tracks a file at their path). Only then are the
tree's untracked files removed, under the ignore rules the tree had, so ignored files stay, and
the tree reset to origin's, which moves the branch; the thread says so, naming both commits and
the backup refs. A file the tree ignored and origin's rules do not then shows as untracked, so
a later commit of everything would take it in. Untracked files git cannot remove stay, and the
thread says that too. If a backup cannot be made, nothing is reset and the thread fails; a
failure after the backup names it.
A branch checked out in another tree of the clone is not reset; the thread fails naming that
tree, which has to be removed first. A backup is found in the runner's clone of the repository
with `git for-each-ref refs/teamhub/backup/` and read with `git log <ref>`. A push of the old
commit approved on the web after the reset is blocked: the app reads a push against origin's
branch and never pushes a commit that origin's is not an ancestor of, so it never force-pushes.

A runner keeps what came with a run in memory, for as long as the run has something left to
do here, and writes it nowhere. When the runner restarts it is gone. On a shared runner a run
it was working on then fails with "the runner restarted and no longer holds your keys", and
is started again by its requester: the requester's model key cannot be asked for again. A
runner of somebody's own continues its threads after a restart, in the same session, and
asks the server for a new git token for each run it still holds.

Commits carry the name of whoever asked for the run (`docs/runners.md` → Whose the commits are). To have a
runner sign them all with one name instead, a bot's say, give it `GIT_AUTHOR_NAME` and `GIT_AUTHOR_EMAIL`.

## What leaves the machine

The runner announces itself with `interactive: false`. Its `push` and `pull_request`
proposals are then decided on the web (`docs/agent-runs.md` → Headless runners): the person
sees the commits and the diff the runner uploaded, approves, and the runner pushes exactly
the commit that was shown, or opens the pull request through the server
(`POST /api/m/github/issues/{key}/pull-request`), and reports how it went.

- A push that the desktop app would ask a second confirmation for (CI or build files,
  something that reads like a secret, a binary, a link, an executable) is not pushed: the
  proposal fails with the reason, and the diff stays on the run.
- A pull request approved before its branch's push is decided waits for the push.
- Told to stop (`SIGTERM`), the runner ends its helpers and jobs and leaves within ten
  seconds without telling the server its runs are over: they stay its own. A job that was
  running is finished as failed, with the reason.

## Safety

- An agent thread's tools are confined to its working tree: no read or write outside it
  (`/proc`, the runner's state, other clones). No web tools, no sub-agents. The allow list
  scopes `Read`, `Edit` and `Write` to the tree, and the helper checks every path of a file
  tool itself before the tool runs (`apps/desktop/sidecar/src/confine.ts`); a file named in
  the prompt as `@path` is not attached.
- The helper's environment is made from nothing: `PATH`, proxy and certificate settings, a
  home of its own under the data folder, and the model key of that run. The runner takes
  its own secrets out of its environment at start (also out of `/proc/<pid>/environ`).
- No shell for agent threads unless the operating system's sandbox works in the container
  (bubblewrap, tried at start) or `RUNNER_ALLOW_SHELL=1`. For Claude Code its own sandbox has to start, which
  takes more: see "A shell for Claude Code" below. With a shell and no sandbox, anything the agent
  reads (an issue's text, a file in the repository) could talk it into sending the model
  key somewhere: turn it on only for repositories and people you trust.
- A test job runs a repository's own code. It runs as a separate unprivileged user, with an
  environment that holds only what the project's test settings list, in a directory of its
  own; it cannot read the runner's tokens or state. The directory holds a repository with
  the one commit and no way back to the runner's clone. A runner that is not root (a
  developer's machine) runs jobs as itself and says that they are kept apart by their
  environment only. The suite is run as `npx --no -- e2e run …`: its own `e2e`, never one
  fetched from a registry.

### A shell for Claude Code

Claude Code's sandbox makes a second user namespace inside bubblewrap's (it hides the shell's helpers from the
command and closes Unix sockets to it). Where the system refuses that one, bubblewrap works and every command of
the agent fails (`apply-seccomp: write /proc/self/setgroups … Permission denied`). So the runner, and the desktop app
on Linux, try both when they start (`policy::claude_code_sandbox_probe`, TEAM-228). Where the second is refused:

- Claude Code's threads have no shell. They read and edit files, commit through the runner (`commit_changes`) and
  cannot run the project's tests. With `RUNNER_ALLOW_SHELL=1` their shell is unconfined.
- Codex, which makes no second namespace, keeps its confined shell and is announced as before.
- The runner says so at start: `Claude Code's threads work without a shell and commit through the runner: …`.

What was tried with the real Claude Code (Agent SDK 0.3.323) in the runner's kind of image, each time with the
same result from the runner's probe:

| Container | Ubuntu 24.04 host | Ubuntu 24.04 host with the profile below | A host without AppArmor's rules (Docker Desktop) |
|---|---|---|---|
| Docker's defaults | no shell | no shell | no shell |
| `--privileged` | no shell | confined shell | confined shell |
| `--security-opt` `seccomp=unconfined`, `apparmor=unconfined` and `systempaths=unconfined` | no shell | confined shell | confined shell |

On Ubuntu 24.04 and later it is the host that refuses: AppArmor gives a program a user namespace without the
rights in it (`kernel.apparmor_restrict_unprivileged_userns`), and no option of the container changes that. The
table is the same for 26.04. So it takes two steps there (TEAM-235).

1. On the host, a profile that allows bubblewrap its namespaces, as the
   [Claude Code documentation](https://code.claude.com/docs/en/sandbox-troubleshooting#add-an-apparmor-profile-for-bubblewrap)
   has it:

   ```bash
   sudo tee /etc/apparmor.d/bwrap > /dev/null <<'EOF'
   abi <abi/4.0>,
   include <tunables/global>

   profile bwrap /usr/bin/bwrap flags=(unconfined) {
     userns,
     include if exists <local/bwrap>
   }
   EOF
   sudo apparmor_parser -r /etc/apparmor.d/bwrap
   ```

   Newer Ubuntu (tried: 26.04) comes with a stricter profile of the same name in
   `/etc/apparmor.d/bwrap-userns-restrict`, which refuses the second namespace and would take this one's place
   again at the next start of the host. If that file is there, switch it off as well:

   ```bash
   sudo ln -s /etc/apparmor.d/bwrap-userns-restrict /etc/apparmor.d/disable/
   ```

   The profile is loaded at every start of the host from then on. `sudo aa-status | grep bwrap` says whether it
   is loaded. To go back, remove `/etc/apparmor.d/bwrap` and that link, and restart the host.
2. The runner's container, made anew with the three options of the last row, which leave it fewer rights than
   `--privileged` does. In `compose.override.yml` beside `compose.yml`, which an upgrade leaves as it is:

   ```yaml
   services:
     runner:
       security_opt: [seccomp=unconfined, apparmor=unconfined, systempaths=unconfined]
   ```

   The runner is root there, and Codex's sandbox does not start with these options alone. For a runner that is to
   take Codex runs too, write `privileged: true` instead.

The runner tries the sandbox when it starts, and then no longer says that Claude Code works without a shell.

Both steps loosen something, so they are the choice of whoever keeps the host. With the profile every program on
it, and in its containers without AppArmor's own profile, may make namespaces by way of `/usr/bin/bwrap`, which is
what Ubuntu's rule is there to prevent. With the three options, and more so with `privileged`, Docker's own limits
no longer stand around the runner. What an agent runs is then held by the sandbox of its engine: in the trials
Claude Code's commands could write in the working tree, and reached neither the runner's state nor the network.
