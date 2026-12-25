// An open list stays at its field while the page or a box in it scrolls and after the phone is turned;
// a notice stands above the buttons it would lie on (TEAM-204).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { besideAnchor, noticeLift, whileMoving } from '../src/components/ui/place.ts';

const PHONE = { width: 390, height: 844 };
const field = (top: number) => ({ top, bottom: top + 44, left: 16, right: 236 });
const LIST = { width: 220, height: 200 };

test('a list is 4 px under its field, and over it where it does not fit under', () => {
  assert.deepEqual(besideAnchor(field(300), LIST, PHONE, 'start'), { top: 348, left: 16 });
  assert.deepEqual(besideAnchor(field(700), LIST, PHONE, 'start'), { top: 496, left: 16 });
});

test('a list that fits neither under its field nor over it ends at the edge of the screen, so its last option can be tapped', () => {
  const long = { width: 220, height: 420 };
  assert.equal(besideAnchor(field(342), long, { width: 360, height: 740 }, 'start').top, 312);
  // Taller than the screen: from the top.
  assert.equal(besideAnchor(field(100), { width: 220, height: 900 }, PHONE, 'start').top, 8);
  // Its field scrolled out over the top takes the list with it.
  assert.equal(besideAnchor(field(-300), long, PHONE, 'start').top, -252);
});

test('a list ends with its field when asked to, and never leaves the screen at the side', () => {
  assert.deepEqual(besideAnchor({ top: 0, bottom: 44, left: 336, right: 380 }, LIST, PHONE, 'end'), { top: 48, left: 160 });
  assert.equal(besideAnchor({ top: 0, bottom: 44, left: 336, right: 380 }, LIST, PHONE, 'start').left, 162);
  assert.equal(besideAnchor({ top: 0, bottom: 44, left: 10, right: 54 }, LIST, PHONE, 'end').left, 8);
});

test('a scroll of any box and a turned phone move the list; a scroll inside the list does not', () => {
  const inList = {};
  const panel = { contains: (node: unknown) => node === inList };
  const window = new EventTarget();
  let moves = 0;

  const scrolled = (target: unknown) => {
    const event = new Event('scroll');
    Object.defineProperty(event, 'target', { value: target });
    window.dispatchEvent(event);
  };

  const stop = whileMoving(panel as unknown as Node, () => (moves += 1), window as unknown as Window);
  scrolled({});
  assert.equal(moves, 1);
  scrolled(inList);
  assert.equal(moves, 1);
  window.dispatchEvent(new Event('resize'));
  assert.equal(moves, 2);

  stop();
  scrolled({});
  window.dispatchEvent(new Event('resize'));
  assert.equal(moves, 2);
});

test('a scroll of a box inside the page is heard too: it does not bubble, so it is caught on the way down', () => {
  const heard: [string, unknown][] = [];
  const window = { addEventListener: (type: string, _: unknown, capture?: unknown) => heard.push([type, capture]), removeEventListener: () => undefined };

  whileMoving({} as Node, () => undefined, window as unknown as Window);
  assert.deepEqual(heard, [['scroll', { capture: true }], ['resize', undefined]]);
});

test('a notice rises over the buttons at the bottom, and stays where there is room for it under them', () => {
  // The foot of a dialog as high as the phone, in one row and wrapped into two.
  assert.equal(noticeLift({ top: 763, bottom: 832 }, 101, 844), 81);
  assert.equal(noticeLift({ top: 711, bottom: 832 }, 101, 844), 133);
  // A dialog that ends lower than the notice begins, and a short one with room below.
  assert.equal(noticeLift({ top: 600, bottom: 669 }, 101, 700), 100);
  assert.equal(noticeLift({ top: 300, bottom: 369 }, 101, 844), 0);
  // No buttons, or buttons scrolled out under the edge.
  assert.equal(noticeLift(undefined, 101, 844), 0);
  assert.equal(noticeLift({ top: 900, bottom: 944 }, 101, 844), 0);
});
