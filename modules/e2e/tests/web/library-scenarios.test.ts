// Scenarios composed of the steps of a project's library (`modules/e2e/web/library-scenarios.ts`,
// `library-scenarios.tsx`), TEAM-84: the draft the composer edits and saves, what it warns of before a
// run, the runners a run can be sent to, how each step of a run reads, the tabs of a project with no
// run, and the Polish and the style of it all.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { render } from '../../../../web/tests/render.ts';

Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined, location: { reload: () => undefined } });

const {
  RUN_STATE_TEXT,
  STEP_STATUS_TEXT,
  added,
  draftOf,
  draftProblems,
  inputOf,
  isChanged,
  knownAccount,
  knownTestFile,
  libraryEvent,
  missingSecrets,
  moved,
  passedOf,
  removed,
  scenarioRunners,
  stepStatus,
  stepTitle,
  usesTestFiles,
  withAccount,
  withTestFile,
} = await import('../../web/library-scenarios.ts');
const { NO_RUN_TABS, noRunTab } = await import('../../web/exploration.ts');
const { ScenarioEditor } = await import('../../web/library-scenarios.tsx');
const { SessionProvider } = await import('../../../../web/src/session.tsx');
const { createElement: h } = await import('react');
const { polish } = await import('../../web/pl.ts');
const { setLanguage, t, addTranslations } = await import('../../../../web/src/i18n/index.ts');

type Runner = Parameters<typeof scenarioRunners>[0][number];

/** WEB's library: the login step, a step that names the secret CARD, and one that names none. */
const library = [
  { id: 1, kind: 'sign_in' as const, title: 'Zaloguj jako {konto}', instruction: 'Sign out if someone is signed in, then sign in with the given user name and password' },
  { id: 2, kind: 'act' as const, title: 'Pay', instruction: 'Pay with the card {{CARD}}' },
  { id: 3, kind: 'act' as const, title: 'Receipt with {{RECEIPT_CODE}}', instruction: 'Open the receipt' },
];
const accounts = ['admin', 'owner'];

test('the composer adds, moves and removes steps, and saves every one in order with the account of a login step', () => {
  let steps = added([], library[1], accounts);
  steps = added(steps, library[0], accounts);
  steps = added(steps, library[2], accounts);
  assert.deepEqual(steps, [
    { stepId: 2, account: null },
    { stepId: 1, account: 'admin' },
    { stepId: 3, account: null },
  ]);
  // A login step added to a project with no test account has none until one is picked.
  assert.deepEqual(added([], library[0], []), [{ stepId: 1, account: null }]);

  steps = moved(steps, 1, -1);
  assert.deepEqual(steps.map((step) => step.stepId), [1, 2, 3]);
  assert.equal(moved(steps, 0, -1), steps, 'the first step goes no higher');
  assert.equal(moved(steps, 2, 1), steps, 'the last step goes no lower');
  steps = withAccount(steps, 0, 'owner');
  assert.deepEqual(removed(steps, 1).map((step) => step.stepId), [1, 3]);

  const draft = { name: '  Checkout ', description: ' From the cart ', steps };
  assert.deepEqual(inputOf(draft), {
    name: 'Checkout',
    description: 'From the cart',
    steps: [{ stepId: 1, account: 'owner' }, { stepId: 2 }, { stepId: 3 }],
  });

  const saved = draftOf({ name: 'Checkout', description: 'From the cart', steps: [{ position: 1, stepId: 1, kind: 'sign_in', title: '', instruction: '', version: 1, account: 'owner' }, { position: 2, stepId: 2, kind: 'act', title: '', instruction: '', version: 3, account: null }, { position: 3, stepId: 3, kind: 'act', title: '', instruction: '', version: 1, account: null }] });
  assert.equal(isChanged(draft, saved), false, 'spaces around the name are not a change');
  assert.equal(isChanged({ ...draft, steps: moved(steps, 1, 1) }, saved), true);
});

