// The step library of a project (`modules/e2e/web/library.ts`, `library.tsx`), TEAM-84: which steps of
// an exploration can be saved, what the save dialog proposes for each and sends, how `{{NAME}}` is
// shown, the report's own selection for the library, and the Polish of it all.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { render } from '../../../../web/tests/render.ts';

// `setLanguage` stores the choice and reloads the page: here it only switches the language.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined, location: { reload: () => undefined } });

const { createElement: h } = await import('react');
const {
  NOTICE_TEXT,
  alikeInSave,
  changedMeanwhile,
  choiceOf,
  choicesOf,
  decided,
  defaultDecision,
  isComplete,
  isWarning,
  librarySources,
  matchesSearch,
  noticeText,
  passwordAccounts,
  retargeted,
  secretNamesIn,
  secretSegments,
  stepBody,
  stepsToSave,
  targetsOf,
  unknownSecrets,
} = await import('../../web/library.ts');
const { ChoiceCard, SecretText, SecretWarnings, StepRow } = await import('../../web/library.tsx');
const { reportOf } = await import('../../web/exploration.ts');
const { ExplorationReportView } = await import('../../web/exploration-report.tsx');
const { polish } = await import('../../web/pl.ts');
const { countOf, setLanguage, t, addTranslations } = await import('../../../../web/src/i18n/index.ts');

const fixture = JSON.parse(readFileSync(new URL('../fixtures/report-explore-findings.json', import.meta.url), 'utf8')) as { run: { explore: unknown } };
type Report = NonNullable<ReturnType<typeof reportOf>>;
const report = reportOf(fixture.run.explore) as Report;
const step = (index: number) => report.steps.find((one) => one.index === index)!;

const cart = { stepId: 7, version: 3, title: 'Cart quantities', instruction: 'Change the quantities and check the total', score: 0.8 };
const other = { stepId: 8, version: 1, title: 'Cart', instruction: 'Open the cart', score: 0.6 };
const login = { stepId: 1, version: 1, title: 'Zaloguj jako {konto}', instruction: 'Sign in with the given user name and password', score: 0.2 };

test('the steps that passed with an instruction can be saved; the ticked ones are taken, else all of them', () => {
  assert.deepEqual(
    librarySources(report).map((one) => one.index),
    [1, 4],
  );
  assert.deepEqual(
    stepsToSave(report, new Set([4])).map((one) => one.index),
    [4],
  );
  // A tick on a step that cannot be saved (2 failed) is no choice.
  assert.deepEqual(
    stepsToSave(report, new Set([2])).map((one) => one.index),
    [1, 4],
  );

  const blank = { ...report, steps: report.steps.map((one) => (one.index === 4 ? { ...one, instruction: ' ' } : one)) };
  assert.deepEqual(
    librarySources(blank).map((one) => one.index),
    [1],
  );
});

test('the dialog proposes the most alike step, the login step for a password, and a new step when nothing is alike', () => {
  assert.deepEqual(defaultDecision(step(1), { matches: [], signIn: null, alikeInRequest: [] }), { decision: 'new', targetStepId: null, title: 'Cart quantities', instruction: 'Change the quantities in the cart and watch the total' });
  assert.equal(defaultDecision(step(1), undefined).decision, 'new');
  assert.deepEqual(defaultDecision(step(1), { matches: [cart, other], signIn: null, alikeInRequest: [] }), {
    decision: 'existing',
    targetStepId: 7,
    title: 'Cart quantities',
    instruction: 'Change the quantities in the cart and watch the total',
  });

  // Words of a login only offer the login step; typing an account's password picks it.
  const words = { ...step(4), title: 'Sign in', instruction: 'Sign in as the owner' };
  assert.equal(defaultDecision(words, { matches: [], signIn: login, alikeInRequest: [] }).decision, 'new');
  const password = { ...step(4), title: 'Sign in', instruction: 'Type <secret:owner.password> and submit' };
  assert.deepEqual(defaultDecision(password, { matches: [cart], signIn: login, alikeInRequest: [] }).targetStepId, 1);
  assert.deepEqual(passwordAccounts('<secret:owner.password> <secret:owner.password> <secret:API_KEY> <secret:admin.password>'), ['owner', 'admin']);

  // The login step is offered after the alike ones, once.
  assert.deepEqual(
    targetsOf({ matches: [cart], signIn: login, alikeInRequest: [] }).map((one) => one.stepId),
    [7, 1],
  );
  assert.deepEqual(
    targetsOf({ matches: [login], signIn: login, alikeInRequest: [] }).map((one) => one.stepId),
    [1],
  );
  assert.deepEqual(targetsOf(undefined), []);
});

