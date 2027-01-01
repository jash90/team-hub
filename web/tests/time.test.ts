import test from 'node:test';
import assert from 'node:assert/strict';
import { elapsedMs, clockText, readTimer, startTimer, pauseTimer, resumeTimer } from '../src/views/planning/time-clock.ts';
import { availableActions, logDay, visibleLogs } from '../src/views/planning/time-model.ts';

test('a clock survives a reload, skips breaks and cannot run backwards', () => {
  const clock = startTimer('A-1', 100);
  assert.equal(elapsedMs(clock, 50), 0);
  const paused = pauseTimer(clock, 60100);
  assert.equal(elapsedMs(paused, 100000), 60000);
  const resumed = resumeTimer(readTimer(JSON.stringify(paused)), 100000);
  assert.equal(clockText(elapsedMs(resumeTimer(resumed, 150000), 160000)), '00:02:00');
  assert.equal(readTimer('bad json'), null);
  assert.equal(readTimer('{}'), null);
});

test('personal time uses authors across assignments and filtered time uses issue keys', () => {
  const own = { userId: 7, key: 'A-1', assigneeId: 3 };
  const other = { userId: 3, key: 'B-1', assigneeId: 7 };
  const keys = new Set(['B-1']);
  const logs = [own, other];
  assert.deepEqual(visibleLogs(logs, 'mine', keys, 7), [own]);
  assert.deepEqual(visibleLogs(logs, 'team', keys, 7), logs);
  assert.deepEqual(visibleLogs(logs, 'filter', keys, 7), [other]);
});

test('a submitted week needs another administrator to approve it', () => {
  assert.deepEqual(availableActions(undefined, true, false), ['submit']);
  assert.deepEqual(availableActions('rejected', true, true), ['submit']);
  assert.deepEqual(availableActions('submitted', true, true), ['withdraw']);
  assert.deepEqual(availableActions('submitted', false, false), []);
  assert.deepEqual(availableActions('submitted', false, true), ['approve', 'reject']);
  assert.deepEqual(availableActions('approved', false, true), ['lock', 'reopen']);
  assert.deepEqual(availableActions('locked', true, false), []);
  assert.deepEqual(availableActions('approved', true, true), []);
  assert.deepEqual(availableActions('locked', false, true), ['reopen']);
});

test('UTC approval weeks do not shift stored date-only work at daylight saving', () => {
  assert.equal(logDay('2027-03-28T22:30:00Z', 'Europe/Warsaw'), '2027-03-29');
  assert.equal(logDay('2027-03-28T22:30:00Z', 'UTC'), '2027-03-28');
  assert.equal(logDay('2027-03-29', 'America/New_York'), '2027-03-29');
  assert.equal(logDay('bad date', 'UTC'), '');
});
