import assert from 'node:assert/strict';
import test from 'node:test';
import { initialSelection, selectRun } from '../../web/run-selection.ts';
import { seekWhenReady } from '../../web/seek.ts';

test('changing branch or ref clears the old catalog selection, keeping the runner', () => {
  const state = { ...initialSelection('local'), chosen: new Set(['test']), useKnown: true, round: 2 };
  const branch = selectRun(state, { type: 'branch', branch: { name: 'main', sha: 'abc' } });
  assert.deepEqual(branch.target, { ref: 'main', sha: 'abc' });
  assert.equal(branch.chosen.size, 0);
  assert.equal(branch.useKnown, false);
  assert.equal(branch.round, 2);
  const remote = selectRun(branch, { type: 'runner', id: 'remote' });
  const typed = selectRun(remote, { type: 'ref', ref: 'tag' });
  assert.equal(typed.onRunner, 'remote');
  assert.deepEqual(typed.target, { ref: 'tag', sha: null });
  assert.equal(typed.branch, null);
  assert.equal(selectRun(typed, { type: 'retry' }).round, 3);
  assert.equal(state.chosen.size, 1);
});

test('only the last requested step seeks after metadata, never a discarded player', () => {
  const video = Object.assign(new EventTarget(), { currentTime: 0, readyState: 0, scrollIntoView() {} }) as HTMLVideoElement;
  const first = seekWhenReady(video, 10);
  first();
  video.dispatchEvent(new Event('loadedmetadata'));
  assert.equal(video.currentTime, 0);
  const next = seekWhenReady(video, 3);
  video.dispatchEvent(new Event('loadedmetadata'));
  assert.equal(video.currentTime, 3);
  next();
  const unmount = seekWhenReady(video, 9);
  unmount();
  video.dispatchEvent(new Event('loadedmetadata'));
  assert.equal(video.currentTime, 3);
  Object.assign(video, { readyState: 1 });
  seekWhenReady(video, 5);
  assert.equal(video.currentTime, 5);
});
