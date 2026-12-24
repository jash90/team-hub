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
  secretsInScenarioText,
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
// The expected result of a scenario (TEAM-89).
const { VERDICT_TEXT, checkSummary, downloadAfterMove, downloadAfterRemoval, scenarioVerdict } = await import('../../web/library-scenarios.ts');
const { ResultCheck, RunRow } = await import('../../web/library-scenarios.tsx');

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
    assert.equal(t('Scenarios from steps'), 'Scenariusze z\u00a0kroków');
    assert.notEqual(t('Scenarios from steps'), t('Scenarios'), 'the tab is not the one of the tests made from an exploration');
    assert.equal(t('used in {count} scenarios', { count: 2 }), 'używany w\u00a0scenariuszach: 2');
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

// ---------- the expected result of a scenario (TEAM-89) ----------

test('a scenario saves its expected file and the step that downloads the result, which counts only with one', () => {
  const steps = [{ stepId: 2, account: null }, { stepId: 3, account: null }];
  const draft = { name: 'Orders', description: '', steps, expectedFileId: 11, downloadPosition: 1 };

  assert.deepEqual(inputOf(draft), { name: 'Orders', description: '', steps: [{ stepId: 2 }, { stepId: 3 }], expectedFileId: 11, downloadPosition: 1 });
  assert.deepEqual(inputOf({ ...draft, downloadPosition: null }), { name: 'Orders', description: '', steps: [{ stepId: 2 }, { stepId: 3 }], expectedFileId: 11 }, 'none: the last step');
  assert.deepEqual(inputOf({ ...draft, expectedFileId: null }), { name: 'Orders', description: '', steps: [{ stepId: 2 }, { stepId: 3 }] }, 'without an expected file no step downloads');

  const saved = draftOf({
    name: 'Orders',
    description: '',
    steps: [
      { position: 1, stepId: 2, kind: 'act', title: '', instruction: '', version: 1, account: null, testFileId: null, testFile: null },
      { position: 2, stepId: 3, kind: 'act', title: '', instruction: '', version: 1, account: null, testFileId: null, testFile: null },
    ],
    expectedFileId: 11,
    downloadPosition: 1,
  });
  assert.equal(isChanged(draft, saved), false);
  assert.equal(isChanged({ ...draft, downloadPosition: 2 }, saved), true);
  assert.equal(isChanged({ ...draft, expectedFileId: null }, saved), true, 'taking the expected file out is a change');

  // An expected file the project no longer has, or a step that is not there, keeps it from saving.
  const files = [{ id: 11, name: 'orders.csv' }];
  assert.deepEqual(draftProblems(draft, library, accounts, files), []);
  assert.deepEqual(draftProblems({ ...draft, expectedFileId: 99 }, library, accounts, files), [['The expected file is no longer among the project’s test files: pick another, or none', {}]]);
  assert.deepEqual(draftProblems({ ...draft, downloadPosition: 3 }, library, accounts, files), [['Step {n} downloads the result, but the scenario has no step {n}: pick another', { n: 3 }]]);
});

test('the step that downloads the result follows its step when steps move, and its removal is told', () => {
  // Steps 1..3, step 2 downloads.
  assert.equal(downloadAfterMove(2, 1, -1, 3), 1, 'it moved up');
  assert.equal(downloadAfterMove(2, 0, 1, 3), 1, 'the step above it moved down past it');
  assert.equal(downloadAfterMove(2, 2, -1, 3), 3, 'the step below it moved up past it');
  assert.equal(downloadAfterMove(2, 0, -1, 3), 2, 'a move that goes nowhere');
  assert.equal(downloadAfterMove(null, 1, 1, 3), null, 'the last step downloads, whichever it is');

  assert.deepEqual(downloadAfterRemoval(2, 0), { position: 1, lost: false }, 'a step before it went');
  assert.deepEqual(downloadAfterRemoval(2, 2), { position: 2, lost: false }, 'a step after it went');
  assert.deepEqual(downloadAfterRemoval(2, 1), { position: null, lost: true }, 'it went: the last step downloads, and the composer says so');
  assert.deepEqual(downloadAfterRemoval(null, 1), { position: null, lost: false });
});

