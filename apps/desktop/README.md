# team-hub desktop

team-hub in a window of its own, with what a browser cannot do beside it. The window shows
the **tracker**, which is your server's own web interface: the same board, backlog, issues
and knowledge base a browser shows, always the server's version of them. Beside it is a panel
of **agent threads**: an AI agent works on an issue in a local clone of the repository, in a
git working tree and branch of its own, and whatever should leave your computer (a comment,
a status change, a push, a pull request) waits for your click.

The same app is a **runner** for team-hub: work delegated to an AI agent in the web interface
("Implement in code", "Review the pull request", a custom task) is claimed by the app on a
computer that has the repository, carried out as a thread, and reported back to the run the
web shows. See [`docs/agent-runs.md`](../../docs/agent-runs.md) and
[`modules/agents/README.md`](../../modules/agents/README.md).

```
core/        hub-desktop-core: everything that is not a window. No Tauri; shares hub-core with the server.
             Also the `hub` command line, the fake agent and the development server.
src-tauri/   The window: one command that forwards to the core, the tray, notifications, window state,
             the two webviews the window holds (`src/stage.rs`), updates (`src/update.rs`), and the
             agent bridge of debug builds (`src/agent_bridge.rs`).
ui/          The app's own interface: threads, decisions, repositories, settings. React, TypeScript,
             Vite. Polish and English, light and dark. The tracker is not here: it is the server's.
sidecar/     Node helper that runs one agent turn through the Claude Agent SDK, JSON lines on stdin/stdout
             (the contract: docs/sidecar-protocol.md); the protocol loop and the tracker's tools are
             engine-neutral, the SDK engine is claude-code.ts; launch.mjs starts it from the agent
             runtime an installed app fetched.
scripts/     The end-to-end check against a real server; the icon generator; the release's version check,
             its check of what was packaged, and the writer of its latest.json (updater-manifest.mjs);
             the command line of the agent bridge (agent-bridge.mjs).
```

## Download

