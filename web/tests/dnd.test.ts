import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createElement, type DragEvent } from 'react';

import { render } from './render.ts';

const { afterDragStart, draggedIssue, useIssueDrag } = await import('../src/components/dnd.ts');

test('nothing is drawn before dragstart returns, or a quick drag kills the page in Chromium 153', async () => {
  let drawn = false;

  afterDragStart(() => {
    drawn = true;
  });

  assert.equal(drawn, false);
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.equal(drawn, true);
});

test('the dragged issue is known at once, for the first dragover', () => {
  let drag: ReturnType<typeof useIssueDrag> | undefined;

  function List() {
    drag = useIssueDrag(() => undefined);

    return null;
  }

  render(createElement(List));

  const item = drag!.item('WEB-1');
  const dataTransfer = { effectAllowed: '', setData: () => undefined };

  item.onDragStart({ dataTransfer } as unknown as DragEvent<HTMLElement>);
  assert.equal(draggedIssue(), 'WEB-1');
  assert.equal(dataTransfer.effectAllowed, 'move');

  item.onDragEnd();
  assert.equal(draggedIssue(), null);
});