test('a run whose steps passed fails when its download does not match the expected file, and checks before it says', () => {
  const passed = [{ status: 'passed' as const }, { status: 'passed' as const }];
  const check = (outcome: 'matches' | 'differs' | 'missing' | 'unreadable' | null) => ({ outcome, differences: [], expectedName: 'orders.csv', expectedFileId: 11, downloadArtifactId: null, downloadPosition: 2 });
  const run = (over: object) => ({ state: 'succeeded' as const, steps: passed, resultCheck: null, ...over }) as Parameters<typeof scenarioVerdict>[0];

  assert.equal(scenarioVerdict(run({})), 'passed', 'no expected result: the steps say');
  assert.equal(scenarioVerdict(run({ resultCheck: check('matches') })), 'passed');
  assert.equal(scenarioVerdict(run({ resultCheck: check('differs') })), 'failed');
  assert.equal(scenarioVerdict(run({ resultCheck: check('missing') })), 'failed');
  assert.equal(scenarioVerdict(run({ resultCheck: check('unreadable') })), 'failed');
  assert.equal(scenarioVerdict(run({ resultCheck: check(null) })), 'checking');
  assert.equal(scenarioVerdict(run({ steps: [{ status: 'passed' }, { status: 'failed' }], resultCheck: check('matches') })), 'failed', 'a step that failed fails it whatever was downloaded');
  assert.equal(scenarioVerdict(run({ state: 'failed', resultCheck: check('missing') })), 'failed');
  assert.equal(scenarioVerdict(run({ state: 'running', resultCheck: check(null) })), null, 'not before the job ends');
  assert.equal(scenarioVerdict(run({ state: 'cancelled', resultCheck: check('missing') })), null);
  assert.deepEqual(checkSummary(check('differs')), { phrase: 'The result differs from the expected file {name}:', vars: { name: 'orders.csv' }, tone: 'red' });
});

test('the history shows that a run matches its expected file, or what differs, with links to both files', () => {
  const base = { expectedName: 'orders.csv', expectedFileId: 11, downloadPosition: 2 };
  const matches = render(h(ResultCheck, { check: { ...base, outcome: 'matches', differences: [], downloadArtifactId: 40 } }));

  assert.match(matches, /The result matches the expected file orders\.csv/);
  assert.match(matches, /<a class="e2e-more" href="\/api\/m\/e2e\/artifacts\/40" download="">Downloaded file<\/a>/);
  assert.match(matches, /<a class="e2e-more" href="\/api\/m\/e2e\/test-files\/11" download="orders.csv">Expected file<\/a>/);
  assert.doesNotMatch(matches, /<ul/);

  const check = { ...base, outcome: 'differs' as const, differences: ['pages: 2 instead of 3', 'page 2: the text differs (expected “Total 120.00”, got “Total 99.00”)'], downloadArtifactId: 41 };
  const differs = render(h(ResultCheck, { check }));
  assert.match(differs, /The result differs from the expected file orders\.csv:/);
  assert.match(differs, /<ul class="e2e-scenario-run-check-differences"><li>pages: 2 instead of 3<\/li><li>page 2: the text differs/);

  // An expected file deleted since: its name stays, with no link; no file downloaded: no link either.
  const missing = render(h(ResultCheck, { check: { ...base, expectedFileId: null, outcome: 'missing', differences: ['The app downloaded no file in the run'], downloadArtifactId: null } }));
  assert.match(missing, /No result to compare with the expected file orders\.csv:/);
  assert.doesNotMatch(missing, /<a /);

  addTranslations(polish);
  setLanguage('pl');
  try {
    const pl = render(h(ResultCheck, { check }));
    assert.match(pl, /Wynik różni się od pliku orders\.csv:/);
    assert.match(pl, /<li>liczba stron: 2 zamiast 3<\/li><li>strona 2: tekst się różni \(oczekiwano „Total 120\.00”, jest „Total 99\.00”\)<\/li>/);
    assert.match(render(h(ResultCheck, { check: { ...check, outcome: 'matches', differences: [] } })), /Wynik zgodny z\u00a0plikiem oczekiwanym orders\.csv/);
    for (const text of Object.values(VERDICT_TEXT)) {
      assert.notEqual(t(text), text, text);
    }
    assert.equal(t(VERDICT_TEXT.checking), 'Sprawdzanie wyniku…');
    for (const outcome of [null, 'matches', 'differs', 'missing', 'unreadable'] as const) {
      const { phrase } = checkSummary({ outcome, expectedName: 'x' });
      assert.ok(phrase in polish, phrase);
    }
  } finally {
    setLanguage('en');
  }
});