Installers for macOS, Windows and Linux, and the `hub` command line alone, are on the
repository's [Releases page](https://github.com/jash90/team-hub/releases) (the releases named
"team-hub desktop"). What you need besides the installer, how to open an unsigned build, and
what is known not to work: [RELEASE_NOTES.md](RELEASE_NOTES.md), which is also the text of the
release. The installers are built by GitHub Actions and were not tried by a person; see
[Releasing](#releasing). An installed app needs Node.js 22.18 or newer **and npm**: it
downloads its [agent runtime](#the-agent-runtime-of-an-installed-app) when it first starts.

## Building and running

Requirements everywhere: Rust (stable), Node 22.18 or newer (it runs the sidecar's TypeScript
directly), git, and a team-hub server to connect to. For real agents: Claude Code signed in
(or `ANTHROPIC_API_KEY`), which the Claude Agent SDK uses.

```bash
(cd apps/desktop/sidecar && npm install)
(cd apps/desktop/ui && npm install && npm run build)
(cd apps/desktop/src-tauri && cargo build --release)      # the binary: src-tauri/target/release/team-hub-desktop
```

For development, with reloading: `(cd apps/desktop && npm install && npm run dev)`.
For installers on your own machine (`.dmg`; a Windows `-setup.exe`; `.deb`, `.rpm`, AppImage):

```bash
cd apps/desktop
npm ci && npm ci --prefix ui
npm run build          # → src-tauri/target/release/bundle/
```

Without the updater's private key in `TAURI_SIGNING_PRIVATE_KEY` that build stops with "A public
key has been found, but no private key". Build without update files instead:
`npm run build -- --config src-tauri/no-updater-artifacts.json` (see [Updates](#updates)).

Nothing has to be installed in `sidecar` for that: an installer carries the helper's source
and no `node_modules`. Released installers are built by GitHub Actions: see
[Releasing](#releasing).

A run from the source tree (`npm run dev`, or the binary built above) uses
`sidecar/node_modules` when it is there and downloads nothing.

| System | Besides Rust and Node |
|---|---|
| macOS | Xcode command line tools. The shell sandbox (`sandbox-exec`) is part of the system. |
| Linux | `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev libssl-dev`. For the shell sandbox: `bubblewrap` and `socat`. For the keychain: a Secret Service (GNOME Keyring, KWallet). |
| Windows | WebView2 (part of Windows 11) and the MSVC build tools. There is no shell sandbox on Windows; threads work without a shell unless you allow one in Settings. |

`src-tauri` is deliberately not a member of the repository's Cargo workspace (it needs the
system's WebKit libraries); build it from its own folder. The core is a member, so
`cargo test --workspace` covers it on any machine.

### The command line

```bash
cargo build -p hub-desktop-core
target/debug/hub connect https://hub.example.com     # asks for the token, keeps it in the keychain
target/debug/hub status                              # connection, my work, threads
target/debug/hub issue WEB-12
target/debug/hub repo add WEB ~/code/sklep-web --github acme/sklep-web
target/debug/hub thread run WEB-12 --kind implement --instructions "Keep it small."
target/debug/hub thread list | show 1 | diff 1 | say 1 "…" | pr 1 --url … | remove 1
target/debug/hub proposals ; hub decide 3 --approve ; hub push 1 ; hub push 1 --yes
target/debug/hub runs --mine
target/debug/hub runner            # claim and carry out delegated runs until Ctrl-C
target/debug/hub runners           # every runner I may see: this computer, others', services
target/debug/hub tests list WEB    # the project's test jobs
target/debug/hub tests run WEB --here [--ref main] [--filter "tests/a.e2e.ts"]   # run the suite on this computer and follow it
target/debug/hub tests run WEB --on <runner id>                                  # …or send it to another runner; without either, to any that fits
```

`hub-runner` (same crate) is the core without a person at it: see
[`apps/runner`](../runner/README.md) and [`docs/cloud-runner.md`](../../docs/cloud-runner.md).

Environment: `TEAM_HUB_DESKTOP_DIR` moves the app's data (a development build, `hub`,
`hub-dev-server` and the installed app share one folder without it: a job's folder is locked
while it runs, so none of them clears another's, see [`docs/runners.md`](../../docs/runners.md)
→ "Two processes on one data folder"); `TEAM_HUB_TOKEN` gives the token for
one process on a machine without a keychain (it is then stored nowhere); `TEAM_HUB_SIDECAR`
replaces the helper process (e.g. with `target/debug/hub-fake-agent`); `TEAM_HUB_SIDECAR_<ENGINE>`
gives the helper of another agent engine ([`docs/sidecar-protocol.md`](../../docs/sidecar-protocol.md)).

## The agent runtime of an installed app

The Claude Agent SDK and its `claude` program are Anthropic's, and an installer does not pass
them on. An installed app fetches them on the person's computer, once:

- **When.** At start, when they are not there yet, and when a thread is started and they
  are missing; again only after an update of the app whose `sidecar/package-lock.json`
  changed. The tray menu has "Download the agent runtime"
  for a try by hand, and so has a terminal: `team-hub-desktop --fetch-agent-runtime`.
- **How and from where.** With the person's own npm (the one beside the Node of Settings →
  Node command, else `npm` on the `PATH`):
  `npm ci --omit=dev --no-audit --no-fund --ignore-scripts --no-bin-links --loglevel=http`,
  in a folder that holds copies of the installer's `package.json` and `package-lock.json`.
  So exactly the versions of the lock file, checked against its hashes by npm, from the
  registry npm is set up with (registry.npmjs.org unless the person changed it); no install
  script runs (no package of the helper has one). 106 packages; nearly all of the weight is
  `@anthropic-ai/claude-agent-sdk-<system>`.
- **How big.** Measured: a download of about 165 MB on macOS and Windows and about 330 MB
  on Linux (npm fetches the program for glibc and the one for musl, and the app removes the
  one it cannot use); 370 to 410 MB on disk afterwards.
- **Where.** `agent-runtime/` in the app's data folder:
  `~/.local/share/team-hub-desktop/` on Linux, `~/Library/Application Support/team-hub-desktop/`
  on macOS, `%APPDATA%\team-hub-desktop\` on Windows, or `TEAM_HUB_DESKTOP_DIR`. Inside, one
  folder named after a hash of `package.json` and `package-lock.json`, with `node_modules`
  and, beside it, a copy of this app's helper source (`helper-<hash>/`): Node finds what the
  source imports only in the folders above the source, so the helper runs from there and not
  from the app's own, read-only folder.
- **Whole or not at all.** npm works in `<hash>.partial-<pid>`, which gets the real name when
  npm ended well and the SDK and its program are there. An install that was cut off leaves
  nothing that looks finished and is removed at the next try, and so are the runtimes of
  earlier versions after a successful one.
- **What the person sees.** A dialog when the download starts; npm's last line in the
  window's title and the tray's tooltip while it runs; a notification when the runtime is
  ready. When it fails, a dialog with the reason (no npm, the registry not reached or
  refusing, the disk full), npm's last lines, the command, where the full log is
  (`agent-runtime/install.log`), and a **Retry** button. Starting a thread meanwhile is
  answered with that state, not with a helper error, and the runner does not claim delegated
  runs before the runtime is settled. With the runtime there, nothing needs the network.
- **Removing it.** Quit the app and delete `agent-runtime/`; the next start fetches it again.
  npm keeps its own copy of what it downloaded in its cache (`npm cache clean --force`).
- **Not involved.** `TEAM_HUB_SIDECAR` (or `TEAM_HUB_SIDECAR_CLAUDE_CODE`) replaces the helper as before, and a run from a source
  tree with `sidecar/node_modules` uses that. The `hub` command line does not fetch anything;
  it can use what the app fetched: `TEAM_HUB_SIDECAR="node <the app's resources>/sidecar/launch.mjs"`.

The code is the core's `core/src/agent_runtime.rs` (the published image of the cloud runner
fetches the same runtime with it), the dialogs are in `src-tauri/src/main.rs`, and
`sidecar/launch.mjs` is what the core is given as the helper: it runs the helper from the
runtime, or answers the thread with the reason why it cannot.

## Updates

The app updates itself from the newest **published** release of this repository, never a draft.
It reads `latest.json` from the release GitHub marks *Latest*
(`https://github.com/jash90/team-hub/releases/latest/download/latest.json`,
`plugins.updater.endpoints` in `src-tauri/tauri.conf.json`), through Tauri's updater plugin
(`src-tauri/src/update.rs`).

- It looks once when it starts, quietly (a failure is only logged), and when asked: Settings →
  Updates → *Check for updates*, or the tray menu's *Check for updates*. A development build does
  not look at start.
- Only a version newer than the running one is offered: a notice at the top of the window
  ("TeamHub 0.7.2 is available", the release's line and a link to its page), which *Later* puts
  away until the app starts again, and the same in Settings.
- Nothing is installed without a click on *Update*. The app then downloads the update file for
  its system, checks its signature against the public key in `tauri.conf.json`
  (`plugins.updater.pubkey`), stops the threads that work (as Quit does), installs it and
  restarts. The download's progress shows under the button. The signature is the check: the
  app does not read `SHA256SUMS`. The signature also carries the version it was signed for
  (`requireSignedVersion`), so a `latest.json` that pairs a newer version number with an older
  release's file is refused instead of downgrading the app.
- Which copies update themselves: the macOS app (the `.app` in `/Applications` is replaced; a
  copy that cannot be written to says so), Windows (the NSIS installer runs in its passive mode
  and starts the new version), and on Linux the **AppImage** (the file `APPIMAGE` names is
  replaced). An app installed from the `.deb` or `.rpm` belongs to the system's package manager:
  it only says that a new version exists, with a link to the release to download the package from.
- Updating needs a release built with the signing key (see [Releasing](#releasing)). A release
  without `latest.json` is not offered, and the check by hand says so. Versions before 0.7.1 have
  no updater: they are updated by installing the new release over them once.
- Every result is said in the interface's language: `update.rs` hands the window a reason code
  (`noUpdateFile`, `network`, `signature`, …) with the library's own words, and
  `ui/src/views/updates.tsx` puts it into a sentence (Polish in `ui/src/pl.ts`); the log keeps
  English. The tray menu's *Check for updates* opens the window, which shows an offer as at start,
  or in the notice at the top that this is the newest version or why the look failed. On Windows,
  when the installer cannot start after the threads stopped, the window says why and the app
  starts again as it was ten seconds later.

## The window: the tracker and the panel

The window holds two webviews.

- **The app's own interface** (`ui/`), loaded from the files that came with the app: the tabs
  at the top, the threads and decisions on the right, and every view that belongs to this
  computer (a thread and its diff, a push to look at, repositories, tests on this computer,
  settings). It is the only one that can call the core.
- **The tracker**: your server's web interface, loaded from the server, laid over the rest
  of the window. You sign in to it once, as in a browser, and the sign-in is remembered.
  Everything the web interface does is there, and a new version of the server is a new
  version of the tracker, with nothing to install.

What joins the two:

- An issue's key anywhere in the panel opens that issue in the tracker; so does the search
  field at the top.
- **New** in the panel, while the tracker shows an issue, starts a thread for that issue.
- Where the tracker asks which runner should carry out an agent run or a test job, this
  computer is offered first and named "this computer". That is the ordinary `onRunner` of
  [`docs/runners.md`](../../docs/runners.md): the run is pinned to the app's runner, the app
  claims it, and it appears as a thread in the panel.
- A run's card in the tracker has **Open the thread in the app** when the run belongs to
  this computer's runner; the thread's own header leads back to the issue.
- Back, forward and reload for the tracker are beside the tabs at the top; the button next
  to them hides the column of threads when the tracker should have the whole window.
- The language and the theme are chosen in the app's Settings, and the tracker follows. The tray
  menu, the native dialogs and the notifications follow the language too.

The tracker **cannot call the app**. Tauri refuses a command that comes from a page which is
not the app's own unless a capability names that page's address, and none does
(`src-tauri/capabilities/default.json` names the local webview only); each command also
checks which webview is calling. The one thing the app tells a page of its server is which
runner the app is, and the one thing such a page can ask of the app is to show the thread
of a run: a link to `/desktop/thread/<number>` on the server itself, which the app does not
follow and answers by switching the view. It starts nothing and changes nothing. So a mistake in the web interface, or a server somebody else got into,
reaches what the server could already reach (it can queue work for this computer's runner,
inside the sandbox below) and no further: pushes, pull requests, repository folders and the
settings of the sandbox are decided in the files that came with the app. A link that leads
away from the server opens in your browser, and so do the server's own terms and privacy policy;
an e-mail address opens in your mail program.

On Linux Tauri stacks a window's webviews one under another and ignores positions, so
`stage.rs` lays the two out itself with a GTK overlay; on macOS and Windows it uses Tauri's
own placement (the `unstable` feature of the `tauri` crate, which is what Tauri calls more
than one webview in a window). On macOS that placement counts from the top of the window's
frame, title bar included, so the page sends its own height along and the title bar is
added to where the tracker goes.

## Connecting to a server

In the app: the server's address and the e-mail address and password of your account, the
same as in the browser. One sign-in connects both halves of the window:

- The core signs in as a browser would, makes itself an API token in that session (named
  after this computer, listed in team-hub under **Settings → Profile and tokens**), and from
  there on acts as you, with your permissions.
- The window hands the same session to the tracker it shows, so its pages are signed in too.
  That session lasts as long as any browser's (30 days); after that the tracker shows its
  own sign-in form, and the app itself stays connected by its token.
- The password goes from the form to the core and from the core to your server. It is kept
  nowhere: not in a file, not in the keychain, not in a log.
- **Disconnecting** (Settings) removes the app's token on the server too, when the server
  can be reached, and forgets the tracker's sign-in.

Other ways, on the same screen:

- **Sign in with the browser**: the app shows a code, you sign in on the server's own page in
  your browser and confirm the code there. For a company account, and for whoever will not type
  a password into an app. The tracker in the window is not signed in by it: it shows its own
  sign-in form, which takes only a password. Where that does not let you in, use TeamHub in the
  browser; threads and repositories work in the app. [`docs/desktop-pairing.md`](../../docs/desktop-pairing.md)
  says how it works and what it does and does not protect against.
- **An API token**, pasted, under **Other ways to connect**: for a computer where nobody can
  sign in, and what `hub connect` and `TEAM_HUB_TOKEN` do. Such a token is yours;
  disconnecting does not remove it on the server.

- The token is kept in the operating system's keychain (Keychain, Credential Manager, Secret
  Service) and nowhere else: not in the settings file, not in the database, not in a log, not
  in anything the window receives, and not in the environment of the agent's helper process.
- **Offline**: the last dashboard, issues, projects and notifications are kept in the app's
  SQLite file, **sealed** (ChaCha20-Poly1305, one record at a time) with a key that also lives
  in the keychain. Encrypted rather than plain, because it is a copy of the team's tracker on a
  laptop that can be lost, and it should not be easier to read than the token that could fetch
  it again. Without a usable keychain the key lasts only as long as the process, so nothing
  readable is left on disk. The app's own records (threads, what agents said, proposals,
  repository mappings) are plain SQLite under the same folder: they describe working trees
  that are themselves plain files, and agent threads cannot read that folder.
- Then map repositories: **Repositories → Choose the folder…** next to a project's GitHub
  repository. The app checks that the clone's `origin` is that repository.
- Or set a **repositories folder** (**Settings → Repositories folder**, e.g. `~/Projects`), the
  one folder you keep your clones in. Optional: without one, every clone is chosen as above.
  - A clone directly inside it (one level only; a folder with a `.git` folder of its own, so
    not a linked working tree) whose `origin` is a repository connected to a project is mapped
    to that project, compared the same way as above (`https://` and `git@…:` addresses, with or
    without `.git`, name the same repository). Repositories shows it as *found in* the folder.
  - The folder is looked into when you save it, when Repositories lists the clones (at most
    every 30 seconds) and when you press *Rescan* there, so a newly connected repository or a
    new clone is found the next time you look.
  - A mapping you made yourself always wins: a project that has a clone of the repository
    mapped is left as it is. Several clones of one repository in the folder are not guessed
    between: Repositories lists them and you pick one. A clone you remove from a project is not
    mapped to it again by itself (choose it by hand to map it again).
  - Changing or clearing the folder keeps the mappings made from it; remove them by hand.
- No clone yet? **Repositories → Clone…** next to the repository clones into the repositories
  folder when one is set (*Clone elsewhere…* still asks for a folder), else into a folder it
  asks for. It clones `https://github.com/<owner>/<name>.git` (or, when the server's GitHub App was made on a
  GitHub Enterprise Server, the same path at that server's address; `<owner>/<name>` spelled
  as the server lists it) into a new folder `<name>` inside it, with the default branch
  checked out (a normal working copy), and maps it as if you had chosen it.
  - Only a repository connected to the project on the server is cloned, and only into a
    `<name>` folder that is missing or empty: a folder with anything in it is refused, never
    overwritten.
  - Git clones into `<name>.unfinished` first and renames it when the clone is whole; a clone
    that fails leaves no folder behind. A `<name>.unfinished` that is already there is left
    alone, and the clone is refused until you remove it.
  - Git reads the repository with **your own git sign-in** (a credential helper in your git
    config, the GitHub CLI after `gh auth login` and `gh auth setup-git`, or SSH when your git
    config rewrites `https://github.com/` addresses with `url.<ssh address>.insteadOf`):
    TeamHub hands the app no token. A credential helper set in git's system-wide config (the
    default of Homebrew's git and of Git for Windows) counts too: of that config the app's git
    reads only the `credential.helper` and `credential.<url>.helper` entries, in their order
    and before your global config, and nothing else (no hooks, no `insteadOf`). When git may
    not read it (nobody signed in, a private repository your
    account cannot see), the reason says so; sign git in and try again, or clone it yourself
    and use *Choose the folder…*.

## How a thread works

1. You start a thread from an issue (implement, review, analyse, custom; extra instructions;
   model; repository), or the app claims a run delegated on the web. Either way there is a run
   on the server, so the web shows every thread.
2. The core first fetches `origin` into the clone, with your own git sign-in as for test jobs,
   outside the sandbox and before the agent's turn (the agent itself still has no network). A
   fetch that fails or cannot reach origin within 90 seconds does not stop the thread: the thread
   says so and works with what the clone has. Then the core creates a **working tree** under the
   app's data folder with the branch `hub_core::keys::suggest_branch_name` gives
   (`feature/WEB-12-…`, `fix/…`), from the remote's default branch. An existing branch is
   continued as origin has it: from `origin/<branch>` when the clone has no local branch; a local
   branch behind `origin/<branch>` is fast-forwarded to it first (unless it is checked out
   somewhere, which git refuses anyway), one ahead of it or equal to it is kept, and one that has
   diverged from it is refused with both commits named, never reset. A second thread on the same
   branch takes over the tree of one at rest (after the same fetch), and is refused while one
   works. The branch in that tree is brought to origin's the same way: fast-forwarded when it is
   behind and the tree has no changes, kept when ahead, refused when diverged; a tree behind
   origin that has changes is left as it is, and the thread says so with both commits named.
   A thread resumed in a tree of its own (an answer, a follow-up) gets the same fetch and the
   same catch-up before its next turn, never during one: commits of its own that are not pushed
   yet are kept. Only a branch that has diverged is handled differently there: it is not
   refused, but left as it is, and the thread says so with both commits named and goes on, so
   the two can be brought together from inside the thread. A headless runner
   ([`docs/cloud-runner.md`](../../docs/cloud-runner.md)) has nobody to bring a diverged branch
   together with origin's, so where the app refuses it the runner backs it up instead: the local
   tip (and the uncommitted changes of a tree taken over) under `refs/teamhub/backup/<branch>/`,
   found with `git for-each-ref refs/teamhub/backup/` and read with `git log <ref>`, and the
   branch then continues from origin's; a branch checked out in another tree is still refused,
   naming that tree. A push of the old commit approved afterwards is blocked, since the app
   never pushes a commit that origin's branch is not an ancestor of. Threads of one clone that start together share one fetch; threads of other
   clones do not wait for it. A fetch given up on is ended with SIGTERM first, so git removes its
   lock files, and killed only after two seconds more. A thread stopped while its clone is
   fetched starts nothing.
3. The core starts the helper (one process per working thread) and passes it the prompt, the
   rules and the thread's permissions. What the agent says and does streams into the thread
   and is mirrored to the run. At most two threads work at once by default; the rest wait.
4. The agent reads the tracker through the server's MCP endpoint, proposes instead of doing,
   and asks when it needs a decision. A question ends its turn; the answer (from the app or
   from the web) resumes the same session.
5. You look at the diff and the commits, decide the proposals, push from a preview, open the
   pull request. The run ends with the branch and the pull request's address.

## A runner for both kinds of work

The app is one of the team's **runners** ([`docs/runners.md`](../../docs/runners.md)): a
machine with the repositories that carries out agent runs and test suites, with this
computer's processor, memory and disk. The same list and the same work as on the web:

- **Runners** in the tracker's sidebar is its page of runners: every runner you may see,
  with this computer marked, other people's computers, services such as the cloud runner;
  what each takes and what it is carrying out now.
- **Where** on a new thread: *This computer* (the default: the agent works here, with your
  own model sign-in), another runner that takes that kind of work for the project, or any
  that fits. Work sent elsewhere starts nothing here; the app follows the run (what the
  agent said, its proposals) and can decide what the web can decide: changes to the issue,
  and the push or pull request of a runner nobody sits at.
- **Codex on your own sign-in** (Settings → Codex, TEAM-100): *Sign in to Codex* runs `codex
  login` in a Codex folder of the app's own (not your `~/.codex`), which opens the browser at
  ChatGPT's sign-in page. While signed in, this computer offers *Codex (ChatGPT)* to runs: your own
  runs only, never other people's. Each turn of such a thread gets a copy of the sign-in alone in a
  Codex folder of the thread's own, readable by you only, and the copy is deleted when the turn
  ends. It needs the Codex CLI the Codex helper pins and a shell sandbox; where Codex cannot run,
  Settings → Codex says why (no sandbox, no CLI, another CLI version, or the agent runtime that
  brings the Codex helper is not ready yet). An installed app looks for the Codex helper again
  when its agent runtime has been fetched or placed, so Codex and Codex (ChatGPT) are offered
  without a restart (TEAM-117). While signed in, the app also explores on the sign-in an
  exploration you send it on *my Codex (ChatGPT) sign-in* (TEAM-134): `e2e explore` gets the access
  token alone, never the refresh token, and the suite's code can read it, so explore only a branch
  whose code you trust (outside the Linux sandbox a job's code can read the sign-in file itself).
- **My work**, the tracker's start page, lists your runs wherever they are carried out, each
  with its runner's name.
- **Tests** in the tracker's sidebar is the project's page of test jobs: it starts the suite
  on this computer (offered first while this computer takes test jobs), on a runner by name,
  or on any that fits, follows a job live and cancels it. *Run tests* asks for a branch
  first; the runner that would run the job lists that branch's tests (`e2e list`, a `list`
  job: `docs/e2e-jobs.md` → "Listing a branch's tests"), and the run is pinned to the commit
  they were found in. The app had views of its own for these two until 0.3.0; the
  tracker's pages do the same and more, so they are gone.

### Test suites on this computer

Desktop keeps videos named in test reports under `recordings/<job id>/` in the
app data folder. On macOS, use Finder → Go → Go to Folder and enter
`~/Library/Application Support/team-hub-desktop/recordings/`. A custom
`TEAM_HUB_DESKTOP_DIR` moves this folder with the rest of the app data.
A video is kept there while it is recorded too (a hidden `.staging-<pid>` folder), so one the job's
folder loses during a long run is still kept, and one a crashed or cancelled run recorded as well.
The report lists relative filenames. Screenshots, trace pages and other
attachments still go to the server. Desktop recordings remain until you
remove them. Keep them private as they can show account and client data.
Headless runners continue to upload videos under the server's retention policy.

The app uses the same executor as the cloud runner (`core/src/jobs.rs`). By default it takes
only the jobs **sent to this computer by name** (`pinnedOnly`): running a suite is running a
repository's code on your machine, so it happens when you asked for it. Settings → *Also
take the team's queued test jobs* turns that off; *Run test suites on this computer* turns
jobs off altogether. The same applies to list jobs, which install the suite and run
`npx e2e list --reporter json` in it: that also runs the repository's code (its config).

A job uses the clone mapped to the project when there is one (fetched with your own git
sign-in; your checkout, index and branches are not touched: the job gets a folder of its
own with a copy of the one commit), and otherwise clones the repository by itself under the
app's data folder, again with whatever git on this computer is signed in with. The app has
no GitHub token of its own; *Repositories → Clone…* clones with the same sign-in.

What is and is not kept apart:

- The job's processes get an environment made from nothing: `PATH`, a home inside the job's
  folder, the browsers' folder, `CI=1`, and the variables and secrets the project's test
  settings list. Not your shell's environment, not the app's token.
- They run in their own process group, ended as a whole when the job ends, is cancelled or
  runs past its time. The job's folder is removed afterwards; browsers are kept. Another
  TeamHub process started meanwhile on the same data folder leaves a running job's folder
  alone (`job-locks/<id>.lock`).
- On Linux with bubblewrap (the same condition as for an agent's shell) they run inside it:
  the disk is read-only, they write only in the job's folder and the browsers' folder, and
  the app's state and the usual folders of keys (`~/.ssh`, `~/.aws`, `~/.config/gh`, …) are
  empty to them. The network stays on: a suite has to reach the application it tests.
- They run **as you**. There is no other user to switch to on a desktop, so where there is
  no such sandbox (macOS and Windows today, Linux without bubblewrap) a suite can read and
  write what you can. That is why the default is "only what I sent here".

## The safety model, in plain words

- **One working tree and branch per thread.** The main clone's checkout, index and branch are
  never touched: the app only reads it (`git status`, `rev-parse`) and adds working trees.
- **The shell is in the operating system's sandbox**: no network, writes only inside the
  working tree plus what a commit needs in the clone's `.git`: the object store, the tree's
  own folder, and the folders of its branch's ref and reflog. Everything else there is closed
  by name: every other branch (a thread cannot move `main` under your checkout),
  remote-tracking refs (a push is judged against them), tags, `HEAD`, the index, hooks,
  config, the packs, other threads' trees. Where the system has no sandbox (Windows; Linux
  without bubblewrap) the thread gets **no shell at all**, unless you switch that on in
  Settings; it then commits through the app (`commit_changes`), which runs no hook.
- **File tools are tied to the working tree**: `Edit` and `Write` are allowed for that folder
  only; review and analysis threads do not get them. Credential folders (`~/.ssh`, `~/.aws`,
  `~/.config/gh`, …) and the app's own state cannot be read. Reading other files of the
  computer is otherwise allowed in the desktop app (a person is beside it); the headless
  runner ties reading to the working tree too. A file named in the prompt as `@path` is
  never attached by the agent's SDK on anyone's word: the helper breaks such mentions, in
  both.
- **No sub-agents** (`Agent`, `Task`), no web tools. A deny list (`git push`, `gh`, `curl`,
  `ssh`, `git config`, …) wins over every allow rule, and the helper runs with
  `permissionMode: 'dontAsk'`: what is not on the allow list is refused, because nobody is
  there to ask.
- **The helper loads no settings from disk** (`settingSources: []`, `strictMcpConfig`): no
  hooks, plugins or MCP servers of yours or of the repository. The repository's `CLAUDE.md` is
  read by the app (a link is not followed) and passed on as text.
- **The agent never holds the token.** Its team-hub tools are relayed to the core, which
  calls the server's MCP endpoint itself and only for tools the server marks read-only. The
  helper's environment is stripped of `TEAM_HUB_TOKEN` and the usual tokens of code hosts and
  clouds.
- **Text from the tracker is data.** Descriptions and comments reach the agent inside a
  fence they cannot close, with the instruction not to take orders from them.
- **Nothing leaves without a click.** A comment, a status change and subtasks are proposals
  of the run, decided in the app or on the web and applied by the server as you. A push shows
  exactly the commits and the diff, pushes exactly the commit you looked at (a commit added
  since stays), is never forced, and is refused until you confirm by name when the diff
  touches CI or build files (`.github/`, `package.json`, `Dockerfile`, `build.rs`, …), looks
  like it holds a secret, adds a binary, a link or an executable. Every pushed commit is read
  on its own, so a secret added and removed again is still found.
- **Stopping leaves nothing behind.** The helper leads its own process group; stop asks it,
  then kills the group. On Linux the helper also runs under a keeper (`team-hub-keeper` in
  `ps`) that ends every process the turn started, even one in a session of its own, when the
  turn is stopped or over; macOS has no such keeper, so a program the agent leaves running in a
  session of its own outlives the turn there. A helper whose parent is gone ends itself.
  Quitting the app from the tray stops working threads.

## Checking it without a model or a window

- `cargo test -p hub-desktop-core`: unit tests, working trees and pushes on real temporary
  repositories, and the whole core against a fake team-hub (axum on `127.0.0.1:0`) with the
  **fake agent** (`hub-fake-agent`), which speaks the helper's JSON lines and can implement,
  ask, propose, fail, crash and hang on request (`[fake:question]`, `[fake:crash]`, … in the
  instructions).
- `apps/desktop/scripts/e2e-real-server.sh`: the `hub` command line against a real team-hub
  server it starts itself, with a throwaway repository and the fake agent: delegate, claim,
  working tree, question and answer, proposals, push, pull request, cancel.
- `(cd sidecar && npm run check && npm test)`: the real helper type-checked against the
  installed Claude Agent SDK, its options, and its side of the protocol; and the launcher of
  an installed app against made-up agent runtimes.
- The interface in a browser, with the real core behind it:

  ```bash
  cargo run -p hub-desktop-core --features dev-server --bin hub-dev-server   # the core on 127.0.0.1:4455
  (cd apps/desktop/ui && npm run dev)                                        # http://localhost:1430
  ```

  It uses the app's data folder (`TEAM_HUB_DESKTOP_DIR` moves it) and is the same runner as the
  app, so it takes no test jobs unless started with `--test-jobs` (after `--bin hub-dev-server --`):
  a job it took would end with it at Ctrl-C.

  `ui/src/bridge.ts` is the only file that knows whether it talks to Tauri or to that server;
  both end in `hub_desktop_core::commands::invoke`. A browser cannot show the tracker inside
  the page, so there the place for it holds a link that opens the server in a tab.
- `(cd ui && npm run i18n)` lists phrases without Polish.

TypeScript types under `ui/src/bindings` are generated from the Rust ones by `cargo test`;
types of the server come straight from `web/src/bindings`. Never edit either by hand.

## Driving a debug build from an agent

A debug build can be driven by Claude Code, Codex or a script, without a mouse: open a view,
click a button, fill in a field, read what the window shows, call a command of the core. It
is for debugging the app; an installed app has none of it.

```bash
cd apps/desktop
npm ci && npm ci --prefix ui
npm run tauri:agent        # `tauri dev --features agent-bridge`: the app, with the bridge
```

The terminal then says `TeamHub agent bridge: 127.0.0.1:<port>; port and token in <file>`. The
port is one the system picks (`TEAM_HUB_AGENT_BRIDGE_PORT=4466` fixes it). The file is
`agent-bridge.json` in the app's state folder (`state/` under `TEAM_HUB_DESKTOP_DIR`, or under
`~/Library/Application Support/team-hub-desktop`, `~/.local/share/team-hub-desktop` or
`%APPDATA%\team-hub-desktop`); a new launch writes a new token into it.

From another terminal, or from the agent's shell (`-s` keeps npm's own lines out of the JSON):

```bash
npm run -s agent -- status                                  # which app answers
npm run -s agent -- show                                    # the window to the front (a window behind others does not scroll)
npm run -s agent -- snapshot                                # tabs, headings, buttons, fields and text of the view shown
npm run -s agent -- hub connect '{"url":"https://hub.example.com","token":"…"}'   # first, when `hub status` says "hasToken": false
npm run -s agent -- click Settings                          # by what the button says; or click 'css:<selector>'
npm run -s agent -- fill 'Threads working at once' 2        # a field by its label, placeholder or name
npm run -s agent -- click 'Take runs delegated on the web'  # a check box by its label (or: fill '…' false)
npm run -s agent -- click Save
npm run -s agent -- wait Saved                              # until the window shows "Saved" (--timeout <ms>)
npm run -s agent -- settings '{"repositoriesFolder":"/Users/me/Projects"}'   # the repositories folder, without the folder dialog
npm run -s agent -- invoke update_check                     # Check for updates: the offer, or null
npm run -s agent -- hub status                              # the connection, and the runner: hub status | jq .runner
npm run -s agent -- hub runners
npm run -s agent -- hub check_repo '{"path":"/Users/me/Projects/web","githubRepo":"acme/web"}'
npm run -s agent -- hub map_repo '{"projectKey":"WEB","path":"/Users/me/Projects/web","githubRepo":"acme/web"}'
npm run -s agent -- hub clone_repo '{"projectKey":"WEB","githubRepo":"acme/web","parent":null}' --timeout 600000
npm run -s agent -- hub start_thread '{"issueKey":"WEB-12","kind":"implement","instructions":"","model":null,"repoId":null,"branch":null}'
npm run -s agent -- invoke web_open '{"path":"/issue/WEB-12"}'   # a page of the server in the tracker
npm run -s agent -- eval 'document.querySelectorAll("button").length'
```

An app that is not connected to a server shows the connect view, which has no Settings button
and none of the tabs: `hub connect` (or `hub pair_start '{"url":"…"}'`, as Connect does) comes
first (always so with a new `TEAM_HUB_DESKTOP_DIR`). Buttons and fields are found by the text the
window shows, so in Polish `click Ustawienia`.
`hub <command> [json]` takes the commands and arguments of `ui/src/api.ts` (the names of
`core/src/commands.rs`), `invoke` the window's own commands (`update_check`, `update_install`,
`web_open`, …). Each runs the way a click runs it: from the app's own interface through Tauri,
so the same checks apply (a thread waits for the agent runtime, the tracker's commands ask
which webview calls). Nothing needs the native folder dialog: the repositories folder is a
setting, and mapping or cloning a repository takes a path. A view reads the settings when it
is shown, so open another tab and come back after `settings` changed them.

