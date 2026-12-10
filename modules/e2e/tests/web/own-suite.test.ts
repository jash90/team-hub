// Explorations and scenarios for any repository, and for a project with only an app (TEAM-24): the
// project's test accounts in its test settings (`modules/e2e/web/settings.tsx`), each with a login and
// a password of its own (TEAM-89), offered as sessions in “Explore the app” (`explore-dialog.tsx`),
// which a project without a repository can start on a runner that makes a suite of its own; and
// “Create scenarios”, which needs a repository (`scenarios.tsx`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { ExploreButton, explorePayload, explorers, hasRepository, SessionField, sessionChoices, sessionHint, sessionOf } = await import('../../web/explore-dialog.tsx');
const { accountRows, accountsToSave, Secrets } = await import('../../web/settings.tsx');
const { noRepositoryHint } = await import('../../web/scenarios.tsx');
const { polish } = await import('../../web/pl.ts');

type Settings = Parameters<typeof sessionHint>[0];
type Project = Parameters<typeof ExploreButton>[0]['project'];
type Runner = Parameters<typeof explorers>[0][number];

/** A project with only an app: no repository, and the test account `admin`. */
const appOnly: Settings = {
  repo: null,
  projectRepo: null,
  ref: 'main',
  directory: '',
  installCommand: '',
  runArgs: '',
  video: 'on',
  trace: 'on',
  env: {},
  secretNames: ['ADMIN_PASSWORD', 'ADMIN_USER'],
  timeoutMinutes: 30,
  appUrl: 'https://staging.example.com',
  accounts: [{ name: 'admin', login: 'ada@example.test', hasPassword: true }],
  formerAccountSecrets: ['ADMIN_PASSWORD', 'ADMIN_USER'],
  mayNeedOwnSuite: true,
};
const member = { id: 1, key: 'WEB', name: 'Web', role: 'member' } as unknown as Project;

test('a project with only an app explores: the button is there, and only a runner that makes its own suite takes it', () => {
  assert.equal(hasRepository(appOnly), false);
  assert.equal(hasRepository({ ...appOnly, projectRepo: 'acme/web' }), true);
  assert.doesNotMatch(render(h(ExploreButton, { project: member, settings: appOnly })), /disabled/);

  const runner = (id: string, what: string[]): Runner =>
    ({
      id,
      name: id,
      userId: 1,
      interactive: false,
      shared: false,
      online: true,
      lastSeenAt: '2026-12-09T10:00:00Z',
      version: null,
      work: [{ module: 'e2e', what, projects: null, pinnedOnly: false, online: true, lastSeenAt: '2026-12-09T10:00:00Z', active: [] }],
    }) as Runner;
  const older = runner('older', ['tests', 'test lists', 'explorations']);
  const today = runner('today', ['tests', 'test lists', 'explorations', 'own suites']);

  // With a repository known to have a suite both explore; without one, the runner from before is
  // neither offered nor counted.
  const withSuite = { ...appOnly, projectRepo: 'acme/web', mayNeedOwnSuite: false };
  assert.deepEqual(explorers([older, today], 1, withSuite).nameable.map((entry) => entry.id), ['older', 'today']);
  const own = explorers([older, today], 1, appOnly);
  assert.deepEqual([own.nameable.map((entry) => entry.id), own.queueExplores], [['today'], true]);
  assert.equal(explorers([older], 1, appOnly).queueExplores, false);

  // So with a repository nothing shows has a suite (the Laravel and Vue app of the ticket): the server
  // sends that exploration only to a runner that makes a suite of its own, and the dialog follows it.
  const noSuite = { ...appOnly, projectRepo: 'acme/web', mayNeedOwnSuite: true };
  assert.equal(hasRepository(noSuite), true);
  assert.deepEqual(explorers([older, today], 1, noSuite).nameable.map((entry) => entry.id), ['today']);
  assert.equal(explorers([older], 1, noSuite).queueExplores, false);
});

test('“Start signed in as” offers no sign-in or one of the project’s test accounts, and sends the account’s name or none', () => {
  assert.deepEqual(sessionChoices(appOnly), [
    { value: '', label: 'no sign-in' },
    { value: 'admin', label: 'admin' },
  ]);
  assert.deepEqual(sessionChoices({ ...appOnly, accounts: [] }), [{ value: '', label: 'no sign-in' }]);
  assert.equal(sessionOf(''), null);
  assert.equal(sessionOf('admin'), 'admin');

  // The dialog's field is a list to pick from, never free text with suggestions, and what it posts names the pick.
  const field = render(h(SessionField, { settings: appOnly, value: 'admin', onChange: () => undefined }));
  assert.match(field, /<select[^>]*aria-label="Start signed in as"/);
  assert.match(field, /<option value="">no sign-in<\/option><option value="admin" selected="">admin<\/option>/);
  assert.doesNotMatch(field, /<datalist|<input/);
  assert.deepEqual(explorePayload(' Check out ', null, null, 'admin'), { kind: 'explore', goal: 'Check out', onRunner: null, model: null, session: 'admin', withoutBrief: false });
  assert.equal(explorePayload('Check out', 'r1', 'm', '').session, null);

  // A suite of the repository has to save the session under the account's name itself.
  assert.doesNotMatch(sessionHint(appOnly), /repository’s suite/);
  assert.match(sessionHint({ ...appOnly, projectRepo: 'acme/web' }), /The session must be saved in the repository’s suite under the account’s name\./);
  assert.match(sessionHint(appOnly), /Never type a password into the goal/);
  assert.match(sessionHint({ ...appOnly, accounts: [] }), /^The project has no test accounts: a project administrator adds them in Project settings → Tests\./);

  const html = render(h(ExploreButton, { project: member, settings: appOnly }));
  assert.match(html, /Explore the app/);
});

