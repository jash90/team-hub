# TeamHub desktop 0.8.0

The desktop app for [team-hub](https://github.com/jash90/team-hub). A TeamHub 0.7.1 or newer
finds this release when it starts (or from Settings → Updates and the tray), shows its notes
and installs it when you click *Update*. Coming from 0.6.0 or older, install it by hand once,
as described below.

New in 0.8.0:

- **Commits are yours alone.** Claude Code no longer adds a `Co-Authored-By` line of its own, and an agent cannot
  propose a push that would send nothing.
- **Answering an agent's question at once no longer fails its run.** The next turn starts when the last one's
  process is gone.
- **A run says when the model provider refuses.** With a wrong key, or over a rate limit, Claude Code asks again by
  itself for about three minutes. The reason is now there within seconds.
- **On Linux Claude Code can commit where its own sandbox does not start**, as on Ubuntu 24.04: the app tries it at
  start, and without it Claude Code works without a shell and commits through the app.
  [What gives it one](https://github.com/jash90/team-hub/blob/main/docs/cloud-runner.md#a-shell-for-claude-code).
- **The tray menu, the dialogs and the notifications speak the interface's language**, English or Polish.
- **The app notices a lost connection by itself**: after 45 seconds without a word from the server it connects
  again, so news of runs and issues no longer stop until a restart.

The app works with an older server as before.

## What 0.7.9 brought

- **A step that runs out of model calls on your Claude subscription says so.** When Claude, in an
  exploration or a test run on your Claude subscription, used every model call the step allows
  without finishing it, the step failed with `STEP_NO_CONCLUSION`, as if Claude had ended its turn by
  itself. It now fails with `STEP_BUDGET_EXHAUSTED`, and its summary says that Claude used all of the
  step's model calls. The Claude helper also keeps how such a step ended when Claude Code exits with
  an error right after it, instead of reporting the exit. Any team-hub server takes the new code.

## What 0.7.8 brought

- **Tests made from an exploration are verified on your Claude subscription too.** "Create
  scenarios" on an exploration's report offers *my Claude subscription* beside the organization's
  key, as "Explore the app" does, when the job goes to your own app while its Claude Code login is
  a Claude subscription. The tests then run with the same Claude helper as an exploration on it:
  nothing of the organization's key, budget or monthly cap is used, and every batch of the job stays
  on your subscription and on this computer. When the subscription reaches its usage limit during a
  batch, the batch's report is not sent, since the tests the limit cut short would otherwise be left
  out for good. The job goes back to the queue and the same batch is verified again once the limit
  resets. Reports, videos and traces work as before. The server needs a team-hub of 15 December 2026
  or later; an older app (0.7.7 or before) is not sent such tests.

## What 0.7.7 brought

- **Recordings go to the server too.** The app still keeps each video of the tests and
  explorations it runs in `recordings/<job id>/` on your computer, and now also sends a lighter
  copy of it to the run, so it can be watched on the server; the web says that the original is
  on your computer, and where. The copy is made with ffmpeg as on the team's runners. One that is
  still too large for the project is made again at half the size and at most 10 frames a second,
  and is left out, with a line in the job's log, only when even that is too large. Without ffmpeg
  the original goes when it fits. Settings → *Also send recordings to the server* turns it off
  (it is on by default).
- **Recordings kept before can be sent afterwards.** Settings → *Recordings* lists the jobs whose
  recordings are only on this computer, with *Send recordings to the server* beside each and
  *Send all of them*; from a terminal, `hub recordings list` and `hub recordings upload <job>` or
  `--all`. Only you can send them, only for jobs your app ran, and only once the job has ended;
  the job's log says who sent which recording and when. The server needs a team-hub of 14
  December 2026 or later. Recordings of explorations stay on the server as long as their run;
  those of ordinary test runs go after 30 days, as before.

## What 0.7.6 brought

- **One TeamHub no longer wipes another's job.** The app, `hub-dev-server`, `hub tests run` and
  `hub-runner` share one data folder, and each removed every job folder in it when it started,
  so starting one during an exploration in another deleted that job's results. Now a job
  folder is removed only when no other process is running that job; `hub-dev-server` takes
  test jobs only with `--test-jobs`, and `hub tests run` runs a job on this computer only with
  `--here`. An older copy still wipes the folders, so update every copy you run: the app, `hub`
  and `hub-runner`.
- **Videos are kept safe while they record.** While a job runs, the app keeps a second link to
  every video in its results folder, so a video deleted during a long exploration is still
  saved under `recordings/<job id>/`. When a video the report names is missing even so, the log
  says what the results folder held (up to 50 files, with their sizes). When no report came
  (a crash, a timeout, a cancel), the videos made so far are kept.
- **At the usage limit, an exploration waits instead of failing.** When an exploration on your
  Codex (ChatGPT) sign-in hits the plan's usage limit before its report is written, the app
  gives it back to the queue, and takes nothing more on that sign-in until the limit resets
  (when the limit gives no time: 1 hour, then 2, then 4). A report that came is sent first. A
  Codex thread that hits the limit pauses the sign-in the same way. Settings → Codex says
  "Usage limit reached: explorations and Codex threads resume at …", with *Resume now*. A
  server older than 14 December 2026 cannot take a job back, so there the exploration ends as
  before.
- **Explorations on your own Claude subscription.** While Claude Code on this computer is
  signed in with a Claude subscription, *Explore the app* sent to this app can run on that
  subscription instead of the organization's key (the explore dialog's *Model*: *my Claude
  subscription*, with a model such as `claude-sonnet-5-5`); it costs the organization nothing.
  The login never reaches the job: the app asks Claude through a helper of its own, which has
  no tools and serves only that job, on 127.0.0.1 with a token that is masked in the log and
  dies with the job. Settings says whether the subscription is available (and on which plan),
  not signed in, or limited until a time, with *Resume now*; at the limit the exploration goes
  back to the queue as a Codex one does. It is never offered on a runner nobody sits at, and
  the suite needs e2e 0.26 or newer and the server a team-hub of 14 December 2026 or later.
- **Upload limits come from the server.** A run's files are held to the per-file and per-run
  limits the instance's operator sets for the job's project (200 MB and 2 GB unless changed),
  and a large file gets more time to arrive. A server from before keeps the fixed 200 MB and
  2 GB.
- **The team's runners send lighter recordings.** A headless runner (`hub-runner`) compresses
  each `.webm` recording with ffmpeg before it uploads it; if that fails or saves nothing, it
  sends the original. The app keeps its recordings on your computer, uncompressed, as before.

## What 0.7.5 brought

- **Test recordings stay on your computer.** The app no longer uploads the videos of the
  tests and explorations it runs. It copies each one to `recordings/<job id>/<n>.<ext>` in its
  data folder (on a Mac `~/Library/Application Support/team-hub-desktop/`), readable only by
  you, and the report names that path; the web says "Recording saved locally" and where. A
  recording already there is never overwritten, and it stays until you remove it. Screenshots,
  traces and the rest still go to the server. The team's headless runners upload as before.
- **Reports with a cut emoji arrive.** A report in which JavaScript cut a string inside an
  emoji (half of a UTF-16 pair) was refused by the server; the app now puts U+FFFD in place of
  the lone half before sending it.
- **Nothing spins.** While content loads, the app shows a skeleton in its shape: the frame at
  start, Settings, Repositories, a run, a thread, a diff, the push and pull request previews and
  the server's page. Work under way with nothing to sketch (the Codex sign-in, pairing, a working
  thread, an update being installed) keeps its words beside a pulsing dot, which stops when the
  system asks for reduced motion. A clone in progress shows its repository's row as a skeleton.

