// Locked Confluence elements as `<Markdown>` shows them (`src/components/markdown.tsx`, TEAM-58).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The router listens for the browser's back button when it loads.
Object.assign(globalThis.window, { addEventListener: () => undefined });

const { Markdown } = await import('../src/components/markdown.tsx');
const { SessionProvider } = await import('../src/session.tsx');

/** Just what `<Markdown>` reads of the session: a signed-in user and the project WEB. */
const boot = { user: { id: 1 }, users: [], formerUsers: [], modules: [], projects: [{ key: 'WEB' }] } as never;

const markdown = (text: string) => render(h(SessionProvider, { boot, refresh: async () => undefined }, h(Markdown, { text })));

test('a locked Jira macro of a project here is shown read-only and still leads to its issue', () => {
  const html = markdown('Tracked in [WEB-1](confluence-locked:jira:0123456789abcdef).');

  assert.match(html, /<span class="locked-inline" title="[^"]+"><a href="[^"]*\/issue\/WEB-1"[^>]*>WEB-1<\/a><\/span>/, html);
  assert.doesNotMatch(html, /href=""|confluence-locked/, html);
});

test('a locked element that is no issue here leads nowhere', () => {
  for (const text of ['[OPS-1](confluence-locked:jira:0123456789abcdef)', '[@anna](confluence-locked:mention:0123456789abcdef)']) {
    const html = markdown(text);

    assert.match(html, /<span class="locked-inline" title="[^"]+">[^<]+<\/span>/, html);
    assert.doesNotMatch(html, /<a /, html);
  }
});

test('a locked block is a labelled box with its readable rendering, not code', () => {
  const html = markdown('```confluence-locked:expand:fedcba9876543210\n**Details**\n```');

  assert.match(html, /<div class="locked-block"><div class="locked-block-label">Confluence: expand\. [^<]+<\/div><div class="markdown "><p><strong>Details<\/strong><\/p><\/div><\/div>/, html);
  assert.doesNotMatch(html, /<pre|<code/, html);
});
