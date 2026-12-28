// Scenarios from an exploration (`modules/e2e/web/scenarios.ts`, `scenarios.tsx`), TEAM-30: what the
// report offers to make tests of, the request the dialog sends, how a scenarios job is told, and that
// it leaves "Create issues" on the report as it was.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { render } from '../../../../web/tests/render.ts';

Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { VERDICT_TEXT, choiceCount, claudeVerifyPayload, defaultChoice, scenarioRequest, scenarioSources, scenarioState, toggledStep } = await import('../../web/scenarios.ts');
const { ScenarioJobCard, claudeVerifiers } = await import('../../web/scenarios.tsx');
const { claudeVerifies } = await import('../../web/explore-dialog.tsx');
const { reportOf } = await import('../../web/exploration.ts');
const { ExplorationReportView } = await import('../../web/exploration-report.tsx');
const { polish } = await import('../../web/pl.ts');

const fixture = JSON.parse(readFileSync(new URL('../fixtures/report-explore-findings.json', import.meta.url), 'utf8')) as { run: { explore: unknown } };
type Report = NonNullable<ReturnType<typeof reportOf>>;
const report = reportOf(fixture.run.explore) as Report;
type Card = Parameters<typeof ScenarioJobCard>[0]['scenarios'];

test('the steps that worked and every finding can become tests; the dialog ticks the steps and the issues first', () => {
  const { steps, findings } = scenarioSources(report);

  assert.deepEqual(
    steps.map((step) => step.index),
    [1, 4],
  );
  assert.equal(findings.length, 6);

  const choice = defaultChoice(report);
  assert.deepEqual([...choice.steps], [1, 4]);
  // Warnings are cosmetic: offered, not ticked.
  assert.deepEqual([...choice.findings], ['finding-1', 'finding-3', 'finding-5', 'finding-6']);
  assert.equal(choiceCount(choice), 6);

  // A step without an instruction cannot be replayed.
  const blank = { ...report, steps: report.steps.map((step) => (step.index === 4 ? { ...step, instruction: '  ' } : step)) };
  assert.deepEqual(
    scenarioSources(blank).steps.map((step) => step.index),
    [1],
  );
});

test('the request sends the steps in order, the findings by key and the folder as typed, trimmed', () => {
  const choice = { steps: toggledStep(new Set([4]), 1), findings: new Set(['finding-3']) };

  assert.deepEqual(scenarioRequest(choice, '  modules/clients '), { steps: [1, 4], findings: ['finding-3'], folder: 'modules/clients' });
  assert.deepEqual([...toggledStep(new Set([1, 4]), 4)], [1]);
});

type Runner = Parameters<typeof claudeVerifies>[0] & object;

/** A runner of user 1's, its test work's engines as given. */
const runner = (id: string, fields: { engines?: string[]; userId?: number; interactive?: boolean; shared?: boolean } = {}): Runner =>
  ({
    id,
    name: `Runner ${id}`,
    userId: fields.userId ?? 1,
    interactive: fields.interactive ?? true,
    shared: fields.shared ?? false,
    online: true,
    lastSeenAt: '2026-12-15T10:00:00Z',
    version: '0.7.8',
    work: [
      {
        module: 'e2e',
        what: ['tests', 'explorations'],
        projects: null,
        pinnedOnly: true,
        online: true,
        lastSeenAt: '2026-12-15T10:00:00Z',
        active: [],
        engines: fields.engines ?? ['claude-login', 'scenarios-claude-login'],
        codexLimitedUntil: null,
      },
    ],
  }) as Runner;

test('tests are offered on the Claude subscription only by the person\'s own desktop app of 0.7.8, this computer first (TEAM-163)', () => {
  assert.equal(claudeVerifies(runner('laptop'), 1), true);
  // An app of 0.7.7 explores on the subscription, but cannot verify on it.
  assert.equal(claudeVerifies(runner('laptop', { engines: ['claude-login'] }), 1), false);
  assert.equal(claudeVerifies(runner('laptop', { userId: 2 }), 1), false);
  assert.equal(claudeVerifies(runner('laptop', { interactive: false }), 1), false);
  assert.equal(claudeVerifies(runner('laptop', { shared: true }), 1), false);
  assert.equal(claudeVerifies(null, 1), false);

  const all = [runner('desk'), runner('old', { engines: ['claude-login'] }), runner('here'), runner('theirs', { userId: 2 })];
  assert.deepEqual(
    claudeVerifiers(all, 1, 'here').map((found) => found.id),
    ['here', 'desk'],
  );
  assert.deepEqual(
    claudeVerifiers(all, 1, null).map((found) => found.id),
    ['desk', 'here'],
  );
});