test('merging starts from the text and version of the step merged into; saving as new goes back to the step’s own', () => {
  const targets = [cart, other];
  const start = defaultDecision(step(1), { matches: targets, signIn: null, alikeInRequest: [] });

  const merge = decided(step(1), start, 'merge', targets);
  assert.deepEqual(merge, { decision: 'merge', targetStepId: 7, title: cart.title, instruction: cart.instruction, targetVersion: 3 });
  assert.deepEqual(retargeted(step(1), merge, 8, targets), { decision: 'merge', targetStepId: 8, title: 'Cart', instruction: 'Open the cart', targetVersion: 1 });
  // Using another step keeps the step's own text: nothing of it is sent.
  assert.deepEqual(retargeted(step(1), start, 8, targets), { ...start, targetStepId: 8 });

  const fresh = decided(step(1), merge, 'new', targets);
  assert.deepEqual(fresh, { decision: 'new', targetStepId: null, title: 'Cart quantities', instruction: 'Change the quantities in the cart and watch the total' });
  // Back to using one: the first offered, as nothing was picked.
  assert.equal(decided(step(1), fresh, 'existing', targets).targetStepId, 7);
});

test('a decision is sent once it is complete, with the merged text and the version it was written over only for a merge', () => {
  const merge = { decision: 'merge' as const, targetStepId: 7, title: 'Cart', instruction: 'Open the cart and check' };

  assert.equal(isComplete({ decision: 'new', targetStepId: null, title: '', instruction: '' }), true);
  assert.equal(isComplete({ decision: 'existing', targetStepId: null, title: 'x', instruction: 'y' }), false);
  assert.equal(isComplete(merge), true);
  assert.equal(isComplete({ ...merge, instruction: '  ' }), false);

  assert.deepEqual(choiceOf(step(1), { decision: 'new', targetStepId: null, title: 'x', instruction: 'y' }), { stepIndex: 1, decision: 'new' });
  assert.deepEqual(choiceOf(step(1), { decision: 'existing', targetStepId: 7, title: 'x', instruction: 'y' }), { stepIndex: 1, decision: 'existing', targetStepId: 7 });
  assert.deepEqual(choiceOf(step(4), merge), { stepIndex: 4, decision: 'merge', targetStepId: 7, title: 'Cart', instruction: 'Open the cart and check' });
  assert.deepEqual(choiceOf(step(4), { ...merge, targetVersion: 3 }), { stepIndex: 4, decision: 'merge', targetStepId: 7, title: 'Cart', instruction: 'Open the cart and check', targetVersion: 3 });
});

