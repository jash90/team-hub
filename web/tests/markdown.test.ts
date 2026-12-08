// Locked Confluence elements as `<Markdown>` shows them (`src/components/markdown.tsx`, TEAM-58).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The router listens for the browser's back button when it loads.
Object.assign(globalThis.window, { addEventListener: () => undefined });

const { Markdown, linkify } = await import('../src/components/markdown.tsx');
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

// Linking keys and `[[links]]` leaves code alone, with fences as CommonMark closes them (TEAM-58).
test('a fence of four backticks holds fences of three, and nothing inside it is linked', () => {
  const block = '````confluence-locked:code:0123456789abcdef\n```\nWEB-1 and [[Guide]]\n```\n````\n';
  const linked = linkify(`${block}After WEB-2.`, ['WEB']);

  assert.equal(linked, `${block}After [WEB-2](/issue/WEB-2).`);
});

test('a tilde fence is closed only by tildes, and a longer fence closes a shorter one', () => {
  // Nothing in it is in backticks of its own: only the tilde fence keeps WEB-1 and WEB-3 unlinked.
  const tildes = '~~~\nWEB-1\n```\nWEB-3\n~~~\n';
  assert.equal(linkify(`${tildes}WEB-2`, ['WEB']), `${tildes}[WEB-2](/issue/WEB-2)`);

  const longer = '```\nWEB-1\n`````\n';
  assert.equal(linkify(`${longer}WEB-2`, ['WEB']), `${longer}[WEB-2](/issue/WEB-2)`);
});

test('a fence never closed runs to the end', () => {
  const text = 'Before WEB-1\n````\nWEB-2 [[Guide]]\n';

  assert.equal(linkify(text, ['WEB']), text.replace('Before WEB-1', 'Before [WEB-1](/issue/WEB-1)'));
});

test('fences in quotes and lists, code spans and links are left alone; the text around them is linked', () => {
  for (const fenced of ['> ~~~\n> WEB-1\n> ~~~\n', '- ~~~\n  WEB-1\n  ~~~\n', '1. ~~~\n   WEB-1\n   ~~~\n']) {
    assert.equal(linkify(`${fenced}WEB-2`, ['WEB']), `${fenced}[WEB-2](/issue/WEB-2)`, fenced);
  }

  assert.equal(
    linkify('`WEB-1`, ``a ` WEB-2``, ```WEB-3```, [WEB-4](/x) and WEB-5 in [[Guide]]', ['WEB']),
    '`WEB-1`, ``a ` WEB-2``, ```WEB-3```, [WEB-4](/x) and [WEB-5](/issue/WEB-5) in [Guide](/wiki-go?title=Guide)',
  );
});
