// What the start page says about code (`ActivityFeed`, TEAM-219): each host's requests in its own words.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

Object.assign(globalThis.window, { addEventListener: () => undefined, removeEventListener: () => undefined, matchMedia: () => ({ matches: false, addEventListener: () => undefined }) });

const { SessionProvider } = await import('../src/session.tsx');
const { ActivityFeed } = await import('../src/views/dashboard.tsx');

const boot = { user: { id: 1 }, users: [], formerUsers: [], modules: [], projects: [] } as never;

/** The words of the row about request 7, merged on `host`; what GitHub delivers names none. */
function row(host?: string): string {
  const payload = { action: 'merged', number: 7, url: 'https://code.example.com/7', ...(host && { host }) };
  const item = { id: 1, at: '2026-12-01T10:00:00Z', actorId: null, actorLabel: 'Host', kind: 'github.pr', projectKey: 'WEB', issueKey: 'WEB-1', issueSummary: 'Export', payload };

  return render(h(SessionProvider, { boot, refresh: async () => undefined }, h(ActivityFeed, { items: [item] }))).replace(/<[^>]*>/g, '');
}

test('a merge request on GitLab is called one, and written with its own sign', () => {
  assert.match(row('gitlab'), /Host merge request !7 merged WEB-1/);
  assert.match(row(), /Host pull request #7 merged WEB-1/);
  assert.match(row('github'), /Host pull request #7 merged WEB-1/);
});
