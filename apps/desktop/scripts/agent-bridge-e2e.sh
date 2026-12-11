#!/usr/bin/env bash
# The agent bridge (TEAM-121) end to end, on Linux: a real team-hub server with demo data, the
# debug app built with the bridge under Xvfb, and the bridge's command line driving it, before
# and after the tracker's webview is made (a window with two webviews is what other bridges
# lose the interface in).
#
#   apps/desktop/scripts/agent-bridge-e2e.sh [work dir]
#
# Needs: the server (`cargo build -p hub-server --bin team-hub`) in $SERVER_TARGET, the app
# (`cargo build --features agent-bridge` in apps/desktop/src-tauri) in $APP_TARGET, web/dist,
# xvfb-run, dbus-run-session, curl, python3, node. Everything it writes is under the work dir.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
SERVER_TARGET=${SERVER_TARGET:-${CARGO_TARGET_DIR:-$ROOT/target}/debug}
APP_TARGET=${APP_TARGET:-${CARGO_TARGET_DIR:-$ROOT/apps/desktop/src-tauri/target}/debug}
WORK=${1:-$(mktemp -d)}
PORT=${TEAM_HUB_PORT:-8197}
B=http://127.0.0.1:$PORT
AGENT="node $ROOT/apps/desktop/scripts/agent-bridge.mjs"

fail() { echo "FAILED: $*" >&2; exit 1; }
json() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }
agent() { timeout 60 $AGENT "$@"; }
expect() { [ "$2" = "$3" ] || fail "$1: expected '$3', got '$2'"; echo "ok  $1: $2"; }

rm -rf "$WORK/server" "$WORK/desktop"
mkdir -p "$WORK/server" "$WORK/desktop"

(cd "$ROOT" && exec env TEAM_HUB_DATA_DIR="$WORK/server" TEAM_HUB_PORT="$PORT" "$SERVER_TARGET/team-hub" >"$WORK/server.log" 2>&1) &
SERVER=$!
APP=
trap 'kill $SERVER ${APP:-} 2>/dev/null || true' EXIT
for _ in $(seq 100); do curl -sf "$B/api/bootstrap" >/dev/null && break; sleep 0.2; done
curl -sf -c "$WORK/cookies" -X POST "$B/api/setup" -H 'content-type: application/json' \
  -d '{"name":"Ada Admin","email":"ada@example.com","password":"correct horse battery staple","demo":true}' >"$WORK/setup.json"
CSRF=$(json "d['csrf']" <"$WORK/setup.json")
TOKEN=$(curl -sf -b "$WORK/cookies" -H "x-csrf-token: $CSRF" -H 'content-type: application/json' -X POST "$B/api/me/tokens" -d '{"name":"bridge e2e"}' | json "d['token']")

export TEAM_HUB_DESKTOP_DIR=$WORK/desktop TEAM_HUB_SIDECAR=/bin/true TEAM_HUB_TOKEN=$TOKEN
dbus-run-session -- xvfb-run -a -s "-screen 0 1600x1000x24" "$APP_TARGET/team-hub-desktop" >"$WORK/app.log" 2>&1 &
APP=$!
FILE=$WORK/desktop/state/agent-bridge.json
for _ in $(seq 150); do [ -f "$FILE" ] && break; sleep 0.2; done
[ -f "$FILE" ] || fail "the app wrote no $FILE (see $WORK/app.log)"
expect "the bridge file is the person's only" "$(stat -c %a "$FILE")" 600

expect "status" "$(agent status | json "d['debug']")" True
agent wait TeamHub --timeout 20000 >/dev/null
agent hub connect "{\"url\":\"$B\",\"token\":\"$TOKEN\"}" >/dev/null
expect "connected to" "$(agent hub status | json "d['serverUrl']")" "$B"

agent click Settings >/dev/null
agent wait Runner --timeout 10000 >/dev/null
expect "a field filled in by its label" "$(agent fill 'Threads working at once' 3 | json "d['value']")" 3
agent click Save >/dev/null
agent wait Saved --timeout 10000 >/dev/null
expect "the setting the click saved" "$(agent settings | json "d['maxRunning']")" 3
expect "the repositories folder, without the dialog" "$(agent settings "{\"repositoriesFolder\":\"$WORK\"}" | json "d['repositoriesFolder']")" "$WORK"

agent invoke web_open '{"path":"/issue/WEB-12"}' >/dev/null
agent click Tracker >/dev/null
expect "the tracker shows" "$(agent invoke web_location)" /issue/WEB-12
# The window holds two webviews now: the interface is still driven.
agent click Settings >/dev/null
agent wait Runner --timeout 10000 >/dev/null
expect "the runner after the tracker was shown" "$(agent hub runners | json "d[0]['online']")" True
{ agent click 'Nothing like this' 2>&1 || true; } | grep -q 'Visible:' || fail "a click on nothing does not list what is visible"
echo "ok  a click on nothing lists what is visible"

BRIDGE_PORT=$(json "d['port']" <"$FILE")
python3 - "$BRIDGE_PORT" <<'PY'
import socket, sys
for payload, want in [(b'{"op":"status"}\n', "token"), (b'GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\n\r\n', "Not a request")]:
    s = socket.create_connection(("127.0.0.1", int(sys.argv[1])), timeout=5)
    s.sendall(payload)
    answer = s.recv(4096).decode()
    s.close()
    assert want in answer and '"ok":false' in answer, answer
    print("ok  refused:", answer.strip())
PY
echo "PASSED"
