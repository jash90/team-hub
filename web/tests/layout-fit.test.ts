// Nothing reaches past its card, panel or window at any width: rows of fields and buttons wrap as
// a whole (a button's label never breaks), and a table wider than its card scrolls inside it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { Fragment, createElement as h } from 'react';

import { render } from './render.ts';

const { SettingsCard } = await import('../src/components/ui/settings-card.tsx');

const app = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');
const agents = readFileSync(new URL('../../modules/agents/web/styles.css', import.meta.url), 'utf8');
const e2e = readFileSync(new URL('../../modules/e2e/web/styles.css', import.meta.url), 'utf8');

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

test('heads of views, cards, sections and dialogs put their buttons under the title when both do not fit', () => {
  for (const selector of ['.view-head', '.panel-head', '.section-head', '.dialog-head', '.dialog-foot', '.row-end']) {
    assert.match(rule(app, selector), /flex-wrap: wrap;/, selector);
  }
  const title = rule(app, '.view-head > :first-child');
  assert.match(title, /flex: 1 1 14rem;/);
  assert.match(title, /min-width: 0;/);
  assert.match(rule(app, '.panel-head > h2,\n.panel-head > h3'), /min-width: 0;/);
});

test('the buttons of a person wrap inside their cell; other tables keep rows on one line and scroll', () => {
  assert.match(rule(app, '.cell-actions'), /white-space: nowrap;/);
  assert.match(rule(app, '.people-table .cell-actions'), /white-space: normal;/);
  assert.match(rule(app, '.people-table .cell-actions > .button'), /margin-block: 2px;/);
});

test('a settings card keeps its children inside and lays out its tables by its own width', () => {
  assert.match(rule(app, '.settings-card'), /container: settings-card \/ inline-size;/);
  assert.match(rule(app, '.settings-card > :where(:not(.panel-head))'), /max-width: calc\(100% - 28px\);/);
  assert.match(rule(app, '.table-scroll'), /overflow-x: auto;/);
  // A loading form keeps its own narrower limit inside the card.
  assert.match(rule(app, '.settings-card > .skeleton-form'), /max-width: min\(560px, calc\(100% - 28px\)\);/);
  assert.match(block(app, '@container settings-card (max-width: 800px)'), /\.people-table tr \{\s*display: flex;\s*flex-wrap: wrap;/);
  assert.match(block(app, '@container settings-card (max-width: 420px)'), /padding-left: 6px;/);
});

test('pull request rows, the epics beside the backlog and agent activities fit a narrow screen', () => {
  assert.match(rule(app, '.pr-row'), /flex-wrap: wrap;/);
  assert.match(rule(app, '.pr-tags'), /flex: 0 1 auto;/);
  assert.match(rule(app, '.pr-title'), /flex: 1 1 12em;/);
  assert.match(block(app, '@media (max-width: 960px)'), /\.epics-panel > \* \{\s*flex: 1 1 200px;\s*min-width: 0;/);
  assert.match(rule(agents, '.agents-activity'), /grid-template-columns: minmax\(140px, 220px\) minmax\(0, 1fr\);/);
  assert.match(rule(agents, '.agents-activity-choice > .picker'), /min-width: min\(180px, 100%\);/);
  assert.match(block(agents, '@media (max-width: 640px)'), /grid-template-columns: minmax\(0, 1fr\);/);
});

test('a popover is never wider than the window, and a test’s branch line wraps under it on a phone', () => {
  assert.match(rule(app, '.popover'), /max-width: calc\(100vw - 16px\);/);
  const side = block(e2e, '@media (max-width: 760px)');
  assert.match(side, /\.e2e-issue-test-side \{\s*flex: 1 1 100%;\s*align-items: flex-start;\s*min-width: 0;/);
  // The run's rows narrow in a second block of the same width.
  assert.match(e2e, /@media \(max-width: 760px\) \{[^@]*\.e2e-rrow-side \{\s*flex: 1 1 100%;\s*justify-content: flex-start;\s*min-width: 0;/);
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
  assert.equal(html.match(/<div class="table-scroll"><table class="table">/g)?.length, 1);
  assert.equal(html.match(/<div class="table-scroll"><table class="table storage">/g)?.length, 1);
  assert.match(html, /<p>Note<\/p>/);
  assert.match(html, /<div class="inline-form"><\/div>/);
  assert.doesNotMatch(html, /table-scroll"><div/);
});
