// A `choice` field of a scheduled task's form (`src/views/schedule/choice.ts`, TEAM-26): the
// scenario of `e2e.scenario` is picked from the project's list, not typed.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import './render.ts';

const { choiceOptions, taskOptionsPath } = await import('../src/views/schedule/choice.ts');

const scenarios = [
  { value: '12', label: 'address' },
  { value: '7', label: 'Checkout' },
];

test('the options are read for the project, the kind and the field', () => {
  assert.equal(taskOptionsPath('WEB', 'e2e.scenario', 'scenario'), '/api/projects/WEB/task-kinds/e2e.scenario/fields/scenario/options');
  assert.equal(taskOptionsPath('A B', 'e2e.explore', 'session'), '/api/projects/A%20B/task-kinds/e2e.explore/fields/session/options');
});

test('a required choice offers only the project’s options, by their names', () => {
  assert.deepEqual(choiceOptions({ required: true }, scenarios, ''), scenarios);
  assert.deepEqual(choiceOptions({ required: true }, scenarios, '7'), scenarios);
  assert.deepEqual(choiceOptions({ required: true }, [], ''), []);
});

test('a choice that may be left empty offers the empty one first, named as the server names it', () => {
  const accounts = [{ value: 'admin', label: 'admin' }];

  assert.deepEqual(choiceOptions({ required: false, emptyLabel: 'No sign-in' }, accounts, ''), [{ value: '', label: 'No sign-in' }, ...accounts]);
  assert.deepEqual(choiceOptions({ required: false }, accounts, 'admin'), [{ value: '', label: 'None' }, ...accounts]);
  // An empty option from the server is not offered twice.
  assert.deepEqual(choiceOptions({ required: false }, [{ value: '', label: 'Whatever' }, ...accounts], ''), [{ value: '', label: 'None' }, ...accounts]);
});

test('a saved value the project no longer offers is shown as gone, not as another one', () => {
  assert.deepEqual(choiceOptions({ required: true }, scenarios, '99'), [{ value: '99', label: 'No longer available' }, ...scenarios]);
});
