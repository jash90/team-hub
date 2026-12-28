# TeamHub on a server of your own

This guide takes a Linux machine with Docker to a TeamHub that people open at an address of yours, over
HTTPS, and then through the years after that: upgrades, copies, and the day a copy is needed. What each
part of TeamHub does is in the [README](../README.md).

Two containers run: the server, and [Caddy](https://caddyserver.com) in front of it, which gets the
certificate and renews it. Everything the server keeps is in one Docker volume, `team-hub-data`. The files
that start them are in [`deploy/`](../deploy).

- [What you need](#what-you-need)
- [Install](#install), [the first visit](#the-first-visit), [mail](#mail) and [GitLab](#gitlab)
- [Settings](#settings), [a name only your network knows](#a-name-only-your-network-knows),
  [another proxy in front](#another-proxy-in-front) and [a proxy on the way out](#a-proxy-on-the-way-out)
- [Upgrade](#upgrade) and [go back to the older version](#go-back-to-the-older-version)
- [Back up](#back-up), [restore](#restore) and [what to do again after going back](#what-to-do-again)
- [More than one organization](#more-than-one-organization) and [a runner](#a-runner)
- [What the server connects to](#what-the-server-connects-to) and [limits](#limits)
- [An instance open to strangers](#an-instance-open-to-strangers)

## What you need

- A Linux machine, amd64 or arm64, with [Docker Engine](https://docs.docker.com/engine/install/) 27 or
  newer and its Compose plugin.
- 1 GB of free memory to begin with. An empty instance takes less than 100 MB. The one thing that takes
  much more is comparing the files that tests download, up to 2 GB each time
  ([`TEAM_HUB_COMPARISONS`](../README.md#running-it)).
- 10 GB of free disk to begin with. The server takes no more uploads once less than 2 GB is free.
- A name for it, such as `hub.example.com`, whose DNS record leads to the machine, and ports 80 and 443
  open to the internet: that is how Caddy gets the certificate. Without that, see
  [a name only your network knows](#a-name-only-your-network-knows).

## Install

1. Download the three files of the newest version. Its number is on
   [the image's page](https://github.com/jash90/team-hub/pkgs/container/team-hub).

   ```bash
   mkdir team-hub && cd team-hub
   version=1.0.0
   files=https://raw.githubusercontent.com/jash90/team-hub/server-v$version/deploy
   curl -fsSL $files/compose.yml -o compose.yml
   curl -fsSL $files/Caddyfile -o Caddyfile
   curl -fsSL $files/.env.example -o .env && chmod 600 .env
   ```

   Every command below is meant for this folder.

2. Make a setup token, and write it into `.env` with the name of your server:

   ```bash
   openssl rand -hex 16
   ```

   ```
   TEAM_HUB_HOST=hub.example.com
   TEAM_HUB_SETUP_TOKEN=what the command printed
   ```

   Whoever creates the first account is asked for the token. That account is the administrator's, so
   without it the instance would belong to whoever finds the address first.

3. Start it:

   ```bash
   docker compose up -d
   docker compose logs team-hub
   ```

   The log ends with `team-hub 1.0.0 listening on …`. Both containers start again by themselves after a
   restart of the machine.

4. Open `https://hub.example.com`. When the browser finds no certificate there, `docker compose logs
   caddy` says why: mostly the DNS record, or a closed port 80 or 443.

## The first visit

The page asks for the setup token, your name, address and password, what your organization is called, and
who the instance is for: your company, where people come in by invitation, or others too, where anybody
may register ([what the answer changes](../README.md#running-it)). Example projects are there to look
around in; leave them out for real work.

Then, in this order:

1. [Mail](#mail), or decide to do without.
2. People: Settings → Organization, [as described here](../README.md#inviting-people).
3. The code: Settings → GitHub makes a GitHub App for this instance. Or [GitLab](#gitlab).
4. [A backup](#back-up) that runs by itself.

## Mail

Settings → E-mail, with an account at Resend or your own SMTP server:
[how each works](../README.md#e-mail). What that section passes to `docker run` goes into
[`.env` and `compose.override.yml`](#settings) here. Without mail TeamHub works too: you hand invitation
links over yourself, and print a link for a forgotten password:

```bash
docker compose exec team-hub team-hub reset-password anna@example.com
```

## GitLab

For code on gitlab.com or on a GitLab of your own. It is off until you switch it on, and while it is off the
server connects to no GitLab. teamhub.pl does not offer it. It has been tried only against a stand-in, never
against a real GitLab, and [some things work with GitHub alone](../README.md#what-it-does-not-do-yet).

1. You switch GitLab on in Settings → Modules.
2. An owner of an organization enters its address and an access token in Settings → GitLab. Make the token for an
   account of its own, a member only of the projects you want to show.
3. An administrator of a project connects its projects of GitLab in Project settings → GitLab. What then moves the
   issues is set in Project settings → Code.

With the scope `read_api` each project is read every ten minutes. With the scope `api`, and the role Maintainer in
the project, TeamHub adds a webhook there, and changes arrive at once. The project says which of the two it is, and
why. Once you have put right what it names, press Sync now on the project's page Code; by itself TeamHub tries
again within a day. The webhook is all that TeamHub writes to GitLab.

**A GitLab in your own network**: name its host in `TEAM_HUB_ALLOWED_PRIVATE_HOSTS`. It sends webhooks into that
network only once its administrator allows them, in Admin → Settings → Network → Outbound requests. It also has
to reach the `https://` address of this server, and to trust its certificate.

**Webhooks that stay**: TeamHub removes its webhook when somebody disconnects the project of GitLab or the
organization from GitLab, and with an organization that is deleted. When GitLab does not let it, the page says so.
Deleting a project of TeamHub leaves the webhook in GitLab, so disconnect its projects of GitLab first. What such
a webhook sends does nothing here; remove it on GitLab, in the project's Settings → Webhooks.

## Single sign-on

People sign in with their company account, at a provider that speaks OpenID Connect:
[who gets in, and what it reaches](../README.md#signing-in-with-a-company-account). It is off until you switch it
on, and while it is off the server asks no provider. teamhub.pl does not offer it. It has been tried only against
a stand-in, never against a real provider.

1. You add `TEAM_HUB_SSO=on` to `.env` ([Settings](#settings)). A provider in your own network has to be named in
   `TEAM_HUB_ALLOWED_PRIVATE_HOSTS` as well.
2. At the provider, somebody makes a web application for TeamHub, with the authorization code flow, the redirect
   address from Settings → Single sign-on and `email` in the ID token.
3. An owner of the organization, signed in with their password, enters its issuer, client ID and client secret in
   Settings → Single sign-on, and tests the sign-in.
4. The owner adds the domains of the company's addresses, each with a TXT record in DNS. Where DNS does not reach,
   you vouch for a domain on the same page instead, as the instance's administrator and an owner there.
5. The owner lets the people sign in this way, and says whether whoever comes from the provider may join.
6. If members are to get in only this way, the owner says so on the same page, with their password. The page says
   what that ends and what it does not.

Worth knowing before you start:

- **Somebody leaves the company:** remove them from the organization in TeamHub too. Without access at the provider
  they do not sign in again, but their API tokens and connected apps keep working.
- **Another application at the same provider:** Entra ID, for one, then knows everybody by another number. Remove
  the provider and enter it again instead of changing the client ID, or those who signed in before are turned away.
- **The provider stops working** while members get in only through it: an owner signs in with their password and lets
  the members' passwords in again. An owner without one asks for a new one on the sign-in page, or you print it
  with `reset-password`, as for [any account](#mail).
- **A member's own account** stays theirs while they get in only through the provider: with their password they open it
  alone, to join another organization, change their address or delete it. You delete no such account for them.
- **Somebody's company account was made anew** at the provider: TeamHub takes it for another person's. They sign in
  with their password and disconnect the old one in Settings → Profile; while members get in only through the
  provider, an owner lets passwords in for that moment.
- **Without mail** no address gets confirmed. Whoever has a password then connects the company account in
  Settings → Profile once, and somebody who came from the provider, was removed and is invited again needs
  [a password link you print](#mail) first.

## Settings

Most of them are in the app, under Settings, and need nothing here. The rest are
[variables of the server](../README.md#running-it). Write the ones you want into `.env`, then:

```bash
docker compose up -d
```

`compose.yml` sets `TEAM_HUB_BASE_URL`, `TEAM_HUB_SETUP_TOKEN` and `TEAM_HUB_CLIENT_IP_HEADER` itself.
Leave that file as it is, so that you can replace it with a newer one. A folder or a file the server has
to see goes into `compose.override.yml` beside it, which Docker adds by itself. This one brings your own
terms and privacy policy, and your company's own certificate authority:

```yaml
services:
  team-hub:
    volumes:
      - ./legal:/legal:ro
      - ./company-ca.pem:/ca.pem:ro
```

with these lines in `.env`:

```
TEAM_HUB_LEGAL_DIR=/legal
TEAM_HUB_CA=/ca.pem
```

`TEAM_HUB_CA` is for servers whose certificates your company issued itself: your Jira, Confluence, GitLab or
GitHub Enterprise Server, say, or your mail server. The public authorities count as before.

When `docker compose up` says that it cannot create the network with IPv6, as it may where the kernel of the
machine has none, switch IPv6 off in the same file:

```yaml
networks:
  default:
    enable_ipv6: false
```

`docker compose stop` and `docker compose start` stop the server and start it. `docker compose down`
removes the containers and keeps the data; **`docker compose down -v` deletes the data too.**

If TeamHub already runs on this machine from the [`docker run` of the README](../README.md#in-a-container),
that container has to go before step 3 of the installation, and what it was started with goes with it. So look
at that first:

```bash
docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}{{range .Mounts}}{{println .Source .Destination}}{{end}}' team-hub
```

Copy every variable you gave it into `.env`, and every folder and file but `/data` into
`compose.override.yml`. `TEAM_HUB_SECRET_KEY` matters most: without it nobody can read the stored keys and
tokens again. Then `docker rm -f team-hub`. The volume has the same name, so everything in it is there. Compose
says that it did not create the volume, and goes on.

### A name only your network knows

No public authority gives a certificate for a name the internet does not know. Two ways around it:

**Caddy signs it.** For a name that ends in `.internal`, `.local` or `.home.arpa` it does so by itself. For
any other, take the `#` away from `tls internal` in `Caddyfile` and run `docker compose restart caddy`.
Browsers warn until they trust Caddy's own authority. This is its certificate, for every computer that
opens TeamHub. A server restored on another machine has a new one:

```bash
docker compose cp caddy:/data/caddy/pki/authorities/local/root.crt teamhub-ca.crt
```

**Your company has a certificate for it.** Put the two files into a folder `certs`, write
`tls /certs/hub.crt /certs/hub.key` in place of `#tls internal`, and add the folder in
`compose.override.yml`, then run `docker compose up -d` and `docker compose restart caddy`:

```yaml
services:
  caddy:
    volumes:
      - ./certs:/certs:ro
```

### Another proxy in front

The server counts tries to sign in, to register and to reset a password for each address, and takes that
address from Caddy. With a CDN or another proxy in front of Caddy, all callers have that proxy's address:
they share one limit, and a stranger who uses it up locks everybody out. So name the proxy's addresses at the
top of `Caddyfile`, pass on the caller's, and run `docker compose restart caddy`:

```
{
	servers {
		trusted_proxies static 192.0.2.0/24
		trusted_proxies_strict
	}
}

{$TEAM_HUB_HOST} {
	reverse_proxy team-hub:8080 {
		header_up X-Forwarded-For {client_ip}
	}
}

# What was below stays.
```

Never publish port 8080 of the server beside Caddy: whoever reaches it chooses the address they are
counted under.

### A proxy on the way out

Where an HTTP proxy is the only way out of your network, name it in `.env`, with the hosts the server is to
reach without it:

```
HTTPS_PROXY=http://proxy.corp.local:3128
NO_PROXY=.corp.local
```

After `docker compose up -d` the first lines of `docker compose logs team-hub` name the proxy. Every HTTP request
to [what the server connects to](#what-the-server-connects-to) goes through it. An SMTP server and storage nodes
do not: the firewall has to let the server reach them directly. How to write a user name and a password, and what
else the two variables take, is [in the README](../README.md#running-it).

**What the proxy has to allow**: `CONNECT` to port 443 of those addresses, and to the port of any address of your
own. The server asks for `CONNECT` for an `http://` address too, and some proxies allow that for port 443 alone.

**What your DNS has to do**: answer. The server looks a name up before it asks the proxy for it, and goes on when
the name is not known. Where outside names get no answer at all, each new connection waits up to five seconds.

**What the proxy has to refuse: your internal network.** The owners of an organization enter addresses the server
then connects to. Without a proxy the server makes sure by itself that none leads into your network. With one, it
still refuses, before it asks the proxy, every address and every name that it sees lead there, also after a
redirect. But the proxy looks the name up once more, so the server can no longer promise it for a name that only
the proxy can look up, or for one that leads elsewhere a moment later. Have the proxy refuse connections to
this server, to your internal ranges and to `169.254.169.254`, where clouds hand out their credentials.

**Hosts in your own network**: the server reaches those that `TEAM_HUB_ALLOWED_PRIVATE_HOSTS` names without the
proxy. One that is allowed there only by the range its address is in goes through the proxy, unless `NO_PROXY` has its
name too. `NO_PROXY` alone allows nothing.

Caddy, Docker itself and a runner do not read `.env` for this: each has proxy settings of its own
([the runner's](cloud-runner.md#configuration-environment)).

## Upgrade

1. Read *Before you upgrade* in the [changelog](../CHANGELOG.md), for every version after yours.
2. [Back up](#back-up), and take the copy off the machine. The server also copies its database by itself
   before a new version changes it. Do it with the script you run every night, if it has the line about
   [deleted accounts](#what-to-do-again): the log it reads goes with the container in step 4.
3. When the changelog says that `compose.yml` or `Caddyfile` changed, download them. Your `.env` stays, and the
   new `Caddyfile` gets another name, because yours may have lines of your own:

   ```bash
   version=1.1.0
   files=https://raw.githubusercontent.com/jash90/team-hub/server-v$version/deploy
   curl -fsSL $files/compose.yml -o compose.yml
   curl -fsSL $files/Caddyfile -o Caddyfile.new
   diff Caddyfile Caddyfile.new
   ```

   Write your lines into the new one and put it in the place of the old: `mv Caddyfile.new Caddyfile`. Caddy
   reads it after the next step, with `docker compose restart caddy`.
4. Write the new number into `.env`, `TEAM_HUB_VERSION=1.1.0`, and:

   ```bash
   docker compose pull
   docker compose up -d
   docker compose logs team-hub
   ```

   People see an error page for the seconds the server takes to start again. `pull` brings Caddy's fixes
   too, so run these commands, after step 2, from time to time without a new number as well.
5. Settings says at the bottom which version runs.

## Go back to the older version

The older version starts on the changed database too. Set `TEAM_HUB_VERSION` back, run `docker compose up -d`,
and nothing written since is lost. But it may not understand everything it finds: its log and *Going back*
in the changelog say what that means. Use it to get people working, not for long.

To undo the upgrade whole, and lose what was written since:

1. Do steps 1 and 2 of [Going back to a copy](../README.md#going-back-to-a-copy), as they are written there. The
   copy is the newest one that ends in `-before-migrating.db`.
2. Set `TEAM_HUB_VERSION` back in `.env` and run `docker compose up -d`.
3. [Do again](#what-to-do-again) what was undone.
4. Look around, then delete the database you put away. It holds what people deleted, and nothing else removes it:

   ```bash
   docker compose exec team-hub sh -c 'rm -r /data/replaced-*'
   ```

## Back up

The server copies its database every day and before each upgrade, and keeps
[seven daily copies](../README.md#copies-of-the-database). They are on the same disk, so they help after a
mistake and not after a broken disk. A [whole backup](../README.md#backups) is the database, the files and
the instance key, somewhere else:

```bash
mkdir -p backup && chmod 700 backup
copy=$(docker compose exec -T team-hub team-hub backup)
docker compose cp team-hub:$copy backup/team-hub.db
docker compose exec -T team-hub rm $copy
docker compose exec -T team-hub sh -c 'tar -C /data --exclude=./backups --exclude="./replaced-*" --exclude="./team-hub.db*" --exclude=./secret.key -cf - . || [ $? -eq 1 ]' > backup/files.tar
tar --exclude=./backup --exclude=./secret.key --exclude=./runner.env -cf backup/settings.tar .
```

All of it works while people do. When a file comes or goes meanwhile, `tar` says so and ends with 1. That is no
failure: the copy of the database, made before, does not know the new file, and a deleted one is only missing.
The last line takes what is in this folder: `.env`, `Caddyfile` and what you added, the private key of your
company's certificate too. It leaves out `runner.env`: what [a runner](#a-runner) signs in with is
quickly made again.

Put these lines into a script that starts with `set -e` and a `cd` to this folder, have `cron` run it every
night, and send the folder `backup` to another machine with the tool you use for that. After the line that
starts with `copy=` the script needs one more. Without it a night that fails halfway, on a full disk say,
leaves its copy of the database in the volume, where nothing removes it:

```bash
trap 'docker compose exec -T team-hub rm -f $copy' EXIT
```

With so many files that a new archive every night is too much, have the tool copy them from the volume's own
folder instead (`docker volume inspect team-hub-data` says where it is).

The instance key never changes, so copy it once, and keep it **apart from the rest**, in a password manager
say. Whoever has both can read the stored keys and tokens of every organization; without it a restored
server has to be given all of them again.

```bash
docker compose exec -T team-hub cat /data/secret.key
```

If you gave the server its key in `TEAM_HUB_SECRET_KEY`, it is in `.env` and not in that file. Then add
`--exclude=./.env` to the line that makes `settings.tar`, and keep a copy of `.env` apart instead.

Settings → Storage shows the newest daily copy. [Try a restore](#try-a-restore) once, before you need it.

## Restore

On a new machine, or after the volume is gone. When it is only to try it out, and the real server still runs,
[one thing more](#try-a-restore) comes between steps 2 and 3.

1. Make a folder `team-hub`, put the folder `backup` into it, and the instance key as a file `secret.key`.
   There, take the settings out:

   ```bash
   tar -xf backup/settings.tar
   ```

   If you kept `.env` apart because the key is in it, put it back here too. There is no `secret.key` then: leave
   out the line with it below.
2. If `.env` has the line `COMPOSE_PROFILES=runner`, delete it: what the runner signs in with is not in the backup. Once
   the server works, make a new one in place of the old, and do steps 2 and 3 of [a runner](#a-runner) again.
3. Make the containers without starting them, fill the volume, and start:

   ```bash
   docker compose up --no-start
   docker compose cp backup/team-hub.db team-hub:/data/team-hub.db
   docker compose cp secret.key team-hub:/data/secret.key
   docker compose cp - team-hub:/data < backup/files.tar
   docker compose up -d
   ```

4. When the machine has another address than the old one, change the DNS record. Sign in, open an
   attachment, then delete `secret.key`.
5. [Do again](#what-to-do-again) what was undone since the copy.

On a machine where the volume has a database already, that is
[going back to a copy](../README.md#going-back-to-a-copy).

### Try a restore

Do it on another machine: here the copy would have the names of the real server's container and volume. As soon
as it starts, the copy sends the mail that was waiting and writes to Jira, as the real server does. So give it
no way out **after step 2 and before step 3**: write `TEAM_HUB_HOST=try.internal` into `.env`, and add this to
`compose.override.yml`, which the backup may have brought already:

```yaml
networks:
  default:
    internal: true
```

To open it, let the `hosts` file of your computer lead `try.internal` to that machine. Afterwards remove it
there with `docker compose down -v`, and delete the folder: both hold everybody's data.

### What to do again

A copy knows nothing of what happened after it. The README says
[what comes back, and why](../README.md#going-back-to-a-copy). This is what to do about it, right after the
start:

1. **Delete the accounts again** that were deleted since. Their people asked for it.
2. **Suspend again** the organizations and accounts you suspended since, and restore the ones you restored.
3. **Look at registration and the limits** in Settings → Limits. If you closed registration since, it is
   open again.
4. **Ask the owners** of organizations to look through their people: whoever was removed since is back. An
   organization they deleted since is back too.
5. **Ask everybody** to look at Settings → API tokens, and owners at the credentials on the Runners page:
   what they revoked since works again. Whoever changed a
   leaked password has the leaked one again, so send them a link for a new one.
6. **Connect to Atlassian again** where Settings → Atlassian says so.

The first two need a list that is not in the copy. Keep one away from this machine: whom you suspended and
why, and which accounts were deleted. The server's log names those by number. It goes with the container at
every upgrade, so add this line to the script that runs every night:

```bash
docker compose logs --no-color --since 25h team-hub | grep -E 'deleted (their )?account' >> backup/deleted-accounts.txt || true
```

This shows whose number it is, in the restored database:

```bash
docker run --rm -v team-hub-data:/data alpine sh -c "apk add -q sqlite && sqlite3 /data/team-hub.db 'SELECT id, name, email FROM user WHERE id IN (12, 15)'"
```

## More than one organization

One instance holds as many as you like, each cut off from the others:
[how you found another](../README.md#more-than-one-organization-on-your-own-instance). There is one
administrator's view of all of them, one database and one backup.

## A runner

Refining, summarising and triage run in the server. Agents that change code, and end-to-end tests, need a
[runner](runners.md). The first one is the desktop app on somebody's computer, which needs nothing here. A
runner that works for everybody, day and night, is a third container of this file:

1. On the Runners page make a credential for it, as an owner of the organization, and let it take agent runs,
   which only the instance's administrator can: such a runner is handed the model key of whoever asks for a
   run. It works for that organization alone and in nobody's name
   ([what a credential does](runners.md#a-shared-runners-own-credential)).
2. Write the credential into `runner.env` beside `compose.yml`, with any other
   [setting of the runner](cloud-runner.md#configuration-environment):

   ```
   TEAM_HUB_TOKEN=thr_…
   ```

   ```bash
   chmod 600 runner.env
   ```

3. Add `COMPOSE_PROFILES=runner` to `.env`, and run `docker compose up -d`. Docker fetches the runner's image,
   published with every version of the server from 1.0.0 on, and an upgrade brings the new one with the server's.
   On its first start the runner fetches Claude Code from the npm registry into its volume, which takes a minute
   and about 1 GB there, of which 400 MB stay;
   [what it does when it cannot](cloud-runner.md#claude-code-in-the-published-image).
4. `docker compose logs runner` says what it takes, and the Runners page shows it. Here its agents work without
   a shell, and it takes no Codex runs: [both need a sandbox](cloud-runner.md#engines) that Docker does not allow
   by default. [What gives them one](cloud-runner.md#a-shell-for-claude-code) is a step on the host and one here.

A runner that signs in with an administrator's API token goes on working. To give it a credential, update it
first and switch it while it carries out nothing: it becomes a new runner
([the steps](runners.md#a-shared-runners-own-credential)).

It runs the code of your repositories, so it belongs on a machine you trust with that, and with the credential.
That need not be this one: [a runner elsewhere](../apps/runner/README.md#anywhere-else) does the same.

A `compose.yml` with `build:` under `runner` is from before the image was published, and builds the runner on
your machine. Replace it with [the one of your version](#upgrade): the runner keeps its volume, and with it its
name on the Runners page and its clones. `docker image rm team-hub-runner:1.0.0` then removes the image it built.

## What the server connects to

Nothing calls home: the server asks nobody for updates, sends no statistics, and never connects to
teamhub.pl. It connects only to what you or the owners of an organization set up:

| To | When |
|---|---|
| `api.resend.com`, or your SMTP server | mail is set up |
| `api.github.com` and `github.com`, or your GitHub Enterprise Server | the GitHub App is set up |
| `gitlab.com`, or the address of your GitLab | you switch the module on and an organization connects it |
| `auth.atlassian.com`, `api.atlassian.com`, or the address of your Jira or Confluence | an organization connects them |
| `api.anthropic.com`, `api.openai.com`, `openrouter.ai`, `api.z.ai`, or an address of your own | an organization sets up a model |
| the identity provider of an organization, and `dns.google` or the resolver in `TEAM_HUB_DNS_URL` | you switch single sign-on on and an organization enters its provider or a domain |
| a storage node, over SSH | you add one in Settings → Storage |

An address in your own network is refused until `TEAM_HUB_ALLOWED_PRIVATE_HOSTS` names it, and a certificate
your company issued itself until `TEAM_HUB_CA` names the file with its authority ([Settings](#settings)).
With [a proxy on the way out](#a-proxy-on-the-way-out) all of it goes through the proxy, but for an SMTP server and
a storage node.
Beside the server, Caddy asks Let's Encrypt or ZeroSSL for the certificate, Docker fetches images from
`ghcr.io` and Docker Hub, and a runner connects to [more](cloud-runner.md).

GitHub, GitLab and Jira send their events to the address of your server. At one they do not reach none
arrive, and TeamHub asks them instead: GitHub and GitLab every ten minutes, Jira every five.

## Limits

- **One server, one machine.** The database is a file (SQLite): two servers cannot share it, and it belongs
  on a local disk and not on a network share.
- **Only HTTP goes out through a proxy.** The server reaches an SMTP server and a storage node directly, also with
  [a proxy on the way out](#a-proxy-on-the-way-out). Where that proxy is the only way out, send mail through Resend.
- **TeamHub's pages in the desktop app's window open only with a password.** With a company account the app
  connects through the browser, and those pages are read there. [What else is missing](../README.md#what-it-does-not-do-yet).

## An instance open to strangers

An instance where anybody may register, as teamhub.pl is, needs more than one for people you know. Before
you share its address:

1. **Mail first.** Only with mail do people confirm that an address is theirs, and get a new password
   without you.
2. **Open registration** if you did not at the first visit: Settings → Limits.
   [What a new account can do](../README.md#signing-up). Visitors then see the page about TeamHub at `/`;
   `TEAM_HUB_LANDING=on` keeps it there while registration is closed for a time.
3. **Your terms, privacy policy and contact.** `TEAM_HUB_LEGAL_DIR` names [the folder](#settings) with your texts,
   `TEAM_HUB_CONTACT` says where people write to you. Whoever registers accepts the terms.
4. **The callers' addresses.** The limits on registering and signing in count for each address. Caddy tells it
   to the server, and `compose.yml` has that set up. Check it when there is
   [another proxy in front](#another-proxy-in-front).
5. **Room.** Every new organization may store 5 GB. Set what you can give in Settings → Limits, with the other
   limits, and give single organizations more or less in Settings → Storage.
6. **GitHub.** The App that Settings → GitHub makes is public, so every organization can install it on its own
   repositories. Leave it public.
7. **Atlassian.** Organizations connect with one click only when you make an Atlassian app and
   [turn on sharing](../README.md#atlassian-cloud) for it. Until then they use an API token of their own.
8. **Runners.** A runner works for one organization. The others run
   [one of their own](../apps/runner/README.md#for-one-organization-on-somebody-elses-instance), or the desktop app.

**When somebody abuses it**, Settings → Organizations suspends an organization, which can then only be read,
or an account, which is signed out at once. [What each does](../README.md#several-organizations). For a wave of
new accounts, close registration: everybody who is in stays in.

One thing is left to you then. The accounts without a password that only a deleted organization had go with it,
but not one you suspended. Delete that one yourself, in the list of suspended accounts there, within the time your
privacy policy gives (60 days after the organization at teamhub.pl). Its address then stays closed to new accounts.
If you restore it instead, it goes by itself within the hour.

**What you see of them.** In the app the administrator sees who owns an organization, with their addresses, how
many people it has, what its projects are called and what its files take, how much AI it uses, and the
addresses that mail does not reach. No issue, no page and no other person. Whoever has this machine or a copy
of the database can read everything in it, though. Your privacy policy has to say who that is.

**What the privacy policy has to say besides:**

- where the server is, where the backups go, and who runs both;
- to whom data goes from the server: the mail service, and the
  [systems an organization connects](#what-the-server-connects-to);
- what becomes of IP addresses: the server counts tries by them in memory, and stores one while a desktop app
  waits to be connected to an account, and when an app registers itself to act for people. Caddy writes one
  into its log only when the server did not answer;
- [what stays of a deleted account](../README.md#several-organizations), and for how long;
- that a deleted organization is kept for 7 days, that the accounts without a password that only it had go with
  it, and that what was deleted stays in the server's own copies for
  up to 30 days, and in your backups for as long as you keep them. Choose that time, and delete older ones.

**Watch it from outside.** `https://hub.example.com/api/bootstrap` answers while the server works. Settings →
E-mail says when mail stands still, and Settings → Storage when the disk or the copies need you.