test('what keeps a draft from saving, and the secrets a run would miss, are told before it runs', () => {
  const draft = { name: ' ', description: '', steps: [{ stepId: 1, account: null }, { stepId: 9, account: null }, { stepId: 1, account: 'gone' }, { stepId: 2, account: null }, { stepId: 3, account: null }] };

  assert.deepEqual(draftProblems(draft, library, accounts), [
    ['A scenario needs a name', {}],
    ['Step {n} signs in: pick the test account it signs in as', { n: 1 }],
    ['Step {n} is no longer in the library', { n: 2 }],
    ['Step {n} signs in: pick the test account it signs in as', { n: 3 }],
  ]);
  assert.deepEqual(draftProblems({ name: 'Checkout', description: '', steps: [{ stepId: 1, account: 'admin' }] }, library, accounts), []);

  // A secret named in a title counts as one named in an instruction.
  assert.deepEqual(missingSecrets(draft, library, ['CARD']), ['RECEIPT_CODE']);
  assert.deepEqual(missingSecrets(draft, library, ['CARD', 'RECEIPT_CODE']), []);
});

test('an upload step uploads the first test file until another is picked, and saves the one picked', () => {
  const upload = { id: 4, kind: 'upload' as const, title: 'Wczytaj plik {plik}', instruction: "Upload the given file into the page's file input" };
  const files = [
    { id: 11, name: 'faktura.pdf' },
    { id: 12, name: 'orders.csv' },
  ];

  let steps = added([], upload, accounts, files);
  steps = added(steps, library[1], accounts, files);
  assert.deepEqual(steps, [{ stepId: 4, account: null, testFileId: 11 }, { stepId: 2, account: null }], 'only the upload step has a file');
  assert.deepEqual(added([], upload, accounts), [{ stepId: 4, account: null, testFileId: null }], 'a project with no file: none until one is uploaded and picked');

  steps = withTestFile(steps, 0, 12);
  assert.deepEqual(inputOf({ name: 'Invoice', description: '', steps }), { name: 'Invoice', description: '', steps: [{ stepId: 4, testFileId: 12 }, { stepId: 2 }] });

  // Read back as saved, the draft is the same, and picking another file is a change.
  const saved = draftOf({
    name: 'Invoice',
    description: '',
    steps: [
      { position: 1, stepId: 4, kind: 'upload', title: '', instruction: '', version: 1, account: null, testFileId: 12, testFile: 'orders.csv' },
      { position: 2, stepId: 2, kind: 'act', title: '', instruction: '', version: 1, account: null, testFileId: null, testFile: null },
    ],
  });
  assert.equal(isChanged({ name: 'Invoice', description: '', steps }, saved), false);
  assert.equal(isChanged({ name: 'Invoice', description: '', steps: withTestFile(steps, 0, 11) }, saved), true);

  // Without a file, or with one the project no longer has, it cannot be saved.
  const withUpload = [...library, upload];
  assert.deepEqual(draftProblems({ name: 'Invoice', description: '', steps: [{ stepId: 4, account: null, testFileId: null }, { stepId: 4, account: null, testFileId: 99 }] }, withUpload, accounts, files), [
    ['Step {n} uploads a file: pick the test file it uploads', { n: 1 }],
    ['Step {n} uploads a file: pick the test file it uploads', { n: 2 }],
  ]);
  assert.deepEqual(draftProblems({ name: 'Invoice', description: '', steps }, withUpload, accounts, files), []);
  assert.deepEqual(knownTestFile(12, files), files[1]);
  assert.equal(knownTestFile(99, files), null);
  assert.equal(knownTestFile(undefined, files), null);

  // Its title names the file; the run goes only to a runner that downloads test files.
  assert.equal(stepTitle('Wczytaj plik {plik}', null, 'faktura.pdf'), 'Wczytaj plik faktura.pdf');
  assert.equal(stepTitle('Wczytaj plik {plik}', null), 'Wczytaj plik {plik}');
  assert.equal(usesTestFiles(saved.steps.map((_, index) => ({ kind: index === 0 ? ('upload' as const) : ('act' as const) }))), true);
  assert.equal(usesTestFiles([{ kind: 'act' }, { kind: 'sign_in' }]), false);
  assert.equal(libraryEvent(1)({ projectId: 1, kind: 'e2e.test_file' }), true, 'a file uploaded or deleted changes the picker');
});

test('a run of a scenario with test files goes only to a runner that downloads them', () => {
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
  const before = runner('before', ['tests', 'own suites', 'scenario runs']);
  const today = runner('today', ['tests', 'own suites', 'scenario runs', 'scenario files']);

  assert.deepEqual(scenarioRunners([before, today], 1).nameable.map((one) => one.id), ['before', 'today']);
  assert.deepEqual(scenarioRunners([before, today], 1, true).nameable.map((one) => one.id), ['today']);
  assert.deepEqual(scenarioRunners([before], 1, true), { nameable: [], queueRuns: false });
});

