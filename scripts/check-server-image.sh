#!/usr/bin/env bash
# Starts an image of the server on an empty instance and asks it what shows that it works: its
# version, over the API and on the command line, the interface, and a copy of the database.
#
#   scripts/check-server-image.sh team-hub 1.0.0
#
# The release workflow runs it on both kinds of processor before an image is published.
set -euo pipefail

image=$1
version=$2
container=team-hub-check-$$

finish() {
  status=$?
  [ "$status" = 0 ] || docker logs "$container" || true
  docker rm --force "$container" > /dev/null || true
  exit "$status"
}
trap finish EXIT

expect() {
  if [ "$2" != "$3" ]; then
    echo "::error::$1: expected \"$3\", got \"$2\""
    exit 1
  fi
  echo "ok  $1: $2"
}

docker run --detach --name "$container" --publish 127.0.0.1::8080 "$image" > /dev/null
address=http://$(docker port "$container" 8080/tcp)

# The image has no curl of its own, and the server takes a moment to start.
bootstrap=$(curl --silent --show-error --fail --retry 30 --retry-delay 1 --retry-all-errors "$address/api/bootstrap")
expect 'the version over the API' "$(jq -r .version <<< "$bootstrap")" "$version"
expect 'the version on the command line' "$(docker exec "$container" team-hub --version)" "team-hub $version"
expect 'the interface' "$(curl --silent --show-error --fail "$address/" | grep -c '<div id="root">')" 1

copy=$(docker exec "$container" team-hub backup)
expect 'a copy of the database' "$(docker exec "$container" head -c 15 "$copy")" 'SQLite format 3'
