// Nothing reaches past its card, panel or window at any width: rows of fields and buttons wrap as
// a whole (a button's label never breaks), and a table wider than its card scrolls inside it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { Fragment, createElement as h } from 'react';

import { render } from './render.ts';

const { SettingsCard, TableScroll } = await import('../src/components/ui/settings-card.tsx');
const { bindShortWords, formatDate, formatShortDate, formatSize } = await import('../src/i18n/index.ts');

const app = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');
const agents = readFileSync(new URL('../../modules/agents/web/styles.css', import.meta.url), 'utf8');
const e2e = readFileSync(new URL('../../modules/e2e/web/styles.css', import.meta.url), 'utf8');
const phone = readFileSync(new URL('../src/phone.ts', import.meta.url), 'utf8').match(/PHONE = '([^']+)'/)?.[1] ?? assert.fail('no phone query');

/** The declarations of the rule whose selector is exactly `selector`. */
function rule(css: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return css.match(new RegExp(`\\n\\s*${escaped} \\{([^}]*)\\}`))?.[1] ?? assert.fail(`no rule ${selector}`);
}

/** The body of the at-rule that starts with `head`, up to its closing brace at the line start. */
function block(css: string, head: string): string {
  const start = css.indexOf(`${head} {`);
  assert.ok(start >= 0, `no block ${head}`);

  return css.slice(start, css.indexOf('\n}', start));
}

test('a field and its button wrap as a row, and fields start narrow so they share a line where they fit', () => {
  assert.match(rule(app, '.inline-form'), /flex-wrap: wrap;/);
  const field = rule(app, '.inline-form > .input');
  assert.match(field, /flex: 1 1 auto;/);
  assert.match(field, /width: 12rem;/);
  assert.match(rule(app, '.inline-form .input'), /max-width: 320px;/);
  assert.match(rule(app, '.inline-form > .suggest-input'), /width: 12rem;/);
  assert.match(rule(app, '.inline-form > code'), /overflow-wrap: break-word;/);
  // Inside a table cell the row keeps to one line, or the table would squeeze the cell.
  assert.match(rule(app, '.table .inline-form'), /flex-wrap: nowrap;/);
  // A button's own label stays on one line: the row wraps, not the text.
  assert.match(rule(app, '.button'), /white-space: nowrap;/);
});

test('heads of views, cards and sections put their buttons under the title when both do not fit', () => {
  for (const selector of ['.view-head', '.panel-head', '.section-head', '.dialog-foot', '.row-end']) {
    assert.match(rule(app, selector), /flex-wrap: wrap;/, selector);
  }
  const title = rule(app, '.view-head > :first-child');
  assert.match(title, /flex: 1 1 14rem;/);
  assert.match(title, /min-width: 0;/);
  assert.match(rule(app, '.panel-head > h2,\n.panel-head > h3'), /min-width: 0;/);
});

test('a person keeps one action in the row and the others in a menu; table rows stay on one line', () => {
  assert.match(rule(app, '.cell-actions'), /white-space: nowrap;/);
  const actions = rule(app, '.person-actions');
  assert.match(actions, /display: inline-flex;/);
  assert.match(actions, /gap: 6px;/);
  // A destructive menu item is set apart by a line (Carbon: destructive actions last, after a divider).
  assert.match(rule(app, '.menu-item.menu-danger:not(:first-child)::before'), /border-top: 1px solid var\(--line\);/);
});

