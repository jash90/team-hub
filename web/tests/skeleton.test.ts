// The skeleton placeholders (`src/components/ui/skeleton.tsx`, TEAM-71).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

const { Skeleton, SkeletonBoard, SkeletonCard, SkeletonCards, SkeletonDetail, SkeletonForm, SkeletonGroup, SkeletonPage, SkeletonRows, SkeletonTable, SkeletonText } = await import('../src/components/ui/skeleton.tsx');
const { pl } = await import('../src/i18n/pl.ts');

const count = (html: string, needle: string) => html.split(needle).length - 1;

/** The opening tag of every shape (a span with the `skeleton` class) in the markup. */
const shapes = (html: string) => [...html.matchAll(/<span class="skeleton[ "][^>]*>/g)].map((match) => match[0]);

test('a bare shape is hidden from assistive technology and takes its size', () => {
  assert.equal(render(h(Skeleton, { width: 40, height: 18, round: true })), '<span class="skeleton skeleton-round" style="width:40px;height:18px" aria-hidden="true"></span>');
});

const composites = [SkeletonText, SkeletonRows, SkeletonCard, SkeletonCards, SkeletonTable, SkeletonForm, SkeletonPage, SkeletonBoard, SkeletonDetail];

test('every composite says "Loading…" once, on a busy wrapper, and hides every shape', () => {
  for (const composite of composites) {
    const html = render(h(composite));

    assert.match(html, /^<div class="skeleton-group [^"]*" aria-busy="true"><span class="visually-hidden">Loading…<\/span>/);
    assert.equal(count(html, 'aria-busy'), 1, html);
    assert.equal(count(html, 'Loading…'), 1, html);
    assert.equal(html.replace(/<[^>]+>/g, ''), 'Loading…', html);
    assert.ok(shapes(html).length > 0, html);
    assert.ok(shapes(html).every((tag) => tag.includes('aria-hidden="true"')), html);
  }
});

test('every composite reads the label it is given instead of "Loading…"', () => {
  for (const composite of composites) {
    const html = render(h(composite, { label: 'Loading the backlog' }));

    assert.match(html, /^<div class="skeleton-group [^"]*" aria-busy="true"><span class="visually-hidden">Loading the backlog<\/span>/, composite.name);
    assert.equal(count(html, 'Loading…'), 0, composite.name);
  }
});

test('composites inside a group add no label and no busy flag of their own', () => {
  const html = render(h(SkeletonGroup, { label: 'Loading the backlog' }, h(SkeletonRows, { rows: 2 }), h(SkeletonRows, { rows: 3 }), h(SkeletonCards)));

  assert.equal(count(html, 'aria-busy'), 1);
  assert.equal(count(html, 'visually-hidden'), 1);
  assert.equal(count(html, 'Loading the backlog'), 1);
  assert.equal(count(html, 'Loading…'), 0);
  assert.equal(count(html, 'class="skeleton-row"'), 5);
});

test('the shapes come in the numbers asked for', () => {
  assert.equal(count(render(h(SkeletonRows, { rows: 7 })), 'class="skeleton-row"'), 7);
  assert.equal(count(render(h(SkeletonCards, { count: 4 })), 'class="skeleton-card"'), 4);
  assert.equal(count(render(h(SkeletonForm, { fields: 2 })), 'class="skeleton-field"'), 2);

  const table = render(h(SkeletonTable, { rows: 3, columns: 5 }));

  assert.equal(count(table, 'skeleton-table-row'), 4, 'a heading row and three rows');
  assert.equal(count(table, 'skeleton-table-head'), 1);
  assert.equal(count(table, 'class="skeleton"'), 4 * 5);
  assert.equal(count(table, 'repeat(5, minmax(0, 1fr))'), 4);

  assert.equal(count(render(h(SkeletonCard, { lines: 4 })), 'skeleton-line'), 4);
  assert.equal(count(render(h(SkeletonCards, { count: 2, lines: 4 })), 'skeleton-line'), 2 * 4);
});

test('a text block ends on a shorter line, and renders the same every time', () => {
  const html = render(h(SkeletonText, { lines: 4 }));
  const widths = [...html.matchAll(/style="width:([^;"]+)"/g)].map((match) => match[1]);

  assert.equal(widths.length, 4);
  assert.equal(widths.at(-1), '60%');
  assert.ok(widths.slice(0, -1).every((width) => width !== '60%'));
  assert.equal(render(h(SkeletonText, { lines: 4 })), html);
  assert.equal(render(h(SkeletonRows)), render(h(SkeletonRows)));
});

test('a one-line text block is not cut short', () => {
  const widths = [...render(h(SkeletonText, { lines: 1 })).matchAll(/style="width:([^;"]+)"/g)].map((match) => match[1]);

  assert.equal(widths.length, 1);
  assert.notEqual(widths[0], '60%');
});

test('the titles of neighbouring rows differ in width', () => {
  const titles = [...render(h(SkeletonRows, { rows: 3 })).matchAll(/class="skeleton skeleton-grow" style="width:([^;"]+)"/g)].map((match) => match[1]);

  assert.equal(titles.length, 3);
  assert.equal(new Set(titles).size, 3, titles.join(' '));
});

