# Releasing the server

The server has a version of its own, apart from the desktop app's: `version` in
`crates/hub-server/Cargo.toml`. Settings, `team-hub --version`, the log and `/api/bootstrap` say it. A
release is a tag, `server-v1.0.0`, on a commit of `main`. The tag makes
[server-release.yml](../.github/workflows/server-release.yml) publish the image
`ghcr.io/jash90/team-hub:1.0.0` for amd64 and arm64.

## Between two releases

The first change after a release that whoever runs a server should know of opens the next version: its
pull request raises the number in `crates/hub-server/Cargo.toml`, in the `hub-server` entry of the
root `Cargo.lock` and where [deploy/compose.yml](../deploy/compose.yml) names the version it starts, and
puts a heading with that number alone at the top of
[CHANGELOG.md](../CHANGELOG.md). Every such change after it adds its lines there, in its own pull
request. CI refuses numbers and a heading that differ, but does not notice a change that nobody wrote
down.

So a server built from `main` or `development` after that says the number of the next release, and the
changelog in its Settings, which it was built with, says what it already has of it.

`deploy/compose.yml` names that release too, before its image is there. Nobody who follows
[docs/self-hosting.md](self-hosting.md) meets that: it has people download the file from the tag of a release.

## The number

- the last part, 1.0.**1**: only fixes;
- the middle one, 1.**1**.0: something new;
- the first one, **2**.0.0: an operator has to do something, or an instance stops working after the
  upgrade: a variable that is gone, a file that moves.

A change that asks for more than the open number says raises it again: 1.0.1, opened by a fix, becomes
1.1.0 with the first new thing.

Leave `version` of `[workspace.package]` in the root `Cargo.toml` alone: the desktop app's lock file
records it, and its builds use `--locked`.

## A release

1. Read the open version in [CHANGELOG.md](../CHANGELOG.md) against what was merged since the last
   release, add what is missing, and see that the number fits all of it. A pull request written before that
   release and merged after it left its lines under the old number: `git diff server-v1.0.0 -- CHANGELOG.md`
   shows them, and they belong under the open one. The changelog is for whoever runs a server:
   what is new, and under *Before you upgrade* whether the database changes, which variables are new or
   read differently, whether runners have to be rebuilt, whether `compose.yml` or `Caddyfile` in `deploy/`
   changed, and what going back takes. Links there are whole addresses, because the text is also read in
   Settings.

   ```bash
   node scripts/check-server-version.mjs server-v1.1.0
   ```

   CI asks the same on every pull request, without the number.

2. Merge that to `development`, try it on the development instance, and merge `development` to `main`.
   Production deploys from `main` by itself.

3. Wait until CI is green on `main`, then tag the commit `main` ends on:

   ```bash
   git fetch origin
   git tag server-v1.1.0 origin/main
   git push origin server-v1.1.0
   ```

4. Look at the run of **Server release** in Actions. It refuses a tag that is not on `main`, whose
   commit CI did not pass on `main`, or that disagrees with the files. It then builds each image on a
   machine of its own kind, starts it, asks it for its version, has it copy its database, and only then
   publishes what it tried. If CI was still running, run the failed job again once it is green. A release
   that failed while it published can be run again too: the number itself is pushed last.

5. After the first release only: the package is private until its owner opens it, so nobody else can
   pull it. On GitHub: the package `team-hub` → Package settings → Change visibility → Public.

6. Once the image can be pulled, raise the number after `version=` in `landing/index.html` and
   `landing/pl/index.html`: the page tells people to install a published version, not the open one.

The image gets the tags `1.1.0`, `1.1` and `latest`. The last two move only to a version that is the
newest of its line, and of all: publishing an older version moves neither back. `1.1.0-amd64` and
`1.1.0-arm64` are the two images the others point to.

## Rules

- **One tag at a time.** Push the next `server-v…` tag once the run of the one before has ended. Releases wait
  for each other, but GitHub keeps only one of them waiting: a third tag cancels the run of the second.
- **No GitHub Release for the server.** The desktop app updates itself from the release marked Latest, and
  the landing page's download button opens it. A server release there would stop every desktop app from
  updating.
- **A published number is never used again.** A mistake found later gets the next number. The workflow
  publishes nothing when the registry has the number already, or does not say whether it has: an old
  run started again, or a tag moved to another commit, cannot change an image that people have pulled.
- **A tag that was refused does not stay.** Unless its number is published, delete it
  (`git push origin :server-v1.1.0`) and put it on the right commit: `latest` waits for the newest tag.
- **The runner's image is not published.** It contains the Claude Agent SDK, which is not ours to pass
  on; people build it from `apps/runner/Dockerfile`.

## A dry run

Actions → Server release → Run workflow does everything but publish, on the branch you choose. A pull
request that changes the workflow, the Dockerfile, `.dockerignore` or `scripts/check-server-image.sh`
does the same by itself. Neither has a token that can write anything. To try an image of your own:

```bash
docker build -t team-hub .
scripts/check-server-image.sh team-hub 1.1.0
```
