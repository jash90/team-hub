// The Tests page of a project with a run (`modules/e2e/web/index.tsx`): where its latest run stands.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { RunTabs } = await import('../../web/index.tsx');

type Props = Parameters<typeof RunTabs>[0];

const latest = { id: 7, projectKey: 'WEB', status: 'passed', startedAt: '2026-12-01T10:00:00Z', createdAt: '2026-12-01T10:00:00Z', durationMs: 1000, total: 1, passed: 1, failed: 0, flaky: 0, skipped: 0, agentSteps: 0, costUsd: null } as Props['latest'];

/** The latest run and the row of tabs, in the order they are read. */
function order(phone: boolean, tab: string): string[] {
  const html = render(
    h(RunTabs, { data: { projectKey: 'WEB', runs: [], tests: [] } as unknown as Props['data'], latest, project: { id: 1, key: 'WEB' } as Props['project'], phone, tab, onTab: () => undefined, act: () => undefined, reload: () => undefined }),
  );

  // The list of tests has tabs of its own, after these.
  return [...html.matchAll(/Latest run|Scenarios from steps/g)].map(([text]) => (text === 'Latest run' ? 'run' : 'tabs'));
}

test('the latest run stands over the tabs; on a phone under them, and only with the tests', () => {
  assert.deepEqual(order(false, 'tests'), ['run', 'tabs']);
  assert.deepEqual(order(false, 'runs'), ['run', 'tabs']);
  assert.deepEqual(order(true, 'tests'), ['tabs', 'run']);
  assert.deepEqual(order(true, 'runs'), ['tabs']);
});
