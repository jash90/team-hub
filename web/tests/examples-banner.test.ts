// The notice of a project's remaining examples (`src/components/examples-banner.tsx`, TEAM-65).
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

const { ExamplesBannerView, ExamplesCardView, removedText } = await import('../src/components/examples-banner.tsx');
const { pl } = await import('../src/i18n/pl.ts');

const noop = () => undefined;

test('with no example left there is no notice', () => {
  assert.equal(render(h(ExamplesBannerView, { count: 0, canRemove: true, onRemove: noop, onHide: noop })), '');
});

test('a project administrator gets the button that removes them, and anybody can hide the notice', () => {
  const html = render(h(ExamplesBannerView, { count: 12, canRemove: true, onRemove: noop, onHide: noop }));

  assert.match(html, /role="status"/);
  assert.match(html, /Examples from the template are still in this project: 12\./);
  assert.match(html, />Remove examples<\/button>/);
  assert.match(html, /aria-label="Hide this notice"/);
  assert.doesNotMatch(html, /A project administrator can remove them/);
});

test('anybody else is told who can remove them, with no button that would be refused', () => {
  const html = render(h(ExamplesBannerView, { count: 3, canRemove: false, onRemove: noop, onHide: noop }));

  assert.doesNotMatch(html, /Remove examples/);
  assert.match(html, /A project administrator can remove them\./);
  assert.match(html, /aria-label="Hide this notice"/);
});

test('the project settings keep Remove examples while any example is left, for when the notice is hidden', () => {
  const html = render(h(ExamplesCardView, { count: 5, onRemove: noop }));

  assert.match(html, /<h2>Template examples<\/h2>/);
  assert.match(html, /Examples from the template are still in this project: 5\./);
  assert.match(html, />Remove examples<\/button>/);
  assert.equal(render(h(ExamplesCardView, { count: 0, onRemove: noop })), '');
});

test('what was kept is said, and every text has its Polish', () => {
  assert.equal(removedText({ issues: 8, pages: 3, sprints: 1, versions: 1, kept: 0 }), 'Examples removed');
  assert.equal(removedText({ issues: 6, pages: 2, sprints: 0, versions: 1, kept: 4 }), 'Examples removed; kept because people built on them: 4');

  for (const text of [
    'Examples from the template are still in this project: {count}.',
    'A project administrator can remove them.',
    'Remove examples',
    'Hide this notice',
    'Remove the examples?',
    'Examples removed',
    'Examples removed; kept because people built on them: {count}',
    'sample pages: {count}',
    'Template examples',
    'The sample issues, pages, sprints and releases the template made go for good, with any changes made to them and the comments, logged time, attachments and links on them. The issue types, statuses and the issues and pages people made stay; an example somebody built on is kept as theirs.',
    'Remove examples, at the top of the project or in its settings, takes every sample away at once.',
  ]) {
    assert.ok(pl[text], text);
  }
});
