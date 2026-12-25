// The value axis of the report charts (`modules/reports/web/charts.tsx`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import '../../../../web/tests/render.ts';

const { axisTicks, formatNumber } = await import('../../web/charts.tsx');

test('the axis has a height and names each value once, also when every value is zero', () => {
  for (const max of [0, 0.01, 0.3, 3, 40]) {
    const ticks = axisTicks(max, false);
    const labels = ticks.map(formatNumber);
    assert.ok(ticks[ticks.length - 1] > 0 && ticks[ticks.length - 1] >= max, `${max}: ${ticks}`);
    assert.equal(new Set(labels).size, labels.length, `${max}: ${labels}`);
  }
});
