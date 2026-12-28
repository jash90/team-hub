// The everyday screens on a phone: a long list of the start page opens with its first rows, and the
// backlog and the board ask for the width the stylesheet uses.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

import { render } from './render.ts';

// Rendered to text a component has no window to measure: the test says whether it is a phone's.
const world = Object.assign(globalThis as unknown as { onPhone: boolean; window: object }, { onPhone: false });
Object.assign(world.window, { addEventListener: () => undefined, removeEventListener: () => undefined });
registerHooks({
  resolve: (specifier, context, next) =>
    specifier.endsWith('/phone.ts') ? { url: 'data:text/javascript,export const usePhone = () => globalThis.onPhone; export const isPhone = usePhone;', shortCircuit: true } : next(specifier, context),
});

const { createElement: h } = await import('react');
const { SessionProvider } = await import('../src/session.tsx');
const { ActivityFeed } = await import('../src/views/dashboard.tsx');

const read = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), 'utf8');
const boot = { user: { id: 1 }, users: [], formerUsers: [], modules: [], projects: [] } as never;

function feed(count: number): string {
  const items = Array.from({ length: count }, (_, id) => ({ id, at: '2026-12-01T10:00:00Z', actorId: null, actorLabel: 'Ada', kind: 'issue.created', projectKey: 'WEB', issueKey: `WEB-${id}`, issueSummary: 'Export', payload: {} }));

  return render(h(SessionProvider, { boot, refresh: async () => undefined }, h(ActivityFeed, { items })));
}

const rows = (html: string) => html.split('class="feed-row"').length - 1;

test('on a phone a long list shows its first rows and a button that names the number of all', () => {
  world.onPhone = true;
  assert.equal(rows(feed(15)), 10);
  assert.match(feed(15), /Show all 15/);
  // A single row more is shown: the button would only take its place.
  assert.equal(rows(feed(11)), 11);
  assert.doesNotMatch(feed(11), /Show all/);

  world.onPhone = false;
  assert.equal(rows(feed(15)), 15);
});

test('the backlog and the board share their widths with the stylesheet', () => {
  const css = read('styles.css');
  const over = read('views/backlog.tsx').match(/OVER_LIST = '([^']+)'/)?.[1] ?? assert.fail('no query');
  assert.ok(css.includes(`@media ${over} {\n  .backlog-layout {`), over);
  assert.match(read('views/board.tsx'), /minmax\(var\(--board-column, 240px\), 1fr\)/);
  assert.match(css, /--board-column: min\(300px, 82vw\);/);
});