## What 0.7.4 brought

- **Longer explorations.** *Explore the app* takes the number of steps (up to 100) and a time
  limit (up to 2 hours) in place of e2e's 8 steps and 10 minutes, so one exploration can go
  through a whole module. The app passes both to `e2e explore`, and the job's own limit grows
  with the exploration's. Older apps and runners are not handed such an exploration.
- **Explorations on your own Codex (ChatGPT) sign-in.** While the app is signed in to Codex
  (Settings → Codex), *Explore the app* sent to this app can run on that sign-in instead of
  the organization's key, with a model such as `gpt-6.3-astra`: it uses your ChatGPT plan, and
  costs the organization nothing. The exploration gets the sign-in's access token alone, never
  its refresh token, so it cannot spend the app's sign-in; the token is masked in the log and
  redacted from the report. The token reaches the code of the branch being explored, so explore
  only branches you trust this way.

## What 0.7.3 brought

- **A thread continues the issue's branch as it is on GitHub.** Before a thread makes a
  working tree, or takes over the tree of an earlier thread, the app fetches the clone from
  `origin` with your own git sign-in. A local branch that is behind origin's is fast-forwarded
  to it, and one that is ahead of it (commits not pushed yet) is kept. One that has diverged
  from origin's (someone rebased or force-pushed it while the clone had commits of its own) is
  never reset: the thread is refused with both commits named, so you can bring the two
  together and start it again. A thread you resume in its own tree catches the tree up between
  turns and keeps its own unpushed commits.
