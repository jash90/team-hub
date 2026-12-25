# The cloud runner as one image: the headless core (hub-runner), the agent helpers it starts
# for each thread (Claude Code's and Codex's, with the Codex CLI), and what test jobs need to
# run a browser. RUNNER_ENGINES picks the engines it announces (docs/cloud-runner.md).
#
#   docker build -f apps/runner/Dockerfile -t team-hub-runner .      # from the repository root
#   docker run -v team-hub-runner-data:/data \
#     -e TEAM_HUB_URL=… -e TEAM_HUB_TOKEN=… team-hub-runner
#
# Git access comes from team-hub with each piece of work, through its GitHub App: the
# runner has no GitHub token of its own. Add -e ANTHROPIC_API_KEY=… for a runner that is
# yours rather than the team's.
#
# Clones, working trees, the browsers test suites install and the runner's state are in
# /data: mount a volume there, or every restart clones and downloads again and the runner
# comes back as a new one. It listens on nothing; see apps/runner/README.md for the variables.
#
# TeamHub publishes it as ghcr.io/jash90/team-hub-runner with each version of the server
# (docs/server-releases.md), built with --build-arg CLAUDE_CODE=fetched.

# ---- the runner ----
FROM rust:1-bookworm AS runner
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p hub-desktop-core --bin hub-runner

# ---- the agent helper ----
# Its TypeScript is run by Node as it is (22.18 or newer), so there is nothing to build:
# the sources and the production dependencies, among them the Claude Agent SDK.
#
# CLAUDE_CODE=fetched leaves the SDK out: its licence does not say that others may pass it on, so
# the image TeamHub publishes has it in no layer, and the runner fetches the version of the lock
# file on its first start (apps/desktop/core/src/claude_code.rs). It has to go here, in the step that
# installs it: of this stage only the folder as it is at the end gets into the image.
FROM node:22-bookworm-slim AS sidecar
WORKDIR /sidecar
COPY apps/desktop/sidecar/package.json apps/desktop/sidecar/package-lock.json ./
ARG CLAUDE_CODE=bundled
RUN npm ci --omit=dev \
    && case "$CLAUDE_CODE" in \
        bundled) ;; \
        fetched) rm -rf node_modules/@anthropic-ai/claude-agent-sdk* ;; \
        *) echo "CLAUDE_CODE is bundled or fetched, not \"$CLAUDE_CODE\"" >&2; exit 1 ;; \
    esac
COPY apps/desktop/sidecar/src ./src

# ---- what runs ----
FROM node:22-bookworm-slim
# - git and certificates: clones, fetches and pushes over HTTPS, and the calls to the server.
# - bubblewrap and socat: the sandbox of an agent thread's shell, where the platform lets it
#   make namespaces; the runner tries it at start and gives threads no shell when it cannot.
# - the fonts and libraries Chromium needs: what `npx playwright install-deps chromium`
#   installs on Debian 12. The browser itself is downloaded by each suite into /data/browsers.
# - ffmpeg: each WebM recording is sent as a lighter copy (apps/desktop/core/src/recording_compression.rs);
#   without it the originals go as they are.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates git bubblewrap socat ffmpeg \
        xvfb fonts-noto-color-emoji fonts-unifont libfontconfig1 libfreetype6 xfonts-scalable fonts-liberation \
        fonts-ipafont-gothic fonts-wqy-zenhei fonts-tlwg-loma-otf fonts-freefont-ttf \
        libasound2 libatk-bridge2.0-0 libatk1.0-0 libatspi2.0-0 libcairo2 libcups2 libdbus-1-3 libdrm2 libgbm1 \
        libglib2.0-0 libnspr4 libnss3 libpango-1.0-0 libx11-6 libxcb1 libxcomposite1 libxdamage1 libxext6 libxfixes3 \
        libxkbcommon0 libxrandr2 \
    && rm -rf /var/lib/apt/lists/* \
    # Test jobs run a repository's own code: as this user, never as the runner's (root).
    && useradd --system --create-home --home-dir /home/job --shell /usr/sbin/nologin job
# The Codex CLI the Codex helper drives (`codex exec`), at the one version the helper accepts:
# CODEX_VERSION in apps/desktop/sidecar/src/codex.ts and CODEX_CLI_VERSION in
# apps/desktop/core/src/helpers.rs, which a test holds to this line. Bumping it is
# docs/cloud-runner.md → Updating the Codex CLI. The runner offers Codex only where the sandbox
# works (bubblewrap, above); elsewhere it carries the CLI and does not announce Codex.
ARG CODEX_CLI_VERSION=0.175.0
RUN npm install --global @openai/codex@${CODEX_CLI_VERSION} \
    && npm cache clean --force \
    && codex --version
WORKDIR /app
COPY --from=runner /src/target/release/hub-runner /app/hub-runner
COPY --from=sidecar /sidecar /app/sidecar
# What the licences of the programs above ask for beside them; its README says where each one is.
COPY apps/runner/licenses /app/licenses
COPY LICENSE /app/licenses/team-hub/LICENSE
ENV RUNNER_DATA_DIR=/data \
    RUNNER_JOB_USER=job \
    TEAM_HUB_SIDECAR="node /app/sidecar/src/main.ts"
# The runner is the container's first process on purpose: it removes its tokens from its own
# environment at start, which a wrapper in front of it would still hold for anyone to read.
# It ends within ten seconds of SIGTERM.
CMD ["/app/hub-runner"]
