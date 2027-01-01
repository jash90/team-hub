#!/usr/bin/env bash
# Keep databases, repositories and uploads from this test run together.
set -euo pipefail

# macOS supplies TMPDIR with a trailing slash. Avoid a double slash in CLI paths.
base=${TMPDIR:-/tmp}
scratch=$(mktemp -d "${base%/}/th.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
export TMPDIR="$scratch" TMP="$scratch" TEMP="$scratch"

cargo test "$@"