- **A slow network no longer holds threads up.** A fetch that fails or takes more than 90
  seconds is only reported, and the thread works with what the clone has; each thread starts
  on its own, so one thread's fetch does not keep the others waiting.

## What 0.7.2 brought

- **The updater speaks your language.** What Settings → Updates and the tray's *Check for
  updates* say (you have the newest version, there is no update file, the network failed, the
  signature does not match, an install failed) is shown in the interface's language.
- **For developers: a debug build can be driven by an agent.** A debug build started with
  `npm run tauri:agent` opens a local bridge (127.0.0.1 only, a new token at every start), and
  `npm run -s agent -- <command>` clicks, fills fields, reads the window, changes settings and
  calls the app's commands, so Claude Code, Codex or a script can debug the app without the
  mouse or native dialogs. It is compiled out of every release build; the installers do not
  contain it. See "Driving a debug build from an agent" in apps/desktop/README.md.

## What 0.7.1 brought (since 0.6.0)


The desktop app for [team-hub](https://github.com/jash90/team-hub). This release is about
**which agent does the work**. A thread or a run can now use Claude Code or Codex, and Claude
Code can work with an Anthropic, Z.AI or OpenRouter key. A runner tells the server which
engines it runs, and the server gives a run only to a runner that runs its engine. A computer
that should take Codex runs, or explorations with an OpenAI model, needs 0.7.1 or newer.

What is new in the app:

- **It updates itself.** From this release on, the app looks for the newest published release
  when it starts and from Settings → Updates or the tray's *Check for updates*. When there is a
  newer one it says so, with its notes, and installs it only when you click *Update*: it
  downloads the update, checks its signature against the key built into the app, installs it
  and restarts. The macOS app, the Windows installer and the Linux AppImage update themselves;
  an app installed from the `.deb` or `.rpm` only tells you a new version exists, with a link
  to the release. 0.7.1 itself is installed by hand, once.
- **A folder for your repositories.** Settings → *Repositories folder* (for example
  `~/Projects`): a project whose GitHub repository has a clone directly in that folder is
  mapped to it by itself, and *Clone…* puts new clones there. A mapping you made by hand always
  wins; with two clones of the same repository the app asks which one.
- **Codex with your own ChatGPT sign-in.** Settings → Codex → *Sign in to Codex* signs you in
  with your ChatGPT account, in a folder of the app's own, not your `~/.codex`. While you are
  signed in, this computer offers the engine *Codex (ChatGPT)* to your own runs, never to other
  people's. Each turn gets a copy of the sign-in in a Codex folder of the thread's own, and the
  copy is deleted when the turn ends. A sign-in Codex renews during a turn is kept. It needs
  the Codex CLI 0.175.0 (`npm install -g @openai/codex@0.175.0`) and a shell sandbox. Codex is
  offered as soon as the agent runtime is ready, also right after an update fetched a new one,
  and when it cannot run Settings → Codex says why (no CLI, another version, no sandbox, the
  runtime still downloading).
- **Codex with an OpenAI key.** A shared runner runs Codex with the OpenAI key of the person
  who started the run, from team-hub (Settings → My keys).
- **Claude Code with Z.AI or OpenRouter.** A shared runner runs Claude Code with the run's
  Z.AI or OpenRouter key and address, handed for that run alone. A key is sent only to an
  `https://` address, or to `http://` on this computer. The run reports the model the gateway
  really used.
- **The runner announces its engines**, and takes only the runs it can do. A shared runner is
  handed only the key of the run's provider.
- **A continued Codex thread stays Codex.** Saying more to a finished Codex thread creates its
  new run on the server for Codex, not Claude Code. When the server refuses that run, the
  thread says so.
- **Explorations** start with what earlier runs of the project found: its known paths and
  findings, given to the agent as instructions (the run can be started without them). With an
  OpenAI model, an exploration uses OpenAI's Responses API, the only one where OpenAI's newest
  models take tools.
- **A stopped or finished turn ends every process the agent started.** On Linux a small
  keeper process collects them, and it writes no core dump. On macOS the app ends the agent's
  process group, as before. The check before a push also reads compound shell commands.

New in the **tracker**, which the window loads from your server, once the server runs a
team-hub of 11 December 2026 or later:

- **Engine, provider and model** are picked when a run in code is started, from what the
  runners that would take it offer, with a personal and a project default.
- **Personal keys for every provider** (Anthropic, OpenAI, OpenRouter, Z.AI) in Settings → My
  keys.
- A Codex run with an OpenAI key shows its model and an estimated cost; a run page shows the
  engine of runs a runner took.
- The explore dialog has *Without knowledge from earlier runs*.

From 0.7.1 on, the app updates itself to 0.8.0. Otherwise install 0.8.0 over 0.6.0, 0.5.0 or 0.4.0 (0.7.0 was built but never published). Coming from 0.3.0 or older, the program installs
under its new name TeamHub, so on Windows the old one stays beside it: uninstall "team-hub"
from Settings → Apps. On macOS drag the old `team-hub.app` to the Trash. The `.deb` and `.rpm`
replace the old package.

**On macOS, coming from 0.5.0 or older:** those builds had an ad-hoc signature, and this one
is signed with a Developer ID, so macOS asks once for your login keychain password when TeamHub
first reads its token ("TeamHub wants to use your confidential information stored in
team-hub-desktop"): enter it and choose *Always Allow*. If Settings then says "Sign in to
continue", choose *Disconnect* and sign in again (with your password, or *Sign in in the
tracker* and a code).

Signing in with a password or a code needs team-hub on the server from 13 November 2026;
against an older server, connect with an API token.

**Read this first.** The app was written on Linux and run there. The engines were tried on
the server's cloud runners, which run the headless runner built from the same code: Claude
Code with Z.AI and with OpenRouter, and Codex with an OpenAI key, on 11 December 2026. On the
same day the notarized Apple silicon build of 0.7.0, this release's predecessor that was never
published, was installed over 0.5.0 on a Mac and used as a runner: it signed in to Codex with a
ChatGPT account, took a run sent to it from the web with Codex (ChatGPT), worked in its own
working tree and reported back. The Intel Mac, Windows and Linux installers were not installed
by a person, and the Windows build has never been run at all. The Windows installer is not
signed. Updating in place was tried on the Mac, from 0.7.1 to 0.7.2, on 11 December 2026.
Treat 0.8.0 as a preview and [report](https://github.com/jash90/team-hub/issues) what does not work.

## What it is

team-hub in a window of its own, with what a browser cannot do beside it.

- The window shows the **tracker**: your server's web interface, loaded from the server, the
  same board, backlog, issues and knowledge base a browser shows. You sign in to it once, as
  in a browser. Beside it is the app's panel of threads and decisions. An issue's key in the
  panel and the search field open the page in the tracker; **New**, while the tracker shows
  an issue, starts a thread for it; where the tracker asks for a runner, this computer is
  offered first. The tracker cannot call the app: pushes, pull requests, repository folders
  and the sandbox are decided only in the files that came with the app.
- The issues assigned to you become **agent threads**: an AI agent works on an issue in a
  local clone of the repository, in a git working tree and branch of its own.
- **Nothing leaves your computer without a click.** A comment, a status change, subtasks, a
  push and a pull request are proposals you approve; a push shows exactly the commits and the
  diff it would send.
- The app is also a **runner**: work delegated to an agent in the team-hub web interface
  ("Implement in code", "Review the pull request", a custom task) is claimed by the app on a
  computer that has the repository, and reported back to the run the web shows.
- It is a runner for **test jobs** too: a project's e2e suite started from team-hub, or
  from the app's Tests view, runs on this computer, with its processor and memory, and the
  report, recordings and screenshots go back to the project. By default the app runs only
  the suites you send to it by name; a setting opens it to the team's queue, another turns
  test jobs off.
- **Runners** lists every runner of the server (this computer, other people's computers
  that are connected, the cloud runners the team shares), and both an agent thread and a
  test run can be handed to another runner instead of this computer; the app then follows
  the work like the web does.
- The agent's shell runs in the operating system's sandbox (no network, writes only inside
  its working tree); where there is no sandbox the thread gets no shell unless you allow one.
- Your team-hub token lives in the system's keychain; the agent never holds it.

How it works and the safety model in full:
[apps/desktop/README.md](https://github.com/jash90/team-hub/blob/main/apps/desktop/README.md).

## What you need

| | |
|---|---|
| A team-hub server | The app is a client: it needs the address of a server and your account there (e-mail and password), or an API token (in team-hub: Settings → API tokens). |
| Node.js 22.18 or newer, with npm | Not included. Node runs the agent's helper, and npm (it comes with Node) fetches the agent runtime the first time the app starts; see below. The app says so at start when it does not find them. If Node comes from a version manager and is not found, put its full path in the app's Settings → Node command. |
| The network, once, and about 400 MB of disk | For that first download. |
| git | And a local clone of each repository agents should work in. |
| Claude Code signed in, or an Anthropic API key | The helper uses the Claude Agent SDK, with the sign-in of Claude Code on your computer or `ANTHROPIC_API_KEY` from the app's environment. |
| Optional, for Codex | The Codex CLI 0.175.0 exactly (`npm install -g @openai/codex@0.175.0`) and a shell sandbox. Sign in to it with ChatGPT in the app's Settings → Codex; a shared runner uses the OpenAI key of the person who started the run instead. |
| Optional | GitHub's `gh` to open pull requests as yourself. On Linux `bubblewrap` and `socat` for the shell sandbox, and a Secret Service (GNOME Keyring, KWallet) for the keychain. |

## The agent runtime is downloaded at the first start

The installers do not contain the Claude Agent SDK and its `claude` program, which are
Anthropic's (© Anthropic PBC; their use is subject to Anthropic's
[legal agreements](https://code.claude.com/docs/en/legal-and-compliance)). The app fetches
them on your computer the first time it starts, and again only when an update of the app
needs other versions:

- **What and from where:** the 106 npm packages the helper depends on, in exactly the
  versions of the lock file inside the installer, with your own npm
  (`npm ci --omit=dev --no-audit --no-fund --ignore-scripts --no-bin-links`), from the
  registry your npm is set up with (registry.npmjs.org unless you changed it). No install
  script is run.
- **How big:** a download of about 165 MB on macOS and Windows and about 330 MB on Linux;
  370 to 410 MB on disk.
- **Where it is kept:** in `agent-runtime` in the app's data folder:
  `~/.local/share/team-hub-desktop/` on Linux,
  `~/Library/Application Support/team-hub-desktop/` on macOS,
  `%APPDATA%\team-hub-desktop\` on Windows.
- **What you see:** a dialog when the download starts, its progress in the window's title,
  a notification when the runtime is ready. If it fails, a dialog says why (no npm, no
  network, the registry refusing) and has a Retry button; the tray menu has "Download the
  agent runtime". From a terminal `team-hub-desktop --fetch-agent-runtime` does the same and
  shows what npm prints (on macOS the program is
  `/Applications/TeamHub.app/Contents/MacOS/team-hub-desktop`; on Windows nothing is
  printed, and npm's output is in `agent-runtime\install.log`). Until the runtime is there,
  starting a thread tells you so, and the rest of the app works. Afterwards no network is
  needed for it.
- **Removing it:** quit the app and delete the `agent-runtime` folder. The next start
  downloads it again.

## Download and install

| System | File |
|---|---|
| macOS 13 or newer, Apple silicon | `team-hub-desktop-0.8.0-macos-arm64.dmg` |
| macOS 13 or newer, Intel | `team-hub-desktop-0.8.0-macos-x64.dmg` |
| Windows 10 and 11, 64-bit Intel/AMD | `team-hub-desktop-0.8.0-windows-x64-setup.exe` |
| Debian 12 or newer, Ubuntu 22.04 or newer | `team-hub-desktop-0.8.0-linux-x64.deb` |
| Fedora (other RPM systems are untried) | `team-hub-desktop-0.8.0-linux-x64.rpm` |
| Other Linux (glibc 2.35 or newer) | `team-hub-desktop-0.8.0-linux-x64.AppImage` |
| The `hub` command line alone | `hub-0.8.0-macos-arm64.tar.gz`, `hub-0.8.0-macos-x64.tar.gz`, `hub-0.8.0-linux-x64.tar.gz`, `hub-0.8.0-windows-x64.zip` |
| Checksums of all of the above | `SHA256SUMS` |

Check a download: `sha256sum --ignore-missing -c SHA256SUMS` (macOS:
`shasum -a 256 --ignore-missing -c SHA256SUMS`).

### macOS

Take the file for your Mac's processor (Apple menu → About This Mac), open the `.dmg` and
drag **TeamHub** to Applications.

The app is signed with an Apple Developer ID and notarized, so macOS opens it after the usual
"downloaded from the internet" question. The `hub` command line archives are not signed; see
below.

### Windows

Run the `-setup.exe`. It is not signed, so SmartScreen shows "Windows protected your PC":
choose **More info**, then **Run anyway**. It installs for your user, without administrator
rights, and installs Microsoft's WebView2 runtime if the computer does not have it (that
needs the internet).

### Linux

```bash
sudo apt install ./team-hub-desktop-0.8.0-linux-x64.deb      # Debian, Ubuntu
sudo dnf install ./team-hub-desktop-0.8.0-linux-x64.rpm      # Fedora
chmod +x team-hub-desktop-0.8.0-linux-x64.AppImage && ./team-hub-desktop-0.8.0-linux-x64.AppImage
```

The packages need WebKitGTK 4.1 (`libwebkit2gtk-4.1-0`), which the `.deb` and `.rpm` ask
for. Ubuntu's own `nodejs` package is older than 22.18; install Node from
[nodejs.org](https://nodejs.org) or NodeSource, which bring npm with them.

### The `hub` command line

One program, no installer: unpack it and put it on your `PATH` (on macOS, after
`xattr -d com.apple.quarantine hub`). `hub connect https://hub.example.com`, `hub status`,
`hub issue WEB-12`, `hub proposals`, `hub push 1` and the rest work as they are. To run agent
threads (`hub thread run`, `hub runner`) it needs the helper and the agent runtime. It does
not fetch the runtime itself: install the app, let it download the runtime once, and point
`TEAM_HUB_SIDECAR` at the app's launcher, which finds what the app fetched:
`TEAM_HUB_SIDECAR="node /usr/lib/team-hub/sidecar/launch.mjs"` on Linux or
`TEAM_HUB_SIDECAR="node /Applications/TeamHub.app/Contents/Resources/sidecar/launch.mjs"` on macOS.

## Licence

team-hub and this app are under the MIT licence. Nothing of Anthropic's is in the installers;
what the app downloads at its first start is described above.

## First steps

1. Start the app and enter the server's address, your e-mail and your password.
2. **Repositories → Choose the folder…** next to a project's GitHub repository, and pick your
   local clone.
3. Open an issue assigned to you in the tracker and choose **New** in the panel to start a
   thread, or leave the app running (closing the
   window keeps it in the tray) and delegate work to an agent on the web.

## Known limits

- **Run on Linux and, the window, on macOS; never on Windows.** Not verified anywhere: a
  long real implementation run; the tray icon, system notifications and the folder dialog on
  macOS and Windows; the seatbelt sandbox for an agent's shell on macOS; Windows as a whole
  (Credential Manager; there is no shell sandbox on Windows, so threads work without a shell
  unless you allow one in Settings; console windows may appear while the app runs git or an
  agent).
- **On macOS** the signed installer was run on Apple silicon (11 December 2026, the 0.7.0
  build): sign-in with a code, Settings, Codex sign-in and a Codex (ChatGPT) run taken as a
  runner. Not seen there: a link that leads away from the server opening in your browser. Test jobs on macOS and Windows run unconfined, as you, with a clean environment.
- The tracker's sign-in lasts 30 days and the app's token does not end: after a month the
  tracker shows its own sign-in page once.
- Every sign-in makes a new token called "Desktop · <computer's name>" on the server;
  reinstalling without **Disconnect** leaves the old one in Settings → API tokens.
- Signing in with a code has the weakness of every such flow: confirming a code somebody
  else sent you gives them a token. Confirm only a code your own app shows.
- The tracker needs the server: without it the panel and the threads keep working.
- **The installers are untested**, as said above, and the Windows installer and the `hub`
  archives are unsigned. The AppImage is the least certain of the three Linux packages.
- **Node.js and npm are not bundled.** The app looks for `node` and `npm` on the `PATH` of
  your shell; a Node it cannot find or that is older than 22.18 is reported when the app
  starts, and so is a download of the agent runtime that failed.
- **The download of the agent runtime** was tried on Linux only. Its progress is shown in
  the window's title and in system dialogs, in English, not in the interface.
- **An API key in the environment** reaches the app only when the app inherits that
  environment, for example when it is started from a terminal. Being signed in to Claude Code
  needs nothing of the kind.
- Windows on ARM and Linux on ARM have no build.
- **Updates** reach you from 0.7.1 on (install 0.7.1 itself by hand). An app installed from the
  `.deb` or `.rpm` is updated by installing the newer package.
- One server and one account. No review remarks in line.
- A pull request is opened with `gh` when it is installed (it is then yours). Without it the
  server opens it with its GitHub App's installation token when the repository is connected to
  the project there; failing both, the app opens GitHub's compare page and you paste the address back.
- Agent proposals are limited to a comment, a status change, subtasks, a push and a pull
  request.
- Messages of the core (errors, status lines of threads) are English only; the interface is in
  English and Polish.
- A thread whose agent commits with a signing setup that needs the network or an agent socket
  will fail to sign inside the sandbox.
