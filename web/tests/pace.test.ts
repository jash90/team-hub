// How often what is on screen is asked for again while changes keep coming (`web/src/pace.ts`).
import assert from 'node:assert/strict';
import { test, type TestContext } from 'node:test';

import { paced } from '../src/pace.ts';

function watched(context: TestContext, every: number) {
  context.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });

  const runs: number[] = [];
  const pace = paced(() => runs.push(Date.now() - 1_000_000), every);

  // By single milliseconds: within one tick the mocked clock already shows its end.
  function pass(ms: number): void {
    for (let passed = 0; passed < ms; passed++) {
      context.mock.timers.tick(1);
    }
  }

  return { runs, pace, pass };
}

test('one change shows at once, and so does the next after a pause', (context) => {
  const { runs, pace, pass } = watched(context, 3000);

  pace.ask();
  pass(199);
  assert.deepEqual(runs, []);
  pass(1);
  assert.deepEqual(runs, [200]);

  pass(9800);
  pace.ask();
  pass(5000);
  assert.deepEqual(runs, [200, 10_200]);
});

test('a long series runs once in each interval, and once more after its last change', (context) => {
  const { runs, pace, pass } = watched(context, 3000);
  // As measured: Jira took 13 issues, 52 changes in 38 seconds.
  const apart = Math.round(38_000 / 52);
  let last = 0;

  for (let change = 0; change < 52; change++) {
    last = Date.now() - 1_000_000;
    pace.ask();
    pass(apart);
  }

  pass(10_000);
  assert.ok(runs.length <= 14, `${runs.length} runs`);
  assert.ok(runs.slice(1).every((at, index) => at - runs[index] >= 3000), runs.join(', '));
  assert.ok(runs[runs.length - 1] > last, 'the last change is not missed');
});

test('a run asked for elsewhere takes the place of the waiting one and starts the interval', (context) => {
  const { runs, pace, pass } = watched(context, 3000);

  pace.ask();
  pass(100);
  pace.ran();
  pass(1000);
  assert.deepEqual(runs, []);

  // The echo of one's own write.
  pace.ask();
  pass(1999);
  assert.deepEqual(runs, []);
  pass(1);
  assert.deepEqual(runs, [3100]);
});

test('what cannot wait brings the waiting run forward, and is not put off by what can', (context) => {
  const { runs, pace, pass } = watched(context, 3000);

  pace.ask();
  pass(300);
  pace.ask();
  pass(100);
  pace.ask(1000);
  pace.ask();
  pass(5000);
  assert.deepEqual(runs, [200, 1200]);
});

test('twenty moves a second apart load the list once each, and once more at the end', (context) => {
  const { runs, pace, pass } = watched(context, 3000);

  for (let moved = 0; moved < 20; moved++) {
    // The board asks for itself after its write, and then the server announces that write.
    pace.ran();
    pass(20);
    pace.ask(1000);
    pass(1080);
  }

  assert.deepEqual(runs, []);
  pass(5000);
  assert.deepEqual(runs, [19 * 1100 + 3000]);
});

test('a clock that was set back puts a run off by the interval at most', (context) => {
  const { runs, pace, pass } = watched(context, 3000);

  pace.ran();
  context.mock.timers.setTime(1);
  pace.ask();
  pass(3000);
  assert.equal(runs.length, 1);
});

test('nothing runs once it is cancelled', (context) => {
  const { runs, pace, pass } = watched(context, 3000);

  pace.ask();
  pace.cancel();
  pass(10_000);
  assert.deepEqual(runs, []);
});
