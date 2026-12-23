// The live connection of a tab (TEAM-195, `web/src/live.ts`), with a clock, a server and chance of the
// test's own: how it comes back, when it gives up, and when what is on screen is loaded again.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { SILENCE_MS, SPACING_MS, buildDiffers, createLive, retryDelay, type Source, type Standing } from '../src/live.ts';

const SECOND = 1_000;

class Stream implements Source {
  closed = false;
  #listeners = new Map<string, ((event: { data?: unknown }) => void)[]>();

  addEventListener(name: string, listener: (event: { data?: unknown }) => void): void {
    this.#listeners.set(name, [...(this.#listeners.get(name) ?? []), listener]);
  }

  close(): void {
    this.closed = true;
  }

  say(name: string, data?: string): void {
    this.#listeners.get(name)?.forEach((listener) => listener({ data }));
  }
}

/** A tab whose server answers `standing`, and whose time passes only in `pass`. */
function tab(standing: Standing | (() => Promise<Standing>) = 'in', chance = 0) {
  let now = 0;
  let timers: { at: number; work: () => void }[] = [];
  const at = {
    standing,
    asked: 0,
    streams: [] as Stream[],
    told: [] as string[],
    last: () => at.streams.at(-1)!,
    open: () => at.streams.filter((stream) => !stream.closed).length,
    /** Lets `ms` pass, a second at a time, with what falls due and what it waits for. */
    async pass(ms: number) {
      const end = now + ms;

      while (now < end) {
        now = Math.min(end, now + SECOND);
        const due = timers.filter((timer) => timer.at <= now);
        timers = timers.filter((timer) => timer.at > now);
        due.forEach((timer) => timer.work());
        await at.settle();
      }
    },
    settle: () => new Promise((done) => setImmediate(done)),
    timers: () => timers.length,
    /** The computer sleeps: time passes, and nothing runs. */
    sleep: (ms: number) => (now += ms),
  };
  const live = createLive(
    {
      open: () => {
        at.streams.push(new Stream());

        return at.last();
      },
      standing: async () => {
        at.asked++;

        return typeof at.standing === 'function' ? at.standing() : at.standing;
      },
      now: () => now,
      random: () => chance,
      later: (work, ms) => {
        const timer = { at: now + ms, work };
        timers.push(timer);

        return () => (timers = timers.filter((other) => other !== timer));
      },
    },
    {
      change: (data) => at.told.push(`change ${data}`),
      missed: () => at.told.push('missed'),
      reload: () => at.told.push('reload'),
      refused: (why) => at.told.push(`refused ${why}`),
    },
  );

  return Object.assign(at, { live });
}

test('each pause is longer than the one before, up to half a minute, and never the same for two tabs', () => {
  assert.deepEqual(
    [0, 1, 2, 3, 4, 50].map((failures) => [retryDelay(failures, 0), retryDelay(failures, 1)]),
    [
      [1_000, 2_000],
      [2_000, 4_000],
      [4_000, 8_000],
      [8_000, 16_000],
      [15_000, 30_000],
      [15_000, 30_000],
    ],
  );
});

test('the first connection asks nothing and loads nothing again', async () => {
  const page = tab();
  page.live.start();
  page.last().say('open');
  page.last().say('change', '{"kind":"issue.updated"}');
  await page.pass(5 * SECOND);

  assert.deepEqual([page.asked, page.streams.length, page.told], [0, 1, ['change {"kind":"issue.updated"}']]);
});

test('a 502 while the server restarts does not end it: it asks until the server answers, then loads everything again once', async () => {
  const page = tab('unknown');
  page.live.start();
  page.last().say('open');
  page.last().say('error');
  assert.equal(page.last().closed, true, 'the browser does not try on its own beside it');
  await page.pass(60 * SECOND);

  assert.ok(page.asked >= 5 && page.asked <= 8, `growing pauses, not a try each second: ${page.asked}`);
  assert.deepEqual([page.streams.length, page.told], [1, []], 'nothing is opened or loaded meanwhile');

  page.standing = 'in';
  await page.pass(30 * SECOND);
  assert.equal(page.streams.length, 2);
  assert.deepEqual(page.told, [], 'not before the stream is open: what changes in between would be missed');

  page.last().say('open');
  await page.pass(SECOND);
  assert.deepEqual(page.told, ['missed']);
});