test('a step alike another of the same save is told by its number and can be left out, but not every step', () => {
  const steps = [step(1), step(4)];
  const similar = { matches: [], signIn: null, alikeInRequest: [{ index: 0, score: 0.689 }, { index: 5, score: 0.9 }] };
  const lonely = { matches: [], signIn: null, alikeInRequest: [] };

  // By the step's number in the exploration; an index the request did not have is no step.
  assert.deepEqual(alikeInSave([lonely, similar], 1, steps), [{ index: 1, score: 0.689 }]);
  assert.deepEqual(alikeInSave([], 1, steps), []);
  // The server lists only the steps before one; the earlier of the two is told of the later one
  // too, so either can be left out.
  assert.deepEqual(alikeInSave([lonely, similar], 0, steps), [{ index: 4, score: 0.689 }]);
  const three = [step(2), step(3), step(5)];
  const before = (...alike: { index: number; score: number }[]) => ({ matches: [], signIn: null, alikeInRequest: alike });
  assert.deepEqual(alikeInSave([before(), before(), before({ index: 0, score: 0.7 })], 0, three), [{ index: 5, score: 0.7 }]);
  assert.deepEqual(alikeInSave([before(), before({ index: 0, score: 0.6 }), before({ index: 0, score: 0.8 })], 0, three), [
    { index: 5, score: 0.8 },
    { index: 3, score: 0.6 },
  ]);
  assert.deepEqual(alikeInSave([before(), before(), before({ index: 0, score: 0.7 })], 1, three), [], 'a step no other lists is alike none');

  const left = decided(step(4), { decision: 'existing', targetStepId: 7, title: 'x', instruction: 'y' }, 'skip', [cart]);
  assert.deepEqual(left, { decision: 'skip', targetStepId: null, title: 'Checkout', instruction: 'Walk the checkout to the payment page' });
  assert.equal(isComplete(left), true);
  assert.equal(choiceOf(step(4), left), null);

  const decisions = { 1: { decision: 'new' as const, targetStepId: null, title: '', instruction: '' }, 4: left };
  assert.deepEqual(choicesOf(steps, decisions), [{ stepIndex: 1, decision: 'new' }]);
  assert.deepEqual(choicesOf(steps, { ...decisions, 1: { ...left } }), [], 'the dialog saves nothing then, and its button is off');

  // The card says which step it is like, offers leaving it out, and warns of a secret in a merged text.
  const card = (alike: { index: number; score: number }[], decision: Parameters<typeof ChoiceCard>[0]['decision']) =>
    render(h(ChoiceCard, { step: step(4), similar: { matches: [cart], signIn: null, alikeInRequest: [] }, alike, known: ['SHOP_PASSWORD'], decision, onChange: () => undefined }));
  const flagged = card([{ index: 1, score: 0.689 }], { decision: 'new', targetStepId: null, title: 'Checkout', instruction: 'Walk' });
  assert.match(flagged, /Like step 1 of this save \(69% alike\)/);
  assert.match(flagged, /Leave it out/);
  const alone = card([], { decision: 'merge', targetStepId: 7, title: 'Pay with {{MISSING}}', instruction: 'Type {{SHOP_PASSWORD}}' });
  assert.doesNotMatch(alone, /Leave it out|of this save/);
  assert.match(alone, /<span class="e2e-secret-chip e2e-secret-chip-unknown"[^>]*>MISSING<\/span>/);
  assert.match(alone, /MISSING: a scenario with it will not run/);
});

test('the step editor sends the version it opened at, and tells when another was saved meanwhile', () => {
  assert.deepEqual(stepBody('Pay', 'Walk the checkout', 3), { title: 'Pay', instruction: 'Walk the checkout', version: 3 });
  // A new step has no version to be written over.
  assert.deepEqual(stepBody('Pay', 'Walk the checkout', null), { title: 'Pay', instruction: 'Walk the checkout' });

  assert.equal(changedMeanwhile({ version: 3 }, 3), false);
  assert.equal(changedMeanwhile({ version: 4 }, 3), true);
  assert.equal(changedMeanwhile(null, null), false);
});

