// The cards and rows of runs (`web/runs.tsx`, `web/panel.tsx`, `web/page.tsx`): which cards start open
// on a phone, the rows of the start page that say what the work is and lead to it, what the page says
// when a filter hides every run, and the name of the settings page as a link for those who may use it.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';
import type { AgentRun } from '../../../../web/src/bindings/AgentRun.ts';
import { pl } from '../../../../web/src/i18n/pl.ts';
import { polish } from '../../web/pl.ts';

Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { pathname: '/agents', search: '', reload: () => undefined },
});

const { createElement: h } = await import('react');
const { SessionProvider } = await import('../../../../web/src/session.tsx');
const { setLanguage } = await import('../../../../web/src/i18n/index.ts');
const { NoRuns } = await import('../../web/page.tsx');
const { DashboardPart } = await import('../../web/panel.tsx');
const { RunCard, startsFolded } = await import('../../web/runs.tsx');
const { SettingsMessage } = await import('../../web/settings-link.tsx');

function run(id: number, fields: Partial<AgentRun> = {}): AgentRun {
  return {
    id,
    projectKey: 'WEB',
    issueKey: 'WEB-35',
    issueSummary: 'Refund for a returned order',
    kind: 'implement',
    engine: 'claude',
    provider: 'anthropic',
    state: 'waiting',
    createdAt: '2026-12-24T10:00:00Z',
    requestedBy: 1,
    runnerId: 'desk',
    runnerName: 'Anna’s laptop',
    pendingProposals: 1,
    pendingQuestion: null,
    instructions: '',
    ...fields,
  } as AgentRun;
}

function shown(element: ReturnType<typeof h>, orgRole = 'owner'): string {
  const user = { id: 1, name: 'Anna', orgRole };

  return render(h(SessionProvider, { boot: { user, users: [user], modules: [], projects: [] } as never, refresh: async () => undefined }, element));
}

const working = run(1, { state: 'running', pendingProposals: 0 });
const first = run(2);
const second = run(3, { kind: 'breakdown' });
const runs = [working, first, second];

test('on a phone only the first run that waits for someone starts open, elsewhere every one that is not finished', () => {
  const open = (phone: boolean) =>
    runs.filter((one) => shown(h(RunCard, { run: one, canDecide: true, settings: undefined, folded: startsFolded(one, runs, phone) })).includes('aria-expanded="true"')).map((one) => one.id);

  assert.deepEqual(open(true), [2]);
  assert.deepEqual(open(false), [1, 2, 3]);
});

test('a row of the start page names the kind of work and has one link: to the issue, or without one to the runs', () => {
  const html = shown(h(DashboardPart, { data: { waiting: [first, second, run(4, { issueKey: null, kind: 'intake' })] } }));

  for (const kind of ['Implement in code', 'Break down into subtasks', 'Issues from a description']) {
    assert.ok(html.includes(`<strong>${kind}</strong>`), kind);
  }

  assert.deepEqual([...html.matchAll(/href="([^"]+)"/g)].map(([, href]) => href), ['/issue/WEB-35', '/issue/WEB-35', '/agents']);
});

test('a filter that hides every run says so, and does not explain how to begin', () => {
  assert.match(shown(h(NoRuns, { filtered: false })), /No agent has been given work yet/);

  const filtered = shown(h(NoRuns, { filtered: true }));
  assert.match(filtered, /Nothing matches the filter\./);
  assert.doesNotMatch(filtered, /No agent has been given work yet|Open an issue/);
});

test('a message links the settings it names for the owner, and is plain text for the rest', () => {
  const text = 'The server has no model key yet. An administrator sets one in Settings → AI agents.';

  assert.equal(shown(h(SettingsMessage, { text })), '<span>The server has no model key yet. An administrator sets one in <a href="/settings/agents">Settings → AI agents</a>.</span>');
  assert.match(shown(h(SettingsMessage, { text, beside: true })), /<a href="\/settings\/agents" target="_blank">/);
  assert.equal(shown(h(SettingsMessage, { text }), 'member'), `<span>${text}</span>`);
  assert.equal(shown(h(SettingsMessage, { text: 'No page is named.' })), '<span>No page is named.</span>');
});

test('the Polish messages name the settings page by the name the link is found by', () => {
  const name = pl['Settings → AI agents'];

  for (const [english, translated] of Object.entries(polish)) {
    assert.equal(String(translated).includes(name), english.includes('Settings → AI agents'), english);
  }

  setLanguage('pl');
  assert.match(shown(h(SettingsMessage, { text: polish['no model key is set (Settings → AI agents)'] })), new RegExp(`<a href="/settings/agents">${name}</a>`));
  setLanguage('en');
});

test('checking source is optional, requires consent, a branch and distinct paths, and trims the request', async () => {
  const { incomplete, requestFor, VerificationFields } = await import('../../web/verification.tsx');
  assert.equal(requestFor(null), undefined);
  assert.equal(incomplete(null), false);
  const check = { repo: 'org/repo', branch: ' main ', paths: ['src/a.ts', ' ', ' b.md '], shareWithModel: true };
  assert.deepEqual(requestFor(check), { ...check, branch: 'main', paths: ['src/a.ts', 'b.md'] });
  assert.equal(incomplete(check), false);
  for (const patch of [{ repo: '' }, { branch: ' ' }, { paths: [''] }, { paths: ['a', ' a '] }, { paths: ['1','2','3','4','5','6','7'] }, { shareWithModel: false }]) {
    assert.equal(incomplete({ ...check, ...patch }), true);
  }
  const html = shown(h(VerificationFields, { projectKey: 'WEB', value: check, onChange: () => undefined }));
  assert.match(html, /64 KiB/);
  assert.match(html, /Send these files to the configured AI provider/);
});