test('"Loading…" has its Polish', () => {
  assert.equal(pl['Loading…'], 'Wczytywanie…');
});

/** The bodies of every `@media (prefers-reduced-motion: reduce)` block in a stylesheet. */
function reducedMotion(css: string): string {
  const bodies: string[] = [];
  let from = 0;

  for (;;) {
    const at = css.indexOf('@media (prefers-reduced-motion: reduce)', from);

    if (at === -1) {
      return bodies.join('\n');
    }

    let depth = 0;
    let index = css.indexOf('{', at);
    const start = index + 1;

    for (; index < css.length; index++) {
      depth += css[index] === '{' ? 1 : css[index] === '}' ? -1 : 0;

      if (depth === 0) {
        break;
      }
    }

    bodies.push(css.slice(start, index));
    from = index;
  }
}

test('the shimmer uses the theme colours and stops entirely for reduced motion', () => {
  const css = readFileSync(new URL('../src/styles.css', import.meta.url), 'utf8');
  const rule = css.match(/\n\.skeleton \{([^}]*)\}/)?.[1] ?? '';

  assert.match(rule, /animation: skeleton-shimmer /);
  assert.match(rule, /background: linear-gradient\([^)]*var\(--line\)[^)]*var\(--sunk\)/);

  const still = reducedMotion(css).match(/\.skeleton \{([^}]*)\}/)?.[1] ?? '';

  assert.match(still, /animation: none;/);

  // Every background takes its colours from the theme's variables only: what is left once the
  // variables, the gradient function, the numbers and the separators are cut out must be nothing.
  for (const body of [rule, still]) {
    const backgrounds = [...body.matchAll(/background(?:-color|-image)?:\s*([^;]+);/g)].map((match) => match[1]);

    assert.ok(backgrounds.length > 0, body);

    for (const value of backgrounds) {
      const rest = value
        .replace(/var\(--[\w-]+\)/g, '')
        .replace(/linear-gradient\(|\)/g, '')
        .replace(/[\d.]+(?:%|deg)?|[,\s]/g, '');

      assert.equal(rest, '', `"${value}": a fixed colour would not follow dark mode`);
    }
  }
});

// TEAM-72: the page-sized shapes.
test('a board has the columns asked for, laid out side by side, and at least one card in each', () => {
  const html = render(h(SkeletonBoard, { columns: 5, cards: 3 }));

  assert.equal(count(html, 'class="skeleton-column"'), 5);
  assert.match(html, /grid-template-columns:repeat\(5, minmax\(240px, 1fr\)\)/);

  const columns = html.split('class="skeleton-column"').slice(1);

  assert.ok(columns.every((column) => count(column, 'class="skeleton-board-card"') >= 1), html);
  assert.equal(count(html, 'class="skeleton-board-card"'), 3 + 2 + 1 + 3 + 2);
});

test('a detail page has a title, its text and the fields asked for at the side', () => {
  const html = render(h(SkeletonDetail, { fields: 4, lines: 5 }));

  assert.equal(count(html, 'class="skeleton-field"'), 4);
  assert.equal(count(html, 'skeleton-line'), 5);
  assert.equal(count(html, 'aria-busy'), 1);
});

test('a page sits in the app frame with its heading bar, and shows rows unless given its content', () => {
  const rows = render(h(SkeletonPage, { rows: 4 }));

  assert.match(rows, /^<div class="skeleton-group view" aria-busy="true">/);
  assert.equal(count(rows, 'class="view-head"'), 1);
  assert.equal(count(rows, 'class="skeleton-row"'), 4);

  const board = render(h(SkeletonPage, { className: 'view-board' }, h(SkeletonBoard, { columns: 2 })));

  assert.match(board, /^<div class="skeleton-group view view-board" aria-busy="true">/);
  assert.equal(count(board, 'class="skeleton-row"'), 0);
  assert.equal(count(board, 'class="skeleton-column"'), 2);
  assert.equal(count(board, 'aria-busy'), 1);
});

test("the app's frame, while the session is first asked about, says it loads once and shows nothing else", async () => {
  // The placeholders import the whole `ui.tsx`, whose dialogs listen on the window at load.
  Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });
  const { AppFrameSkeleton } = await import('../src/views/placeholders.tsx');
  const html = render(h(AppFrameSkeleton));

  assert.match(html, /^<div class="skeleton-group shell" aria-busy="true"><span class="visually-hidden">Loading…<\/span>/);
  assert.equal(count(html, 'aria-busy'), 1, html);
  assert.equal(html.replace(/<[^>]+>/g, ''), 'Loading…', html);
  assert.ok(['sidebar', 'topbar', 'content'].every((part) => html.includes(`class="${part}"`)), html);
});

test('work under way is a status with a pulsing dot beside its words, never a wheel', async () => {
  const { Working } = await import('../src/components/ui/feedback.tsx');
  const html = render(h(Working, { label: 'The archive is being made.' }));

  assert.equal(html, '<div class="working" role="status"><span class="pulse-dot" aria-hidden="true"></span><span class="muted">The archive is being made.</span></div>');
  assert.match(render(h(Working, { className: 'agents-underway' })), /^<div class="working agents-underway" role="status">/);
});
