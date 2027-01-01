import assert from 'node:assert/strict';
import test from 'node:test';
import { createElement as h } from 'react';
import { render } from './render.ts';

Object.assign(window, { addEventListener() {}, removeEventListener() {}, setTimeout: () => 1 });
const { SecretDialog } = await import('../src/components/secret-dialog.tsx');
const { ConsentView } = await import('../src/components/consent.tsx');
const { SignInForm } = await import('../src/views/auth.tsx');
const { attempt } = await import('../src/components/ui.tsx');

test('copy and close apply only to the currently displayed credential', async () => {
  const copied: string[] = [];
  let closed = 0;
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async (text: string) => copied.push(text) } });
  for (const value of ['token-one', 'runner-two']) {
    const dialog = SecretDialog({ title: 'Key', value, onClose: () => closed++, children: 'Hint' });
    const body = render(dialog.props.children);
    assert.match(body, new RegExp('<code[^>]*>' + value + '</code>'));
    assert.match(body, /Hint/);
    if (closed) assert.doesNotMatch(body, /token-one/);
    const [copy, done] = dialog.props.footer.props.children;
    copy.props.onClick();
    await Promise.resolve();
    assert.equal(copied.at(-1), value);
    assert.equal(closed, copied.length - 1);
    done.props.onClick();
  }
  assert.equal(closed, 2);
});

test('both consent choices are disabled during submission and send distinct decisions', () => {
  const choices: string[] = [];
  const props = { title: 'Title', lead: 'Lead', children: 'Code', failure: 'Rejected', answer: async (choice: string) => { choices.push(choice); } };
  const page = render(h(ConsentView, { ...props, busy: true }));
  assert.match(page, /Title.*Lead.*Code.*Rejected/);
  assert.equal(page.match(/<button[^>]*disabled/g)?.length, 2);
  const actions = ConsentView({ ...props, busy: false }).props.children.at(-1);
  for (const button of actions.props.children) button.props.onClick();
  assert.deepEqual(choices, ['approve', 'decline']);
});

test('joining and confirmation keep credential autofill, recovery link and pending state', () => {
  const html = render(h(SignInForm, { run: attempt, onSubmit: async () => {}, busy: true, form: { email: 'me@example.com', password: '' }, setForm() {} }));
  assert.match(html, /me@example.com/);
  assert.match(html, /username/);
  assert.match(html, /current-password/);
  assert.match(html, /disabled/);
  assert.match(html, /forgot/i);
});

test('undo closes a passing toast while a standing notice belongs to its owner', async () => {
  const { snapshot, standing, toast, runAction, subscribe } = await import('../src/components/ui/toast-store.ts');
  const before = snapshot().length;
  let changes = 0;
  let actions = 0;
  let closed = false;
  const unsubscribe = subscribe(() => changes++);
  const action = { label: 'Undo', run: () => actions++ };
  const dispose = standing('Persistent', action, () => { closed = true; });
  toast('Saved', 'info', action);
  runAction(snapshot().at(-1)!);
  assert.equal(snapshot().length, before + 1);
  const notice = snapshot().at(-1)!;
  runAction(notice);
  assert.equal(actions, 2);
  assert.equal(snapshot().at(-1), notice);
  notice.onClose!();
  assert.ok(closed);
  dispose();
  unsubscribe();
  assert.equal(snapshot().length, before);
  assert.equal(changes, 4);
});

test('confirmation blocks a second save until a failed request can be retried', async () => {
  const { ConfirmDialog } = await import('../src/components/ui/confirm.tsx');
  let calls = 0;
  let closed = 0;
  let submit!: () => Promise<void>;
  function Probe() {
    const dialog = ConfirmDialog({
      title: 'Save', body: 'Changes', confirm: 'Save', onClose: () => closed++,
      onConfirm: async () => { if (++calls === 1) throw new Error('Try again'); },
    });
    submit = dialog.props.footer.props.children[1].props.onClick;
    return null;
  }
  render(h(Probe));
  await Promise.all([submit(), submit()]);
  assert.deepEqual([calls, closed], [1, 0]);
  await submit();
  assert.deepEqual([calls, closed], [2, 1]);
});
