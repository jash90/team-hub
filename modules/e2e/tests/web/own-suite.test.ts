// Explorations and scenarios for any repository, and for a project with only an app (TEAM-24): the
// project's test accounts in its test settings (`modules/e2e/web/settings.tsx`), offered as sessions
// in “Explore the app” (`explore-dialog.tsx`), which a project without a repository can start on a
// runner that makes a suite of its own; and “Create scenarios”, which needs a repository
// (`scenarios.tsx`).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { ExploreButton, explorers, hasRepository, sessionHint } = await import('../../web/explore-dialog.tsx');
const { accountsToSave, secretsAfterSave } = await import('../../web/settings.tsx');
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
  accounts: [{ name: 'admin', usernameSecret: 'ADMIN_USER', passwordSecret: 'ADMIN_PASSWORD' }],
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

test('the session field offers the project’s test accounts by name, and never asks for a password', () => {
  const hint = sessionHint(appOnly);
  assert.match(hint, /one of the project’s test accounts \(admin\)/);
  assert.match(hint, /Never type a password into the goal/);
  assert.match(sessionHint({ ...appOnly, accounts: [] }), /^Optional: the name of a session your suite’s setup tests save, such as owner\. Never type/);

  const html = render(h(ExploreButton, { project: member, settings: appOnly }));
  assert.match(html, /Explore the app/);
});

test('test accounts are saved trimmed, those without a name left out, and pick from the secrets the project will have', () => {
  assert.deepEqual(
    accountsToSave([
      { name: ' admin ', usernameSecret: ' ADMIN_USER', passwordSecret: 'ADMIN_PASSWORD ' },
      { name: '  ', usernameSecret: 'X', passwordSecret: 'Y' },
    ]),
    [{ name: 'admin', usernameSecret: 'ADMIN_USER', passwordSecret: 'ADMIN_PASSWORD' }],
  );

  // A secret being added counts; one being removed does not.
  assert.deepEqual(secretsAfterSave(['ADMIN_USER', 'OLD_TOKEN'], { OLD_TOKEN: null, ADMIN_PASSWORD: 'correct horse' }), ['ADMIN_PASSWORD', 'ADMIN_USER']);
  assert.deepEqual(secretsAfterSave(['B', 'A'], {}), ['A', 'B']);
});

test('“Create scenarios” says why it cannot without a repository, in Polish too', () => {
  assert.match(noRepositoryHint(), /go to the project’s repository as a pull request, and it has none/);

  const phrases = (file: string) => [...readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8').matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);
  const added = [
    'Test accounts',
    'Pick a secret',
    'Account name',
    'Secret with the user name of {name}',
    'Secret with the password of {name}',
    'Remove account',
    'Add account',
    'Add the secrets with the account’s user name and password first.',
    'The project has no repository: the runner explores in team-hub’s own suite.',
    'Optional: one of the project’s test accounts ({names}), or a session your suite’s setup tests save.',
    'Optional: the name of a session your suite’s setup tests save, such as owner.',
    'Never type a password into the goal: the model reads it and the job list shows it.',
    'Scenarios go to the project’s repository as a pull request, and it has none: a project administrator sets it in the project’s test settings.',
    'None: team-hub’s own suite opens the app',
  ];
  const written = ['settings.tsx', 'explore-dialog.tsx', 'scenarios.tsx', 'jobs.tsx'].flatMap(phrases);

  assert.deepEqual(added.filter((phrase) => !written.includes(phrase)), [], 'each is a phrase of the pages');
  assert.deepEqual(added.filter((phrase) => !(phrase in polish)), []);
});
