# team-hub

An issue tracker for software teams: the core of Jira, tied to the code and to the knowledge
base instead of bolted onto them. Use it at [teamhub.pl](https://www.teamhub.pl), or run the
same program on your own server.

- **The tracker**: projects, issue types, epics and subtasks, configurable workflows, scrum
  and kanban boards with drag and drop, a backlog with sprint planning, releases with
  release notes, comments with mentions, attachments, links, time tracking, watchers,
  notifications in the app and by e-mail, a query language
  (`project = WEB AND status = "In Review" AND pr = open`), saved filters, bulk changes, an
  activity feed, and live updates in every open browser.
- **The schedule**: recurring work of a project, run every morning, every afternoon or on
  demand (an agent that triages yesterday's new issues, say). It catches up after downtime
  instead of losing a run, and a failed attempt keeps the last good result on show. What
  can be scheduled comes from the modules; see [docs/schedule.md](docs/schedule.md).
- **Code** (module `github`): branches, commits and pull requests appear on the issue they
  mention; a branch starts the issue, a pull request puts it in review, the last merge
  finishes it; commit messages can comment, log time and move issues; a pull request can be
  read, commented on, reviewed and merged from team-hub; and *drift* shows where an issue's
  status and its code disagree ("Done, but a pull request is still open").
- **Code on GitLab** (module `gitlab`): branches, commits and merge requests of gitlab.com or of
  a GitLab of your own, on the issues they mention, with the same rules, commit commands and
  drift. The instance's administrator switches the module on in Settings → Modules
  ([how to connect it](docs/self-hosting.md#gitlab)); teamhub.pl does not offer it.
- **Knowledge** (modules `wiki`, `confluence`): a Markdown knowledge base with page trees,
  history and diff, pages and issues linked both ways, issues created from a page's task
  list, and Confluence spaces copied in once or kept in sync both ways.
- **Timeline** (module `timeline`): a project's epics as bars on a time axis, from start
  date to due date, with sprints and releases behind them; drag a bar to plan, and an epic
  nobody has dated shows the span its issues suggest.
- **Reports** (module `reports`): burndown, velocity, cumulative flow, cycle time, workload,
  all reconstructed from issue history.
- **Custom fields** (module `fields`): text, numbers, dates and lists of options that a
  project adds to its issues, set on an issue, in the form for a new one and in bulk
  changes, and searched like any other field.
- **Automation** (module `automation`): rules of a project that change an issue by themselves
  when it is created, moves, changes or gets a comment, each with a log of what it did.
- **Tests** (module `e2e`): runs of the [e2e](https://github.com/e2e-inc/e2e) testing
  framework arrive through a reporter, or are started from team-hub: a *test job* has a
  runner check the project's repository out, run its suite with recording on, and send
  everything back ([docs/e2e-jobs.md](docs/e2e-jobs.md)). A run opens as a session a person
  can watch: the recording with each step tied to its moment, the screenshots, the error,
  the trace. Each test is linked to the issues it verifies, so an issue shows whether what
  it describes actually works. An agent can also explore the app toward a goal and report what
  it finds; its steps and findings become issues, tests in a pull request, and scenarios run
  from team-hub.
- **Runners** ([docs/runners.md](docs/runners.md)): agent runs in code and test jobs need a
  repository on disk, and a runner has one: the desktop app on somebody's computer, using
  that computer, or the [cloud runner](docs/cloud-runner.md), a container next to the
  server that the whole team shares. One page lists them all; work can be left to any
  runner that fits or sent to one by name. A shared runner holds no keys: each person
  stores their own model keys (Settings → My keys), and their agent runs there use them;
  access to the repository comes with the work, through the GitHub App.
- **AI agents** (module `agents`): work on an issue can be handed to an agent from the
  issue's page (refine the description, break it into subtasks, review the pull request,
  implement it in code, or a task in your own words). A run shows what the agent did, asks
  when it needs a decision, and ends in *proposals*: a comment, a status change, subtasks.
  **An agent proposes, a person decides**; nothing changes until someone approves it, unless
  the project's administrator chose to trust a kind of change. The server carries out the
  runs that need no code (with the organization's own key for a model provider); runs that
  need the repository go to a *runner*: the desktop app, the `hub` command line, or anything
  that speaks [the run contract](docs/agent-runs.md). The module is also an MCP server, so a
  coding agent working in the repository can read its issue, comment, move it and look things
  up in the knowledge base, with the permissions of the person it acts for: it connects with
  their API token, or through OAuth as ChatGPT and Claude.ai do
  ([docs/oauth.md](docs/oauth.md)).
- **Import from Jira** (module `jira`): Jira Cloud and Server/Data Center over their API, or
  a CSV export, with the issue keys kept, history, comments, worklogs, sprints, versions and
  links; statuses, types and people are mapped in a preview before anything is written. A
  project is copied once, or stays tied to Jira and is read again every few minutes; with Jira
  Cloud it can be kept in sync both ways.
- **Desktop app** ([apps/desktop](apps/desktop/README.md)): a developer's cockpit for macOS,
  Windows and Linux. The issues assigned to you become agent threads: an agent works on an
  issue in a working tree and branch of its own in your local clone. A push and a pull
  request always wait for your click; so do a comment and a status change, unless the
  project's administrator chose to trust them. The same app is a runner for work delegated on
  the web.

Everything beyond the tracker is a module that can be switched off, for the whole instance
or for one project, or left out of the build, and new ones plug in the same way: see
[docs/modules.md](docs/modules.md).

## Running it

At [teamhub.pl](https://www.teamhub.pl) it is running already: create an account there and found
your organization. For a server of your own there is a ready image, `ghcr.io/jash90/team-hub`, for
amd64 and arm64. [docs/self-hosting.md](docs/self-hosting.md) takes a Linux machine with Docker from
nothing to an address with HTTPS, and then through upgrades, backups and restoring one. To look around
on your own computer, the image [in a container](#in-a-container) is enough.

To build it from source instead you need Rust (stable) and Node 22:

```bash
cargo build --release
```

```bash
(cd web && npm install && npm run build)
```

```bash
./target/release/team-hub
```

Open <http://localhost:8080>. The first visit creates the administrator account, optionally
with example projects, a team and a few weeks of history to look around in. The example data
comes in English and in Polish: it is written in the language the setup form is shown in
(the form follows the browser and has a switch).

The form also asks what your organization is called and who the instance is for: **for my company**
(people come in by invitation, and a visitor sees the sign-in) or **open to others** (anybody may
register and found an organization, and a visitor sees the page about team-hub). The answer is
registration and nothing else: it is kept as the switch in Settings → Limits, where you change it
later, and only when `TEAM_HUB_REGISTRATION` says otherwise. What a visitor sees follows it unless
you set `TEAM_HUB_LANDING`. The name is changed in Settings → Organization.

Over the API, `POST /api/setup` takes `"name"`, `"email"` and `"password"`, and optionally:

- `"organization"`: the name of the organization, 1 to 80 characters; without it, `team-hub`;
- `"openToOthers"`: `true` or `false`; without it, registration is what `TEAM_HUB_REGISTRATION` says;
- `"demo": true`, for the example data, with `"demoLanguage": "en"` or `"pl"`; without a language the
  data is Polish;
- `"setupToken"`, when the server has a `TEAM_HUB_SETUP_TOKEN`.

A new project starts empty or from a built-in template: a web application or a mobile app
(Scrum), support and maintenance or marketing campaigns (Kanban). A template brings its issue
types, statuses and board mode, a few sample issues with nobody assigned, and a sample sprint and
release where it works in sprints, all written in the language of the interface.
`GET /api/project-templates?language=en` lists them; `POST /api/projects` takes `"template"`
(`web`, `mobile`, `kanban`, `marketing`) and `"language"` (`en` or `pl`; without it, the person's
own). Where the knowledge base is on, a template also writes a few sample pages into a space of
the project's own, keyed like the project (or with the next free number when the organization
already has a space of that key). The samples are written down in `project_example`; while any is
left the project shows a banner, and **Remove examples** (`DELETE /api/projects/{key}/examples`, a
project administrator's, also on the General tab of the project's settings) takes away the sample issues, pages, sprints and versions in one go. The
types, statuses and space stay, and so do the issues and pages people made: an example somebody
built on (an issue or page of theirs under it, an issue of theirs in its sprint or release, a
sprint they completed) is kept as theirs. A sample issue that goes takes its comments, logged time,
attachments and links with it, whoever wrote them.

An owner of the organization can also start a project **from Jira**, in the same dialog: it lists
Jira's projects, shows the preview with the mapping, and asks what happens afterwards. **Copy once**
(`POST /api/m/jira/import` with `"mode": "copy"`) lets go of the tie when the import is done: the
project keeps its issues, history and sprints as its own, and nothing is read from Jira or sent there
again. While an issue has not come through whole, the copy ends failed and the project stays
tied, since only an import from Jira can bring the rest: import it again, or let go of Jira by hand. **Keep in sync** (`"mode": "sync"`, Jira Cloud only) switches sending changes to Jira on when
the import is done, in the name of whoever asked, and the project is then read once more, as when
sending is switched on by hand. An import without a mode (the Jira settings page) leaves the
project tied to Jira as before, so it can be brought up to date again; projects imported earlier
stay tied. An owner lets go of such a tie with `POST /api/m/jira/projects/{key}/release` (**Let go
of Jira** in the Jira settings), refused while changes go to Jira or an import of the project runs.

The wiki's **New space** dialog offers the same for a Confluence space, to owners: **Copy once**
(`POST /api/m/confluence/import` with `"mode": "copy"`) leaves an ordinary space with no tie to
Confluence (unless pages were left out, which only a sync can bring), and **Keep in sync**
(`"mode": "sync"`) switches two-way sync on from the start, in the name of whoever asked. An owner
lets go of a mirrored space with `POST /api/m/confluence/imports/{key}/release` (**Let go of
Confluence** in the Confluence settings), refused while edits wait to go to Confluence or the space
is being synced.

Every module is in that build. To leave some out, name the ones to keep (`confluence` needs
`wiki`); the interface is built the same way either way and fetches only the screens of the
modules the server has:

```bash
cargo build --release -p hub-server --no-default-features --features github,wiki
```

A module in the build can still be switched off: for the whole instance in **Settings →
Modules**, or for one project in the project's settings. Its data stays; it shows nothing
and receives nothing until it is switched on again.

The desktop app is built separately, from `apps/desktop`; see
[its README](apps/desktop/README.md).

| Variable | Default | Meaning |
|---|---|---|
| `TEAM_HUB_PORT` | `$PORT`, else `8080` | Port to listen on |
| `TEAM_HUB_BIND` | `127.0.0.1` | Address to bind; put a TLS-terminating proxy in front before exposing it |
| `TEAM_HUB_BASE_URL` | `http://localhost:<port>` | The address people use; appears in webhook URLs and makes the session cookie `Secure` when it is `https://` |
| `TEAM_HUB_DATA_DIR` | `data` | Database, attachments, and the generated instance key |
| `TEAM_HUB_WEB_DIR` | `web/dist` | The built interface |
| `TEAM_HUB_LANDING` | follows registration | When a visitor who is not signed in sees the page about team-hub at `/`, with the way to the sign-in, to the desktop app and, while anybody may register, to an account, and anybody its Polish version at `/pl/` ([`landing/`](landing/README.md)). Unset, that is only while anybody may register (`TEAM_HUB_REGISTRATION`, or the switch in Settings → Limits, without a restart); a private instance opens on its sign-in. `on` (or `true`, `1`, `yes`): always. `off` (or `false`, `0`, `no`): never. The server does not start with any other word. |
| `TEAM_HUB_LANDING_DIR` | `landing` | Where that page is |
| `TEAM_HUB_LEGAL_DIR` | none | A folder with your own `terms.html` and `privacy.html`, and `pl/terms.html` and `pl/privacy.html` in Polish; in a container, `-v ./legal:/legal:ro -e TEAM_HUB_LEGAL_DIR=/legal`. Each may be missing: a text in one language is shown in both, and one that is not there has no address and no link. They are served at `/terms`, `/privacy`, `/pl/terms` and `/pl/privacy`, linked from the signed-out screens and from Settings, the privacy policy from mailed invitations too, and whoever makes an account accepts the terms (see [Signing up](#signing-up)). They are whole pages of HTML in UTF-8, served as they are under a policy that lets a browser run no inline script, use no inline style and load nothing from another address. The folder may bring one stylesheet, `style.css`: link it as `/legal-assets/style.css`, and write pages that read well without it. The server reads the folder once, when it starts: restart it to show a changed text. It does not start when the folder is missing or has none of the texts, or when one of them cannot be read, such as a symbolic link that leads out of the mounted folder. |
| `TEAM_HUB_CONTACT` | none | Where people write to you: an e-mail address, or the `https://` address of a page; the server does not start with anything else. It is linked beside those texts, shown to an organization's owners beside their storage quota, and named in mail about a suspension; when it is an e-mail address, replies to that mail and to [a message to accounts](#several-organizations) go there too. Everybody who opens the address of the instance can read it. |
| `TEAM_HUB_SECRET_KEY` | generated into the data directory | 64 hex characters; encrypts stored integration tokens |
| `TEAM_HUB_SETUP_TOKEN` | none | When set, creating the first account asks for it. Set it wherever the address is reachable by others before you have set the instance up. |
| `TEAM_HUB_REGISTRATION` | `off` | `on` lets anybody who has the address create an account of their own from `/register` (at most 5 an hour from one address), and found an organization of their own (one per account, at most 3 a day from one address). A new account belongs to no organization: it founds one, as its owner, or asks to join one with its code, and sees nothing of any organization until it is in one. See [Signing up](#signing-up). |
| `TEAM_HUB_SSO` | `off` | `on` lets an organization's people [sign in with their company account](#signing-in-with-a-company-account): its owners enter the identity provider (OpenID Connect) and prove their domains in Settings → Single sign-on. The server then sends requests to the provider each organization enters, and asks the resolver in `TEAM_HUB_DNS_URL` about their domains; a provider on your own network has to be named in `TEAM_HUB_ALLOWED_PRIVATE_HOSTS`. Switched off again, it asks neither, and what a provider let in stops working: sessions, API tokens, connected apps, runners' credentials and scheduled tasks. |
| `TEAM_HUB_DNS_URL` | `https://dns.google/resolve` | The DNS-over-HTTPS resolver that is asked for the TXT records proving an organization's domains, and so learns their names, while `TEAM_HUB_SSO` is on. Another one has to answer in JSON as Google's does; it may be on your own network. |
| `TEAM_HUB_ORG_QUOTA` | `5G` | What the files of one organization (attachments, test run files) may take together, in bytes or with `K`, `M`, `G` or `T` after the number (powers of 1024). Past it, new uploads are refused; nothing is deleted. The instance's administrator sets another default in Settings → Limits, and gives an organization a quota of its own in Settings → Storage. |
| `TEAM_HUB_DISK_RESERVE` | `2G` | Free disk kept for the database on the disk of the data directory (`TEAM_HUB_DATA_DIR`): once an upload would leave less free, every upload is refused until there is room again. Written like `TEAM_HUB_ORG_QUOTA`. |
| `TEAM_HUB_MIGRATION_COPY` | `on` | Before a start migrates the database, the server copies it into `backups/` in the data directory ([Copies of the database](#copies-of-the-database)). That needs free disk of three times the size of the database (the copy, and the room a change of every table takes), and the disk kept for it (`TEAM_HUB_DISK_RESERVE`) counts as free; without it the start stops before anything changes and says how much is missing. `off` migrates without a copy, for when you make one by other means. |
| `TEAM_HUB_BACKUPS` | `7` | How many daily copies of the database stay in `backups/` in the data directory, from `0` (none is made, for when your hosting makes them) to `30`; the server does not start with anything else. They take only disk that nothing else needs, see [Copies of the database](#copies-of-the-database). |
| `TEAM_HUB_MAIL_PER_SECOND` | `5` | How many notification mails the queue sends a second. Resend allows a team 10 requests a second by default; raise it if your Resend plan allows more. |
| `TEAM_HUB_CA` | none | A PEM file with your company's own certificate authority (or several), when it issued the certificates of servers TeamHub connects to: Jira, Confluence, GitHub Enterprise Server, GitLab, an AI provider of your own, the SMTP server ([E-mail](#e-mail)). In a container, `-v ./company-ca.pem:/ca.pem:ro -e TEAM_HUB_CA=/ca.pem`. It counts beside the public authorities. A certificate a server signed itself works here too, unless it is marked as an authority, as those of a plain `openssl req -x509` are (add `-addext basicConstraints=critical,CA:FALSE`). The server does not start when the file cannot be read or has no certificate in it. While this is set, one public authority counts for the SMTP server alone: TUBITAK Kamu SM, which may vouch for `.tr` names only. |
| `TEAM_HUB_SMTP_CA` | none | The same for the SMTP server alone, when nothing else is to trust that authority. With both set, the SMTP server may have a certificate of either. |
| `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` | none | The HTTP proxy the server goes out through, such as `http://proxy.corp.local:3128`, for when it is the only way out of your network. The first of the three that is set counts, for every HTTP request; each may be written in lower case too. When the proxy asks for a sign-in, put `user:password@` before its host, with characters such as `@`, `:` and `/` in them percent-encoded; a proxy that takes only NTLM or Kerberos does not work. An `https://` proxy has to show a certificate like any other server (`TEAM_HUB_CA`). The server does not start when this is no address of an HTTP proxy; SOCKS is not supported. An SMTP server and storage nodes are reached without the proxy. Read [what the proxy has to allow, and what it has to refuse](docs/self-hosting.md#a-proxy-on-the-way-out) first. |
| `NO_PROXY` | none | Hosts the server reaches without that proxy, separated by commas: `jira.corp.local` is that host alone, `.corp.local` every host under it, `*` every host. Ranges and ports do not count, and the log names such entries at the start. This machine and the hosts named in `TEAM_HUB_ALLOWED_PRIVATE_HOSTS` are reached without the proxy anyway. |
| `TEAM_HUB_SERVER_AGENT_RUNS` | `2` | How many agent runs the server carries out at once for the organizations' own keys, never two of one organization. Waiting runs are taken in turn: next is the organization served least recently, so one organization's long run holds up nobody else's. Each run waits mostly on its model provider, so raise it when many organizations queue runs at the same time. |
| `TEAM_HUB_COMPARISONS` | `2` | How many comparisons of a test scenario's downloaded file with its expected file run at once. Each runs in a child process that may take up to 2 GB of memory, so keep this number times 2 GB well within the memory the server may use, next to the server's own. Comparisons past it wait for a free place. |
| `TEAM_HUB_CLIENT_IP_HEADER` | none | The header the proxy in front writes the caller's address to, such as `X-Real-IP` (Railway). Limits on signing in and on desktop pairing then count per address. Set it only when the server is reachable through that proxy alone and the proxy overwrites the header, or a caller could choose its own address. Without it a public address of the connection counts; a private one (most likely the proxy) counts for nobody in particular. |
| `TEAM_HUB_ATLASSIAN_AUTH_URL` | `https://auth.atlassian.com` | Where Atlassian asks for consent and hands out tokens. Only a test or a trial against a stand-in changes it. |
| `TEAM_HUB_ATLASSIAN_API_URL` | `https://api.atlassian.com` | Where Atlassian lists the sites a token reaches and serves the Jira and Confluence APIs. The same. |
| `TEAM_HUB_ALLOWED_PRIVATE_HOSTS` | none | Hosts and address ranges on the server's own network that the Jira, Confluence, AI provider, GitHub and GitLab addresses and the SMTP server ([E-mail](#e-mail)) may lead to, separated by commas, e.g. `jira.corp.local,10.20.0.0/16`. Without it the server refuses such an address when it is saved and refuses every request whose host leads to this machine, a private range (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, `fc00::/7`), a link-local address (`169.254.0.0/16`, where clouds serve their metadata, `fe80::/10`), an unspecified, multicast or reserved address, or the IPv4-mapped form of one. The check runs on the addresses the name leads to at the moment of each request, redirects included, so a name that is later pointed inside is refused too. A host named here may lead to any address; an address or range is allowed whatever name leads to it. An entry that is neither stops the server at start. Only this variable allows them: nothing an organization enters does. Where the server goes out through a proxy (`HTTPS_PROXY`), it reaches the hosts named here without it, and [this check is not enough by itself](docs/self-hosting.md#a-proxy-on-the-way-out). A trial against stand-ins on the same machine (the e2e suite's model, `fake_jira`, a stand-in for Atlassian) needs `127.0.0.1,::1`. |

The instance's administrator overrides `TEAM_HUB_REGISTRATION`, `TEAM_HUB_ORG_QUOTA`, `TEAM_HUB_MAIL_PER_SECOND`, `TEAM_HUB_SERVER_AGENT_RUNS` and `TEAM_HUB_COMPARISONS` in Settings → Limits, without a restart: the value above holds until they set one, and again once they give it its default back. `TEAM_HUB_DISK_RESERVE` is only shown there.

**When you update an instance that is already running**, read *Before you upgrade* in
[CHANGELOG.md](CHANGELOG.md) first. Settings says at the bottom which version an instance runs, and
`team-hub --version` prints it.

### In a container

```bash
docker run --name team-hub -p 8080:8080 -v team-hub-data:/data -e TEAM_HUB_SETUP_TOKEN=choose-one ghcr.io/jash90/team-hub
```

Open <http://localhost:8080>. The image holds the server, the built interface and the landing page, listens
on all interfaces, and keeps its data in `/data`. For a server that others reach,
[docs/self-hosting.md](docs/self-hosting.md) puts HTTPS in front of it and names a version instead of the
newest. An image of your own source is built with `docker build -t team-hub .`, and `team-hub` then stands
in place of `ghcr.io/jash90/team-hub`.

On [Railway](https://railway.com) the repository deploys as it is:
connect it to a service, add a volume mounted at `/data`, a public domain, the variables
`TEAM_HUB_BASE_URL=https://${{RAILWAY_PUBLIC_DOMAIN}}`, `TEAM_HUB_SETUP_TOKEN` and
`TEAM_HUB_CLIENT_IP_HEADER=X-Real-IP`, and set the service's healthcheck path to `/api/bootstrap`.

### E-mail

TeamHub mails invitations, links to set a password or to confirm an address, the reason of a
suspension, and notifications. The instance's administrator sets that up in **Settings → E-mail**,
without a restart, in one of two ways:

- **Resend** fits when you have an account at [Resend](https://resend.com) with your domain verified
  there. Enter the sender, an address in that domain, and an API key; one that may only send is enough.
  The screen also says how to add a webhook: a bounce or a spam report then stops notification mail to
  that address, and [a message to every account](#several-organizations) says how many it did not reach.
- **An SMTP server** fits when your company has a mail server or your mail provider gives you access to
  one. Enter the sender, the server, its encryption and port, and the user name and the password you got
  for it.

**Save and send a test to me** mails you a message and shows what came back when it did not go. You can
change between the two at any time: the settings of the other one stay stored. With neither, TeamHub works
too, and the same screen lists what is different.

**Encryption and ports.**

| Encryption | Usual port | |
|---|---|---|
| STARTTLS | 587 | The connection is encrypted before the sign-in and the mail |
| TLS | 465 | It is encrypted from the start |
| None | 25 | Only for a server that asks for no sign-in, such as a relay in your own network |

What you choose is never left out: from a server that does not offer it, or whose certificate no known
authority vouches for, TeamHub turns away before it sends anything. The password is stored encrypted, never
shown, and sent only to the server, port and user it was entered for, so changing one of these asks for it
again. TeamHub signs in with a user name and a password, not with OAuth; some providers want a password made
for programs (an app password). Some hosting companies block these ports. On Railway they are
[open from the Pro plan up](https://docs.railway.com/networking/outbound-networking#email-delivery).

**A mail server in your own network** has to be named in `TEAM_HUB_ALLOWED_PRIVATE_HOSTS`, or TeamHub
refuses to connect to it. When your company issued its certificate itself, give TeamHub the file with the
company's certificate authority in `TEAM_HUB_CA`. In a container these are options of `docker run`:

```
-e TEAM_HUB_ALLOWED_PRIVATE_HOSTS=mail.corp.local -v ./company-ca.pem:/ca.pem:ro -e TEAM_HUB_CA=/ca.pem
```

A container keeps the options it was made with, so one that is already running has to be made again: stop
and remove it (`docker stop team-hub`, `docker rm team-hub`), then repeat the `docker run` you made it with,
every option it had and these before the name of the image. The data stays in the volume.

**When a mail does not go.** While no mail gets out, Settings → E-mail says since when, why, and what to do
about it. An invitation, or a link an owner sends, fails right away with a message, and they send it again;
the pages for registering and for a forgotten password show no difference, since that would tell who has an
account. Notifications wait in a queue. When the next one would meet the same (a wrong key or password, an
SMTP server that cannot be reached), the queue stops for one to five minutes and goes on where it was; when
a quota at Resend is used up, it tries again every hour. Any other mail that does not go is tried at most
eight times in about 22 hours, or given up at once when trying again cannot help, as with an address that
does not exist. What an SMTP server took and then could not deliver comes back to the sender's mailbox, and
TeamHub does not learn of it; Resend tells it through the webhook.
Mail of an administrator's message to accounts goes after all other mail, and a limit of the SMTP server,
such as a daily one, does not make TeamHub give it up: it tries again twice a day. Such a message can still
use up what your provider lets you send in a day, and then links for a password and invitations do not go
that day either.

**Why a mail may arrive twice.** When the connection breaks right after a mail was handed over, nobody knows
whether the server took it, and TeamHub sends it again rather than lose it. Resend recognizes the second one
for a day. An SMTP server does not, so both may arrive, under the same `Message-ID`, by which many mail
systems show only one. Only a daily summary is not sent again there.

**Over the API** the administrator does the same with an API token of their own: `PUT /api/admin/mail`
changes what it is given, and `POST /api/admin/mail/test` sends the test.

```json
{
  "transport": "smtp",
  "from": "TeamHub <teamhub@example.com>",
  "smtp": { "host": "smtp.example.com", "port": 587, "security": "starttls", "username": "teamhub", "password": "…" }
}
```

`transport` is `smtp` or `resend` (with `apiKey` and `webhookSecret`), and `security` is `starttls`, `tls` or
`none`. Leave out `password` to keep the stored one; for a server that asks for no sign-in, leave out
`username` too.

### A new password

Whoever forgot their password asks for a new one on the sign-in page (`/forgot`,
`POST /api/password-reset`): a link goes to the address of their account and works for 24 hours,
once. The page and the answer say the same whether the address has an account or not, and the
answer does not wait for the mail; only the mailbox learns more. An account that cannot be signed
in to (nobody has set its password yet, or the person is in no organization any more) gets a mail
that says so, and names the organization whose invitation waits for the address, instead of a link.
Asking again replaces the link sent before. One caller asks at most 10 times an hour, counted per
address when the server knows it (`TEAM_HUB_CLIENT_IP_HEADER`) and 60 times for everybody together
otherwise; one mailbox gets at most 3 such mails an hour, counted apart from what registering sends,
and the last link that went out keeps working.

An administrator cannot type a password for somebody else, nor change their e-mail address:
whoever could would be able to sign in as them. On the People page they send a link to set a
new password instead, which goes to the person's own address and works for 7 days. The mail goes
through the Resend account or the SMTP server set up for the instance ([E-mail](#e-mail)), so
whoever controls that account or server can read what is sent; give it to nobody you would not give
the accounts to. When the instance cannot send
mail, or nobody can sign in, whoever runs the server prints such a link, and `/forgot` names the
command:

```bash
team-hub reset-password anna@example.com
```

In the container that is `docker exec team-hub team-hub reset-password anna@example.com`, where the
first `team-hub` is the container's name; on Railway, `railway ssh` and then the command as above. An
image built before version 1.0.0 knows its commands only as `/app/team-hub`. It uses the same variables
as the server (`TEAM_HUB_DATA_DIR`, `TEAM_HUB_BASE_URL`), and the link works for 7 days, once. Setting
the password signs the person out everywhere and revokes their API tokens.

### Signing up

Where registration is open (the switch in Settings → Limits is on, or `TEAM_HUB_REGISTRATION=on` and
nobody has changed that, there or at the setup), anybody creates an account at `/register`. The
account belongs to no organization, not even the first one: its
session reaches the start screen, its own profile, its requests to join and signing out, and every
other request answers `403 no_organization`. From there the person either founds an organization
(`POST /api/orgs`), becomes its owner and finds it empty, with no example data, or asks to join one
with the code or link its owners share (`POST /api/org/join`); an owner's yes moves the waiting
session into that organization. The owner who says yes chooses the role (`role` of
`POST /api/org/join-requests/{id}/approve`: `member`, the default, or `owner`); the code and the link
carry none, so whoever has them only asks. One account founds one organization at most. The page at
`/register` asks first which of the two the person means: founding an organization, or joining one
with a code or link, which it then asks for with the account. While registration is off, the page
says so and leads to signing in.

An instance with terms of its own (`terms.html` in `TEAM_HUB_LEGAL_DIR`) asks whoever makes an
account to accept them. The sign-up page has a checkbox for it, with a link to the text, and
`POST /api/register` without `"acceptTerms": true` answers `400 terms_not_accepted`, the same for
every address and before the try is counted. An invitation that sets the password of an account
takes the same (`POST /api/invitations/accept`), since that is how somebody invited gets theirs;
whoever has an account already is asked nothing, and neither is somebody an owner made an account
for with a typed password. One exception: while nobody has confirmed the address of an account, a
stranger may have registered it, so whoever sets a new password through a link mailed there accepts
the terms themselves, and their record replaces the one before. The server records which version of the terms was accepted and when, and
keeps the text of that version, since the file may change: Settings → Organizations shows both by an
account found by its address, or says there is no record, as for accounts made before the server kept
one. A version is a digest of the texts in both languages, so changing either makes a new one; nobody
is asked again. The record goes with the account when it is deleted. The privacy policy is only linked.

Somebody who opens an organization's link (`/join#<code>`) without an account creates one on that
page, and the request to join goes out by itself once the account may ask: at once without e-mail,
or when the address is confirmed with it (`joinCode` of `POST /api/register`, kept for the new
account alone; never for an address that had one). It is the request they would have made
themselves: the owners still accept or decline it, the answer to registering is the same with a
code or without, and a code replaced in the meantime asks nobody. The code is not sent once the
account has joined or founded an organization another way, nor after the address's holder takes
the account back through a link mailed to it (they did not type it). While a request waits, the start
screen names the organization, and the person withdraws it there or founds their own instead,
which withdraws what waits.

While the instance sends e-mail, the address must be confirmed through the link mailed to it
(`/confirm#…`, opened signed in to that account) before the account founds or joins anything.
The answer to registering is then the same whether the address had an account or not, nobody is
signed in, and an address that has an account gets a mail saying so, which leads to `/forgot`, instead of
a link; signing in afterwards with the password typed still tells whether a new account was made. When that account
is in no organization yet, the mail carries a link to set a new password, which no owner could
send it: whoever reads the address gets the account back, from a forgotten password or from
somebody who registered with an address that is not theirs. A new password does not accept an
invitation mailed to a newcomer: the mail with the link names the organization, and the invitation
waits for their answer through its own link. Of one that went out by no mail (the instance sent none
yet, or it failed) they may have no link, so the new password lets them in. Without
e-mail nothing is confirmed, the new account is signed in at once, and an address in use is
refused as before.

While the instance sends e-mail, a member asks to join another organization only with a confirmed
address as well: whoever changes their address confirms the new one before asking again, through
the link the profile mails when asking is refused. The owners of an organization founded this way
add people by invitation, which proves the address, and type no password for anybody: their Add
person form has no password field. Changing
one's own address is limited to 10 tries an hour per account and per address, since the refusal of
an address in use tells that somebody has it.

### Inviting people

An owner invites somebody into their organization by address (Organization → Add person, with the
password left blank). An invitation belongs to the organization that sent it, and two
organizations can each invite the same person. The answer, and the list of invitations the
owners see, show what the owner typed and nothing else: whether the address already has an
account, here or in another organization, stays unknown until the person accepts. A new address
gets an account without a password, which the person sets through the link; withdrawn or
expired, the invitation takes that account with it once nothing else holds it, so the address
can register or be added afresh. An account that can sign in already accepts with its own
session, in the browser (an API token answers no invitation); it joins the organization and
nothing else changes: its password, its name and what it has in its other organizations stay as
they are. Somebody who left, or was removed, comes back the same way, by accepting. While the
instance sends e-mail, every active owner of the organization, the one who invited among them, is
mailed who joined and with what role; the person who joined is not.

Addresses are not verified when they are typed, so the link is what proves that the person
reads the mail an invitation went to. From their profile, without the link, a person answers
only invitations sent to an address their account has proven: by setting its password through a
link sent there, or by accepting an invitation mailed there. An account made with a typed
password, or whose address was typed into its profile, answers through the link alone.

Without e-mail nobody gets a letter, so the owner is shown the link with the answer and hands it
over themselves. They get one whoever the address belongs to, and neither the answer nor the page
the link opens says whether it has an account: the person says so there. An account that signs in
accepts with its own session and nobody else's. For an address without an account the link sets the
password of the new one, and so it does for an account that is blank (no password, and nothing of it
in another organization), such as somebody who left without ever signing in. When two organizations
have each handed the person a link, either sets the password, and they sign in with it to answer the
other. Any other account refuses a password set through the link, which whoever tries it is told. Such
a link proves no address, and Invite again makes a new one in its place. It works only while whoever
handed it over owns the organization: once they leave, are removed, deactivated or made a member, the
invitation is withdrawn, as the audit log says, and another owner invites the person again. While
their account is suspended the link lets nobody in. An account that has proven its address finds the
invitation in its profile as well.

Somebody who has a password but is in no organization any more cannot sign in to accept, nor can
somebody whose account in another organization has no password yet (an import made it, say). Without
e-mail they come in through the link whoever runs the server prints with
`team-hub reset-password <e-mail>`. The operator vouches for whom they give it to, so it proves the
address. Through it somebody active in no organization joins the one whose invitation has waited
longest; the other invitations are in their profile.

An owner may also invite somebody straight into a project (Project settings → Members), with a role
there. It is the same invitation: accepting it, or being let in after asking with the join code, makes
the person a member of the organization and of the project, and withdrawing it takes back both. Invited
to a second project before they answer, they get both, and the organization role they were invited with
stays. Until they change it, they are called by what stands before the @ of their address. For the
address of somebody in the organization already, the same form adds them to the project at once, which
any administrator of the project can do. Any other address it refuses to whoever is not an owner,
without saying whether it has an account.

An owner may also type a password for the person instead. That makes no account for an address that
has one already: it becomes an invitation too, and the typed password is not used. This does tell the
owner whether the address has an account: a new address becomes one of the organization's people at
once, a taken one an invitation.

### Joining with a code

Each organization has a join code. Its owners find it, as a link `/join#<code>` to copy, under
Settings → Organization, and can make a new one: the old code and every link with it stop working, while
requests already made with it stay. Somebody signed in pastes the code or the link under
Settings → Profile → Join another organization, or opens the link (it signs them in first, or,
while registration is on, creates their account there; see [Signing up](#signing-up)). That
only asks: every active owner of the organization gets a notification and a mail, and the request
gives no access until one of them accepts it on the organization's page. Accepting makes the person a
member, a former member included, and changes nothing else about them; declining tells them so.
The person sees their requests waiting on their profile and can withdraw them.

Asking answers the same whatever the code is: wrong, replaced, of an organization the person is
in already, asked with before, or of one that declined them in the last 7 days, so trying codes
tells nobody which organizations exist. Tries are limited to 10 an hour per account and 30 an hour
per address (counted only when the address is the caller's own, see
`TEAM_HUB_CLIENT_IP_HEADER`), a person may have at most 5 requests waiting, and requests are
made in the browser, not with an API token.

### Signing in with a company account

An organization's people can sign in with their account at the company's identity provider (OpenID Connect:
Entra ID, Google Workspace, Okta, Keycloak and others) as well as with a password. It is off until whoever runs
the server switches it on with `TEAM_HUB_SSO`, and teamhub.pl does not offer it. It has been tried only against
a stand-in, never against a real provider. [How to set it up](docs/self-hosting.md#single-sign-on).

"Sign in with your company" on the sign-in page asks for a work address and looks up only its domain, so it
tells nobody whether the address has an account. Whom the provider then vouches for gets in like this:

- **Who signed in this way before** goes in.
- **One of the organization's people, for the first time,** goes in when the address of their account is
  confirmed. Somebody who has a password and never confirmed the address signs in with the password and connects
  the company account in Settings → Profile: anybody can type a colleague's address into an account of their own.
- **Somebody the organization invited** joins with the role of the invitation once they say yes, when their
  account's address is confirmed. Whoever has no password yet opens the link in the invitation instead, or asks
  an owner for a new one when it has run out.
- **Anybody else** joins only where the owners let whoever comes from the provider join as a member. With no
  account they get one, also while registration is closed; one they have needs a confirmed address.
- **Somebody removed or switched off** comes back by a new invitation, or when an owner switches them on.

Such a sign-in lasts a day and reaches that organization alone; the API tokens, apps and runners connected in it
reach no further. The instance's administrator signs in with a password only.

Its owners can make it the only way in for the organization's members (Settings → Single sign-on). A member's
password then opens nothing there, not even a session that is open already, while their other organizations stay as
they are. Signing in with the password leads to the provider instead, and connects the company account to the one
here the first time: so do people from outside the company, who need an account at the provider too. Owners and the
instance's administrator keep their passwords, in case the provider stops working, and the audit log has each time
one of them comes in that way.

The account stays the person's own. Whoever is in such organizations alone chooses "Open only my own account" after
typing the password: there they answer invitations, join or found another organization, change their name, address and
password, or delete the account. Nothing of the company is there. Their own keys for AI providers, their GitHub account
and their choices of mail are the same in all their organizations: somebody in several, each with a company account
only, changes those once an owner of one of them lets passwords in again.

The desktop app connects to such an account with **Sign in with the browser** on its first screen, and its agent
threads and repositories work. The pages of TeamHub in its window open only with a password: whoever has none reads
them in the browser, and so does a member where the company account is the only way in. With a password they still
open their own account in the window.

Two things to know:

- **Taking somebody's access away at the provider is not enough.** They cannot sign in again, but their open
  sessions last up to a day, and their API tokens and connected apps (MCP) keep working: remove them from the
  organization in TeamHub too.
- Whoever runs the provider can have it vouch for any address in the domains the organization proved, and so
  find out which of those addresses have an account on this server.

### Several organizations

Settings → Organization shows the organization a person acts in: its name, which its owners
change, and its people with their roles. Somebody who is an active member of more than one picks
the one they act in from the switcher at the top of the sidebar (`POST /api/session/org`). The
switch moves that browser session alone; the person's other sessions and API tokens stay where
they are. The web client names the organization a tab shows in an `X-Org` header on every
request, and a tab of the same browser still showing the old one gets `409 org_changed` and loads
again. Requests without the header (API tokens, MCP, scripts) act where their session or token
is.

The instance's administrator sees every organization under Settings → Organizations: its name, when
it was made, how many people it has, what its files take, and the names and e-mail addresses of its
owners, but no other person in it, nor its issues and pages. There they suspend an organization, with
a reason its people read and its owners are mailed, and restore it. While it is suspended its data
can only be read: nothing runs for it, its runners and syncs stop, and nobody joins it; each person
still changes their own account and leaves, and its owners still download an archive of its data and
may delete it. That does not close anybody's account: a founder can delete the suspended organization
and, once it is gone, found another while registration is open. The first organization of the
instance is never suspended.

On the same tab the administrator suspends an account, found by its exact address, and restores it.
Of somebody who owns an organization they see the name and what they own; of anybody else only that
the account exists, since when, in how many organizations it is, and which terms it accepted and when.
A suspended person is signed out everywhere at once and does not sign in, by a link to set a password neither; their API tokens,
connected apps and runners stop, and their queued agent runs and test jobs wait. Restored, all of that
works again, but they sign in anew. Where the instance sends e-mail, the reason goes to the account's
address. Their organizations see on People and in the audit log that the administrator suspended them,
not why, and an organization left without an owner who can sign in stays so until then. The
administrator suspends neither themselves nor another administrator.

There the administrator also sends a message about the contract, in Polish and English: new terms, lower
limits, the end of the service. It goes to every account, to the owners of all organizations or to those of
one, each once and in the language of their account, whatever mail they switched off, and to suspended
accounts too. Accounts without a password, which nobody can sign in to, do not get it. Before it goes the
page shows it as it goes out, in both languages, and how many accounts get it. The server sends it in the
background, goes on after a restart, and keeps a record of whom it went to and when for 30 days after it
went, as of all mail, or until the account is deleted; the numbers of a message fall as its records go, and
the message goes with the last of them. The administrator sees how many it was sent to, how many wait and
how many it did not reach, not which: addresses that bounced are listed in Settings → E-mail. *Sent* means
that the mail server took it, not that somebody read it. That it came back later TeamHub knows only from Resend, with
[its webhook](#e-mail) set up; over SMTP, or without the webhook, nobody tells it, and the message stays
*sent*: look into the mailbox of the sender.

Anybody deletes their own account, on this instance as on any other: at the end of Settings →
Profile, or on the page of an account in no organization, with their password. It goes at once and
nobody brings it back. The dialog says first what becomes of each of their organizations:

- one with another owner who can sign in stays, and so does what they did in it: issues, comments and
  files are signed "Deleted account" from then on;
- one nobody else can sign in to is deleted with the account. Nobody is left to take that back in its
  seven days;
- the last owner of an organization with other people, or of the first organization, and the last
  administrator of the instance are refused, and are told whom to hand it to first. So is somebody whose
  organization cannot go just now: while an import runs, say.

What was theirs alone goes: the password, sessions, tokens, connected apps, runners, keys, the
GitHub account they linked, the record of the terms they accepted and of the administrator's messages to them,
and their own access to Atlassian, so that an organization reached
through it, one they have left too, stops reading and writing Jira and Confluence until an owner
connects it again. An API token for Jira or Confluence is theirs when it was entered beside the address
their account has now; one entered beside an address they had before stays until an owner removes it, and
so does one beside an address they never confirmed, in an organization they do not own. Runs and
test jobs they asked for are called off. Somebody who cannot sign in, because they are suspended or
in no organization any more, asks the administrator, who finds the account under Settings →
Organizations and deletes it there; nobody deletes the account of somebody who can sign in.

What your privacy policy should know about it: the name and the e-mail address of a deleted account stay
in the audit logs of its organizations for up to a year, in the steps of agent runs for 90 days after a
run ends, in archives of the organizations' data for a week, and in copies of the database
([Backups](#backups)). The names of the person's runners, by default the names of their computers, stay on
the runs and test jobs they did. A name the person had before they changed it stays where nothing but
the name tells whose it was: in an agent's proposal to change an assignee, in the history of a page
where they kept Confluence's version, and in the report of an import from Jira. An address that mail could not be delivered to stays on the list of
those that are not written to. Of an account deleted while it is suspended the server keeps a digest
of the address, made with the instance's key, so that nobody makes a new account with it:
registering with it is refused as for an address in use, and where the instance sends e-mail,
nothing is sent. An owner may still invite the address, which makes a suspended account, and the address
is mailed why; the administrator who restores that one opens the address again. What people and
agents wrote, a name in a comment say, and what came from Jira, Confluence and GitHub is the
organizations' and stays.

Issue keys are unique only within an organization, so links that leave the application (mail,
an agent's answer, a copied link) name the organization: `/issue/WEB-12?org=2`. Opened by an
active member of that organization, the page switches to it first; opened by anybody else, the
page is not found, whatever the key would mean in their own organization.

### More than one organization on your own instance

A company's own instance holds more than one organization too, for a department or a company of the
same group, without letting strangers register:

1. The administrator founds it under Settings → Organizations and becomes its owner.
2. It opens on its people, where they invite the person who will run it, as an owner. While the
   instance sends no e-mail, they hand the link over themselves; a colleague from another
   organization joins with the account they have.
3. Once that person is in, the administrator leaves it under Settings → Profile. Until then leaving
   is refused, so an organization always has an owner. An invitation link the administrator handed over
   there and nobody has used stops working when they leave: the new owner invites that person again.

The administrator founds as many as they need, and none of them is the one organization their account
may found. Each starts empty, with the instance's default limits and storage quota, and its audit log
begins with who founded it. Like the first organization, and unlike those people found for themselves,
its owners may type a password for somebody they add, also while the instance sends e-mail.

Once they have left, the administrator sees of it what they see of every other organization, and comes
back only if one of its owners lets them in. Whether a shared runner's credential takes everybody's
agent runs is the administrator's to say, on that organization's Runners page
([docs/runners.md](docs/runners.md)): where there is to be one, say so before you leave.

While registration is open, a member founds an organization of their own as well, under Settings →
Profile, once.

### Atlassian Cloud

An organization connects to Atlassian Cloud once, for Jira and Confluence together, through the
instance's OAuth 2.0 (3LO) app. Whoever runs the instance makes that app in Atlassian's developer
console, with sharing turned on under Distribution, the scopes listed under Settings → Atlassian →
Atlassian app granted under Permissions, and the callback URL shown there
(`<TEAM_HUB_BASE_URL>/api/atlassian/callback`), then enters its client ID and secret on that page.
Every scope on that list must be granted before an instance with this version is connected: a consent
that asks for a scope the app does not have fails for Jira and Confluence alike. Confluence needs
`read:confluence-space.summary`, `read:confluence-content.summary`, `read:confluence-content.all`,
`read:confluence-user`, `search:confluence` and `write:confluence-content` (two-way spaces write
pages back), and goes through the connection only when the grant has all of them.
An owner of an organization then clicks Connect to Atlassian under Settings → Atlassian, gives
consent on Atlassian in the browser (an API token cannot), and picks the site when the access reaches
several. The trip counts once, for that owner, from the same browser session, while it still acts
in the same organization, within 15 minutes.

The access token and the refresh token are sealed with the instance key and never shown. The access
token lives an hour and is renewed when less than five minutes are left; Atlassian rotates refresh
tokens, so renewals of one organization run one at a time and the new refresh token is stored at
once. When Atlassian refuses the refresh token (the person revoked the access, changed their
password, or it went unused for 90 days), the connection shows what Atlassian said and needs an
owner to connect again; Atlassian being unreachable changes nothing.

Once an organization is connected, its Jira Cloud imports and the changes it sends to Jira go
through the connection (`https://api.atlassian.com/ex/jira/<cloud id>/…`) with its access token,
renewed when Jira rejects it, and are written as the person who connected. Links to issues use the
site's own address. The e-mail and API token in the Jira settings keep working until an owner
connects, and are not used after that: a connection that stopped working, or waits for an owner to
pick its site, stops Jira with that message until an owner connects again, and disconnecting goes
back to the token. Jira Server and Data Center (an address and a personal access token, without an
e-mail) keep their own settings. Changes of a project are sent only to the site it was imported
from: connected to another site, an organization gets an error instead of writing into the wrong
Jira.

Confluence Cloud goes the same way once the organization is connected: its imports and syncs read
through `https://api.atlassian.com/ex/confluence/<cloud id>/wiki/…` with the connection's access
token, renewed once when Confluence rejects it, and page links and an import's address use the
site's own `https://<site>/wiki`. The e-mail and API token in the Confluence settings keep working
until an owner connects; a connection that stopped working, or waits for its site, stops Confluence
with that message instead of falling back to the token. Confluence Server and Data Center keep their
address and personal access token. A space synced both ways is synced only with the site it was
imported from, whichever way Confluence is reached: connected to another site (or given another
address), an organization gets an error instead of sending edits there, and switches two-way sync
off to follow the other site one way, or imports into another space.

A connection granted fewer permissions than the app asks for now (it was made before one was
added) leaves Jira, or Confluence, on its address and API token, and their settings say which
permissions an owner grants by connecting again; without a token, every call to that product
answers "Reconnect to Atlassian to grant …" with those permissions.

Jira's webhooks for such an organization arrive at `<TEAM_HUB_BASE_URL>/hooks/jira/events`.
They are registered through the organization's connection, with the grant of the owner who
connected it, so the app also asks for `manage:jira-webhook` (a connection made before that keeps
reaching Jira; its Jira settings ask an owner to connect again for the webhooks). Grant that scope
to the Atlassian app under Permissions (Jira API) before an instance with this version is deployed:
until then, every Connect and reconnect fails for Jira and Confluence alike. They cover every
project tied to a project of the connected site, with `project IN (…)` and the issue, comment,
sprint and version events, split over up to five webhooks (Jira's limit per person and site) when
the filter grows long. A background check, once a minute, registers them again when the tied
projects, the site, the connecting person or `TEAM_HUB_BASE_URL` change, refreshes them a week
before Jira lets them run out after 30 days (registering again those Jira no longer has), and
deletes them when an owner disconnects. When the connecting owner left the organization, the
connection broke, waits for its site or lacks the permission, nothing is asked of Jira and the Jira
settings say why; a refusal by Jira is shown there too and tried again an hour later. A refresh that
fails for a moment while the webhooks have not run out is shown as a warning beside them, not as a
failure: they keep sending until they run out, or until Jira no longer lists them. Jira Server
and Data Center, and Jira Cloud with an API token, get no webhooks. A delivery is read only when its
`Authorization` bearer token is an HS256 JWT signed with the app's client secret, issued for its client ID and not
expired; anything else gets 401. The site is taken from the token (`context.cloudId`), never from
the body. A delivery only wakes the pull of the project it names, among those of the organizations
connected to that site that are tied to Jira and came from that site, whether their changes go to
Jira or the project only reads it (that one is only read, never sent anything); sprint and version
events are matched to projects by the sprints, versions and board each has from Jira, and deleted
issues are ignored for now (an issue deleted in Jira stays). Every delivery whose token holds gets
204, whether it named anything here or not. A body over 1 MiB is refused with 413 before its token
is read; the regular pull catches up with that change.

Every project tied to Jira is also read on a timer, whether its changes go to Jira or not: every 5
minutes, and once an hour instead while the organization's webhooks work and cover it (registered,
not run out, the connection usable, and a delivery came since they were registered and within the
last two hours; a registration alone proves nothing). For a project whose changes go to Jira, that
hourly read also brings what Jira sends no event for, the order of the issues and the board and
backlog. A project that only reads Jira is read as an import of it would be: what was edited here,
the order of its issues here, and an issue or sprint deleted here stay as they are (a sprint
deleted before this version was installed may still come back). Jira Server and Data Center, Jira
Cloud with an API token, and webhooks that failed or fell silent keep the 5 minutes; a project whose
last read failed is tried again after a minute. A project that only reads Jira and came from a file,
or from another site than the organization's Jira, is not read. Projects let go of, switched off
for Jira, or of an organization that is to be deleted or suspended are not read at all. The Jira
settings say, for the organization and for each project, which of these applies. Confluence Cloud
has no such webhooks for an OAuth 2.0 app: its webhooks are declared in a Connect app's descriptor (or are
Forge triggers), with nothing like Jira's `/rest/api/3/webhook` to register them, and its spaces
are synced when an owner asks, so nothing here changes for Confluence.

### Backups

A whole backup of an instance is:

- the database, `team-hub.db` in the data directory. Never copy that file by itself: the newest writes
  are in the files beside it, after a stop too. Take a copy that the server or `team-hub backup` made;
- the files: `attachments`, `e2e-artifacts` (test runs) and `e2e-test-files` in the data directory.
  Copy them after the database, so that every file it names is there;
- the instance key: `secret.key` in the data directory, or the value of `TEAM_HUB_SECRET_KEY`. Without
  it the stored keys and integration tokens cannot be read and have to be entered again. Whoever has
  both it and the database can read them;
- the recordings moved to a storage node (Settings → Storage), which are on that server.

Keep it on another machine: what lies on the server's own disk goes with that disk.

```bash
team-hub backup
```

copies the database to `backups/<time>-by-hand.db` in the data directory, or to the folder you name
after the command, and prints where the copy is, then the paths of everything else on the list above
that this instance has. It works while the server runs, without holding it up, and when it does not. Run
it as the account the server runs under or as root, with the same variables; in the container (with
`/app/team-hub backup` in an image built before version 1.0.0):

```bash
docker exec team-hub team-hub backup
```

**A copy made this way stays until you delete it**, with all it holds of organizations and accounts
deleted since. It is not made where it would leave the disk with less free than `TEAM_HUB_DISK_RESERVE`,
or than an update may take (three times the size of the database): name a folder on another disk
then. A folder in the container that is not on the volume goes with the container.

### Copies of the database

The server makes copies by itself too, into `backups/` in the data directory:

- **every day**, `<time>-daily.db`. The newest seven stay (`TEAM_HUB_BACKUPS`);
- **before an update changes the database**, `<time>-before-migrating.db`. At most three stay. When the
  change fails, the copy from before it stays through every later try. A try more than an hour later
  makes another one beside it, with what was written meanwhile and the part of the change that did work.

Neither kind stays for longer than 30 days, and making one never removes one of another kind but for
want of disk before an update, when daily ones go. They hold the database alone and lie on the same disk, so they do not replace a backup kept elsewhere. Whatever is
deleted, a whole organization too, stays in the copies made before that until they go: about a week
with seven daily copies, and 30 days at most.

Daily copies give way to everything else on the disk. One is made only where it leaves free what
`TEAM_HUB_DISK_RESERVE` keeps and what an update may take (three times the database), and the oldest go,
down to the last, as soon as a file or an update needs their room. On a volume of 5 GB, with 2 GB
kept and a database of 120 MB, seven fit while the files take less than 2 GB. A database of more than
1 GB gets none on such a volume. Copies from before an update and copies made by hand stay, and are
part of the disk that is kept, as long as they leave half of it and what an update may take. Past that
they take room from uploads: on such a volume, for a database of 500 MB, from the second copy made by
hand. Delete the ones you have elsewhere.

Settings → Storage shows the instance's administrator the newest copy, its size and how many there
are, and warns when it is more than 48 hours old; the server's log says why none was made.

### Going back to a copy

The whole instance goes back to the moment of the copy. With the container above and a copy in its
volume:

1. Stop the server.

   ```bash
   docker stop team-hub
   ```

2. Put the database away with the two files beside it, `team-hub.db-wal` and `team-hub.db-shm`, and the
   copy in its place. Those two belong to the old database: left there, SQLite would write what
   is in them into the copy and break it.

   ```bash
   docker run --rm -it -v team-hub-data:/data debian:bookworm-slim bash
   cd /data
   ls backups
   copy=backups/2026-12-22T03-10-00.000Z-daily.db
   old=replaced-$(date +%s)
   cp -p $copy restored.db && mkdir $old && mv team-hub.db* $old/ && mv restored.db team-hub.db
   exit
   ```

   The last command but one stops at the first thing that fails, such as a mistyped name, and the
   database is then where it was. To try another copy, begin again with step 1.

   For a copy kept elsewhere, put back the files that were copied with it, and its `secret.key`, too.
   Without a container the same commands do, run as the account the server runs under.

3. Start the server: `docker start team-hub`, or the version from before an update that went
   wrong. A newer version migrates the copy again.

4. Look around, then delete the `replaced-…` folders, one for each time you did step 2: they hold what was
   deleted meanwhile, and nothing removes them.

What was written since the copy is lost, and **what was undone since is back**. Check these right
after the start:

- **Sessions, API tokens and runners' credentials** that were signed out or revoked work again, those of the
  desktop app too, and so do links to set a password or to join that were used or replaced, until
  they run out.
- **Passwords** are the ones from then. Somebody who changed theirs because it leaked has the leaked
  one again: send them a link for a new one, which also signs them out everywhere and revokes their
  tokens (`team-hub reset-password <e-mail>`).
- **Memberships**: whoever left or was removed is back, with the role they had, and whoever joined
  since is not there.
- **Deleted organizations** are back, without their files unless you put those back too. One whose week
  was running goes again as soon as it is over, which may be a minute after the start.
- **Deleted accounts** are back, with the name, the address, the password and the keys they had, though
  their people asked for them to go. The server's log names each one it deletes by its number, which stays
  the same (`user 12 deleted their account`, `the administrator deleted account 12`), and so does
  `SELECT id, deleted_at FROM user WHERE deleted_at IS NOT NULL` in the database you put away. Ask those
  people to delete the account again, or suspend it and delete it for them; its address then stays closed
  to new accounts. Addresses closed since are open again.
- **Suspensions** are as they were then: an organization or an account suspended since works again, and
  one restored since is suspended. So write down which are suspended, and why (Settings →
  Organizations), before going back, and suspend them again afterwards. A version from before
  organizations could be suspended lets all of them work until it is updated.
- **Mail** that was waiting at the time of the copy goes out within seconds of the start, again if it
  has gone out since.
- Files added since stay on the disk and nothing names them; files deleted since are missing.
- Atlassian changes its refresh token each time it is used, so an organization may have to connect to
  Atlassian again.

An older version starts on the database of a newer one too, as it does after a rollback on Railway,
but it may not understand everything there. Its log then says what is newer and which copy to go
back to.

## Development

```bash
scripts/test-rust.sh --workspace
```

The script forwards its arguments to `cargo test`. It keeps each run's temporary databases,
uploads and repositories in a separate directory and removes it even when a test fails.
The build cache stays in place. On systems without Bash, use `cargo test --workspace`.

```bash
(cd web && npm run dev)
```

The dev server proxies `/api` to a team-hub running on port 8080. Tests use no network:
other systems are faked on a local port. `cargo test` also regenerates the TypeScript types
in `web/src/bindings/` from the Rust ones.

## Layout

| Path | What it is |
|---|---|
| `crates/hub-core` | Rules and types; no network, no disk. Shared by everything. |
| `crates/hub-app` | SQLite store, sign-in, services, the module host. |
| `crates/hub-server` | HTTP API, live stream, serves the interface. The `team-hub` binary. |
| `modules/<id>` | One optional feature each: Rust crate in `src/`, screens in `web/`. |
| `web` | The interface: React, TypeScript, Vite. Polish and English. |
| `apps/desktop` | The desktop app: `core` (no window; also the `hub` command line), `src-tauri` (the window), `ui`, `sidecar` (runs the agent). |
| `integrations/e2e-reporter` | Reporter that sends e2e test runs to team-hub. |
| `e2e` | End-to-end tests of team-hub itself, written with the e2e framework. |
| `legal/teamhub.pl` | The terms and the privacy policy of teamhub.pl. They are in the image, but show only where `TEAM_HUB_LEGAL_DIR=/app/legal/teamhub.pl` says so: an instance of your own brings its own texts. |

How a version of the server is released is in [docs/server-releases.md](docs/server-releases.md).
How the pieces fit, where work runs (requests on blocking threads, Rayon for parallel reads
and computation, serial writes) and the safety rules are in [docs/architecture.md](docs/architecture.md).

## The query language

```
project = WEB AND sprint in openSprints() AND assignee = currentUser()
type = Bug AND priority >= High AND created >= -7d ORDER BY priority DESC
text ~ "kod pocztowy" AND category != done
category = done AND pr = open            -- with the github module
drift is not empty                        -- status and code disagree
cf.severity = High AND cf.cost > 1000     -- a project's own fields, by their keys
```

Fields: `project`, `key`, `type`, `status`, `category`, `priority`, `assignee`, `reporter`,
`watcher`, `label`, `component`, `sprint`, `version`, `parent`/`epic`, `points`, `text`,
`summary`, `description`, `comment`, `created`, `updated`, `resolved`, `due`, plus whatever
enabled modules add: among them `pr`, `drift`, and `cf.<key>` for each field a project has
defined (Project settings → Custom fields shows the keys). Plain words search the text; a bare
key opens the issue.

## What it does not do yet

Known gaps in what is there:

- Tested only against local fakes, never against the real thing: company-managed Jira
  projects, Jira Server and Data Center, Confluence, GitLab, and identity providers for single sign-on
  (the real Jira Cloud has been tried with team-managed projects).
- Single sign-on is off until whoever runs the server switches it on, and teamhub.pl does not offer it. The
  desktop app connects with such an account through the browser, but the pages of TeamHub in its window open only
  with a password.
- With GitLab there are no agent runs in code, no test jobs and no delivery of verified tests,
  no page of a merge request (its links open GitLab), and nobody links an account of their own:
  the organization connects with one token.
- No person has used the desktop app on Windows, and the installers for Intel Macs and for
  Linux were not tried by a person. On macOS the sandbox of an agent's shell, the tray and
  the system notifications are unverified.
- The published image of the cloud runner has no Claude Code in it: the runner fetches it from the
  npm registry on its first start. An image you build from the repository has it.
- Only HTTP goes out through a proxy (`HTTPS_PROXY`): the server reaches an SMTP server, and storage nodes
  over SSH, directly.
- The server writes English. The interface puts its errors, notifications and status lines
  into Polish as they arrive, from a dictionary the build checks against the server's
  sources. The descriptions of agent tools, which the agent itself reads, stay English.

## Licence

MIT; see [LICENSE](LICENSE).
