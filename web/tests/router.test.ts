// Back and Forward (TEAM-205, `web/src/router.tsx`): a page opened by a link starts at its top, Back
// returns to the place the page was left at, and over something open it closes that and leaves the page alone.
import assert from 'node:assert/strict';
import { beforeEach, test } from 'node:test';

import './render.ts';

/** As much of a browser's history as the router uses. */
class Page extends EventTarget {
  entries = [{ url: '/', state: null as unknown }];
  now = 0;
  scrollY = 0;
  /** How far the page can be scrolled: it grows as what it shows loads. */
  room = 5000;
  /** How many times the tab was asked to go to what it showed before the interface. */
  left = 0;
  localStorage = { getItem: () => 'en', setItem: () => undefined };
  history = this;
  private moves: number[] = [];

  get state(): unknown {
    return this.entries[this.now].state;
  }

  get location(): { pathname: string; search: string } {
    const [pathname, search] = this.entries[this.now].url.split('?');

    return { pathname, search: search ? `?${search}` : '' };
  }

  pushState(state: unknown, _: string, url = this.entries[this.now].url): void {
    this.entries = [...this.entries.slice(0, this.now + 1), { url, state }];
    this.now += 1;
  }

  replaceState(state: unknown, _: string, url = this.entries[this.now].url): void {
    this.entries[this.now] = { url, state };
  }

  /** As in a browser, the move comes only after what asked for it is done; `settle` makes those that wait. */
  go(by: number): void {
    this.moves.push(by);
  }

  settle(): void {
    for (let by = this.moves.shift(); by !== undefined; by = this.moves.shift()) {
      if (this.entries[this.now + by]) {
        this.now += by;
        this.dispatchEvent(new Event('popstate'));
      } else if (by < 0) {
        this.left += 1;
      }
    }
  }

  back(): void {
    this.go(-1);
    this.settle();
  }

  scrollTo(_: number, y: number): void {
    this.scrollY = Math.min(y, this.room);
  }
}

const page = new Page();
let frames: (() => void)[] = [];
Object.assign(globalThis, { window: page, requestAnimationFrame: (frame: () => void) => frames.push(frame) });

const { navigate, setParam } = await import('../src/router.tsx');
const { opens } = await import('../src/components/ui/use-escape.ts');

function frame(): void {
  const due = frames;
  frames = [];
  due.forEach((run) => run());
}

beforeEach(() => {
  frames = [];
  page.room = 5000;
});

// First, while the tab is still at the page it started at.
test('Back closes what is open also on the page a tab starts at, and leaves it only when nothing is', () => {
  let closed = 0;
  const open = () => {
    const gone = opens({ close: () => ((closed += 1), gone()), back: true });
  };

  for (const times of [1, 2]) {
    open();
    page.back();
    assert.deepEqual([page.location.pathname, page.entries.length, page.now, closed], ['/', 2, 1, times]);
  }

  // One press leaves, though the page has two entries, and the page does not jump on the way.
  page.scrollTo(0, 1200);
  page.back();
  frame();
  assert.deepEqual([page.now, page.left, page.scrollY], [0, 1, 1200]);
});

test('a page opened by a link starts at its top, and Back returns to the place the last one was left at', () => {
  navigate('/issue/WEB-1');
  page.scrollTo(0, 2081);
  navigate('/wiki');
  assert.equal(page.scrollY, 0);

  page.back();
  frame();
  assert.equal(page.scrollY, 2081);
});

test('the place is reached once the page is long enough for it', () => {
  navigate('/long');
  page.scrollTo(0, 1500);
  navigate('/other');

  page.room = 300;
  page.back();
  frame();
  assert.equal(page.scrollY, 300);

  page.room = 5000;
  frame();
  assert.equal(page.scrollY, 1500);
  frame();
  assert.equal(frames.length, 0, 'and then the page is left alone');
});

test('a person who scrolls meanwhile stays where they are', () => {
  navigate('/long');
  page.scrollTo(0, 1500);
  navigate('/other');

  page.room = 300;
  page.back();
  frame();
  page.dispatchEvent(new Event('wheel'));
  page.room = 5000;
  frame();
  assert.equal(page.scrollY, 300);
});