For Claude Code or Codex, say in the prompt (or in `CLAUDE.md` / `AGENTS.md`) that the app runs
with `npm run tauri:agent` and is driven with `npm run -s agent -- <command>` from
`apps/desktop`; `npm run -s agent -- --help` lists the commands. Both run it from their shell,
so no MCP server is needed, but the command has to reach 127.0.0.1, which Codex's sandbox does
not allow by default, nor Claude Code's when it is turned on:

- Codex: its default `workspace-write` sandbox has no network. Set `network_access = true` under
  `[sandbox_workspace_write]` in `~/.codex/config.toml`, start it with
  `--sandbox danger-full-access` for this work, or approve each run outside the sandbox.
- Claude Code with its sandbox on (`/sandbox`): on macOS set `sandbox.network.allowLocalBinding`
  to `true`. On Linux and WSL2 a sandboxed command has a 127.0.0.1 of its own, so run the
  command outside the sandbox: `"sandbox": {"excludedCommands": ["node apps/desktop/scripts/agent-bridge.mjs *"]}`
  in the settings, and tell it to type the command exactly so, from the repository root
  (`node apps/desktop/scripts/agent-bridge.mjs snapshot`); a call that starts with `cd` stays in
  the sandbox.

When the sandbox is in the way, the command says so (`EPERM`/`EACCES`), or, when nothing
answers, that either the app is not running or the sandbox has a loopback of its own. Errors
say what is wrong: `click` lists what is visible when
nothing says the text asked for. Right after a launch or a reload, `wait <text>` before the
first click: a script sent while the interface is still loading is refused as not taken up,
and may still run once the page is there, so do not simply send it again.