for (const why of ['out', 'moved'] as const) {
  test(`it stops asking when the session is ${why}, and tries once more when the tab is looked at again`, async () => {
    const page = tab(why);
    page.live.start();
    page.last().say('open');
    page.last().say('error');
    await page.pass(300 * SECOND);
    assert.deepEqual([page.asked, page.open(), page.told], [1, 0, [`refused ${why}`]]);
    assert.equal(page.live.again(), false, 'nothing will load again');

    page.standing = 'in';
    page.live.wake();
    await page.settle();
    page.last().say('open');
    await page.pass(SECOND);
    assert.deepEqual([page.asked, page.open(), page.told.at(-1)], [2, 1, 'missed']);
  });
}

test('an answer that comes after the tab stopped opens nothing', async () => {
  let answer: (standing: Standing) => void = () => undefined;
  const page = tab(() => new Promise((done) => (answer = done)));
  page.live.start();
  page.last().say('error');
  await page.pass(3 * SECOND);
  assert.equal(page.asked, 1);
  page.live.stop();
  answer('in');
  await page.pass(60 * SECOND);

  assert.deepEqual([page.streams.length, page.open(), page.timers()], [1, 0, 0]);
});

test('there is never a second stream: a tab shown and focused at once asks once, and starting twice opens one', async () => {
  const page = tab();
  page.live.start();
  page.live.start();
  assert.equal(page.streams.length, 1);
  page.last().say('error');
  page.live.wake();
  page.live.wake();
  await page.settle();
  assert.deepEqual([page.asked, page.streams.length, page.open()], [1, 2, 1]);

  // As React does in development.
  page.live.stop();
  page.live.start();
  assert.equal(page.open(), 1);
});

test('a connection that died in silence is noticed, at once when the tab is looked at again', async () => {
  const page = tab();
  page.live.start();
  page.last().say('open');
  page.last().say('alive', '-');

  for (let at = 0; at < 10; at++) {
    await page.pass(15 * SECOND);
    page.last().say('alive', '-');
  }

  page.live.wake();
  assert.deepEqual([page.asked, page.streams.length], [0, 1], 'one that says it is alive is left alone');

  page.sleep(SILENCE_MS);
  page.live.wake();
  await page.settle();
  assert.deepEqual([page.asked, page.streams.length, page.open()], [1, 2, 1]);
  page.last().say('open');
  await page.pass(SECOND);
  assert.deepEqual(page.told, ['missed']);
});

test('nobody has to look for that: it is noticed after a while all the same', async () => {
  const page = tab();
  page.live.start();
  page.last().say('open');
  page.last().say('alive', '-');
  await page.pass(SILENCE_MS + 5 * SECOND);

  assert.deepEqual([page.asked, page.streams.length], [1, 2]);
});

test('pauses start short again only after a connection that lasted', async () => {
  const page = tab();
  page.live.start();

  // It breaks at once, again and again.
  for (let at = 0; at < 6; at++) {
    page.last().say('open');
    page.last().say('error');
    await page.pass(40 * SECOND);
  }

  const opened = page.streams.length;
  page.last().say('open');
  page.last().say('error');
  await page.pass(10 * SECOND);
  assert.equal(page.streams.length, opened, 'still a long pause');
  await page.pass(30 * SECOND);

  page.last().say('open');
  await page.pass(61 * SECOND);
  page.last().say('error');
  await page.pass(3 * SECOND);
  assert.equal(page.streams.length, opened + 2, 'a short one');
});