test('test accounts are saved trimmed with a login, a password only when one is typed, and the name each was saved under', () => {
  const rows = accountRows(appOnly.accounts);
  assert.deepEqual(rows, [{ name: 'admin', login: 'ada@example.test', password: '', hasPassword: true, savedAs: 'admin' }]);

  // Nothing typed: the stored password stays, and the account keeps its name.
  assert.deepEqual(accountsToSave(rows), [{ name: 'admin', login: 'ada@example.test', password: null, previousName: 'admin' }]);
  // Removed, then added again under its name: a new account, which keeps nothing of the old one.
  assert.deepEqual(accountsToSave([{ name: 'admin', login: 'new@example.test', password: '', hasPassword: false, savedAs: null }]), [
    { name: 'admin', login: 'new@example.test', password: null, previousName: null },
  ]);
  // Renamed, with a new password; a new account; a row without a name is left out.
  assert.deepEqual(
    accountsToSave([
      { ...rows[0], name: ' owner ', login: ' ada@example.test ', password: ' new pass ' },
      { name: 'lead', login: 'lea@example.test', password: 'another long one', hasPassword: false, savedAs: null },
      { name: '  ', login: 'x', password: 'y', hasPassword: false, savedAs: null },
    ]),
    [
      { name: 'owner', login: 'ada@example.test', password: ' new pass ', previousName: 'admin' },
      { name: 'lead', login: 'lea@example.test', password: 'another long one', previousName: null },
    ],
  );
});

test('a secret that held an account’s user name or password before is marked as no longer used by accounts', () => {
  const html = render(h(Secrets, { stored: ['ADMIN_USER', 'TOKEN'], former: ['ADMIN_USER'], changes: {}, disabled: false, onChange: () => undefined }));
  assert.equal(html.match(/no longer used by accounts/g)?.length, 1);
  assert.match(html, /ADMIN_USER<\/span>.*no longer used by accounts/);

  // Not once it is being removed.
  const removing = render(h(Secrets, { stored: ['ADMIN_USER'], former: ['ADMIN_USER'], changes: { ADMIN_USER: null }, disabled: false, onChange: () => undefined }));
  assert.doesNotMatch(removing, /no longer used by accounts/);
});

test('a stored secret named as a property every object has reads as set, not as about to change', () => {
  // `changes.constructor` and `changes.toString` are functions of every object: no change of their own.
  const html = render(h(Secrets, { stored: ['constructor', 'toString', '__proto__'], former: [], changes: {}, disabled: false, onChange: () => undefined }));
  assert.equal(html.match(/>set</g)?.length, 3, html);
  assert.doesNotMatch(html, /will be replaced|will be removed/);
  assert.match(html, /constructor<\/span>/);

  // Its own change still counts.
  const removing = render(h(Secrets, { stored: ['constructor'], former: [], changes: Object.fromEntries([['constructor', null]]), disabled: false, onChange: () => undefined }));
  assert.match(removing, /will be removed/);
});

test('“Create scenarios” says why it cannot without a repository, in Polish too', () => {
  assert.match(noRepositoryHint(), /go to the project’s repository as a pull request, and it has none/);

  const phrases = (file: string) => [...readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8').matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);
  const added = [
    'Test accounts',
    'Account name',
    'Login of {name}',
    'Password of {name}',
    'password set',
    'Empty keeps the stored password.',
    'Remove account',
    'Add account',
    'no longer used by accounts',
    'It held a test account’s user name or password before accounts had their own. A run signs in with the account’s own login and password, whatever this secret holds; a suite in the repository may still read it to declare the account. Remove it once nothing does.',
    'The project has no repository: the runner explores in team-hub’s own suite.',
    'Start signed in as',
    'no sign-in',
    'A test account’s setup test signs in first.',
    'The session must be saved in the repository’s suite under the account’s name.',
    'The project has no test accounts: a project administrator adds them in Project settings → Tests.',
    'Never type a password into the goal: the model reads it and the job list shows it.',
    'Scenarios go to the project’s repository as a pull request, and it has none: a project administrator sets it in the project’s test settings.',
    'None: team-hub’s own suite opens the app',
  ];
  const written = ['settings.tsx', 'explore-dialog.tsx', 'scenarios.tsx', 'jobs.tsx'].flatMap(phrases);

  assert.deepEqual(added.filter((phrase) => !written.includes(phrase)), [], 'each is a phrase of the pages');
  assert.deepEqual(added.filter((phrase) => !(phrase in polish)), []);
});
