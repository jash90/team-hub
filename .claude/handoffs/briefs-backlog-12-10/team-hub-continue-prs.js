export const meta = {
  name: 'team-hub-continue-prs',
  description: 'Continue interrupted team-hub PR lanes: optional implement, fix of carried-over findings, four-lens review with skeptics, fix, body',
  phases: [
    { title: 'Implement', detail: 'one agent per PR builds it in a fresh worktree, with tests and remote gates' },
    { title: 'Review', detail: 'four reviewfrog lenses per PR' },
    { title: 'Verify', detail: 'two skeptics per finding' },
    { title: 'Fix', detail: 'apply confirmed findings, rerun gates, write PR body' },
  ],
}
const ROOT = '/Users/bartlomiejzimny/Projects/team-hub'
const S = '/private/tmp/claude-501/s/446676602465/scratchpad'
const FINDINGS = { type: 'object', properties: { findings: { type: 'array', items: { type: 'object', properties: {
  title: { type: 'string' }, file: { type: 'string' }, line: { type: 'integer' },
  severity: { type: 'string', enum: ['blocking', 'important', 'nit'] },
  failure_scenario: { type: 'string' }, evidence: { type: 'string' }, fix: { type: 'string' },
}, required: ['title', 'file', 'severity', 'failure_scenario', 'evidence', 'fix'] } } }, required: ['findings'] }
const VERDICT = { type: 'object', properties: { refuted: { type: 'boolean' }, reason: { type: 'string' } }, required: ['refuted', 'reason'] }

