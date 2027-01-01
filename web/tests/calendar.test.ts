import assert from 'node:assert/strict';
import test from 'node:test';
import { createElement } from 'react';
import { render } from './render.ts';
import { addDays } from '../src/calendar.ts';

const { DueDate } = await import('../src/components/issue-bits/due-date.tsx');

for (const [zone, instant, yesterday, today] of [
  ['Europe/Warsaw', '2026-12-31T23:15:00Z', '2026-12-31', '2027-01-01'],
  ['America/Los_Angeles', '2027-01-01T04:00:00Z', '2026-12-30', '2026-12-31'],
]) {
  test(`due dates follow local midnight in ${zone}`, (context) => {
    const previous = process.env.TZ;
    context.after(() => {
      if (previous === undefined) delete process.env.TZ;
      else process.env.TZ = previous;
    });
    process.env.TZ = zone;
    context.mock.timers.enable({ apis: ['Date'], now: Date.parse(instant) });
    const badge = (date: string, done = false) => render(createElement(DueDate, { date, done }));

    assert.match(badge(yesterday), /due-late/);
    assert.doesNotMatch(badge(today), /due-late/);
    assert.doesNotMatch(badge(yesterday, true), /due-late/);
  });
}

test('two weeks on the calendar span leap days, clock changes and year boundaries', () => {
  assert.equal(addDays('2028-02-20', 14), '2028-03-05');
  assert.equal(addDays('2027-03-21', 14), '2027-04-04');
  assert.equal(addDays('2027-10-24', 14), '2027-11-07');
  assert.equal(addDays('2027-12-25', 14), '2028-01-08');
});

test('an out-of-range sprint date leaves the suggested end blank', () => {
  assert.equal(addDays('10000-01-01', 14), '');
  assert.equal(addDays('9999-12-31', 14), '');
});
