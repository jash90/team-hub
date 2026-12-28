// The screens of the module `fields` (TEAM-217): what is typed into a field, the panel on the page of
// an issue, the tab in a project's settings, and the names of fields in an issue's history.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import type { CustomField } from '../src/bindings/CustomField.ts';
import type { CustomFieldValue } from '../src/bindings/CustomFieldValue.ts';
import { render } from './render.ts';

// The router listens to the browser when it loads; choosing a language reloads the page.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { pathname: '/', search: '', reload: () => undefined },
});

const { createElement: h } = await import('react');
const { addTranslations, formatDate, setLanguage } = await import('../src/i18n/index.ts');
const { SessionProvider } = await import('../src/session.tsx');
const { changedField } = await import('../src/views/issue/activity.tsx');
const { IssuePanel } = await import('../../modules/fields/web/panel.tsx');
const { FieldInputs } = await import('../../modules/fields/web/form.tsx');
const { FieldCards } = await import('../../modules/fields/web/settings.tsx');
const { polish } = await import('../../modules/fields/web/pl.ts');
const { moved, readNumber, readOptions, readText, valueToSave, withValue } = await import('../../modules/fields/web/values.ts');

addTranslations(polish);

function inPolish<T>(what: () => T): T {
  setLanguage('pl');
  try {
    return what();
  } finally {
    setLanguage('en');
  }
}

test('a number is read with a comma or a dot and with spaces in it, and anything else is not a number', () => {
  assert.deepEqual(['12', ' 1,5 ', '1.50', '-3', '12 500', '12\u00a0500,25', '0'].map(readNumber), [12, 1.5, 1.5, -3, 12500, 12500.25, 0]);
  assert.deepEqual(['', '  '].map(readNumber), [null, null]);
  assert.deepEqual(['a lot', '1.2.3', '1,00.5', '-', '1e999'].map(readNumber), [undefined, undefined, undefined, undefined, undefined]);
});

test('a comma before three digits stands between thousands in English, and before a fraction in Polish', () => {
  const typed = ['1,000', '-12,500.75', '1,000.5', '1,234,567', '1,5', '1,0000', '0,125'];

  assert.deepEqual(typed.map(readNumber), [1000, -12500.75, 1000.5, 1234567, 1.5, 1, 0.125]);
  assert.deepEqual(inPolish(() => typed.map(readNumber)), [1, undefined, undefined, undefined, 1.5, 1, 0.125]);
});

test('a text is read as the server keeps it, and one of spaces alone is none', () => {
  assert.equal(readText('  Acme \t Ltd '), 'Acme Ltd');
  assert.equal(readText('007'), '007');
  assert.equal(readText('   '), null);
});

test('leaving an input saves what the person changed, and never puts an old value over a newer one', () => {
  assert.equal(valueToSave({ text: '2,5', from: 1 }, 1, readNumber), 2.5);
  assert.equal(valueToSave({ text: '', from: 1 }, 1, readNumber), null);
  assert.equal(valueToSave({ text: 'Acme', from: null }, null, readText), 'Acme');
  // Typed and taken back while somebody else changed it; the same value from both; not a number.
  assert.equal(valueToSave({ text: '1', from: 1 }, 7, readNumber), undefined);
  assert.equal(valueToSave({ text: '7', from: 1 }, 7, readNumber), undefined);
  assert.equal(valueToSave({ text: 'much', from: 1 }, 1, readNumber), undefined);
});

test('until the issue comes back with a value just saved, putting the old one back is saved too', () => {
  const saved = { text: '2', from: 2, sent: true };

  // The issue still says 1. The same value again is on its way already; the old one, or another, is a change.
  assert.equal(valueToSave(saved, 1, readNumber), undefined);
  assert.equal(valueToSave({ ...saved, text: '1' }, 1, readNumber), 1);
  assert.equal(valueToSave({ ...saved, text: '' }, 1, readNumber), null);
  // A save the server refused leaves the draft as before it: tried again it is sent, taken back it is not.
  assert.equal(valueToSave({ text: '2', from: 1 }, 1, readNumber), 2);
  assert.equal(valueToSave({ text: '1', from: 1 }, 1, readNumber), undefined);
});

