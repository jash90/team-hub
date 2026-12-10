#!/usr/bin/env bash
# Runs the helpers' security suite (apps/desktop/core/tests/helper_security.rs, TEAM-41) against
# the Codex helper with the Codex CLI the runner image pins, so that its checks run instead of
# being skipped: no CI workflow has the CLI, the sidecar's dependencies or a sandbox. It runs in a
# Debian 12 container, like the runner image, with bubblewrap, and fails if any Codex check
# cannot run (HELPER_SUITE_REQUIRE_EVERY_HELPER=1). See docs/cloud-runner.md → Updating the Codex
# CLI, and docs/sidecar-protocol.md § Testing a helper.
#
#   scripts/codex-security-suite.sh              # on a Linux machine with Docker, from anywhere
#
# NODE_DIR: a Linux Node 22.18 or newer, mounted into the container (its bin/node); by default
# the one on this machine's PATH. CARGO_TARGET_VOLUME and CARGO_REGISTRY_VOLUME: the Docker
# volumes the build and the downloaded crates go to; by default team-hub-codex-suite-target and
# team-hub-codex-suite-registry (remove them with `docker volume rm` when done).
#
# The container is given `seccomp=unconfined` and `apparmor=unconfined`: bubblewrap, under which
# Codex runs every command, needs user namespaces, which Docker's default profile refuses.

set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
version="$(sed -n 's/^ARG CODEX_CLI_VERSION=//p' "$root/apps/runner/Dockerfile")"
node_dir="${NODE_DIR:-$(dirname "$(dirname "$(readlink -f "$(command -v node)")")")}"
target="${CARGO_TARGET_VOLUME:-team-hub-codex-suite-target}"
registry="${CARGO_REGISTRY_VOLUME:-team-hub-codex-suite-registry}"

[ -n "$version" ] || { echo "apps/runner/Dockerfile pins no Codex CLI (ARG CODEX_CLI_VERSION=…)" >&2; exit 2; }
[ -x "$node_dir/bin/node" ] || { echo "no Node at $node_dir/bin/node: set NODE_DIR" >&2; exit 2; }

docker run --rm \
  --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
  -v "$root:/src" -v "$target:/target" -v "$registry:/usr/local/cargo/registry" -v "$node_dir:/opt/node:ro" \
  -e PATH=/opt/node/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
  -e CARGO_TARGET_DIR=/target -e CARGO_PROFILE_TEST_DEBUG=0 -e CODEX_CLI_VERSION="$version" \
  -w /src rust:1-bookworm bash -euo pipefail -c '
    owner="$(stat -c %u:%g /src)"
    trap "chown -R $owner /src/apps/desktop/sidecar/node_modules 2>/dev/null || true" EXIT

    apt-get update -qq >/dev/null
    apt-get install -y -qq --no-install-recommends bubblewrap socat >/dev/null
    (cd apps/desktop/sidecar && npm ci --silent)
    npm install --silent --global --prefix /opt/codex "@openai/codex@$CODEX_CLI_VERSION"
    cli=/opt/codex/bin/codex
    "$cli" --version

    # Codex starts its sandbox as `codex-linux-sandbox`, a link to itself it makes in CODEX_HOME;
    # it refuses to make one under the temporary folder, where the suite keeps each thread home.
    # A runner keeps them under its data folder, where it makes the link itself.
    native="$(find /opt/codex -path "*/vendor/*/bin/codex" -type f | head -n 1)"
    [ -n "$native" ] || { echo "the Codex package has no native codex binary" >&2; exit 1; }
    ln -sf "$native" /usr/local/bin/codex-linux-sandbox

    TEAM_HUB_CODEX_CLI="$cli" HELPER_SUITE_REQUIRE_EVERY_HELPER=1 cargo test --locked -p hub-desktop-core --test helper_security -- codex::
  '
