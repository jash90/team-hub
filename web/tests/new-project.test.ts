// What the New project dialog sends and where a new project opens (`web/src/views/new-project.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { newProjectBody, newProjectPath, type NewProjectForm } from '../src/views/new-project.ts';

const form: NewProjectForm = { name: 'Shop', key: 'SHOP', description: '', boardMode: 'scrum', isPrivate: false };

test('an empty project sends neither a template nor a language', () => {
  const body = newProjectBody(form, null, 'pl');

  assert.deepEqual(body, form);
  assert.ok(!('template' in body) && !('language' in body));
});

test('a template goes with the language of the interface', () => {
  assert.deepEqual(newProjectBody(form, 'marketing', 'pl'), { ...form, template: 'marketing', language: 'pl' });
});

test('a new project opens where the server says it works, whatever the form said', () => {
  // A kanban template chosen with the form still on scrum: the answer decides.
  assert.equal(newProjectPath({ key: 'SUP', boardMode: 'kanban' }), '/p/SUP/board');
  assert.equal(newProjectPath({ key: 'WEB', boardMode: 'scrum' }), '/p/WEB/backlog');
});