test('what an old stream still says does not count', async () => {
  const page = tab();
  page.live.start();
  page.last().say('open');
  page.last().say('error');
  await page.pass(3 * SECOND);
  page.last().say('open');
  await page.pass(SECOND);
  page.streams[0].say('change', 'late');
  page.streams[0].say('error');

  assert.deepEqual([page.told, page.streams.length, page.open()], [['missed'], 2, 1]);
});

test('a tab that stops loads nothing again', async () => {
  const page = tab();
  page.live.start();
  page.last().say('open');
  page.last().say('gap', '-');
  page.live.stop();
  assert.equal(page.timers(), 0);
  await page.pass(60 * SECOND);
  assert.deepEqual(page.told, []);
});

test('a refused request makes it ask how the session stands, and signing in again brings it back', async () => {
  const page = tab('out');
  page.live.start();
  page.last().say('open');
  page.live.doubt();
  await page.settle();
  assert.deepEqual([page.open(), page.told], [0, ['refused out']]);

  page.standing = 'in';
  page.live.wake();
  await page.settle();
  assert.equal(page.open(), 1);
});

test('a clock that is set back does not put off what was missed', async () => {
  const page = tab();
  page.live.start();
  page.last().say('open');
  page.last().say('gap', '-');
  await page.pass(5 * SECOND);
  page.sleep(-3_600 * SECOND);
  page.last().say('gap', '-');
  await page.pass(SPACING_MS + SECOND);

  assert.deepEqual(page.told, ['missed', 'missed']);
});

test('the silence of a server that never says it is alive means nothing', async () => {
  const page = tab();
  page.live.start();
  page.last().say('open');
  await page.pass(10 * SILENCE_MS);
  page.live.wake();
  await page.settle();

  assert.deepEqual([page.asked, page.streams.length], [0, 1]);
});

test('a connection that is never answered is given up', async () => {
  const page = tab();
  page.live.start();
  await page.pass(2 * SILENCE_MS);

  assert.ok(page.asked > 0);
});

test('gaps the server tells of are gathered: loaded again at most every ten seconds, and none is lost', async () => {
  const page = tab('in', 0.5);
  page.live.start();
  page.last().say('open');
  page.last().say('gap', '-');
  page.last().say('gap', '-');
  assert.deepEqual(page.told, [], 'each tab waits a moment of its own');
  await page.pass(2 * SECOND);
  assert.deepEqual(page.told, ['missed']);

  page.last().say('gap', '-');
  await page.pass(SPACING_MS - 3 * SECOND);
  assert.deepEqual(page.told, ['missed']);
  await page.pass(3 * SECOND);
  assert.deepEqual(page.told, ['missed', 'missed']);
});

test('loading again that fails is repeated a few times and then said to have failed', async () => {
  const page = tab();
  page.live.start();
  page.last().say('open');
  const answers: boolean[] = [];

  for (let round = 0; round < 7; round++) {
    // Two of the page's requests failed; together they ask for one more round.
    answers.push(page.live.again());
    assert.equal(page.live.again(), answers.at(-1));
    await page.pass(35 * SECOND);
  }

  assert.deepEqual(answers, [true, true, true, true, true, false, false]);
  assert.equal(page.told.length, 5);
  await page.pass(300 * SECOND);
  assert.equal(page.live.again(), true, 'a failure of long ago does not count');
});

test('while the connection is gone, its return is what loads again', async () => {
  const page = tab('unknown');
  page.live.start();
  page.last().say('error');
  assert.equal(page.live.again(), true);
  await page.pass(60 * SECOND);
  assert.deepEqual(page.told, []);
});

test('the administrator’s request to load the page again is passed on', () => {
  const page = tab();
  page.live.start();
  page.last().say('reload', '-');
  assert.deepEqual(page.told, ['reload']);
});

test('another build is one that both sides name, differently', () => {
  assert.equal(buildDiffers('a1', 'b2'), true);
  assert.equal(buildDiffers('a1', 'a1'), false);

  for (const unknown of [null, undefined, '']) {
    assert.equal(buildDiffers(unknown, 'b2'), false);
    assert.equal(buildDiffers('a1', unknown), false);
  }
});
