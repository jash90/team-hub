// A tap beside a dialog closes it only while it holds nothing of the person's: no typed text and no
// chosen value (TEAM-204).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { changesDialog } from '../src/components/ui/dialog-changes.ts';

/** Something in a dialog that is inside elements matching these selectors. */
function inside(...selectors: string[]): EventTarget {
  const closest = (wanted: string) => (wanted.split(', ').some((selector) => selectors.includes(selector)) ? {} : null);

  return { closest } as unknown as EventTarget;
}

test('typing, a chosen file, a tick and a native list count; the words that filter a list do not', () => {
  assert.equal(changesDialog({ type: 'input', target: inside('.dialog-body') }), true);
  assert.equal(changesDialog({ type: 'input', target: inside('.popover') }), false);
});

test('a value picked from a list counts, by a tap and with Enter', () => {
  assert.equal(changesDialog({ type: 'click', target: inside('[role="option"]', '.popover') }), true);
  assert.equal(changesDialog({ type: 'keydown', key: 'Enter', target: inside('.popover') }), true);
  assert.equal(changesDialog({ type: 'keydown', key: 'Enter', target: inside('[role="combobox"]', '.dialog-body') }), true);
});

test('a button that sets a value counts; one that opens a list, a tab or a part of the form does not', () => {
  assert.equal(changesDialog({ type: 'click', target: inside('.dialog-body button') }), true);

  for (const opener of ['[aria-haspopup]', '[aria-expanded]', '[role="tab"]', '.editor-tabs', '.suggest-input']) {
    assert.equal(changesDialog({ type: 'click', target: inside('.dialog-body button', opener) }), false, opener);
  }
});

test('moving through a dialog, a tap on its text and what is in a list beside its options change nothing', () => {
  assert.equal(changesDialog({ type: 'click', target: inside('.dialog-body') }), false);
  assert.equal(changesDialog({ type: 'click', target: inside('.popover') }), false);
  assert.equal(changesDialog({ type: 'keydown', key: 'ArrowDown', target: inside('.popover') }), false);
  assert.equal(changesDialog({ type: 'keydown', key: 'Enter', target: inside('.dialog-body') }), false);
});