test('a step’s secrets are cut out of its text as chips, and the unknown ones are told', () => {
  assert.deepEqual(secretSegments('Type {{SHOP_PASSWORD}} then {{ x }} and {{9X}}{{PIN}}'), [{ text: 'Type ' }, { secret: 'SHOP_PASSWORD' }, { text: ' then {{ x }} and {{9X}}' }, { secret: 'PIN' }]);
  assert.deepEqual(secretSegments('No secret'), [{ text: 'No secret' }]);
  assert.deepEqual(secretNamesIn('{{A}} {{B}} {{A}}'), ['A', 'B']);
  // As the server reads them (`library::secret_refs`).
  assert.deepEqual(secretNamesIn('{{{C}}} and {{{{D}}'), ['C', 'D']);
  assert.deepEqual(unknownSecrets('{{A}} and {{MISSING}}', ['A']), ['MISSING']);

  const chips = render(h(SecretText, { text: 'Pay with {{SHOP_PASSWORD}} or {{GONE}}', known: ['SHOP_PASSWORD'] }));
  assert.match(chips, /<span class="e2e-secret-chip"[^>]*>SHOP_PASSWORD<\/span>/);
  assert.match(chips, /<span class="e2e-secret-chip e2e-secret-chip-unknown"[^>]*>GONE<\/span>/);
  assert.doesNotMatch(chips, /\{\{/);
});

test('the editor shows as a chip a secret named in the title alone, as well as the one it warns of', () => {
  const warnings = render(h(SecretWarnings, { title: 'Pay with {{MISSING}}', instruction: 'Walk the checkout', known: ['SHOP_PASSWORD'] }));
  assert.match(warnings, /<span class="e2e-secret-chip e2e-secret-chip-unknown"[^>]*>MISSING<\/span>/);
  assert.match(warnings, /MISSING: a scenario with it will not run/);
  assert.doesNotMatch(warnings, /Walk the checkout/);

  const both = render(h(SecretWarnings, { title: 'Pay with {{SHOP_PASSWORD}}', instruction: 'Type {{PIN}}', known: ['SHOP_PASSWORD'] }));
  assert.match(both, />SHOP_PASSWORD<\/span>[\s\S]*>PIN<\/span>/);
  assert.equal(render(h(SecretWarnings, { title: 'Pay', instruction: 'Walk the checkout', known: [] })), '');
});

test('a step says how many scenarios use it, in the singular for one (TEAM-196)', () => {
  const row = (usedIn: number) =>
    render(
      h(StepRow, {
        step: { id: 7, kind: 'act', title: 'Pay', instruction: 'Pay', version: 3, sourceRunId: null, sourceStepIndex: null, createdAt: '2026-12-09T10:00:00Z', updatedAt: '2026-12-09T10:00:00Z', updatedBy: null, usedIn, staleAt: null, staleRunId: null },
        projectKey: 'WEB',
        known: [],
        canEdit: false,
        onEdit: () => undefined,
        onHistory: () => undefined,
        onDelete: () => undefined,
      }),
    );

  assert.doesNotMatch(row(0), /used in/);
  assert.match(row(1), / · used in 1 scenario · /);
  assert.match(row(2), / · used in 2 scenarios · /);

  addTranslations(polish);
  setLanguage('pl');
  try {
    assert.match(row(1), / · używany w\u00a01 scenariuszu · /);
    assert.match(row(2), / · używany w\u00a0scenariuszach: 2 · /);
    const saved = (count: number) => t('Save {steps}', { steps: countOf(count, 'step', 'steps') });
    assert.deepEqual([1, 2, 5].map(saved), ['Zapisz 1 krok', 'Zapisz 2 kroki', 'Zapisz 5 kroków']);
  } finally {
    setLanguage('en');
  }
});

test('the search finds steps by all its words, whatever their case and diacritics', () => {
  const found = { title: 'Zażółć pole', instruction: 'Zaznacz pole wyboru w koszyku' };

  assert.equal(matchesSearch(found, 'ZAZOLC koszyk'), true);
  assert.equal(matchesSearch(found, 'łódź'), false);
  assert.equal(matchesSearch(found, '  '), true);
});

test('only those who edit an exploration tick its steps for the library, apart from the findings and the scenarios', () => {
  type Props = Parameters<typeof ExplorationReportView>[0];
  const props = (canEdit: boolean, explored = true): Props => ({
    report,
    run: { id: 15, durationMs: 240000, costUsd: null, explored } as unknown as Props['run'],
    results: [],
    project: { id: 1, key: 'WEB', name: 'Web', role: 'member' } as unknown as Props['project'],
    data: { canEdit, bugTypeId: 3 } as Props['data'],
    act: () => undefined,
  });

  const editor = render(h(ExplorationReportView, props(true)));
  assert.match(editor, /Save steps to the library \(2\)/);
  assert.equal((editor.match(/aria-label="Choose “[^"]*” for the library"/g) ?? []).length, 2, 'the two steps that passed');
  assert.match(editor, /aria-label="Choose “Cart quantities” for the library"/);
  assert.doesNotMatch(editor, /aria-label="Choose “Discount code” for the library"/);
  // The findings keep their own boxes.
  assert.match(editor, /Create issues for all \(6\)/);

  const viewer = render(h(ExplorationReportView, props(false)));
  assert.doesNotMatch(viewer, /Save steps to the library|for the library/);
  // A run of the suite with an exploration's record saves nothing.
  assert.doesNotMatch(render(h(ExplorationReportView, props(true, false))), /Save steps to the library/);
});

test('every notice names a secret or an account, never a value, and reads in Polish', () => {
  const notice = { kind: 'secret_value' as const, name: 'SHOP_PASSWORD', stepIndex: 4 };

  assert.deepEqual(noticeText(notice), ['The value of the secret {name} was replaced with {{{name}}}', { name: 'SHOP_PASSWORD' }]);
  assert.equal(isWarning(notice), false);
  assert.equal(isWarning({ ...notice, kind: 'unknown_secret' }), true);
  assert.equal(isWarning({ ...notice, kind: 'sign_in' }), true);

  addTranslations(polish);
  setLanguage('pl');
  try {
    for (const phrase of Object.values(NOTICE_TEXT)) {
      assert.ok(polish[phrase], `no Polish for “${phrase}”`);
    }

    assert.equal(t(...noticeText(notice)), 'Wartość sekretu SHOP_PASSWORD zastąpiono {{SHOP_PASSWORD}}');
    assert.equal(t('Save steps to the library'), 'Zapisz kroki do biblioteki');
    assert.equal(t('Library'), 'Biblioteka');
    assert.equal(t('Use the existing step'), 'Użyj istniejącego');
    assert.equal(t('Merge'), 'Scal');
    assert.equal(t('Save as new'), 'Zapisz jako nowy');
    assert.equal(t('A secret typed into a plain text field shows in screenshots and the recording.'), 'Sekret wpisany w\u00a0zwykłe pole tekstowe widać na zrzutach ekranu i\u00a0nagraniu.');
  } finally {
    setLanguage('en');
  }

  // What the server says of the library reads in Polish too.
  const pl = serverTranslator(exact, patterns);
  assert.equal(pl.translate('The login step cannot be deleted; its text can be changed'), 'Kroku logowania nie można usunąć; można zmienić jego tekst');
  assert.equal(pl.translate('The library of a project holds at most 1000 steps'), 'Biblioteka projektu mieści najwyżej 1000 kroków');
  assert.equal(pl.translate('Step 3 is chosen twice'), 'Krok 3 wybrano dwa razy');
});

test('every phrase and every class of the library has its Polish and its style', () => {
  const read = (file: string) => readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8');
  const phrases = (file: string) => [...read(file).matchAll(/\bt\('((?:[^'\\]|\\.)*)'/g)].map((match) => match[1].replace(/\\'/g, "'"));
  const ours = [...phrases('library.tsx'), ...Object.values(NOTICE_TEXT), 'Use the existing step', 'Merge', 'Save as new', 'Leave it out', 'Choose “{title}” for the library', 'Save steps to the library ({count})', 'Library'];
  // What the core or the report already translate.
  const elsewhere = ['Cancel', 'Save', 'Edit', 'Delete', 'History', 'Step {index}'];

  assert.deepEqual(
    [...new Set(ours)].filter((phrase) => !elsewhere.includes(phrase) && !(phrase in polish)),
    [],
  );

  const styles = read('styles.css');
  const used = [...new Set([...`${read('library.tsx')}${read('exploration-report.tsx')}`.matchAll(/\be2e-(?:library|secret)-[a-z-]+|\be2e-explore-step-line\b/g)].map((match) => match[0]))];
  assert.ok(used.length > 10);
  // Not classes: the ids of the forms and the names of the radio groups.
  assert.deepEqual(
    used.filter((name) => !name.endsWith('-form') && !name.endsWith('-') && !new RegExp(`\\.${name}\\b`).test(styles)),
    [],
  );
});