async function build(A) {
  const WT = `${ROOT}/.claude/worktrees/${A.slug}`
  const RULES = `Rules for this repository (jash90/team-hub):
- Work only in the git worktree ${WT} on branch ${A.branch}. Never push, never open a PR, never touch production, never change tickets.
- Never run cargo fmt or rustfmt (the repo is not rustfmt-clean; it would rewrite ~60 files).
- Code identifiers, comments, docs and commit messages in English. User-facing server texts get a Polish translation in web/src/i18n/server.pl.ts (the web build checks it); web UI copy gets Polish in the module's pl.ts.
- New migrations (if any turn out to be needed) are appended at the END of their namespace's list only.
- No AI attribution anywhere (no Co-Authored-By, no "Generated with").
- Gates (all must pass before you finish): cargo test --workspace --all-features --no-fail-fast; in web/: npm ci (if node_modules is missing), npm run typecheck, npm run build, npm test; and in apps/desktop/ui npm run typecheck. Keep their output short (tail/grep).
- NEVER build on this Mac (its disk is ~95% full): no cargo build/test/check here, no target/ in the worktree. Run the gates on linux-desktop: rsync -az --delete --exclude target --exclude node_modules --exclude .git --exclude web/dist ${WT}/ linux-desktop:/home/zimny/team-hub-${A.slug}-build/ ; then on the remote first: find /home/zimny/team-hub-${A.slug}-build \\( -name '*.rs' -o -name Cargo.toml -o -name Cargo.lock \\) -exec touch {} + (rsync keeps old mtimes; without this cargo can give a false green); then ssh linux-desktop "docker run --rm -v /home/zimny/team-hub-${A.slug}-build:/src -v th-target-${A.slug}:/target -v th-cargo-registry:/usr/local/cargo/registry -v /opt/fleet-tools/node:/opt/node:ro -e PATH=/opt/node/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin -e CARGO_TARGET_DIR=/target -e CARGO_PROFILE_DEV_DEBUG=0 -e CARGO_PROFILE_TEST_DEBUG=0 -w /src rust:1-bookworm cargo test --workspace --all-features --no-fail-fast > /home/zimny/team-hub-${A.slug}-build.log 2>&1" (use only the Docker volume th-target-${A.slug}; web gates on the remote with PATH=/opt/fleet-tools/node/bin:$PATH; if docker leaves root-owned files, chown them via docker run --rm -v <dir>:/d alpine chown -R $(id -u):$(id -g) /d). A whole-repo reference gate script is ${S}/coordinator-only/th-gates-coord-norebase.sh (read it, it is the coordinator's; do not edit it). Copy generated ts-rs bindings back after a green run. If a target/ dir appears in the worktree, rm -rf it.
- Scratch files: another lane runs at the same time and shares the scratchpad ${S}. Prefix every file you create there with ${A.slug}- and never touch files you did not create.
- Known flaky tests (rerun once before investigating): mail_outbox daily summary, jira import_safety timestamp.
- Tests first where practical; every new behaviour gets a test that would fail without it. For any library or external API claim, check the docs with: npx -y ctx7@latest docs <libraryId> "<question>" (OpenRouter: /websites/openrouter_ai).`

  const impl = A.skipImplement ? 'skipped (already built; see the branch)' : await agent(`${RULES}

Set up: if ${WT} does not exist, run: git -C ${ROOT} fetch -q origin && git -C ${ROOT} worktree add -b ${A.branch} ${WT} origin/main. If it exists, use it as it is.

Ticket ${A.ticket}. Build exactly this PR:
TITLE: ${A.prTitle}
BRIEF: read the file ${A.briefFile} (the section for this PR; it is the approved plan, with file:line references that may be a few commits old (current origin/main wins); read /Users/bartlomiejzimny/Projects/team-hub/.claude/handoffs/briefs-backlog-12-10/00-shared.md first; check the code where they disagree). User decisions recorded there are settled; do not reopen them.
${A.mapFile ? `Extra context: the older ticket map ${A.mapFile} (older than the brief, so parts of it are outdated where the brief differs; the brief wins). ` : ""}${A.note ? `UPDATE FROM THE COORDINATOR (overrides the brief where they differ): ${A.note}\n` : ""}You may read the ticket with the teamhub MCP tool get_issue (ToolSearch "select:mcp__teamhub__get_issue").

Build it completely (server, web, tests, docs), run every gate until green, and commit on ${A.branch} with the message "${A.prTitle}" (one or more commits). Return: what you built (files, functions), the tests you added and what each pins, the gate results (counts), anything you left out and why, and every decision you made that the brief did not settle (with the evidence, e.g. the doc URL for the OpenRouter BYOK cost rule or the e2e source line for the artifactId mapping).`, { label: `implement:${A.slug}`, phase: 'Implement' })

  const diffCmd = `git -C ${WT} diff origin/main...${A.branch}`
  let carried = null
  if (A.pendingFile) {
    carried = await agent(`${RULES}\n\nIn ${WT} on ${A.branch}: a previous run was interrupted. These review findings were confirmed by independent skeptics, and a fix agent may have started on them before it was cut off: check \`git -C ${WT} status\` and \`git -C ${WT} diff\` first, keep sound partial edits, finish or redo the rest. Treat each finding as a hypothesis: verify it in the code, then fix it soundly and minimally (no defensive bloat), with a test that fails without the fix where it is a behaviour bug. If one does not hold, leave it and say why. Rebase onto origin/main first if it moved (git fetch; git rebase origin/main; resolve conflicts keeping both sides' behaviour). Then rerun every gate until green and commit ("${A.ticket}: <what the fix does>"). Return per finding: fixed (how, file:line) or rejected (why), and the gate results.\n\nFindings: read the JSON file ${A.pendingFile} and act on the entries with "status": "confirmed" (ignore refuted ones).`, { label: `${A.slug}:carried-fix`, phase: 'Fix' })
  }
  let round = 0, confirmed = [], fixes = carried ? [carried] : []
  while (round < 2) {
    round++
    const reviewed = await pipeline(A.lenses,
      (l) => agent(`Repository worktree (read only): ${WT}. Branch ${A.branch} against origin/main. Get the change with: ${diffCmd} (and git -C ${WT} log origin/main..${A.branch}). PR: "${A.prTitle}" for ticket ${A.ticket}. The approved plan for it is in ${A.briefFile}.\n\nQuestion (${l.key}): ${l.q}\n\nRead the diff end to end, then the surrounding code and callers. Report only real, evidenced findings with file paths and line numbers in the new code; empty list if none. Verify any library or external API claim against its docs (npx -y ctx7@latest docs ...) and quote the URL.`,
        { label: `${A.slug}:review${round}:${l.key}`, phase: 'Review', schema: FINDINGS, agentType: 'reviewfrog' }),
      (r, l) => parallel((r?.findings || []).filter(f => f.severity !== 'nit' || round === 1).map((f, i) => () =>
        parallel([0, 1].map(n => () => agent(`Worktree (read only): ${WT}. Change: ${diffCmd}.\nTry to REFUTE this review finding. Read the code yourself; do not trust its quotes. Default to refuted=true if the failure scenario cannot happen or the fix would be bloat (defensive code for impossible cases). Skeptic #${n + 1}.\n\nFinding: ${JSON.stringify(f)}`,
          { label: `${A.slug}:verify${round}:${l.key}:${i}:${n}`, phase: 'Verify', schema: VERDICT, agentType: 'reviewfrog', effort: 'medium' })))
          .then(vs => ({ ...f, lens: l.key, survives: vs.filter(Boolean).filter(v => v.refuted).length < 2 }))
      )),
    )
    confirmed = reviewed.filter(Boolean).flat().filter(Boolean).filter(f => f.survives)
    log(`${A.slug} round ${round}: ${confirmed.length} confirmed finding(s)`)
    if (!confirmed.length) break
    fixes.push(await agent(`${RULES}\n\nIn ${WT} on ${A.branch}: these review findings were confirmed by independent skeptics. Treat each as a hypothesis: verify it in the code, then fix it soundly and minimally (no defensive bloat), with a test that fails without the fix where it is a behaviour bug. If one does not hold after checking, leave it and say why. Then rerun every gate until green and commit ("${A.ticket}: <what the fix does>"). Return per finding: fixed (how, file:line) or rejected (why), and the gate results.\n\nFindings:\n${JSON.stringify(confirmed.map(({ survives, ...f }) => f))}`, { label: `${A.slug}:fix${round}`, phase: 'Fix' }))
  }
  const body = await agent(`Worktree ${WT}, branch ${A.branch}, base origin/main. Write the pull request description for "${A.prTitle}" (ticket ${A.ticket}) from the actual diff (${diffCmd}) and git log. Plain technical English, sections: a one-paragraph intro (which part of the ticket and epic this is), "## What changes" (bullets, concrete), "## Tests" (what each new test pins; gate counts from the commits' runs — do not rerun the suite), "## Rollout" (migrations, production effects, before/after merge), and "## Not in this PR" if anything was left for later tickets. No AI attribution. Write it to ${S}/${A.slug}-body.md and return only the path.`, { label: `${A.slug}:body`, phase: 'Fix', effort: 'low' })
  return { slug: A.slug, impl, rounds: round, remaining: confirmed.map(({ survives, ...f }) => f), fixes, body }
}

const PRS = args
phase('Implement')
return await parallel(PRS.map(p => () => build(p)))
