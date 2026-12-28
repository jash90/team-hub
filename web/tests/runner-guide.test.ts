// The Runners page's guide (TEAM-172): which guide is whose, the file its container is started with,
// and that a shared runner is said to work on people's own model keys only when it takes agent runs
// (`src/runner-guide.ts`, `src/views/runner-guide.tsx`, `src/views/runners.tsx`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The views pull in the shared controls and the router, which listen to the browser when they load.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { hash: '', pathname: '/runners', search: '' },
});

const { RUN_COMMAND, containerSettings, guideFor, sharesAgentRuns } = await import('../src/runner-guide.ts');
const { RunnerGuide } = await import('../src/views/runner-guide.tsx');
const { RunnerCard } = await import('../src/views/runners.tsx');
const { SessionProvider } = await import('../src/session.tsx');
const { pl } = await import('../src/i18n/pl.ts');

type Kind = ReturnType<typeof guideFor>;
type Runner = Parameters<typeof sharesAgentRuns>[0];

const origin = 'https://hub.example';
const guide = (kind: Kind, shared = false) => render(h(RunnerGuide, { kind, origin, open: true, shared }));
const work = (module: string, online = true) => ({ module, what: [], projects: null, pinnedOnly: false, online, lastSeenAt: '2026-12-22T10:00:00.000Z', active: [], engines: [], codexLimitedUntil: null });
const runner = (over: Partial<Runner>): Runner => ({
  id: 'runner-1',
  name: 'Cloud runner',
  userId: 1,
  interactive: false,
  shared: true,
  online: true,
  lastSeenAt: '2026-12-22T10:00:00.000Z',
  version: null,
  work: [work('agents'), work('e2e')],
  ...over,
});

test('the administrator of the instance, an owner and a member each get their own guide', () => {
  assert.equal(guideFor({ role: 'admin', orgRole: 'owner' }), 'operator');
  assert.equal(guideFor({ role: 'admin', orgRole: 'member' }), 'operator');
  assert.equal(guideFor({ role: 'member', orgRole: 'owner' }), 'owner');
  assert.equal(guideFor({ role: 'member', orgRole: 'member' }), 'member');
  assert.equal(guideFor({ role: 'member' }), 'member');
});

test('the administrator’s container is shared and has a credential of its own; anybody else’s has an API token and a model key', () => {
  assert.equal(containerSettings('operator', origin), 'TEAM_HUB_URL=https://hub.example\nTEAM_HUB_TOKEN=thr_…');

  for (const kind of ['owner', 'member'] as const) {
    assert.equal(containerSettings(kind, origin), 'TEAM_HUB_URL=https://hub.example\nTEAM_HUB_TOKEN=th_…\nRUNNER_SHARED=0\nANTHROPIC_API_KEY=sk-ant-…');
  }
});