test('a login step whose account the project no longer has shows none picked, so picking one is a change', () => {
  assert.equal(knownAccount('admin', accounts), 'admin');
  assert.equal(knownAccount('gone', accounts), null);
  assert.equal(knownAccount(null, accounts), null);

  // Signed in as an account since removed in Project settings → Tests: the dropdown offers the
  // placeholder, picked, rather than an account it does not sign in as (React would mark the
  // first option picked, and picking that one would change nothing).
  const boot = { user: { id: 1 }, users: [], formerUsers: [], modules: [], projects: [] } as never;
  const scenario = {
    id: 5,
    name: 'Checkout',
    description: '',
    steps: [{ position: 1, stepId: 1, kind: 'sign_in' as const, title: 'Zaloguj jako {konto}', instruction: '', version: 1, account: 'gone' }],
    createdAt: '2026-12-01T10:00:00Z',
    updatedAt: '2026-12-01T10:00:00Z',
    updatedBy: null,
    lastRun: null,
  };
  const steps = library.map((step) => ({ ...step, version: 1, sourceRunId: null, sourceStepIndex: null, createdAt: '', updatedAt: '', updatedBy: null, usedIn: 0 }));
  const html = render(
    h(SessionProvider, { boot, refresh: async () => undefined }, h(ScenarioEditor, { project: { id: 1, key: 'WEB' } as never, scenario, data: { scenarios: [scenario], accounts: ['admin'], secretNames: [], hasAppUrl: true, canEdit: true }, library: steps, onDeleted: () => undefined })),
  );
  const select = html.match(/<select[^>]*e2e-composer-account[^>]*>(.*?)<\/select>/)?.[1] ?? '';
  assert.match(select, /<option value="" selected="">/);
  assert.doesNotMatch(select, /<option value="admin" selected/);
});

test('the scenarios read again when the library, a run or the project’s test settings change', () => {
  const live = libraryEvent(1);
  assert.equal(live({ projectId: 1, kind: 'e2e.library' }), true);
  assert.equal(live({ projectId: 1, kind: 'e2e.job' }), true);
  assert.equal(live({ projectId: 1, kind: 'e2e.settings' }), true, 'an account, a secret or the app’s address added');
  assert.equal(live({ projectId: 2, kind: 'e2e.settings' }), false);
  assert.equal(live({ projectId: 1, kind: 'e2e.run' }), false);
});

test('the login step names the account it signs in as in its title', () => {
  assert.equal(stepTitle('Zaloguj jako {konto}', 'admin'), 'Zaloguj jako admin');
  assert.equal(stepTitle('Zaloguj jako {konto}', null), 'Zaloguj jako {konto}');
  assert.equal(stepTitle('{konto} then {konto}', 'a'), 'a then a');
});

test('a run goes only to a runner that runs scenarios: one’s own, or a service that is there', () => {
  const runner = (id: string, what: string[], over: Partial<Runner> = {}): Runner =>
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
      ...over,
    }) as Runner;
  const today = ['tests', 'test lists', 'explorations', 'own suites', 'scenario runs'];
  const older = runner('older', ['tests', 'test lists', 'explorations', 'own suites']);
  const service = runner('service', today);
  const away = runner('away', today, { online: false });
  const laptop = runner('laptop', today, { interactive: true, userId: 2 });
  const mine = runner('mine', today, { interactive: true, online: false });

  const { nameable, queueRuns } = scenarioRunners([older, service, away, laptop, mine], 1);
  assert.deepEqual(nameable.map((one) => one.id), ['service', 'away', 'mine']);
  assert.equal(queueRuns, true);
  assert.deepEqual(scenarioRunners([older], 1), { nameable: [], queueRuns: false });
  // A runner that takes only what is sent to it never takes a run from the queue.
  const pinnedOnly = runner('pinned', today, { work: [{ module: 'e2e', what: today, projects: null, pinnedOnly: true, online: true, lastSeenAt: '2026-12-09T10:00:00Z', active: [] }] } as Partial<Runner>);
  assert.equal(scenarioRunners([pinnedOnly], 1).queueRuns, false);
});

test('a step of a run is waiting until its report arrives, and a run counts the steps that passed', () => {
  assert.equal(stepStatus({ status: null }), 'waiting');
  assert.equal(stepStatus({ status: 'not-run' }), 'not-run');
  assert.deepEqual(passedOf([{ status: 'passed' }, { status: 'failed' }, { status: 'not-run' }]), { passed: 1, total: 3 });
});