test('a new issue sends only the values it has, and a bulk edit also those it takes off', () => {
  assert.deepEqual(withValue(undefined, 'cost', 5, false), { cost: 5 });
  assert.deepEqual(withValue({ cost: 5 }, 'client', null, false), { cost: 5 });
  assert.equal(withValue({ cost: 5 }, 'cost', null, false), undefined);

  assert.deepEqual(withValue({ cost: 5 }, 'cost', null, true), { cost: null });
  assert.deepEqual(withValue({ cost: null, client: 'Acme' }, 'cost', undefined, true), { client: 'Acme' });
  assert.equal(withValue({ cost: null }, 'cost', undefined, true), undefined);
});

test('options are written one in each line, and moving one leaves the archived ones where they are', () => {
  assert.deepEqual(readOptions(' Low\n\nVery high \r\n'), [{ name: 'Low' }, { name: 'Very high' }]);

  const all = [1, 2, 3, 4].map((id) => ({ id, archived: id === 2 }));
  const ids = (id: number, step: -1 | 1) => moved(all, id, step).map((one) => one.id);
  assert.deepEqual(ids(3, -1), [3, 2, 1, 4]);
  assert.deepEqual(ids(3, 1), [1, 2, 4, 3]);
  assert.deepEqual(ids(1, -1), [1, 2, 3, 4]);
  assert.deepEqual(ids(4, 1), [1, 2, 3, 4]);
});

const VALUES: CustomFieldValue[] = [
  { key: 'type', name: 'Type', type: 'text', value: 'Acme & Co', options: [] },
  { key: 'cost', name: 'Cost', type: 'number', value: 1.5, options: [] },
  { key: 'launch', name: 'Launch', type: 'date', value: '2026-12-20', options: [] },
  { key: 'severity', name: 'Severity', type: 'select', value: 'Blocker', options: ['Low', 'High'] },
  { key: 'client', name: 'Client', type: 'text', value: null, options: [] },
];

function panel(role: 'admin' | 'member' | 'viewer', project: object = {}): string {
  const boot = { user: { id: 1 }, users: [], formerUsers: [], modules: [], projects: [{ id: 1, key: 'WEB', role, archived: false, ...project }] } as never;
  const issue = { id: 1, key: 'WEB-1', projectId: 1, panels: { fields: VALUES } } as never;

  return render(h(SessionProvider, { boot, refresh: async () => undefined }, h(IssuePanel, { issue, reload: () => undefined })));
}

test('whoever may edit the issue gets an input for each field, named after it and holding its value', () => {
  const html = panel('member');

  assert.match(html, /<input[^>]*aria-label="Type"[^>]*maxLength="255"[^>]*value="Acme &amp; Co"/);
  assert.match(html, /<input[^>]*aria-label="Cost"[^>]*inputMode="decimal"[^>]*value="1.5"/);
  assert.match(html, /<input[^>]*aria-label="Launch"[^>]*type="date"[^>]*value="2026-12-20"/);
  // An option archived since it was set is still what the issue has.
  assert.match(html, /<button[^>]*aria-label="Severity: Blocker"[^>]*><span class="picker-value">Blocker<\/span>/);
  assert.match(html, /<input[^>]*aria-label="Client"[^>]*value=""/);
});

test('whoever may only read gets the values as text', () => {
  for (const html of [panel('viewer'), panel('admin', { archived: true })]) {
    assert.doesNotMatch(html, /<input|<button/);
    assert.match(html, /<dt>Type<\/dt><dd><span class="fields-text">Acme &amp; Co<\/span><\/dd>/);
    assert.ok(html.includes(`<span class="fields-text">${formatDate('2026-12-20')}</span>`));
    assert.match(html, /<dt>Client<\/dt><dd><span class="muted">–<\/span><\/dd>/);
  }
});

test('the name of a field is shown as people wrote it, also where the interface has the same word', () => {
  const html = inPolish(() => panel('member'));
  assert.match(html, /<h3>Pola własne<\/h3>/);
  assert.match(html, /<dt>Type<\/dt>/);

  assert.equal(changedField('ext:Type'), 'Type');
  assert.deepEqual(inPolish(() => [changedField('ext:type'), changedField('type'), changedField('due')]), ['type', 'typ', 'termin']);
});

const FIELDS: CustomField[] = [
  { id: 1, key: 'client', name: 'Client', type: 'text', archived: false, options: [], issues: 3 },
  {
    id: 2,
    key: 'severity',
    name: 'Severity',
    type: 'select',
    archived: false,
    options: [
      { id: 1, name: 'High', archived: false, issues: 2 },
      { id: 2, name: 'Blocker', archived: true, issues: 1 },
      { id: 3, name: 'Low', archived: false, issues: 0 },
    ],
    issues: 3,
  },
  { id: 3, key: 'cost', name: 'Cost', type: 'number', archived: true, options: [], issues: 4 },
];

