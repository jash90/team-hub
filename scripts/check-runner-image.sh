#!/usr/bin/env bash
# Tries the image of the cloud runner that is published (built with CLAUDE_CODE=fetched), from the
# file it is published from: what is in its layers, what it starts, and its first start.
#
#   docker save --output amd64.tar team-hub-runner:amd64
#   scripts/check-runner-image.sh team-hub-runner:amd64 amd64.tar
#
# The release workflow runs it on both kinds of processor before an image is published. It needs
# the npm registry: that is where the first start gets Claude Code from. The runner has no server
# to talk to here, which it says and which changes nothing of what is looked at.
set -euo pipefail

image=$1
file=$2
name=team-hub-runner-check-$$
work=$(mktemp -d)

finish() {
  status=$?
  if [ "$status" != 0 ]; then docker logs "$name" 2>&1 | tail -n 60 || true; fi
  docker rm --force "$name" > /dev/null 2>&1 || true
  docker volume rm --force "$name" "$name-empty" > /dev/null 2>&1 || true
  rm -rf "$work"
  exit "$status"
}
trap finish EXIT

fail() {
  echo "::error::$1"
  exit 1
}

ok() {
  echo "ok  $1"
}

# ---- what is published ----
# Every layer, not the file system they add up to: what a later layer removes is still published.
tar -xf "$file" -C "$work"
layers=$(jq -r '.[].Layers[]' "$work/manifest.json" | sort -u)
[ -n "$layers" ] || fail "$file names no layers"

for layer in $layers; do
  tar -tf "$work/$layer" >> "$work/paths" || fail "the layer $layer cannot be read"
done

if found=$(grep -E 'claude-agent-sdk|@anthropic-ai/claude|(^|/)claude(\.exe)?$|_cacache/content' "$work/paths"); then
  head -n 20 <<< "$found"
  fail 'the image has Claude Code in a layer, or a package cache that may hold it (above)'
fi

ok "no Claude Code in $(wc -w <<< "$layers") layers with $(wc -l < "$work/paths") paths"

# ---- what it starts ----
inside() {
  docker run --rm --network none --entrypoint sh "$image" -c "$1"
}

codex=$(sed -n 's/^ARG CODEX_CLI_VERSION=//p' "$(dirname "$0")/../apps/runner/Dockerfile")
answers=$(inside 'node --version && npm --version && git --version && ffmpeg -version | head -n 1 && codex --version')
grep -qx "codex-cli $codex" <<< "$answers" || fail "the Codex CLI is not $codex: $answers"
ok "$(paste -sd ' ' <<< "$answers")"

inside 'cd /app/licenses && grep -q "Apache License" codex/LICENSE && grep -q "OpenAI Codex" codex/NOTICE && grep -q MIT team-hub/LICENSE \
  && test -s README && test -s /usr/local/LICENSE && test -s /usr/share/doc/ffmpeg/copyright && test -s /usr/share/common-licenses/LGPL-2' ||
  fail 'a licence text is missing'
ok 'the licence texts'

# ---- how it starts ----
# start <volume> <network> [<option of docker run> …]
start() {
  docker rm --force "$name" > /dev/null 2>&1 || true
  docker run --detach --name "$name" --volume "$1:/data" --network "$2" \
    --env TEAM_HUB_URL=http://127.0.0.1:9 --env TEAM_HUB_TOKEN=not-a-token "${@:3}" "$image" > /dev/null
}

said() {
  grep -F "$1" <<< "$(docker logs "$name" 2>&1)" > /dev/null
}

# says <text> [<seconds it may take>]
says() {
  for _ in $(seq "${2:-60}"); do
    if said "$1"; then
      ok "it says: $1"
      return
    fi
    [ "$(docker inspect --format '{{.State.Running}}' "$name")" = true ] || fail "the runner ended before it said: $1"
    sleep 1
  done
  fail "the runner never said: $1"
}

stops() {
  began=$(date +%s)
  docker stop --time 30 "$name" > /dev/null
  took=$(($(date +%s) - began))
  code=$(docker inspect --format '{{.State.ExitCode}}' "$name")
  if [ "$took" -ge 10 ] || [ "$code" != 0 ]; then fail "asked to stop, it took $took s and ended with $code"; fi
  ok "asked to stop, it left within ten seconds"
}

# Without the registry it stays up and says what is missing.
start "$name-empty" none
says 'Claude Code is not announced: it could not be fetched: the npm registry could not be reached' 300
stops

# Stopped halfway, it leaves nothing it would take for whole.
start "$name" bridge
says 'Claude Code is not in this image: fetching'
stops
said 'Claude Code is here' && fail 'the download was over before the stop: this check tried nothing'

start "$name" bridge
says 'Claude Code is here after' 600

# The user of test jobs neither reads nor changes it.
docker exec --user job "$name" sh -c 'ls /data/agent-runtime || touch /data/agent-runtime/x' > /dev/null 2>&1 && fail 'the user job gets into /data/agent-runtime'
ok 'the user job does not get into /data/agent-runtime'
stops

# The next start, without a network. A sandbox needs namespaces that Docker's own profile refuses:
# with them the runner has Codex as well.
start "$name" none --security-opt seccomp=unconfined --security-opt apparmor=unconfined --security-opt systempaths=unconfined
says 'nothing to download'
says 'Engines announced: claude-code, codex.'

helper=$(docker exec "$name" sh -c 'ls /data/agent-runtime/*/helper-*/main.ts')
ready=$(docker exec --interactive "$name" node "$helper" < /dev/null || true)
[[ $ready == *'"ready"'* ]] || fail "the helper that was fetched does not start: $ready"
ok 'the helper that was fetched starts'

claude=$(docker exec "$name" sh -c '/data/agent-runtime/*/node_modules/@anthropic-ai/claude-agent-sdk-linux-*/claude --version')
[[ $claude == *'Claude Code'* ]] || fail "the program that was fetched does not answer: $claude"
ok "$claude"
stops
