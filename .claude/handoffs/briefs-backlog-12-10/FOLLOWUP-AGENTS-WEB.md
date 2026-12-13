# Follow-ups found by the review-notes sweep (AGENTS-WEB) — fix each with a test that fails without the fix; say why if one does not hold

## Run page labels runs held by an MCP client as 'Claude Code · Anthropic'
PR #156 (TEAM-33), modules/agents/web/runs.tsx:1102-1104. The engine line is shown whenever runnerId is set and is not 'server'. That includes `mcp-<user>` holders created by runner_tools.rs:129 (`runs::hold(... "mcp-{}" ...)`), which can be any MCP client, so the page names an engine that did not run. Why it matters: the run page shows a wrong label. Suggested ticket: 'Run page hides the engine line for runs held by an MCP client (runnerId mcp-*)'.

Evidence: PR 156 review 2026-12-10T10:50 Non-blocking #2 (note #1 was fixed in d06bd3a); main runs.tsx:1102 `run.runnerId !== 'server' && (asksEngine(run) || run.runnerId !== null || ...)` with no mcp- check; TEAM-33 comments do not mention it.

## enterRow has a 'first row shown' fallback that can never run, plus tests and README text for it
PR #158 (TEAM-95), modules/agents/web/models.ts:252-256 and modules/agents/tests/web/model-picker-ux.test.ts:184. `pickerView` clamps `at` to rows.length-1, and every setCursor passes 0 or more, so `at` is -1 only when rows is empty. That case already returns undefined. The fallback, its README wording and the test cases `enterRow([...], -1)` and `enterRow([...], 5)` describe a state the picker never reaches. Why it matters: dead code and a misleading spec. TEAM-95's merge comment calls the note 'cosmetic', but no ticket was made. Suggested ticket: 'Model picker: drop the unreachable enterRow first-row fallback and its tests and README text'.

Evidence: PR 158 review 2026-12-10T11:49 Non-blocking; main models.ts:252 doc still says 'else the first row shown'; the test name at model-picker-ux.test.ts:184 is unchanged; TEAM-95 comment 11:52 acknowledges it only.