test('a project with no run reaches its explorations, its library and its scenarios', () => {
  assert.deepEqual(NO_RUN_TABS.map((tab) => tab.id), ['explorations', 'library', 'library-scenarios']);
  assert.equal(noRunTab('library-scenarios'), 'library-scenarios');
  assert.equal(noRunTab('library'), 'library');
  assert.equal(noRunTab('runs'), 'explorations', 'a tab of the runs is not there without one');
});

test('every phrase and every class of the scenarios has its Polish and its style', () => {
  const read = (file: string) => readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8');
  const phrases = (file: string) => [...read(file).matchAll(/\bt\('((?:[^'\\]|\\.)*)'/g)].map((match) => match[1].replace(/\\'/g, "'"));
  const problems = [...read('library-scenarios.ts').matchAll(/problems\.push\(\['((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);
  const ours = [...phrases('library-scenarios.tsx'), ...phrases('library.tsx'), ...Object.values(STEP_STATUS_TEXT), ...Object.values(RUN_STATE_TEXT), ...problems, ...NO_RUN_TABS.map((tab) => tab.label)];
  // What the core translates.
  const elsewhere = ['Cancel', 'Save', 'Edit', 'Delete', 'History', 'Add', 'Create', 'Name', 'Description', 'Steps', 'Title', 'Restore'];
  const core = readFileSync(new URL('../../../../web/src/i18n/pl.ts', import.meta.url), 'utf8');

  // "Run" is a noun in Polish ("Przebieg"): a button that runs something says so with a verb.
  assert.ok(!ours.includes('Run'), 'a button that runs a scenario reads "Run the scenario", not the noun "Run"');
  assert.deepEqual(
    [...new Set(ours)].filter((phrase) => !elsewhere.includes(phrase) && !(phrase in polish) && !core.includes(`'${phrase.replace(/'/g, "\\'")}':`)),
    [],
  );

  const styles = read('styles.css');
  const used = [...new Set([...read('library-scenarios.tsx').matchAll(/\be2e-(?:composer|scenario-run|scenarios-lib)[a-z-]*/g)].map((match) => match[0]))];
  assert.ok(used.length > 10);
  // Not classes: the ids of the forms and the names of the radio groups.
  assert.deepEqual(
    used.filter((name) => !name.endsWith('-form') && !name.endsWith('-where') && !new RegExp(`\\.${name}\\b`).test(styles)),
    [],
  );

  addTranslations(polish);
  setLanguage('pl');
  try {
    assert.equal(t('Scenarios from steps'), 'Scenariusze z kroków');
    assert.notEqual(t('Scenarios from steps'), t('Scenarios'), 'the tab is not the one of the tests made from an exploration');
    assert.equal(t('used in {count} scenarios', { count: 2 }), 'używany w scenariuszach: 2');
    assert.equal(t(STEP_STATUS_TEXT['not-run']), 'nieuruchomiony');
  } finally {
    setLanguage('en');
  }
});

test('what the server says of scenarios reads in Polish', () => {
  const pl = serverTranslator(exact, patterns);

  assert.equal(pl.translate('A scenario needs a name'), 'Scenariusz potrzebuje nazwy');
  assert.equal(pl.translate('Scenario not found'), 'Nie znaleziono: scenariusz');
  assert.equal(
    pl.translate('This step is used in scenarios of the library (2): take it out of each of them before deleting it'),
    'Ten krok jest używany w scenariuszach biblioteki (2): usuń go z każdego z nich, zanim go skasujesz',
  );
  assert.equal(pl.translate('Step 3 signs in: pick the test account it signs in as'), 'Krok 3 to logowanie: wybierz konto testowe, na które się loguje');
  assert.equal(pl.translate('Step 1 takes no test account: only the login step signs in as one'), 'Krok 1 nie przyjmuje konta testowego: na konto loguje tylko krok logowania');
  assert.equal(pl.translate('Step 2 is not in the library of this project'), 'Kroku 2 nie ma w bibliotece tego projektu');
  assert.equal(pl.translate('A scenario has at most 200 steps'), 'Scenariusz ma najwyżej 200 kroków');
  assert.match(
    pl.translate('That runner is from an older desktop app or runner: it cannot run a scenario composed in team-hub. Update it, or leave the job to any runner that fits'),
    /^Ten runner pochodzi ze starszej aplikacji/,
  );
});