test('a settings card keeps its children inside and lays out its tables by its own width', () => {
  assert.match(rule(app, '.settings-card'), /container: settings-card \/ inline-size;/);
  assert.match(rule(app, '.settings-card > :where(:not(.panel-head))'), /max-width: calc\(100% - 28px\);/);
  assert.match(rule(app, '.table-scroll'), /overflow-x: auto;/);
  // A loading form keeps its own narrower limit inside the card.
  assert.match(rule(app, '.settings-card > .skeleton-form'), /max-width: min\(560px, calc\(100% - 28px\)\);/);
  assert.match(block(app, '@container settings-card (max-width: 600px)'), /\.people-table tr \{\s*display: flex;\s*flex-wrap: wrap;/);
  assert.match(block(app, '@container settings-card (max-width: 420px)'), /padding-left: 6px;/);
});

test('pull request rows, the epics beside the backlog and agent activities fit a narrow screen', () => {
  assert.match(rule(app, '.pr-row'), /flex-wrap: wrap;/);
  assert.match(rule(app, '.pr-tags'), /flex: 0 1 auto;/);
  assert.match(rule(app, '.pr-title'), /flex: 1 1 12em;/);
  // A project on GitLab can lie many groups deep, and its path has no spaces.
  assert.match(app, /\.pr-ref,\n\.repo-name > a,\n\.repo-path \{\s*min-width: 0;\s*overflow-wrap: anywhere;/);
  // Above the backlog on a narrow screen, the epics stay one under another, never side by side.
  assert.doesNotMatch(block(app, '@media (max-width: 960px)'), /flex-direction: row|flex-wrap: wrap/);
  assert.match(rule(agents, '.agents-activity'), /grid-template-columns: minmax\(140px, 220px\) minmax\(0, 1fr\);/);
  assert.match(rule(agents, '.agents-activity-choice > .picker'), /min-width: min\(180px, 100%\);/);
  assert.match(block(agents, '@media (max-width: 640px)'), /grid-template-columns: minmax\(0, 1fr\);/);
});

test('a popover is never wider than the window, and a test’s branch line wraps under it on a phone', () => {
  assert.match(rule(app, '.popover'), /max-width: calc\(100vw - 16px\);/);
  const side = block(e2e, `@media ${phone}`);
  assert.match(side, /\.e2e-issue-test-side \{\s*flex: 1 1 100%;\s*align-items: flex-start;\s*min-width: 0;/);
  // The run's rows narrow in a second block of the same width.
  assert.match(e2e, /@media \(max-width: 760px\), [^{]* \{[^@]*\.e2e-rrow-side \{\s*flex: 1 1 100%;\s*justify-content: flex-start;\s*min-width: 0;/);
});

test('every stylesheet asks for a phone the way src/phone.ts does, also for one held sideways', () => {
  for (const module of ['agents', 'automation', 'e2e', 'fields', 'reports', 'timeline', 'wiki']) {
    const css = readFileSync(new URL(`../../modules/${module}/web/styles.css`, import.meta.url), 'utf8');
    assert.ok(css.includes(`@media ${phone} {`), module);
    assert.doesNotMatch(css, /@media \(max-width: 760px\) \{/, module);
  }

  assert.ok(app.includes(`@media ${phone} {`));
  assert.doesNotMatch(app, /@media \(max-width: 760px\) \{/);
});

test('an issue title with no spaces, like a pasted address, breaks inside its column', () => {
  assert.match(rule(app, '.issue-title'), /overflow-wrap: break-word;/);
  // Not on every inline edit: in a table it would let a column of names squeeze to one letter.
  assert.doesNotMatch(rule(app, '.inline-edit'), /overflow-wrap/);
});

test('a settings card puts its tables, also those in a fragment, in a box that scrolls sideways', () => {
  const html = render(
    h(
      SettingsCard,
      { title: 'People', children: null },
      h('table', { className: 'table' }, h('tbody')),
      h(Fragment, null, h('p', null, 'Note'), h('table', { className: 'table storage' }, h('tbody'))),
      h('div', { className: 'inline-form' }),
    ),
  );
  // A scrolling box is reachable with the keyboard and named after its card.
  const box = '<div class="table-scroll" role="region" tabindex="0" aria-label="People">';
  assert.equal(html.split(`${box}<table class="table">`).length - 1, 1);
  assert.equal(html.split(`${box}<table class="table storage">`).length - 1, 1);
  assert.match(html, /<p>Note<\/p>/);
  assert.match(html, /<div class="inline-form"><\/div>/);
  assert.doesNotMatch(html, /table-scroll"><div/);
});

test('a table deeper in a card scrolls in a named box of its own', () => {
  const html = render(h(TableScroll, { label: 'Projects' }, h('table', { className: 'table storage-table' }, h('tbody'))));
  assert.equal(html, '<div class="table-scroll" role="region" tabindex="0" aria-label="Projects"><table class="table storage-table"><tbody></tbody></table></div>');
});

test('headings wrap into balanced lines and paragraphs avoid a lone last word', () => {
  assert.match(rule(app, 'h1,\nh2,\nh3'), /text-wrap: balance;/);
  assert.match(rule(app, 'p'), /text-wrap: pretty;/);
});

test('a Polish one-letter word is joined to the next one, and a size keeps its unit', () => {
  assert.equal(bindShortWords('0 B z 5 GB'), '0 B z\u00a05 GB');
  assert.equal(bindShortWords('Pomiń a i w środku'), 'Pomiń a\u00a0i\u00a0w\u00a0środku');
  assert.equal(bindShortWords('W toku („z kodem”)'), 'W\u00a0toku („z\u00a0kodem”)');
  // Longer words and words ending in such a letter stay as they are.
  assert.equal(bindShortWords('Kolumny tablicy'), 'Kolumny tablicy');
  assert.equal(formatSize(5 * 1024 ** 3), '5\u00a0GB');
  // A date never breaks across lines.
  assert.doesNotMatch(formatDate('2026-12-20'), / /);
  assert.doesNotMatch(formatShortDate('2026-12-20'), / /);
});

test('a person stacked under the name keeps role, state and buttons on one line', () => {
  const stacked = block(app, '@container settings-card (max-width: 600px)');
  assert.match(stacked, /\.people-table tr > td\.cell-actions \{\s*margin-left: auto;/);
  assert.match(stacked, /\.people-table tr > td:has\(> \.picker\) \{\s*display: flex;\s*flex-direction: column;/);
  assert.match(stacked, /\.people-table td > \.picker-field \{\s*width: auto;/);
});

test('on a phone-sized card a field and its button each take the whole width, except in a table', () => {
  const phone = block(app, '@container settings-card (max-width: 420px)');
  assert.match(phone, /\.inline-form:not\(\.table \.inline-form\) > :is\(\.input, \.suggest-input, \.button, code\) \{\s*flex: 1 1 100%;/);
});

test('an invitation keeps its two buttons in the row, wrapping inside the cell, and a long address breaks in the name column', () => {
  assert.match(rule(app, '.people-table .cell-actions'), /white-space: normal;/);
  assert.match(rule(app, '.people-table .cell-actions > .button'), /margin-block: 2px;/);
  assert.match(rule(app, '.people-table td:first-child .muted'), /overflow-wrap: anywhere;/);
  // A person's own row keeps its action and menu on one line.
  assert.doesNotMatch(rule(app, '.person-actions'), /wrap/);
});

test('a schedule’s tasks come one under another, like the rows of a list', () => {
  assert.match(rule(app, '.schedule-cards'), /grid-template-columns: minmax\(0, 1fr\);/);
});
