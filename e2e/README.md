# End-to-end tests of team-hub

team-hub tested with the [e2e framework](https://github.com/e2e-inc/e2e) it has a module for:
a handful of tests drive a **demo instance** in a browser, and the finished run is posted back
into that instance, where the *Tests* page of the WEB project shows it.

| File | What it checks |
| --- | --- |
| `tests/auth.setup.e2e.ts` | signs in once; the other tests start from that session |
| `tests/sign-in.e2e.ts` | signing in, and a wrong password |
| `tests/board.e2e.ts` | the board shows the active sprint; a card opens its issue (`WEB-9`) |
| `tests/backlog-table.e2e.ts` | the backlog opens as a table with the Epics panel beside it: how many issues are ready to start, a filter for those without an estimate, and an estimate set in the cell, after which the issue leaves the filter (`WEB-22`) |
| `tests/epics.e2e.ts` | the Epics page: an epic's progress, its issues when opened, and the epic itself beside the list (`WEB-1`); the backlog's Epics panel narrows the backlog to one epic and shows everything again in one click (`WEB-2`) |
| `tests/issues.e2e.ts` | creating an issue (and deleting it again); what was typed stays when the form is left, and goes with *Cancel*; moving an issue's status (`WEB-16`) |
| `tests/search.e2e.ts` | a query finds the finished bugs (`WEB-11`); a broken query explains itself |
| `tests/knowledge-base.e2e.ts` | a knowledge base page opens; skipped when the instance has no `wiki` module |
| `tests/intake.e2e.ts` | a description handed to the agent becomes an epic with its issues, changed before they are made; one the tracker already covers names the issue (`WEB-2`) and can be handed over again |
| `tests/agent.example.e2e.ts` | an example with `agent.act` and `agent.assert`; skipped unless a model is configured |

The tests use locators and assertions only, so they need no model. A key in a title
(`WEB-9 …`) links the test to that demo issue.

## Run

```bash
# 1. the reporter (once), then this project
npm --prefix ../integrations/e2e-reporter install
npm install

# 2. In a separate terminal at the repository root, start a disposable demo server.
#    Only this test instance needs loopback access to the intake suite's local model.
npm ci --prefix web && npm run build --prefix web
demo_dir=$(mktemp -d) || exit 1
TEAM_HUB_DATA_DIR="$demo_dir" TEAM_HUB_PORT=8192 TEAM_HUB_BIND=127.0.0.1 \
  TEAM_HUB_ALLOWED_PRIVATE_HOSTS=127.0.0.1,::1 cargo run --locked -p hub-server --bin team-hub
# After stopping the server, remove its temporary data with rm -rf "$demo_dir".

# 3. Back in e2e/, set up the Polish demo data the tests expect.
curl -X POST http://localhost:8192/api/setup -H 'content-type: application/json' \
  -d '{"name":"Bartek Admin","email":"admin@example.com","password":"correct horse","demo":true}'

# 4. the suite
TEAM_HUB_URL=http://localhost:8192 npx e2e run
```

| Variable | Default | |
| --- | --- | --- |
| `TEAM_HUB_URL` | `http://localhost:8192` | the instance under test |
| `TEAM_HUB_TOKEN` | - | an API token (Settings → API tokens); with it the run is posted to the instance |
| `TEAM_HUB_PROJECT` | `WEB` | the project the run is posted to |
| `TEAM_HUB_REPORT_URL` | `TEAM_HUB_URL` | post the run to another instance than the one under test |
| `E2E_USER_ADMIN_USERNAME`, `E2E_USER_ADMIN_PASSWORD` | the demo account above | the account to sign in with |
| `CHROMIUM_EXECUTABLE` | - | use a Chromium that is already installed (see below) |
| `E2E_AGENT_MODEL` | - | a model id for the agent example, e.g. `openai/gpt-6-luna-fast` (`npm install -D ai` first) |

Reporters: `list` and `junit` (`.e2e/junit.xml`) by default; `npx e2e run --reporter json`
prints the JSON report instead, and `.e2e/report.json` is written either way.

### The browser

`npx e2e-web install chromium` downloads the Chromium the engine's Playwright expects. Where
a Chromium is already installed and nothing may be downloaded, point the suite at it:

```bash
CHROMIUM_EXECUTABLE=/opt/pw-browsers/chromium npx e2e run
```

`support/chromium.ts` then starts that browser headless and the engine attaches to it over
the DevTools protocol (`web({ connect })`), the option the engine has for a browser it does
not launch itself.

### Notes

- The tests expect the English interface; the config sets the browser's locale to `en-GB`.
- They change the instance a little and put it back: an issue is created and deleted, `WEB-16`
  moves to In Progress and back. Run them against a demo instance, not one people work in.
- `tests/intake.e2e.ts` needs no model either: `support/fake-model.ts` answers the server's
  calls from the test process on `127.0.0.1`, so the server must run on the same machine and be
  allowed to call it (`TEAM_HUB_ALLOWED_PRIVATE_HOSTS=127.0.0.1,::1`). The
  test points the server's agent at it (a dummy key, `intake` switched on) and puts the settings
  back after each test; an instance with a model key of its own skips it, since the key would be
  lost. The issues it makes are deleted again; its runs stay on the *AI agents* page.
- `E2E_TELEMETRY_DISABLED=1` turns the framework's anonymous usage telemetry off.
