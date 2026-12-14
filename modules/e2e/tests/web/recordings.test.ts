// The order recordings are watched in (`modules/e2e/web/recordings.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { localRecording, nextPlayable, originalOnComputer, partsToWatch, playlistOf } from '../../web/recordings.ts';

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

test('the parts to watch are those of the latest attempt that has one to play', () => {
  const partsOf = (attempt: { parts: { url: string | null }[] }) => attempt.parts;

  // retain-on-failure: the retry that passed kept nothing.
  assert.deepEqual(partsToWatch([{ parts: [{ url: '/failed' }] }, { parts: [] }], partsOf), [{ url: '/failed' }]);
  assert.deepEqual(partsToWatch([{ parts: [{ url: '/first' }] }, { parts: [{ url: '/second' }] }], partsOf), [{ url: '/second' }]);
  // Named but not sent: the last attempt's parts, so the player can say so.
  assert.deepEqual(partsToWatch([{ parts: [] }, { parts: [{ url: null }] }], partsOf), [{ url: null }]);
  assert.deepEqual(partsToWatch([], partsOf), []);
});

test('only local recordings without a hosted or uploaded copy show the desktop location', () => {
  const local = { path: 'recordings/79/1.webm', artifactId: null, url: null };
  assert.equal(localRecording(local), local.path);
  assert.equal(localRecording({ ...local, artifactId: 1 }), null);
  assert.equal(localRecording({ ...local, url: 'https://example.test/video' }), null);
  assert.equal(localRecording({ ...local, path: 'recordings/../1.webm' }), null);
  assert.equal(localRecording({ ...local, path: 'attempt-1/video/video.webm' }), null);
});

test('a sent copy of a desktop recording says where its original is', () => {
  const sent = { path: 'recordings/79/1.webm', artifactId: 12, url: null };
  assert.equal(originalOnComputer(sent), sent.path);
  assert.equal(localRecording(sent), null);
  assert.equal(originalOnComputer({ ...sent, artifactId: null }), null);
  assert.equal(originalOnComputer({ ...sent, path: 'attempt-1/video/video.webm' }), null);
  assert.equal(originalOnComputer({ ...sent, path: 'recordings/79/../1.webm' }), null);
});
