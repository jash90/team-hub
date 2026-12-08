// A page changed both here and in Confluence (`modules/wiki/web/conflict.tsx`, TEAM-58): both
// versions for everyone who may see the page, and the choice for an owner only.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

// The shared controls listen to the browser when they load.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { ConflictComparison, SyncConflictView, keepSide, rereadsConflict } = await import('../../web/conflict.tsx');
const { SessionProvider } = await import('../../../../web/src/session.tsx');
const { polish } = await import('../../web/pl.ts');

type Conflict = Parameters<typeof SyncConflictView>[0]['conflict'];

const conflict: Conflict = {
  pageId: 7,
  title: 'Home',
  wikiSpaceKey: 'DOC',
  baseVersion: 1,
  localVersion: 3,
  localBody: 'Edited **here**.',
  remoteVersion: 2,
  remoteBody: 'Changed in Confluence.',
  lines: [
    { kind: 'removed', text: 'Changed in Confluence.' },
    { kind: 'added', text: 'Edited **here**.' },
  ],
  editors: ['Ewa Editor'],
  since: '2026-12-01T10:00:00Z',
  foundBy: 'Ada Admin',
  sourceUrl: 'https://acme.atlassian.net/wiki/spaces/DOC/pages/1',
  twoWay: true,
  editsRefused: null,
  canResolve: true,
};

/** What the page body reads of the session: a signed-in user and no projects. */
const boot = { user: { id: 1 }, users: [], formerUsers: [], modules: [], projects: [] } as never;

const view = (shown: Conflict) =>
  render(h(SessionProvider, { boot, refresh: async () => undefined }, h(SyncConflictView, { conflict: shown, titles: new Map(), spaceKeys: new Set(), onChoose: () => undefined })));

test('both versions are shown side by side, with who edited here and who found the conflict', () => {
  const html = view(conflict);

  assert.match(html, /Here \(version 3\)/);
  assert.match(html, /Edited <strong>here<\/strong>\./);
  assert.match(html, /In Confluence \(version 2\)/);
  assert.match(html, /Changed in Confluence\./);
  assert.match(html, /Ewa Editor edited this page here, starting from Confluence’s version 1/);
  assert.match(html, /Found by the sync Ada Admin ran/);
});

test('an owner chooses which version stays; keeping the edits made here needs two-way sync', () => {
  const html = view(conflict);

  assert.match(html, />Keep Confluence’s version<\/button>/);
  assert.match(html, /<button[^>]*class="button button-primary button-md"[^>]*>Keep the edits made here<\/button>/);
  assert.doesNotMatch(html, /<button[^>]*disabled=""[^>]*>Keep the edits made here<\/button>/);
  assert.doesNotMatch(html, /<button[^>]*disabled=""[^>]*>Keep Confluence’s version<\/button>/);
  assert.doesNotMatch(html, /An owner of the organization chooses/);

  const oneWay = view({ ...conflict, twoWay: false });
  assert.match(oneWay, /<button[^>]*disabled=""[^>]*>Keep the edits made here<\/button>/);
  assert.match(oneWay, />Keep Confluence’s version<\/button>/);
  assert.doesNotMatch(oneWay, /<button[^>]*disabled=""[^>]*>Keep Confluence’s version<\/button>/);
});

test('edits the sync would refuse on top of Confluence’s version cannot be kept, and the button says why', () => {
  const reason = 'Confluence has elements on this page that the copy here does not keep, so these edits cannot be sent; detach the page to keep them here';
  const html = view({ ...conflict, editsRefused: reason });

  assert.match(html, /<button[^>]*disabled=""[^>]*title="Confluence has elements on this page[^"]*"[^>]*>Keep the edits made here<\/button>/);
  assert.match(html, />Keep Confluence’s version<\/button>/);
  assert.doesNotMatch(html, /<button[^>]*disabled=""[^>]*>Keep Confluence’s version<\/button>/);
});

test('a sync of the page’s space reads the comparison again; other events and spaces do not', () => {
  const event = (kind: string, wikiSpaceKey: string) => ({ id: 1, at: '', actorId: null, kind, projectId: null, issueId: null, payload: { wikiSpaceKey } });

  assert.equal(rereadsConflict(event('confluence.imported', 'DOC'), 'DOC'), true);
  assert.equal(rereadsConflict(event('confluence.imported', 'OPS'), 'DOC'), false);
  assert.equal(rereadsConflict(event('page.updated', 'DOC'), 'DOC'), false);
});