test('tests on the Claude subscription post the app, where the model comes from and the model; nothing of it otherwise', () => {
  assert.deepEqual(claudeVerifyPayload(null, 'claude-opus-5-5', 'claude-sonnet-5-5'), {});
  assert.deepEqual(claudeVerifyPayload('laptop', '  ', 'claude-sonnet-5-5'), { onRunner: 'laptop', modelSource: 'claude-login', model: 'claude-sonnet-5-5' });
  assert.deepEqual(claudeVerifyPayload('laptop', ' claude-opus-5-5 ', 'claude-sonnet-5-5'), { onRunner: 'laptop', modelSource: 'claude-login', model: 'claude-opus-5-5' });

  const dialog = readFileSync(new URL('../../web/scenarios.tsx', import.meta.url), 'utf8');
  assert.match(dialog, /<ModelSourceFields codex=\{false\} claude source=/);
  assert.match(dialog, /\.\.\.claudeVerifyPayload\(onClaude \? verifier\.id : null, claudeModel, CLAUDE_MODELS\[0\]\)/);
});

test('why tests cannot be verified on the Claude subscription comes out in Polish', () => {
  const pl = serverTranslator(exact, patterns);

  for (const message of [
    "Tests verified on your Claude subscription go to your own desktop app: pick it under Where they are verified, or use the organization's key",
    "Your desktop app cannot verify tests on a Claude subscription: sign in to Claude Code with your Claude account on that computer and update the app to 0.7.8 or newer, or use the organization's key",
    'Tests made from an exploration are verified on the organization\'s key ("org") or on your own Claude subscription ("claude-login")',
  ]) {
    assert.notEqual(pl.translate(message), message, message);
  }
});

const job = (state: string, extra: Partial<Card> = {}): Card =>
  ({
    job: { id: 12, state, error: null, sourceRunId: 15 },
    folder: 'tests',
    tests: [
      { kind: 'regression', step: 1, finding: null, file: 'tests/exploration-15.e2e.ts', title: 'Cart quantities', verdict: 'verified', reason: null },
      { kind: 'repro', step: null, finding: 'finding-2', file: 'tests/exploration-15.bugbash.e2e.ts', title: 'Badge overlaps', verdict: 'rejected', reason: 'It passed, so it does not reproduce the finding' },
    ],
    pullRequestState: null,
    pullRequestUrl: null,
    pullRequestNumber: null,
    pullRequestError: null,
    pullRequestRetry: false,
    pullRequestBranch: null,
    ...extra,
  }) as unknown as Card;

