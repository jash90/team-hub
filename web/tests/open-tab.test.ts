// A tab whose page is loaded again behind somebody's back (TEAM-195): what it asks the server, and that
// nothing takes them off the page they work in (`web/src/session.tsx`, `web/src/api.ts`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';

import './render.ts';

const visits: string[] = [];
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { pathname: '/', search: '', origin: 'http://hub.example', assign: (to: string) => visits.push(to), reload: () => visits.push('reload') },
});

const { ApiError, api, onOrgChanged, onSessionEnded, passing, setShownOrg, standing } = await import('../src/api.ts');
const { loadBootstrap } = await import('../src/session.tsx');
const { pl } = await import('../src/i18n/pl.ts');

const realFetch = globalThis.fetch;
const sent: { path: string; headers: Record<string, string> }[] = [];

function serve(status: number, body: unknown): void {
  globalThis.fetch = (async (path: string, init: RequestInit) => {
    sent.push({ path, headers: init.headers as Record<string, string> });

    return new Response(typeof body === 'string' ? body : JSON.stringify(body), { status });
  }) as typeof fetch;
}

const boot = (user: number | null, csrf: string | null) => ({ user: user === null ? null : { id: user }, csrf, org: user === null ? null : { id: 1 }, legal: {}, formerUsers: [] });

afterEach(() => {
  globalThis.fetch = realFetch;
  onOrgChanged(null);
  onSessionEnded(null);
  setShownOrg(null);
  visits.length = 0;
  sent.length = 0;
});

test('signed out in another tab: the page stays, and is told', async () => {
  let told = 0;
  onSessionEnded(() => told++);
  serve(200, boot(7, 'one'));
  await loadBootstrap();

  serve(200, boot(null, null));
  assert.equal(await loadBootstrap(true), null);
  serve(200, boot(8, 'theirs'));
  assert.equal(await loadBootstrap(true), null, 'another person');
  assert.deepEqual([told, visits], [2, []]);

  // What is typed here is never sent with the other person's token.
  serve(200, {});
  await api.post('/api/x');
  assert.equal(sent.at(-1)?.headers['x-csrf-token'], 'one');
});

test('signed in again as the same person: the page goes on with the new token', async () => {
  serve(200, boot(7, 'one'));
  await loadBootstrap();
  serve(200, boot(7, 'two'));
  assert.equal((await loadBootstrap(true))?.csrf, 'two');
  await api.post('/api/x');

  assert.equal(sent.at(-1)?.headers['x-csrf-token'], 'two');
  assert.deepEqual(visits, []);
});

test('on the pages of signing in another session starts the application again, as before', async () => {
  serve(200, boot(7, 'three'));
  await loadBootstrap();

  assert.deepEqual(visits, ['/']);
});

test('the session is over only when the server itself says so', async () => {
  setShownOrg(3);
  const said = async (status: number, body: unknown) => {
    serve(status, body);

    return standing();
  };

  assert.equal(await said(200, { id: 3 }), 'in');
  assert.deepEqual(sent.at(-1), { path: '/api/org', headers: { 'x-org': '3' } });
  assert.equal(await said(401, { error: { code: 'unauthorized' } }), 'out');
  assert.equal(await said(403, { error: { code: 'no_organization' } }), 'out');
  assert.equal(await said(409, { error: { code: 'org_changed' } }), 'moved');
  assert.equal(await said(403, '<html>Blocked by the proxy</html>'), 'unknown');
  assert.equal(await said(502, 'Bad Gateway'), 'unknown');
  assert.deepEqual(visits, [], 'asking never loads the page again');

  globalThis.fetch = (async () => {
    throw new TypeError('no network');
  }) as typeof fetch;
  assert.equal(await standing(), 'unknown');
});

test('only a failure in passing is worth asking again', () => {
  assert.deepEqual(
    [new TypeError('no network'), new ApiError(502, 'error', ''), new ApiError(429, 'busy', ''), new ApiError(404, 'not_found', ''), new ApiError(409, 'org_changed', '')].map(passing),
    [true, true, true, false, false],
  );
});

test('what an open tab says is in Polish too', () => {
  for (const file of ['components/reload-notices.tsx', 'components/server-version.tsx', 'views/issue/frame.tsx']) {
    const source = readFileSync(new URL(`../src/${file}`, import.meta.url), 'utf8');
    const missing = [...source.matchAll(/\bt\('((?:[^'\\]|\\.)*)'/g)].map((found) => found[1]).filter((text) => !(text in pl));

    assert.deepEqual(missing, [], file);
  }
});