test('a run in the history shows its verdict and the check of its result above its steps', () => {
  const step = (position: number) => ({ position, stepId: position, stepVersion: 1, title: `Step ${position}`, account: null, testFile: null, status: 'passed' as const, startedAt: null, durationMs: 10, errorCode: null, error: null });
  const base = { jobId: 7, state: 'succeeded' as const, error: null, requestedBy: 'Ola', onRunnerName: null, createdAt: '2026-12-09T10:00:00Z', finishedAt: '2026-12-09T10:01:00Z', runId: 3, resultId: 4, steps: [step(1), step(2)] };
  const check = { expectedName: 'orders.csv', expectedFileId: 11, downloadArtifactId: 40, downloadPosition: 2 };
  const row = (resultCheck: object | null) => render(h(RunRow, { project: { id: 1, key: 'WEB' } as never, run: { ...base, resultCheck } as never }));

  // Its steps passed, and the file differs: the scenario failed, and says what differs, before the steps.
  const differs = row({ ...check, outcome: 'differs', differences: ['page 1: the images or forms it draws differ'] });
  assert.match(differs, />Scenario failed</);
  assert.match(differs, /The result differs from the expected file orders\.csv:.*<li>page 1: the images or forms it draws differ<\/li>.*<ol class="e2e-scenario-run-steps">/s);

  // Not compared yet: it says so.
  const checking = row({ ...check, outcome: null, differences: [], downloadArtifactId: null });
  assert.match(checking, />Checking the result…</);
  assert.doesNotMatch(checking, /Scenario (passed|failed)/);

  // No expected result: the steps say, and there is no check.
  const plain = row(null);
  assert.match(plain, />Scenario passed</);
  assert.doesNotMatch(plain, /expected file/);

  // How many steps passed agrees with the number of steps (TEAM-196).
  assert.match(plain, / · 2 of 2 steps passed</);
  assert.match(render(h(RunRow, { project: { id: 1, key: 'WEB' } as never, run: { ...base, steps: [step(1)], resultCheck: null } as never })), / · 1 of 1 step passed</);
});

test('the editor of a scenario with an expected file offers the step that downloads it, the last by default', () => {
  const boot = { user: { id: 1 }, users: [], formerUsers: [], modules: [], projects: [] } as never;
  const scenario = {
    id: 5,
    name: 'Orders export',
    description: '',
    steps: [
      { position: 1, stepId: 2, kind: 'act' as const, title: 'Pay', instruction: '', version: 1, account: null, testFileId: null },
      { position: 2, stepId: 3, kind: 'act' as const, title: 'Receipt with {{RECEIPT_CODE}}', instruction: '', version: 1, account: null, testFileId: null },
    ],
    expectedFileId: 11,
    expectedFile: 'orders.csv',
    downloadPosition: null,
    createdAt: '2026-12-01T10:00:00Z',
    updatedAt: '2026-12-01T10:00:00Z',
    updatedBy: null,
    lastRun: null,
  };
  const steps = library.map((step) => ({ ...step, version: 1, sourceRunId: null, sourceStepIndex: null, createdAt: '', updatedAt: '', updatedBy: null, usedIn: 0 }));
  const editor = (over: object) =>
    render(
      h(
        SessionProvider,
        { boot, refresh: async () => undefined },
        h(ScenarioEditor, {
          project: { id: 1, key: 'WEB' } as never,
          scenario: { ...scenario, ...over } as never,
          data: { scenarios: [scenario], accounts: ['admin'], secretNames: ['CARD', 'RECEIPT_CODE'], testFiles: [{ id: 11, name: 'orders.csv' }], hasAppUrl: true, canEdit: true } as never,
          library: steps,
          onDeleted: () => undefined,
        }),
      ),
    );

  const html = editor({});
  assert.match(html.match(/<select[^>]*e2e-composer-file[^>]*>(.*?)<\/select>/)?.[1] ?? '', /<option value="11" selected="">orders\.csv<\/option>/);
  const download = html.match(/<select[^>]*e2e-composer-download[^>]*>(.*?)<\/select>/)?.[1] ?? '';
  assert.match(download, /<option value="" selected="">The last step<\/option><option value="1">1\. Pay<\/option><option value="2">2\. Receipt with/);
  assert.match(editor({ downloadPosition: 1 }).match(/<select[^>]*e2e-composer-download[^>]*>(.*?)<\/select>/)?.[1] ?? '', /<option value="1" selected="">1\. Pay<\/option>/);

  // Without an expected file there is no step to pick.
  assert.doesNotMatch(editor({ expectedFileId: null, expectedFile: null }), /e2e-composer-download/);

  // `{{NAME}}` in the scenario's own name or description is no secret typed in: the composer says so.
  assert.doesNotMatch(html, /a secret is typed in only from the instruction of a step/);
  const named = editor({ name: 'Pay with {{CARD}}', description: 'Then {{PIN}} and {{CARD}}' });
  assert.match(named, /\{\{CARD\}\}, \{\{PIN\}\}: a secret is typed in only from the instruction of a step/);
});

