// The skeleton placeholders (`src/components/ui/skeleton.tsx`, TEAM-71).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

const { Skeleton, SkeletonCard, SkeletonCards, SkeletonForm, SkeletonGroup, SkeletonRows, SkeletonTable, SkeletonText } = await import('../src/components/ui/skeleton.tsx');
const { pl } = await import('../src/i18n/pl.ts');

const count = (html: string, needle: string) => html.split(needle).length - 1;

/** The markup with every `aria-hidden` element cut out: what assistive technology is left with. */
function audible(html: string): string {
  return html.replace(/<span[^>]*aria-hidden="true"[^>]*><\/span>/g, '');
}

test('a bare shape is hidden from assistive technology and takes its size', () => {
  assert.equal(render(h(Skeleton, { width: 40, height: 18, round: true })), '<span class="skeleton skeleton-round" style="width:40px;height:18px" aria-hidden="true"></span>');
});

test('every composite says "Loading…" once, on a busy wrapper, outside what is hidden', () => {
  for (const element of [h(SkeletonText), h(SkeletonRows), h(SkeletonCard), h(SkeletonCards), h(SkeletonTable), h(SkeletonForm)]) {
    const html = render(element);

    assert.match(html, /^<div class="skeleton-group [^"]*" aria-busy="true"><span class="visually-hidden">Loading…<\/span>/);
    assert.equal(count(html, 'aria-busy'), 1, html);
    assert.equal(count(html, 'Loading…'), 1, html);
    assert.equal(audible(html).replace(/<[^>]+>/g, ''), 'Loading…', html);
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
  assert.doesNotMatch(rule, /#[0-9a-f]{3,6}\b|rgb\(/i, 'a fixed colour would not follow dark mode');
  assert.match(reducedMotion(css), /\.skeleton \{[^}]*animation: none;/);
});