function inputs(value: unknown, bulk: boolean, fields = FIELDS): string {
  return render(h(FieldInputs, { fields, value, bulk, onChange: () => undefined }));
}

test('the form for a new issue has an input for each field in use, and says what is not a number', () => {
  const html = inputs({ client: 'Acme', severity: 'Low' }, false);

  assert.match(html, /<input[^>]*aria-label="Client"[^>]*maxLength="255"[^>]*value="Acme"/);
  assert.match(html, /<button[^>]*aria-label="Severity: Low"/);
  assert.doesNotMatch(html, /Cost|Change…|Leave as is|aria-invalid/);

  const cost = { ...FIELDS[2], archived: false };
  assert.match(inputs({ cost: '12a' }, false, [cost]), /<input[^>]*aria-label="Cost"[^>]*aria-invalid="true"[^>]*value="12a"\/?>.*This is not a number\./);
  assert.doesNotMatch(inputs({ cost: 12 }, false, [cost]), /aria-invalid/);
});

test('the bulk edit leaves a field alone until it is asked to change it, and says when it empties one', () => {
  const html = inputs({ client: null }, true);
  const [client, severity] = html.split('<label').slice(1);

  assert.match(client, /<input[^>]*aria-label="Client"[^>]*value="".*Leave as is.*Empty removes the value\./);
  assert.match(severity, /Change…/);
  assert.doesNotMatch(severity, /Severity: |Leave as is/);
  assert.doesNotMatch(inputs({ client: 'Acme' }, true), /Empty removes/);
});

test('a project without fields in use adds nothing to either form', () => {
  assert.equal(inputs(undefined, false, []), '');
  assert.equal(inputs(undefined, true, FIELDS.slice(2)), '');
});

function settings(role: 'admin' | 'member', fields = FIELDS): string {
  return render(h(FieldCards, { project: { key: 'WEB', role } as never, fields, change: async () => true }));
}

/** The row of the table in which the name stands. */
function row(html: string, name: string): string {
  return html.split('<tr').find((part) => part.includes(`>${name}<`) || part.includes(`<td>${name} `)) ?? assert.fail(`no row of ${name}`);
}

test('an administrator changes the fields: one in use is archived first, an archived one can go', () => {
  const html = settings('admin');

  assert.match(html, /<fieldset><div class="settings-body">/);
  assert.match(row(html, 'Client'), /<code>cf\.client<\/code>.*Text.*aria-label="Archive"/);
  assert.doesNotMatch(row(html, 'Client'), /aria-label="Delete"/);
  assert.match(row(html, 'Cost'), /Restore.*aria-label="Delete"/);
  assert.match(html, /<h3 class="settings-subhead">New field<\/h3>/);
  // Archived ones have a card of their own, only when there are any.
  assert.match(html, /<h2>Archived fields<\/h2>/);
  assert.doesNotMatch(settings('admin', FIELDS.slice(0, 1)), /Archived fields|Options of/);
  assert.match(settings('admin', []), /No custom fields yet\./);
});

test('an option that issues have can be archived, and only one that none has can be deleted', () => {
  const page = settings('admin');
  const html = page.slice(page.indexOf('Options of “Severity”'));

  assert.match(row(html, 'High'), /aria-label="Archive"/);
  assert.doesNotMatch(row(html, 'High'), /aria-label="Delete"/);
  assert.match(row(html, 'Low'), /aria-label="Delete"/);
  assert.match(row(html, 'Blocker'), /Restore/);
  assert.doesNotMatch(row(html, 'Blocker'), /aria-label="(Archive|Delete)"/);
});

test('whoever is no administrator sees the fields and can change nothing', () => {
  const html = settings('member');

  assert.match(html, /<fieldset disabled=""><div class="settings-body">/);
  assert.match(row(html, 'Severity'), /<code>cf\.severity<\/code>/);
  assert.doesNotMatch(html, /New field/);
});

test('the tab is in Polish, with the types of fields', () => {
  const html = inPolish(() => settings('admin')).replaceAll('\u00a0', ' ');

  assert.match(html, /<h2>Pola własne<\/h2>/);
  assert.match(row(html, 'Severity'), /Lista opcji/);
  assert.match(html, /Opcje pola „Severity”/);
});