test('the file is one Docker reads as it is written: a name and a value a line, no quotes, no comments', () => {
  for (const kind of ['operator', 'owner', 'member'] as const) {
    for (const line of containerSettings(kind, origin).split('\n')) {
      assert.match(line, /^[A-Z_]+=[^\s"'#]+$/);
    }
  }
});

test('the command starts the published image of the runner, as its README says', () => {
  const readme = readFileSync(new URL('../../apps/runner/README.md', import.meta.url), 'utf8');
  const release = readFileSync(new URL('../../.github/workflows/server-release.yml', import.meta.url), 'utf8');
  const image = RUN_COMMAND.split(' ').at(-1);

  assert.ok(release.includes(`  RUNNER_IMAGE: ${image}\n`));
  assert.ok(readme.includes(RUN_COMMAND) && guide('member').includes(RUN_COMMAND));

  for (const kind of ['operator', 'owner'] as const) {
    assert.ok(containerSettings(kind, 'https://hub.example.com').split('\n').every((line) => readme.includes(`   ${line}\n`)), kind);
  }
});

test('a shared runner is set up with a credential, and one’s own with an API token', () => {
  assert.match(guide('operator'), /An owner of the organization makes it under “Runner credentials” on this page, and you, as the administrator of this instance, let it take agent runs/);
  assert.doesNotMatch(guide('operator'), /API token|\/settings\/tokens|RUNNER_SHARED/);

  for (const kind of ['owner', 'member'] as const) {
    assert.match(guide(kind), /Make an API token for this runner alone.*href="\/settings\/tokens"/);
  }

  // An owner can make a credential, for test jobs alone; a member cannot, and is not told to.
  assert.match(guide('owner'), /For test jobs alone, a shared runner is better.*“Runner credentials” on this page/);
  assert.doesNotMatch(guide('member'), /credential/);
});

test('an owner and a member are never sent to an administrator’s token', () => {
  for (const kind of ['owner', 'member'] as const) {
    const html = guide(kind);

    assert.doesNotMatch(html, /administrator/);
    assert.match(html, /TeamHub does not run runners for organizations/);
    assert.match(html, /href="\/settings\/profile"/);
  }

  assert.doesNotMatch(guide('operator'), /does not run runners|ANTHROPIC_API_KEY/);
});

test('a member gets no link to a tab of the settings they do not have', () => {
  assert.doesNotMatch(guide('member'), /\/settings\/github/);
  assert.match(guide('owner'), /href="\/settings\/github"/);
  assert.match(guide('operator'), /href="\/settings\/github"/);
});

test('where a shared runner takes the organization’s agent runs, the guide does not say that there is none', () => {
  assert.doesNotMatch(guide('owner', true), /does not run runners/);
});

test('the guide is folded unless it is told to be open', () => {
  assert.match(guide('owner'), /^<details class="panel runner-guide" open="">/);
  assert.match(render(h(RunnerGuide, { kind: 'owner', origin, open: false, shared: false })), /^<details class="panel runner-guide"><summary>/);
});

test('a shared runner takes agent runs when it says so itself, not for runs it took before it was shared', () => {
  assert.equal(sharesAgentRuns(runner({})), true);
  assert.equal(sharesAgentRuns(runner({ online: false, work: [work('agents', false)] })), true, 'one that is away is still one');
  assert.equal(sharesAgentRuns(runner({ work: [work('e2e')] })), false);
  assert.equal(sharesAgentRuns(runner({ work: [work('agents', false), work('e2e')] })), false, 'refused as shared, heard from about test jobs alone');
  assert.equal(sharesAgentRuns(runner({ shared: false })), false);
});

test('a shared runner for test jobs alone is not said to need anybody’s model key', () => {
  const tests = render(h(RunnerCard, { runner: runner({ work: [] }), owner: null }));

  assert.match(tests, /It takes no agent runs/);
  assert.doesNotMatch(tests, /model key/);
});

test('every phrase of the guide and of the page has its Polish', () => {
  for (const view of ['runner-guide.tsx', 'runners.tsx']) {
    const source = readFileSync(new URL(`../src/views/${view}`, import.meta.url), 'utf8');
    const phrases = [...source.matchAll(/\bt\('([^']+)'/g)].map((match) => match[1]);

    assert.ok(phrases.length > 10, view);
    assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), [], view);
  }
});

test('Settings → My keys says that nothing uses the keys in this organization alone: they are the account’s, and another organization’s runner may', () => {
  const source = readFileSync(new URL('../src/views/settings.tsx', import.meta.url), 'utf8');
  const note = /\bt\('(No shared runner takes agent runs[^']+)'/.exec(source)?.[1] ?? '';

  assert.match(note, /nothing here uses these keys\. They belong to your account: .+ another organization of yours/);
  assert.ok(note in pl);
});

test('several runs of one issue on a runner are one link with their number', () => {
  const same = { title: 'WEB-35 Refund', href: '/issue/WEB-35' };
  const other = { title: 'WEB-36 Invoice', href: '/issue/WEB-36' };
  const card = h(RunnerCard, { runner: runner({ work: [{ ...work('agents'), active: [same, other, same, same] }] }), owner: null });
  const html = render(h(SessionProvider, { boot: { user: { id: 7 }, users: [], modules: [] } as never, refresh: async () => undefined }, card));

  assert.deepEqual([...html.matchAll(/<li>.*?<\/li>/g)].map(([row]) => row.replace(/<[^>]+>/g, '')), ['WEB-35 Refund×\u00a03', 'WEB-36 Invoice']);
});