test('what changes only the query keeps the place, and a replaced entry stays the same step', () => {
  navigate('/p/WEB/code');
  page.scrollTo(0, 400);
  setParam('tab', 'branches');
  assert.equal(page.scrollY, 400);

  const step = page.state;
  setParam('tab', 'tags', { replace: true });
  assert.deepEqual(page.state, step);
  assert.equal(page.location.search, '?tab=tags');
});

test('an address the page is already at makes no new step', () => {
  navigate('/same');
  const { now } = page;
  navigate('/same');
  assert.equal(page.now, now);
});

test('a place reached by Back is kept for Forward too', () => {
  navigate('/first');
  navigate('/second');
  page.scrollTo(0, 700);
  page.back();
  frame();
  assert.equal(page.scrollY, 0);

  page.go(1);
  page.settle();
  frame();
  assert.equal(page.scrollY, 700);
});

test('Back closes what is open, innermost first, and leaves the page only when nothing is', () => {
  navigate('/p/WEB/backlog');
  page.scrollTo(0, 900);
  navigate('/issue/WEB-1');
  page.scrollTo(0, 400);

  const closed: string[] = [];
  const open = (name: string) => {
    const gone = opens({ close: () => (closed.push(name), gone()), back: true });
  };
  open('dialog');
  open('list');

  page.back();
  assert.deepEqual(closed, ['list']);
  page.back();
  assert.deepEqual(closed, ['list', 'dialog']);
  frame();
  assert.deepEqual([page.location.pathname, page.scrollY], ['/issue/WEB-1', 400]);

  page.back();
  frame();
  assert.deepEqual([page.location.pathname, page.scrollY], ['/p/WEB/backlog', 900]);
});

test('Forward and a jump over several pages close what is open as well, and stay on the page', () => {
  navigate('/a');
  navigate('/b');
  navigate('/c');
  page.back();
  assert.equal(page.location.pathname, '/b');

  for (const by of [1, -2]) {
    let closed = 0;
    const gone = opens({ close: () => ((closed += 1), gone()), back: true });
    page.go(by);
    page.settle();
    assert.deepEqual([page.location.pathname, closed], ['/b', 1]);
  }
});

test('a dialog that goes elsewhere as it closes does so from the page it was opened on', () => {
  navigate('/list');
  navigate('/dialog');
  const gone = opens({ close: () => (gone(), navigate('/list?after=1')), back: true });
  page.back();
  assert.deepEqual(page.entries.slice(-2).map((entry) => entry.url), ['/dialog', '/list?after=1']);
});

test('a page the desktop app opens is shown also when something is open over the last one', () => {
  navigate('/p/WEB/board');
  const gone = opens({ close: () => assert.fail('it is not Back'), back: true });
  // As `web_open` of apps/desktop/src-tauri/src/stage.rs does it.
  page.pushState(null, '', '/issue/WEB-7');
  page.dispatchEvent(new Event('popstate'));
  page.settle();
  gone();
  setParam('q', '1', { replace: true });
  assert.equal(page.location.pathname, '/issue/WEB-7');
});

test('entries made before they had numbers still open their pages', () => {
  page.entries = [...page.entries.slice(0, page.now + 1), { url: '/old', state: null }, { url: '/older', state: null }];

  for (const [by, url] of [[1, '/old'], [1, '/older'], [-1, '/old']] as const) {
    page.go(by);
    page.settle();
    // Written after the path the interface shows, not after the browser's address.
    setParam('q', url, { replace: true });
    assert.equal(page.location.pathname, url);
    setParam('q', null, { replace: true });
  }
});

test('what has an address of its own is left by Back, not closed', () => {
  navigate('/p/WEB/board');
  navigate('/p/WEB/board?issue=WEB-1');
  let closed = false;
  const gone = opens({ close: () => (closed = true), back: false });
  page.back();
  gone();
  assert.deepEqual([page.location.search, closed], ['', false]);
});