test('a refused choice reads the comparison again before the refusal is shown; a taken one does not', async () => {
  let reread = 0;
  const refusal = new Error('The conflict changed since it was shown');

  await assert.rejects(
    keepSide(() => Promise.reject(refusal), () => (reread += 1)),
    (error) => error === refusal,
  );
  assert.equal(reread, 1);

  const resolved = { pageId: 7, kept: 'team-hub' as const, version: 3, editsVersion: 3, sourceVersion: 2 };
  assert.equal(await keepSide(() => Promise.resolve(resolved), () => (reread += 1)), resolved);
  assert.equal(reread, 1);
});

test('anybody else sees the comparison and is told who chooses, with no button that would be refused', () => {
  const html = view({ ...conflict, canResolve: false });

  assert.match(html, /Changed in Confluence\./);
  assert.match(html, /An owner of the organization chooses which version stays\./);
  assert.doesNotMatch(html, /Keep Confluence’s version|Keep the edits made here/);
});

test('when Confluence’s version could not be read there is nothing to choose against yet', () => {
  // A newer version sent without its body, and no version at all.
  for (const remoteVersion of [3, null]) {
    const html = view({ ...conflict, remoteVersion, remoteBody: null });

    assert.match(html, /Confluence’s version could not be read\. Sync the space again to compare both versions\./);
    assert.doesNotMatch(html, /Keep Confluence’s version|Keep the edits made here/);
    // Nor anything to compare line by line.
    assert.doesNotMatch(html, /Lines that differ/);
  }

  assert.match(view(conflict), />Lines that differ<\/button>/);
});

test('the lines that differ are never drawn against a version of Confluence’s that was not read', () => {
  const comparison = (shown: Conflict, how: 'side' | 'lines') =>
    render(h(SessionProvider, { boot, refresh: async () => undefined }, h(ConflictComparison, { conflict: shown, shown: how, titles: new Map(), spaceKeys: new Set() })));

  // Read: the lines that differ, as the module sent them.
  const read = comparison(conflict, 'lines');
  assert.match(read, /Lines marked \+ are only here/);
  assert.match(read, /Changed in Confluence\./);

  // Not read, even with lines sent by an older server: both sides, Confluence's saying it was not
  // read, and no line marked as only here.
  for (const remoteVersion of [3, null]) {
    const unread = comparison({ ...conflict, remoteVersion, remoteBody: null, lines: [{ kind: 'added', text: 'Edited **here**.' }] }, 'lines');

    assert.doesNotMatch(unread, /Lines marked \+ are only here/);
    assert.match(unread, /Here \(version 3\)/);
    assert.match(unread, /Confluence’s version could not be read\. Sync the space again to compare both versions\./);
  }
});

test('every text of the comparison has its Polish', () => {
  for (const text of [
    'Changed here and in Confluence',
    '{names} edited this page here, starting from Confluence’s version {base}, while it changed in Confluence.',
    'Found by the sync {name} ran {when}.',
    'Found by a sync {when}.',
    'How to compare',
    'Side by side',
    'Lines that differ',
    'Here (version {version})',
    'In Confluence (version {version})',
    'In Confluence',
    'Confluence’s version could not be read. Sync the space again to compare both versions.',
    'Lines marked + are only here; lines marked − are only in Confluence.',
    'Keep Confluence’s version',
    'Keep the edits made here',
    'The space is not synced both ways with Confluence, so the edits made here cannot go there.',
    'An owner of the organization chooses which version stays.',
    'Keep Confluence’s version?',
    'Keep the edits made here?',
    'Confluence’s version becomes the newest version of the page. The edits made here are not lost: they stay in the page’s history as version {version}.',
    'They go to Confluence with the next sync, on top of Confluence’s version {version}. If Confluence changes the page again before that, the sync holds it again and both versions can be compared once more.',
    'Confluence’s version is kept; the edits made here are version {version} in the history',
    'The edits made here go to Confluence with the next sync',
  ]) {
    assert.ok(polish[text], `no Polish for "${text}"`);
  }
});
