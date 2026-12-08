// A request from a tab whose session moved to another organization (`web/src/api.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

// `api.ts` pulls in the interface language, which reads the browser at import: give it a bare one.
const page = globalThis as { window?: unknown; document?: unknown };
const reloads: string[] = [];
page.window = { localStorage: { getItem: () => 'en' }, location: { reload: () => reloads.push('reload') } };
page.document = { documentElement: {} };
const { ApiError, ORG_CHANGED, api, onOrgChanged, setShownOrg } = await import('../src/api.ts');

function answer(status: number, body: unknown): typeof fetch {
  return (async () => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } })) as typeof fetch;
}

test('a refused request from a stale tab tells the page and does not reload it', async () => {
  reloads.length = 0;
  const realFetch = globalThis.fetch;
  globalThis.fetch = answer(409, { error: { code: ORG_CHANGED, message: 'This tab shows another organization' } });
  let told = 0;
  onOrgChanged(() => told++);
  setShownOrg(1);

  try {
    await assert.rejects(api.post('/api/issues/WEB-1/comments', { body: 'a draft' }), (error: unknown) => error instanceof ApiError && error.status === 409 && error.code === ORG_CHANGED);
    assert.equal(told, 1);
    assert.deepEqual(reloads, [], 'what was typed stays on screen');
  } finally {
    onOrgChanged(null);
    setShownOrg(null);
    globalThis.fetch = realFetch;
  }
});

test('without anybody listening, the stale tab loads again', async () => {
  reloads.length = 0;
  const realFetch = globalThis.fetch;
  globalThis.fetch = answer(409, { error: { code: ORG_CHANGED, message: 'This tab shows another organization' } });

  try {
    await assert.rejects(api.get('/api/bootstrap'));
    assert.deepEqual(reloads, ['reload']);
  } finally {
    globalThis.fetch = realFetch;
  }
});

test('another conflict is only an error', async () => {
  const realFetch = globalThis.fetch;
  globalThis.fetch = answer(409, { error: { code: 'conflict', message: 'Taken' } });
  let told = 0;
  onOrgChanged(() => told++);

  try {
    await assert.rejects(api.get('/api/x'), (error: unknown) => error instanceof ApiError && error.code === 'conflict');
    assert.equal(told, 0);
  } finally {
    onOrgChanged(null);
    globalThis.fetch = realFetch;
  }
});