test('the secrets a scenario’s own name and description name are told once each, in order', () => {
  assert.deepEqual(secretsInScenarioText({ name: 'Pay with {{CARD}}', description: '{{PIN}} then {{CARD}}, {{ not one }}' }), ['CARD', 'PIN']);
  assert.deepEqual(secretsInScenarioText({ name: 'Checkout', description: '' }), []);
});

test('what the server says of a run’s expected result reads in Polish, nested in ZIP files too', () => {
  const pl = serverTranslator(exact, patterns);
  const cases: [string, string][] = [
    ["The expected file of a scenario is one of the project's test files: pick one of them, or none", 'Plik oczekiwany scenariusza musi być jednym z plików testowych projektu: wybierz któryś z nich albo żaden'],
    [
      'The step that downloads the result is step 3, but the scenario has 2 steps: pick one of them, or leave it to the last step',
      'Krok, który pobiera wynik, to krok 3, a scenariusz ma kroków: 2; wybierz jeden z nich albo zostaw to ostatniemu krokowi',
    ],
    ['This test file is the expected result of scenarios (1): take it out of each of them before deleting it', 'Ten plik testowy jest plikiem oczekiwanym scenariuszy (1): usuń go z każdego z nich, zanim go skasujesz'],
    ['The app downloaded no file in the run', 'Aplikacja nie pobrała w tym przebiegu żadnego pliku'],
    ['The run ended without a report, so there is no downloaded file to compare', 'Przebieg zakończył się bez raportu, więc nie ma pobranego pliku do porównania'],
    ['The expected file was deleted, so nothing was compared', 'Plik oczekiwany został usunięty, więc nic nie zostało porównane'],
    ['The downloaded file is larger than 100 MB, too large to compare', 'Pobrany plik ma ponad 100 MB, jest za duży, by go porównać'],
    ['file type: ZIP instead of PDF', 'typ pliku: ZIP zamiast PDF'],
    ['file type: another format instead of PDF', 'typ pliku: inny format zamiast PDF'],
    ['the content differs (21 bytes instead of 19)', 'zawartość się różni (bajtów: 21 zamiast 19)'],
    ['size 3x4 instead of 4x3', 'rozmiar 3x4 zamiast 4x3'],
    ['2 pixels differ (2.00%)', 'różniące się piksele: 2 (2.00%)'],
    ['missing from the ZIP: lines.csv', 'brak w pliku ZIP: lines.csv'],
    ['not expected in the ZIP: extra.txt', 'nieoczekiwany w pliku ZIP: extra.txt'],
    ['file inner.zip: file a/b.pdf: page 3: the text differs (expected “a”, got “b”)', 'plik inner.zip: plik a/b.pdf: strona 3: tekst się różni (oczekiwano „a”, jest „b”)'],
    ['…and 6 more', '…i jeszcze 6'],
    ['e2e may have masked secrets in the downloaded text file', 'e2e mógł zamaskować sekrety w pobranym pliku tekstowym'],
    ['the PDF is encrypted', 'PDF jest zaszyfrowany'],
    ['the PDF has more than 2000 pages', 'PDF ma ponad 2000 stron'],
    ['the image has more than 50 megapixels', 'obraz ma ponad 50 megapikseli'],
    ['the ZIP holds more than 2000 files', 'plik ZIP zawiera ponad 2000 plików'],
    ['ZIP files are nested more than 3 deep', 'pliki ZIP są zagnieżdżone głębiej niż na 3 poziomy'],
    ['the pages of the PDF files decode to more than 500 MB', 'strony plików PDF po zdekodowaniu zajmują ponad 500 MB'],
    ['the images and forms of the PDF files decode to more than 500 MB', 'obrazy i formularze plików PDF po zdekodowaniu zajmują ponad 500 MB'],
    ['the pages of the PDF files name more than a million images and forms', 'strony plików PDF wskazują ponad milion obrazów i formularzy'],
    ['the fonts the pages of the PDF files name have more than 20 million entries', 'czcionki wskazywane przez strony plików PDF mają ponad 20 milionów wpisów'],
    ['file invoice.pdf: page 2: the images or forms it draws differ', 'plik invoice.pdf: strona 2: rysowane na niej obrazy lub formularze się różnią'],
    ['The comparison of the files did not finish: the server stopped while it compared them', 'Porównanie plików nie dobiegło końca: serwer zatrzymał się w jego trakcie'],
    [
      "A scenario run's result is still being compared with this test file: try again in a moment",
      'Wynik przebiegu scenariusza jest jeszcze porównywany z tym plikiem testowym: spróbuj ponownie za chwilę',
    ],
  ];

  for (const [english, polishText] of cases) {
    assert.equal(pl.translate(english), polishText, english);
  }
});
