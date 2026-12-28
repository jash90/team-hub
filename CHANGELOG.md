# TeamHub server

TeamHub is an issue tracker for software teams that runs on your own server: projects, boards and
sprints, a knowledge base, the code on GitHub, end-to-end tests and coding agents, in one program
with its data in one folder. This page is for whoever runs that server: what each version brings, and
what to know before you upgrade. The versions after this one are in
[the repository](https://github.com/jash90/team-hub). The desktop app has versions and
[release notes](https://github.com/jash90/team-hub/releases) of its own.

## 1.1.0

### New

- **Signing in with a company account.** With `TEAM_HUB_SSO=on` an organization's owners enter its identity
  provider (OpenID Connect: Entra ID, Google Workspace, Okta, Keycloak and others), prove the company's domains and
  let people sign in there, beside their passwords. They also choose whether whoever comes from the provider may
  join without an invitation, and whether members get in only this way; owners and you keep your passwords, and a
  member's password still opens their own account, with nothing of the company in it. It is off until you switch it
  on, and while it is off the server asks no provider. It has been tried only against a stand-in, never against a
  real provider.
  [How to set it up](https://github.com/jash90/team-hub/blob/main/docs/self-hosting.md#single-sign-on).

## 1.0.0

The first version of the server with a number: until now every build called itself 0.1.0. What is new
is told from a server built from source in the middle of December 2026.

### New

- **A ready image.** `ghcr.io/jash90/team-hub:1.0.0`, for amd64 and arm64, so you no longer have to
  build it yourself. In it, `team-hub` followed by a command works by that short name:
  `docker exec <container> team-hub backup`.
- **A ready image of the cloud runner**, `ghcr.io/jash90/team-hub-runner`, for amd64 and arm64: it comes out with
  every version of the server, from this one on, under the same number. It takes agent runs and test jobs
  where nobody's computer is on, and you no longer have to build it. It has no Claude Code in it, because its
  licence does not say that we may pass it on: the runner fetches it from the npm registry on its first start,
  and works on test jobs and with Codex until then.
  [How to start it](https://github.com/jash90/team-hub/blob/main/docs/self-hosting.md#a-runner).
- **A guide for running your own server**, with a compose file that puts HTTPS in front of it: installing,
  upgrading, going back, backing up and restoring, and what an instance open to strangers needs. A server
  you started with `docker run` as the README had it moves there with its data, once you have copied
  the options you gave it.
  [The guide](https://github.com/jash90/team-hub/blob/main/docs/self-hosting.md).
- **The server says its version**: at the bottom of Settings, with this page beside it, in the log when
  it starts, and as `team-hub --version`.
- **The first visit asks who the instance is for**: for your company, where people come in by invitation,
  or open to others, where anybody may register. It also asks what your organization is called; until now
  it started as "team-hub". You change both later in Settings. An instance that is set up already is not
  asked, and scripts that call `POST /api/setup` work as before.
  [What the form asks](https://github.com/jash90/team-hub#running-it).
- **Copies of the database.** The server makes one every day and one before an upgrade changes the
  database, into `backups/` in the data directory. `team-hub backup` makes one whenever you want, also
  while the server runs, and lists what else a whole backup needs. Settings → Storage shows the newest
  copy and warns when it is late.
  [What a whole backup is, and how to go back to a copy](https://github.com/jash90/team-hub#backups).
- **A private instance opens on its sign-in.** The page that presents TeamHub to strangers shows only
  while anybody may register, unless you say otherwise.
- **Your own terms, privacy policy and contact.** Give the server a folder with your texts, and they are
  linked from the sign-in and from Settings; whoever makes an account then accepts the terms. The server
  records which version they accepted and when, and keeps its text: you see both by the account in
  Settings → Organizations. Accounts made before this version have no record, and the page says so.
  Mailed invitations link the privacy policy.
- **A forgotten password** no longer needs you: the sign-in page mails a link to the address of the
  account. On an instance that sends no mail it names the command to run, `team-hub reset-password`.
- **Suspending an organization.** Settings → Organizations lists every organization with its owners and
  the space its files take. There you suspend one, with a reason its people read, and restore it. While
  it is suspended its data can only be read. Its owners are mailed the reason.
- **Suspending an account.** On the same tab you find an account by its exact address, suspend it and
  restore it. The person is signed out at once, and their API tokens, connected apps and runners stop.
  They are mailed the reason you type, so write it for them; their organizations see only that the account
  is suspended.
- **A message to every account.** Settings → Organizations sends a message in Polish and English, say about
  new terms, to all accounts, to the owners of all organizations or to those of one, whatever mail they
  switched off. You see it as it goes out and how many get it before you confirm. The server then sends it
  in the background and shows for 30 days how many it went to and how many it did not reach.
  [How it goes](https://github.com/jash90/team-hub#several-organizations).
- **Deleting your own account**, at the end of Settings → Profile. It goes at once, with the organizations
  nobody else can sign in to; what the person did in the others stays there, signed "Deleted account". The
  last owner of an organization with other people and the last administrator are told whom to hand it to
  first. For somebody who cannot sign in, you delete it on the tab where you suspend accounts.
- **More goes by itself.** With a deleted organization go the accounts without a password that no other
  organization has: people an import from Jira brought, and people invited who never came in. A CSV file
  uploaded from Jira goes after 7 days, and the record of a GitHub App installation nobody has connected
  after 30.
- **Another organization without opening registration.** Settings → Organizations founds one for a
  department or another company: you become its owner, invite the person who will run it, and leave. While
  registration is open, a member founds their own from their profile.
  [How it goes](https://github.com/jash90/team-hub#more-than-one-organization-on-your-own-instance).
- **Invitations without mail.** On an instance that sends no mail an owner who invites somebody gets a link
  to hand over, also for a person who has an account in another organization: they join with that account.
  The link stops working once whoever handed it over no longer owns the organization, and while their
  account is suspended.
- **Inviting somebody straight into a project.** In Project settings → Members an owner of the organization
  types an address and picks a role: whoever accepts the invitation joins the organization and the project.
  Somebody who is in the organization already is added at once, which any administrator of the project can do.
- **The storage an organization gets by default** is set in Settings → Limits, without a restart.
- **A limit of people and of projects.** In Settings → Limits the administrator of the instance sets how many
  people and projects an organization may have: a default for every organization, and another number for
  a chosen one. There is no limit until you set one. An organization that already has more keeps them all; only
  adding is refused, and the message says why and whom to ask.
- **Mail through an SMTP server**, your company's or your mail provider's, or through a Resend account
  as before. You choose in Settings → E-mail and send yourself a test; the settings of the other one stay
  stored. [How to set it up](https://github.com/jash90/team-hub#e-mail).
- **Your company's own certificate authority.** Name a file with it in `TEAM_HUB_CA`, and TeamHub connects
  to servers whose certificates your company issued itself: Jira, Confluence, GitHub Enterprise Server, GitLab, an AI
  provider or a mail server. The public authorities count as before.
  [How to set it](https://github.com/jash90/team-hub/blob/main/docs/self-hosting.md#settings).
- **Out through a proxy.** Where an HTTP proxy is the only way out of your network, name it in `HTTPS_PROXY`, and
  TeamHub reaches GitHub, GitLab, Jira, Confluence, the AI providers and Resend through it. An SMTP server and storage
  nodes it still reaches directly.
  [How to set it, and what the proxy has to refuse](https://github.com/jash90/team-hub/blob/main/docs/self-hosting.md#a-proxy-on-the-way-out).
- **Why mail stands still.** When Resend or the SMTP server refuses the sign-in or the sender, or cannot
  be reached, Settings → E-mail says since when, why, and what to do. While mail is not set up, it lists
  what works differently without it.
- **A guide to runners.** The Runners page tells you, an organization's owner and a member each which
  runner they can use, and gives the commands to start it.
- **Agents' commits carry the name of whoever asked for them.** On a runner in a container without a sandbox an
  agent could not commit at all, so an approved push had nothing to send; with a sandbox it signed commits with a
  name of its own making. The address is the noreply one of the person's linked GitHub account, never the one they
  sign in here with. Update the server and the runner both. Claude Code no longer adds a
  `Co-Authored-By` line of its own.
  [Whose the commits are](https://github.com/jash90/team-hub/blob/main/docs/runners.md).
- **An agent answered at once goes on.** Answering an agent's question within a second or two could end its
  run as failed while the agent worked on. Update the runner, and the desktop app.
- **A run says when the model provider refuses.** With a wrong key, or over a rate limit, Claude Code asks again
  by itself for about three minutes, and the run's page showed nothing until it gave up. It now names the reason
  within seconds. Update the runner, and the desktop app.
- **Claude Code can commit where its sandbox does not start.** Ubuntu 24.04 refuses it, also in a container, and
  every command of the agent then failed. The runner and the desktop app on Linux now try that sandbox when they
  start; where it does not work Claude Code has no shell and commits through TeamHub, and Codex keeps its own.
  On Ubuntu 24.04 an AppArmor profile on the host and an option of the container give it a confined one.
  [What gives it a shell](https://github.com/jash90/team-hub/blob/main/docs/cloud-runner.md#a-shell-for-claude-code).
- **A cloud runner no longer fails runs that name no repository.** It works in the project's repository when
  exactly one is connected. With several, or none, the run waits for the server or for somebody's computer, and
  the form that starts it asks for the repository.
- **A cloud runner's git trusts your company's certificates.** `SSL_CERT_FILE` and `SSL_CERT_DIR` counted for the
  agents alone, and a clone from a server with such a certificate failed. Update the runner; `GIT_SSL_CAINFO` set
  for it goes on working.
- **Credentials for shared runners.** On the Runners page an organization's owner makes a credential that
  signs a shared runner in to that organization alone, in nobody's name and without anybody's API token. The
  administrator of the instance decides whether it takes agent runs as well as test jobs. Runners that sign in
  with an API token work as before. To switch one, update it first, and do it while it carries out nothing: it
  becomes a new runner, so what was sent to it by name has to be sent again.
  Work sent by name to a runner whose credential is revoked ends with the reason, and its requester is told.
  [How to switch a runner](https://github.com/jash90/team-hub/blob/main/docs/runners.md#a-shared-runners-own-credential).
- **An open tab keeps up by itself.** After the server was restarted, or the network was gone, whatever
  is on screen catches up without a reload; until now such a tab could go quiet for good. An issue's page
  also follows its subtasks, linked issues and changes made to many issues at once. A description or a wiki
  page somebody is reading is not replaced: a notification offers the newer version. What somebody is
  typing stays, also when a save is refused.
- **After an upgrade, open tabs offer to load the new version.** The page never reloads by itself. At the
  bottom of Settings you can also ask everybody who has TeamHub open to reload. Tabs opened before this
  version need one reload by hand.
- **Explorations over MCP.** An AI agent connected to TeamHub over MCP reads the history of a project's
  explorations, with their findings, scenarios and files.
- **The address of the app to explore is checked when it is saved.** A test runner opens plain `http://` only on
  its own computer, so an exploration of any other such address failed after everything was installed. It is now
  refused with the reason, in Project settings → Tests and when an exploration or a scenario starts.
- **Custom fields.** In Project settings → Custom fields a project's administrators add fields of text,
  numbers, dates or a list of options to its issues. They are set on an issue, in the form for a new one
  and in bulk changes, and a search finds issues by them (`cf.severity = High`). The module is on from the
  start and shows nothing on issues until somebody adds a field; switch it off in Settings → Modules.
- **Automation rules.** In Project settings → Automation a project's administrators have an issue changed by
  itself when it is created, moves, changes or gets a comment: a rule sets its status, assignee, priority or
  labels, or adds a comment. The module is on from the start and does nothing until somebody makes a rule;
  switch it off in Settings → Modules.
- **Code on GitLab**, on gitlab.com or a GitLab of your own. Its branches, commits and merge requests appear on the
  issues they mention and move them by the project's rules, as those of GitHub do; the tab GitHub in a project's
  settings is now called Code. The module is off until you switch it on in Settings → Modules, and teamhub.pl does
  not offer it. It has been tried only against a stand-in, never against a real GitLab. Agent runs in code, test
  jobs, the page of a pull request and accounts people link work with GitHub alone.
  [How to connect it](https://github.com/jash90/team-hub/blob/main/docs/self-hosting.md#gitlab).

### Before you upgrade

- **The first start changes the database, and copies it before that.** It needs free disk of three
  times the size of the database. Without it the start stops before anything changes and says how much
  is missing; the version you had still starts.
- **Daily copies take disk**: seven stay, each as large as the database, and one is made only where
  nothing else needs the room. Set `TEAM_HUB_BACKUPS=0` if your hosting makes copies already. They lie on
  the same disk as the database, so keep one elsewhere too.
- **What somebody deletes stays in the copies** the server made before that, for 30 days at most, and in
  a copy made with `team-hub backup` until you delete it. Check what your privacy policy says, also about
  [what stays of a deleted account](https://github.com/jash90/team-hub#several-organizations).
- **`/` shows the sign-in** on an instance where nobody can register by themselves. To keep the page
  about TeamHub there, set `TEAM_HUB_LANDING=on`. A word that is neither `on` nor `off` (nor `true`,
  `yes`, `1` or their opposites) used to count as `on`, and now stops the start.
- **If the server's environment already names a proxy**, in `HTTPS_PROXY`, `HTTP_PROXY` or `ALL_PROXY` (Docker
  gives a container the one from its client's own settings), requests to GitHub, Jira, Confluence and the AI
  providers now go through it. Until now only those to Resend and Atlassian's sign-in did. `NO_PROXY=*` has
  every request go directly. Otherwise:
  - The proxy has to [refuse your internal network](https://github.com/jash90/team-hub/blob/main/docs/self-hosting.md#a-proxy-on-the-way-out),
    because the server can no longer keep every request out of it alone.
  - Hosts in your network that `TEAM_HUB_ALLOWED_PRIVATE_HOSTS` allows by a range, and not by name, need their
    names in `NO_PROXY`.
  - With several of these variables set, `HTTPS_PROXY` counts first and `ALL_PROXY` last, also for Resend and
    Atlassian's sign-in, where `ALL_PROXY` came first.
  - Anything but the address of an HTTP proxy, a SOCKS proxy among it, now stops the start.
- **New variables**, none of which you have to set: `TEAM_HUB_BACKUPS` (how many daily copies stay),
  `TEAM_HUB_MIGRATION_COPY` (`off` leaves out the copy before an upgrade), `TEAM_HUB_LEGAL_DIR` (the
  folder with your terms and privacy policy), `TEAM_HUB_CONTACT` (where people write to you),
  `TEAM_HUB_CA` (your company's own certificate authority) and `TEAM_HUB_SMTP_CA` (one for the SMTP
  server alone). `HTTPS_PROXY` and `NO_PROXY` count now too.
  [All variables](https://github.com/jash90/team-hub#running-it).
- **If you send mail through Resend with its webhook**, add the events `email.suppressed` and `email.failed`
  to that webhook in Resend. A message to every account then also counts those that Resend took and did not
  send.
- **Runners and desktop apps** keep working as they are: there is nothing to rebuild. A cloud runner whose image
  you built can move to the published one with its volume. If your `compose.yml` has `build:` under `runner`,
  replace the file with this version's.
  [How](https://github.com/jash90/team-hub/blob/main/docs/self-hosting.md#a-runner).
- **Going back.** The version you had starts on the changed database too, but knows nothing of
  suspended organizations: they work again there. Whoever accepts an invitation to a project there joins
  the organization alone. A suspended account stays out, unless somebody sets it a new password by an
  invitation or by `team-hub reset-password`. A deleted account is listed there with the suspended ones:
  do not restore it. Whoever accepts your terms there leaves no record, and the record of an account
  deleted there stays in the database. It gives up a message to every account that is still on its way: do
  not go back in the middle of one. To undo the upgrade whole, put back the copy from before it, which ends in
  `-before-migrating.db`.
