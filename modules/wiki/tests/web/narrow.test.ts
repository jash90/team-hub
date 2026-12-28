// The knowledge base in a narrow window: the page comes before the tree of pages, and what stops
// saving is said in words, for a finger finds no hint over a button.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

const browser = (globalThis as unknown as { window: object }).window;
Object.assign(browser, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { keepDraft } = await import('../../../../web/src/drafts.ts');
const { SessionProvider } = await import('../../../../web/src/session.tsx');
const { Editor } = await import('../../web/editor.tsx');
const { useTreeHidden } = await import('../../web/parts.tsx');

const boot = { user: { id: 1 }, users: [], formerUsers: [], modules: [], projects: [] } as never;

test('above the page the tree is closed until asked for; beside it the last choice holds', () => {
  let asked = '';

  function hidden(narrow: boolean, stored: string | null): string {
    Object.assign(browser, {
      localStorage: { getItem: () => stored },
      matchMedia: (query: string) => {
        asked = query;
        return { matches: narrow };
      },
    });

    return render(h(() => String(useTreeHidden(7)[0])));
  }

  assert.equal(hidden(true, null), 'true');
  assert.equal(hidden(true, 'false'), 'true');
  assert.equal(hidden(false, null), 'false');
  assert.equal(hidden(false, 'true'), 'true');

  const css = readFileSync(new URL('../../web/styles.css', import.meta.url), 'utf8');
  assert.ok(css.includes(`@media ${asked} {\n  .wiki-layout {`), asked);
});

test('with a newer version saved meanwhile the editor says in words what to do before saving', () => {
  keepDraft('wiki:7', { base: 1, title: 'Home', body: 'Mine', message: '', started: { title: 'Home', body: 'Old' } });
  const page = { id: 7, version: 2, spaceKey: 'DOC', title: 'Home', body: 'Theirs', locked: false, updatedAt: '2026-12-01T10:00:00Z', updatedBy: null } as never;
  const html = render(
    h(SessionProvider, { boot, refresh: async () => undefined }, h(Editor, { page, titles: new Map(), spaceKeys: new Set(), reload: async () => undefined, onSaved: () => undefined })),
  );
  keepDraft('wiki:7', null);

  assert.match(html, />Decide above what to do with the newer version first<\/p>/);
});