test('a scenarios job says it verifies, then how many verified and the pull request, or why there is none', () => {
  assert.deepEqual(scenarioState(job('queued')), ['Verifying {count} tests on a runner', { count: 2 }]);
  assert.deepEqual(scenarioState(job('queued', { tests: job('queued').tests.slice(0, 1) })), ['Verifying 1 test on a runner', {}]);
  assert.deepEqual(scenarioState(job('succeeded', { pullRequestState: 'opened', pullRequestNumber: 41 })), [
    '{verified} of {total} verified · pull request #{number}',
    { verified: 1, total: 2, number: 41 },
  ]);
  assert.deepEqual(scenarioState(job('succeeded', { pullRequestState: 'none' })), ['None of {total} verified: no pull request', { total: 2 }]);
  assert.deepEqual(scenarioState(job('succeeded', { pullRequestState: 'failed' })), ['{verified} of {total} verified · no pull request', { verified: 1, total: 2 }]);
  assert.deepEqual(scenarioState(job('failed')), ['The verification failed', {}]);

  const card = render(h(ScenarioJobCard, { scenarios: job('succeeded', { pullRequestState: 'opened', pullRequestNumber: 41, pullRequestUrl: 'https://github.com/acme/shop/pull/41' }), projectKey: 'WEB' }));
  assert.match(card, /href="\/p\/WEB\/tests\/jobs\/12"/);
  assert.match(card, /1 of 2 verified · pull request #41/);
  assert.match(card, /href="https:\/\/github.com\/acme\/shop\/pull\/41"/);
  assert.match(card, /regression test[\s\S]*Cart quantities[\s\S]*verified/);
  assert.match(card, /repro test[\s\S]*Badge overlaps[\s\S]*left out[\s\S]*It passed, so it does not reproduce the finding/);

  const refused = render(h(ScenarioJobCard, { scenarios: job('succeeded', { pullRequestState: 'failed', pullRequestError: 'GitHub said no' }), projectKey: 'WEB' }));
  assert.match(refused, /GitHub said no/);
  assert.doesNotMatch(refused, /Open the pull request/);
});

test('a scenarios job says each thing once: "none verified" alone, and on its own page neither its error nor a link to it', () => {
  const none = render(h(ScenarioJobCard, { scenarios: job('succeeded', { pullRequestState: 'none', pullRequestError: 'No test was verified, so no pull request was opened' }), projectKey: 'WEB' }));
  assert.match(none, /None of 2 verified: no pull request/);
  assert.doesNotMatch(none, /No test was verified/);

  const failed = job('failed', { job: { id: 12, state: 'failed', error: 'The suite broke', sourceRunId: 15 } } as unknown as Partial<Card>);
  const onReport = render(h(ScenarioJobCard, { scenarios: failed, projectKey: 'WEB' }));
  assert.match(onReport, /The suite broke/);
  assert.match(onReport, /href="\/p\/WEB\/tests\/jobs\/12"/);

  const onJobPage = render(h(ScenarioJobCard, { scenarios: failed, projectKey: 'WEB', onJobPage: true }));
  assert.doesNotMatch(onJobPage, /The suite broke/);
  assert.doesNotMatch(onJobPage, /href="\/p\/WEB\/tests\/jobs\/12"/);
  assert.match(onJobPage, /The verification failed/);
});

test('a pull request that failed can be opened again beside why, by those who edit the project, unless it may exist already', () => {
  const failed = (retry: boolean) => job('succeeded', { pullRequestState: 'failed', pullRequestError: 'GitHub answered 403 to POST /repos/acme/shop/pulls: nope', pullRequestRetry: retry });

  const editor = render(h(ScenarioJobCard, { scenarios: failed(true), projectKey: 'WEB', canEdit: true }));
  assert.match(editor, /GitHub answered 403[^<]*<button[^>]*>[\s\S]*Open the pull request again/);
  assert.doesNotMatch(render(h(ScenarioJobCard, { scenarios: failed(true), projectKey: 'WEB' })), /Open the pull request again/, 'a viewer sees why, not the button');
  assert.doesNotMatch(render(h(ScenarioJobCard, { scenarios: failed(false), projectKey: 'WEB', canEdit: true })), /Open the pull request again/, 'not when it may have been opened');
  assert.match(render(h(ScenarioJobCard, { scenarios: failed(true), projectKey: 'WEB', canEdit: true, onJobPage: true })), /Open the pull request again/);
  assert.equal(polish['Open the pull request again'], 'Ponów pull request');
});

test('why a runner\'s job or a test failed comes out in Polish', () => {
  const pl = serverTranslator(exact, patterns);

  assert.equal(pl.translate('The checkout failed: fatal: reference is not a tree: 0123abc'), 'Pobranie kodu (checkout) nie powiodło się: fatal: reference is not a tree: 0123abc');
  assert.equal(pl.translate("Stopped after 30 minutes, the project's limit for a job."), 'Zatrzymano po 30 min: tyle wynosi limit projektu na jedno zadanie.');
  assert.equal(
    pl.translate('The verification left no report at e2e/.e2e/report.json (e2e run ended with exit code 1). Its output is in the log.'),
    'Weryfikacja nie zostawiła raportu w e2e/.e2e/report.json (e2e run zakończyło się: kod wyjścia 1). Jego wynik jest w logu.',
  );
  assert.equal(
    pl.translate('The verification left no report at e2e/.e2e/report.json (e2e run ended with a signal): Error: no config'),
    'Weryfikacja nie zostawiła raportu w e2e/.e2e/report.json (e2e run zakończyło się: przerwane sygnałem): Error: no config',
  );
  // e2e's own line, and the agent's reason, are shown as they came: never put through the dictionary.
  assert.equal(
    pl.translate('The verification left no report at e2e/.e2e/report.json (e2e run ended with exit code 1): error: e2e.config.ts not found'),
    'Weryfikacja nie zostawiła raportu w e2e/.e2e/report.json (e2e run zakończyło się: kod wyjścia 1): error: e2e.config.ts not found',
  );
  assert.equal(pl.translate('It did not pass, and no reason was given'), 'Nie przeszedł, a powodu nie podano');
  assert.equal(pl.translate('It did not pass: ACTION_FAILED: the turns ran out'), 'Nie przeszedł: ACTION_FAILED: the turns ran out');
  assert.equal(pl.translate('It did not pass: ASSERTION_FAILED: The cart is empty'), 'Nie przeszedł: ASSERTION_FAILED: The cart is empty');
  assert.equal(pl.translate('It did not pass: TIMEOUT: Project not found'), 'Nie przeszedł: TIMEOUT: Project not found');
  assert.equal(
    pl.translate('It failed, but not by an assertion, so not on the finding: ACTION_FAILED: Save button not found'),
    'Nie przeszedł, ale nie na asercji, więc nie na znalezisku: ACTION_FAILED: Save button not found',
  );
  assert.equal(
    pl.translate('It failed, but not by an assertion, so not on the finding, and no reason was given'),
    'Nie przeszedł, ale nie na asercji, więc nie na znalezisku, a powodu nie podano',
  );
  assert.equal(
    pl.translate('e2e list ended with exit code 2, so the tests could not be found in the suite.'),
    'e2e list zakończyło się (kod wyjścia 2), więc nie udało się znaleźć testów w zestawie.',
  );
  assert.equal(
    pl.translate('e2e list ended with a signal, so the tests could not be found in the suite.'),
    'e2e list zakończyło się (przerwane sygnałem), więc nie udało się znaleźć testów w zestawie.',
  );
  assert.equal(pl.translate('Only a pull request that failed to open can be opened again'), 'Ponownie można otworzyć tylko pull request, którego nie udało się otworzyć');
  assert.match(
    pl.translate('The pull request may have been opened already: look for its branch in the repository, and make the scenarios again if it is not there'),
    /^Pull request mógł już zostać otwarty/,
  );
});

test('the report keeps "Create issues" as it was and adds the scenarios beside the findings', () => {
  type Props = Parameters<typeof ExplorationReportView>[0];
  const run = { id: 15, durationMs: 240000, costUsd: null, explored: true } as unknown as Props['run'];
  const page = render(
    h(ExplorationReportView, { report, run, results: [], project: { id: 1, key: 'WEB', name: 'Web', role: 'member' } as unknown as Props['project'], data: { canEdit: true, bugTypeId: 3 } as Props['data'], act: () => undefined }),
  );

  assert.match(page, /Create issues for all \(6\)/);
  // The steps that passed have boxes of their own, for the step library (TEAM-84, `library.test.ts`).
  const boxes = page.match(/<input type="checkbox"[^>]*>/g) ?? [];
  assert.equal(boxes.filter((box) => !box.includes('for the library')).length, 6, 'the findings keep their ticks for issues, and no other');
  assert.ok(page.indexOf('Findings') < page.indexOf('Scenarios'));
});

test('a run of the suite that carries an exploration record shows no scenarios: they are made from explorations alone', () => {
  type Props = Parameters<typeof ExplorationReportView>[0];
  const run = { id: 16, durationMs: 240000, costUsd: null, explored: false } as unknown as Props['run'];
  const page = render(
    h(ExplorationReportView, { report, run, results: [], project: { id: 1, key: 'WEB', name: 'Web', role: 'member' } as unknown as Props['project'], data: { canEdit: true, bugTypeId: 3 } as Props['data'], act: () => undefined }),
  );

  assert.match(page, /Findings/);
  assert.doesNotMatch(page, /aria-label="Scenarios"/);
});

test('every phrase of scenarios has its Polish', () => {
  const phrases = (file: string) =>
    [...readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8').matchAll(/\bt\('((?:[^'\\]|\\.)*)'/g)].map((match) => match[1].replace(/\\'/g, "'"));
  const states = ['queued', 'cancelled', 'failed', 'succeeded'].flatMap((state) =>
    [null, 'opened', 'opening', 'none', 'failed'].map((pullRequestState) => scenarioState(job(state, { pullRequestState } as Partial<Card>))[0]),
  );
  const ours = [...phrases('scenarios.tsx'), ...Object.values(VERDICT_TEXT), ...states, 'Scenarios #{id}', 'Verifying the tests', 'Sending the report', 'scenarios'];
  // What the core or the report already translate.
  const elsewhere = ['Cancel', 'Step {index}', 'Finding of an exploration'];

  assert.deepEqual(
    [...new Set(ours)].filter((phrase) => !elsewhere.includes(phrase) && !(phrase in polish)),
    [],
  );
});

test('every class of scenarios has its style: lists, rows and code are laid out, not left to the browser', () => {
  const source = readFileSync(new URL('../../web/scenarios.tsx', import.meta.url), 'utf8');
  const styles = readFileSync(new URL('../../web/styles.css', import.meta.url), 'utf8');
  const used = [...new Set([...source.matchAll(/\be2e-scenario-[a-z-]+/g)].map((match) => match[0]))];

  assert.ok(used.length > 5);
  assert.deepEqual(
    used.filter((name) => !new RegExp(`\\.${name}\\b`).test(styles)),
    [],
  );
});
