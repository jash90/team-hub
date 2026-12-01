// The order recordings are watched in (`modules/e2e/web/recordings.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { nextPlayable, playlistOf } from '../../web/recordings.ts';

test('the next part is the next one that has arrived', () => {
  const parts = [{ url: '/a' }, { url: null }, { url: '/c' }];

  assert.equal(nextPlayable(parts, 0), 2);
  assert.equal(nextPlayable(parts, 2), null);
  assert.equal(nextPlayable([{ url: '/a' }], 0), null);
});

test('a playlist keeps the results with a recording, in their order', () => {
  const results = [
    { id: 1, videos: 1 },
    { id: 2, videos: 0 },
    { id: 3, videos: 2 },
  ];

  assert.deepEqual(
    playlistOf(results).map((result) => result.id),
    [1, 3],
  );
});