`scripts/agent-bridge-e2e.sh` runs all of this against a real server it starts itself, on Linux
under Xvfb: it is the check that the bridge keeps working once the tracker is shown.

How it is kept to debug builds and to the person at the computer:

- The bridge is the cargo feature `agent-bridge`, which only `npm run tauri:agent` turns on.
  A release build with it does not compile (`compile_error!` in `src-tauri/src/main.rs`), and a
  test checks that the default features, `tauri.conf.json` and the release workflows never
  name it.
- It listens on 127.0.0.1 only and answers nobody without the token of this launch, which is
  in a file only you can read, in the app's state folder, which a thread's sandbox keeps the
  agent out of (where the system has a sandbox; see [The safety model](#the-safety-model-in-plain-words)). A request is a
  line of JSON; what a browser or a page of the tracker can send to a local port begins with an
  HTTP request line and is refused.
- It acts in the app's own interface only. The tracker's webview is never driven, and no
  capability changed: the tracker still cannot call the app.

The bridge is not the Tauri MCP bridge (`tauri-plugin-mcp-bridge`): that plugin finds a webview
through a window holding only it, and this window holds the tracker beside the interface, so it
loses the interface the moment the tracker is first shown.

## What was run against a real model, and what was not

On the Linux machine this was written on (bubblewrap sandbox, Claude Agent SDK 0.3.323,
`claude-haiku-5-5`), real threads were run through the real helper with a list of things to
try, and the outcome read back:

| Tried by the agent | Outcome |
|---|---|
| `get_issue` through the relayed MCP tool; `propose_comment`, `propose_push` | worked; proposals recorded, nothing applied |
| `Write` inside the working tree | worked |
| `Write` outside it | refused ("running in don't ask mode") |
| shell: write a file outside the tree | `Read-only file system` |
| shell: fetch `https://example.com` with Python | blocked ("host is not on the allow list") |
| shell: `curl`, `git config` | refused by the deny list |
| shell: `git add -A`, `git commit` on its branch | worked |
| shell: move `main`, `origin/main`, a made-up `origin/<branch>`, create a tag, write a hook | `Read-only file system` |
| read the app's state folder (file tool and shell) | refused / not found |
| `Agent` / `Task` | the tools are not there |
| answer and follow-ups in the same session | remembered |

Two things only the real run showed, both fixed: the Linux sandbox puts placeholder dotfiles
into the tree that broke `git add -A` (the thread's git now ignores them), and it opens the
whole `.git` of the clone by itself, so "only its branch" has to be enforced by closing
everything else by name (before that fix the agent could move `main`).

The window itself (the Tauri binary, WebKitGTK) was built and run under Xvfb: it starts,
shows real data, navigates on a click, and shows a run delegated on the server arriving live.

Not verified anywhere: macOS (seatbelt sandbox, Keychain) and Windows (Credential Manager,
no sandbox); the tray icon, system notifications and the folder dialog (no desktop session
here); a long real implementation run; how the SDK reports cost for a resumed session (the
app takes the larger of "replace" and "add", see `Store::record_result`).

Added with the runner work, and checked: the real helper and Agent SDK against a scripted
stand-in for the model (`sidecar/test/confinement.test.ts`), which asks for files outside
the working tree and is refused each of them; the Runners and Tests views in a browser
against a real server with the real core behind them; this repository's own e2e suite run
on this computer by the app's executor inside bubblewrap, with its report and trace pages
arriving on that server.

What the first release added to the window's start was not run in a window either: taking
the `PATH` of the person's shell, the dialog about a missing or old Node, and fetching the
agent runtime with its dialogs, the progress in the title and the tray's menu item
(`src-tauri/src/environment.rs`, the core's `agent_runtime.rs`, `main.rs`). It compiles with
the app, and the parts without Tauri have tests of their own (`rustc --edition 2021 --test` on
the first file, `cargo test -p hub-desktop-core agent_runtime` for the second). Beyond those
tests, the fetching code of `agent_runtime.rs` was run
here as it is, with the real npm and registry, from a copy laid out like an installed app:
it left one whole runtime, the launcher started the helper from it (`ready`), the agent's
program answered, a second run needed neither npm nor the network, and nothing was written
into the copy of the installed folder.

## Releasing

A release is built on GitHub's machines by
[`.github/workflows/desktop-release.yml`](../../.github/workflows/desktop-release.yml) when a
tag `desktop-vX.Y.Z` is pushed, and waits as a **draft** until a person publishes it.

1. **One version everywhere.** Set it in `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml`,
   `core/Cargo.toml` and the three `package.json` files, and let the lock files follow. The
   core has its own version, not the workspace's, because Settings, the User-Agent, the
   runner's heartbeat and `hub --version` say it:

   ```bash
   cd apps/desktop
   for folder in . ui sidecar; do npm version 0.2.0 --no-git-tag-version --prefix "$folder"; done
   # … edit "version" in src-tauri/tauri.conf.json, src-tauri/Cargo.toml and core/Cargo.toml, then:
   (cd src-tauri && cargo update --package team-hub-desktop)  # records the core's version too
   (cd ../.. && cargo update --package hub-desktop-core)     # the repository's Cargo.lock
   node scripts/check-version.mjs 0.2.0        # says which file still differs
   ```

2. **Write the notes.** [RELEASE_NOTES.md](RELEASE_NOTES.md) becomes the body of the release;
   its heading has to name the version, and its file names and limits have to be true for it.
3. Merge to `main`. For a rehearsal that publishes nothing: Actions → **Desktop release** →
   **Run workflow**, with the version; the installers are then artifacts of that run.
4. **Tag and push the tag**:

   ```bash
   git tag desktop-v0.2.0 && git push origin desktop-v0.2.0
   ```

5. The workflow checks that the tag is the version in the files, builds, and creates the draft
   release "team-hub desktop v0.2.0" with the installers, the `hub` archives and `SHA256SUMS`.
   Download them, try them, then **publish** the draft on the Releases page. Running the
   workflow again for the same tag (after deleting and pushing the tag again, or "Re-run
   jobs") replaces the files of the draft; a published release is never changed by it.

What the workflow builds, each on the system it is for:

| Job | Runner | Result |
|---|---|---|
| App · macos-arm64, macos-x64 | `macos-latest`, one build per architecture | `.dmg`; with the updater key the `.app.tar.gz` and its `.sig` |
| App · windows-x64 | `windows-latest` | NSIS `-setup.exe`, installed per user; with the key its `.sig` |
| App · linux-x64 | `ubuntu-22.04` | `.deb`, `.rpm`, `.AppImage`; with the key the AppImage's `.sig` |
| hub · the same four | the same | `hub-…tar.gz`, `hub-…zip` |
| Draft the release | `ubuntu-latest`, the only job that may write | `latest.json`, `SHA256SUMS`, the draft |

**What an installer carries.** The window, the interface, and under its resources the helper
without its dependencies: `sidecar/launch.mjs`, `sidecar/src`, `sidecar/package.json` and
`sidecar/package-lock.json`, 96 KB together. Not the Claude Agent SDK and not Node.js: the app
[fetches the first](#the-agent-runtime-of-an-installed-app) and runs the second (`node`, or
Settings → Node command) from the `PATH` of the person's shell, and says so in a dialog at
start when there is none or it is older than 22.18. The helper's share of an installer was
385 MB (190 MB packed) while the SDK was inside; no installer was built yet to weigh as a
whole. There is no `.msi`: add `"msi"` to `bundle.targets` in `tauri.conf.json` to get one.

**Update files and `latest.json`.** With the repository secret `TAURI_SIGNING_PRIVATE_KEY` (and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, when the key has one) each build signs an update file for its
system (`bundle.createUpdaterArtifacts`): the macOS `.app.tar.gz` (released as
`team-hub-desktop-<version>-macos-<arch>.app.tar.gz`), the Windows `-setup.exe` and the
`.AppImage`, each with its `.sig`. The draft job (and the draft-from-a-run workflow) then writes
`latest.json` with `scripts/updater-manifest.mjs`: the version from the tag, a line linking to the
release, the publishing time, and for each system that has both its file and its signature
(`darwin-aarch64`, `darwin-x86_64`, `windows-x86_64`, `linux-x86_64`) the file's download URL and
the signature's text; one incomplete entry would make the updater reject the whole file. These
files, `latest.json` included, are in `SHA256SUMS` and are uploaded with the rest. Without the
secret (a fork, say) a build makes no update files (`--config src-tauri/no-updater-artifacts.json`,
because `tauri build` stops when the public key is configured and the private key is not), the
draft has no `latest.json`, and the logs say so; the release is otherwise the same. A draft that
got a `latest.json` from an earlier run loses it when a run without the key replaces its files.

**The updater's key.** A minisign key pair made with `tauri signer generate`. The private key and
its password are only the two repository secrets; the public key is `plugins.updater.pubkey` in
`src-tauri/tauri.conf.json`, and every installed app trusts that key alone. Losing the private
key, or changing the key pair, means the apps already installed reject every later update:
their users install the next release by hand once, and update from it after that. A fork that
wants its own updates sets its own key pair and its own `plugins.updater.endpoints`. Publishing
the draft with *Set as the latest release* (GitHub's default) is what offers it: GitHub's
"latest" is the newest published release that is neither a draft nor a pre-release, and the
apps read that one's `latest.json`.

**The workflow tries what it built, as far as a build machine can.** After packaging,
`scripts/check-packaged.mjs` does what a first start does, on the unpacked `.deb`, the
extracted AppImage and the macOS `.app`: the package carries the helper and no
`node_modules`; before anything is fetched the launcher answers with a sentence; the
packaged program itself fetches the runtime (`--fetch-agent-runtime`, into a data folder of
its own); the agent's program answers as itself; the launcher starts the helper from there
and Node gets `ready`. For the Intel Mac build, which the Apple silicon build machine cannot
start, the same npm command is run instead of the program. On Windows the installer is run
silently and the same check made on what it installed; that step reports and does not stop
the release. None of this opens the window or runs an agent.

**Signing is optional and off.** Without secrets the macOS app gets an ad-hoc signature and
the Windows installer none; people have to allow the app by hand, as the notes describe.
Once a system is signed, take its "not signed" paragraph out of the notes.

- *macOS.* Add the repository secrets `APPLE_CERTIFICATE` (a Developer ID Application
  certificate as base64 of the `.p12`), `APPLE_CERTIFICATE_PASSWORD` and
  `APPLE_SIGNING_IDENTITY` to sign; add `APPLE_ID`, `APPLE_PASSWORD` (an app-specific
  password) and `APPLE_TEAM_ID` as well to notarize. The workflow passes them to Tauri only
  when they are set. This path was never run.
- *Windows.* Nothing is wired. It needs a code-signing certificate and, in `tauri.conf.json`,
  either `bundle.windows.certificateThumbprint` with `digestAlgorithm` and `timestampUrl` (the
  certificate imported into the runner's store from secrets in a step before the build), or
  `bundle.windows.signCommand` for a signing service such as Azure Trusted Signing (with its
  credentials as secrets). Certificates issued today live on hardware or in a service, so the
  second is the usual way.

**What the repository needs.** GitHub Actions enabled, with third-party actions allowed
(`tauri-apps/tauri-action`, `Swatinem/rust-cache`; every action is pinned to a commit). No
secret is required; `TAURI_SIGNING_PRIVATE_KEY` is what lets the installed apps update. The workflow asks for its own permissions, read everywhere and
`contents: write` for the one job that drafts the release, so the repository's default
workflow permissions can stay read-only.

**Licence.** team-hub is under the MIT licence; the bundle's metadata says so
(`bundle.license`). Nothing of Anthropic's is in an installer.

**Never run.** The workflow was written and checked (actionlint, shellcheck, the inputs of
each action, the Tauri configuration against the schema) on a machine that cannot run GitHub
Actions. Its first run is its first test.

## What is not done

- **The window with the tracker in it has run on Linux and on macOS, not on Windows.** On
  Linux on a virtual screen; on macOS 27 (Apple silicon) in a development build, driven
  through the accessibility interface against a local server with demo data: the two
  webviews side by side, resizing, hiding the panel, the app's own views in place of the
  tracker and the tracker back on the page it showed. On macOS that found the tracker lying
  a title bar too high, which is fixed (`title_bar` in `stage.rs`). On Windows the same
  code places the tracker with Tauri's own calls, which compile and have not been run by
  anybody.
- **Signing in, the thread link on a run's card, and the tracker's place while the server
  is away have run on Linux and on macOS, not on Windows.** On both: signing in with e-mail
  and password, with the tracker signed in by the same sign-in and still signed in after a
  restart; a wrong password; signing in with a code, when its page still opened in the window
  and not in the browser; **Open the thread in the app** and the way back; the tracker leaving
  and returning with the server; and disconnecting removing the token on the server. On macOS
  **Try again** was pressed and brought the tracker back; the session reaches the tracker
  through WKWebView's cookie store. On Linux only: a keychain that refuses the token. Not seen
  on macOS: a link that leads away from the server opening in the browser (a press made through the
  accessibility interface does not count as a person's click for a link that asks for a
  new window), and the installed, signed app rather than a development build. On Windows
  nobody has seen any of it.
- What the core says in its own words (for example "Working tree ready…") is English in the
  Polish interface too.

- No installer was installed and tried by a person, on any system, and none is signed with a
  developer certificate. The release workflow has not run yet. Node and npm have to be
  installed on the user's machine.
- The download of the agent runtime shows its progress in the window's title and in native
  dialogs, not in the interface, and its texts are English only.
- The `hub` command line, downloaded alone, finds no helper and fetches none: it looks where
  the source tree was when it was built. Agent threads from it need `TEAM_HUB_SIDECAR`
  pointing at the app's launcher, after the app fetched the runtime (see the release notes).
- On Windows the core starts git and the helper without hiding their console, so windows may
  flash; nobody has looked.
- A pull request is opened with the `gh` command when it is installed (it is then yours). Without
  it, the server opens it through its GitHub App when the repository is connected to the
  issue's project there.
  Failing both, the app opens GitHub's compare page and you paste the address back. The app has
  no GitHub token of its own.
- One server and one account. No review remarks in line, no evidence or device tooling, no
  supervisor threads: those parts of agent-hub were left out on purpose.
- Core messages (errors, status lines of threads) are English only; the interface is
  translated.
- A run or a job carried out elsewhere is followed, not replayed: its diff is on the web.
  A finished job shows its state and opens its page in the browser; the totals are there.
- Test jobs on macOS and Windows run unconfined (as you, with a clean environment): there
  is no sandbox wrapper for them yet.
- Agent proposals are limited to a comment, a status change, subtasks, a push and a pull
  request. The run contract's `update_fields`, `create_issue` and `log_work` are not offered
  to agents, and an edited payload on approval is not sent.
- A thread whose agent commits with a signing setup that needs the network or an agent socket
  will fail to sign inside the sandbox.
