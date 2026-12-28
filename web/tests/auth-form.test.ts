// Where the pages outside the application say what went wrong (TEAM-207): in the form, above its
// button, until the next try (`AuthForm` of `src/views/auth.tsx`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h, type ComponentProps, type ReactElement } from 'react';

import { render } from './render.ts';

let toasts = 0;

// The router listens to the browser when it loads; a toast sets the time it goes after.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { hash: '', pathname: '/login', search: '' },
  setTimeout: () => toasts++,
});

const { AuthForm } = await import('../src/views/auth.tsx');
const { attempt } = await import('../src/components/ui.tsx');

type Run = ComponentProps<typeof AuthForm>['run'];

const refused = async () => {
  throw new Error('Wrong password');
};

/** The form after `tries`, each with what the server does to it; `open`: it is still on the page when they answer. */
function after(tries: Run[], open = true): string {
  let next = 0;

  function Page() {
    const run: Run = (...args) => tries[next - 1]!(...args);
    const form = AuthForm({ run, onSubmit: async () => undefined, button: h('button', null, 'Sign in'), children: h('input') }) as ReactElement<{
      ref: { current: unknown };
      onSubmit: (event: object) => void;
    }>;

    if (next < tries.length) {
      next += 1;
      form.props.ref.current = open ? {} : null;
      form.props.onSubmit({ preventDefault: () => undefined });
    }

    return form;
  }

  return render(h(Page));
}

const fails: Run = async (_work, _done, failed) => void failed?.('Wrong password');
const underWay: Run = () => new Promise(() => undefined);

test('what went wrong stands between the fields and the button, and goes with the next try', () => {
  assert.match(after([fails]), /<input\/><div class="note note-error" role="alert">.*Wrong password.*<\/div><button>/);
  assert.doesNotMatch(after([fails, underWay]), /Wrong password/);
  assert.equal(toasts, 0, 'said once, not in a toast too');
});

test('a form that closed before the answer leaves it to a toast', () => {
  toasts = 0;
  assert.doesNotMatch(after([fails], false), /Wrong password/);
  assert.equal(toasts, 1);
});

test('a failure goes to whoever asked for it, or to a toast', async () => {
  toasts = 0;
  const heard: string[] = [];
  await attempt(refused, undefined, (message) => heard.push(message));
  assert.deepEqual([heard, toasts], [['Wrong password'], 0]);
  await attempt(refused);
  assert.equal(toasts, 1);
});

test('every form of these pages says it there', () => {
  const forms = (file: string) => readFileSync(new URL(`../src/views/${file}`, import.meta.url), 'utf8').match(/<form\b/g)?.length ?? 0;
  assert.deepEqual([forms('auth.tsx'), forms('lobby.tsx')], [1, 0], 'the only form is the one inside AuthForm');
});
