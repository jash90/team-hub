// “Explore the app” (`modules/e2e/web/explore-dialog.tsx`), TEAM-25, and the report of an
// exploration on its run's page with the list of past ones (`modules/e2e/web/exploration.ts`,
// `exploration-report.tsx`), TEAM-28.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { render } from '../../../../web/tests/render.ts';

// The shared controls listen to the browser when they load: give the bare window of `render.ts`
// what they reach for. React is imported only now, once `render.ts` takes its packages from `web/`.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const {
  BudgetFields,
  budgetProblem,
  CLAUDE_MODELS,
  claudeLoginPayload,
  claudeModelProblem,
  claudeSubscribed,
  CODEX_MODELS,
  codexLoginPayload,
  codexModelProblem,
  codexSignedIn,
  ExploreButton,
  exploreBlocker,
  explorePayload,
  explorers,
  goalProblem,
  GOAL_MAX,
  MINUTES_RANGE,
  ModelSourceFields,
  modelWarning,
  organizationModel,
  STEPS_RANGE,
  WithoutBriefField,
} = await import('../../web/explore-dialog.tsx');
const {
  ENDED_TEXT,
  KIND_TEXT,
  SEVERITY_TEXT,
  STEP_STATUS_TEXT,
  canFileBug,
  evidenceOf,
  explorationOf,
  explorationsOnly,
  findingTypes,
  findingsToFile,
  issueOf,
  modelFact,
  orderFindings,
  reportOf,
  sessionStepOf,
  stepsRun,
  timeLimitFact,
  toggled,
  unfiled,
} = await import('../../web/exploration.ts');
const { bugDescription, failureOfResult, failureOfTest, fileBug, filedText, findingDescription, findingDraft, issueLinks, keepsDialog, onInstance } = await import(
  '../../web/actions.tsx'
);
const { offsetIn, recordingFor } = await import('../../web/player.tsx');
const { BriefNote, ExplorationReportView, ExplorationRow, StepRow, firstPageKey, olderPages, recordingNote } = await import('../../web/exploration-report.tsx');
const { polish } = await import('../../web/pl.ts');

type Settings = Parameters<typeof exploreBlocker>[0];
type Project = Parameters<typeof ExploreButton>[0]['project'];
type Runner = Parameters<typeof explorers>[0][number];

const settings: Settings = {
  repo: 'acme/shop',
  projectRepo: null,
  ref: 'main',
  directory: '',
  installCommand: '',
  runArgs: '',
  video: 'on',
  trace: 'on',
  env: {},
  secretNames: [],
  timeoutMinutes: 30,
  appUrl: 'https://staging.example.com',
  accounts: [],
  formerAccountSecrets: [],
  mayNeedOwnSuite: false,
};
const project = (role: string) => ({ id: 1, key: 'WEB', name: 'Web', role }) as unknown as Project;

test('an exploration needs an app to explore, and no repository: without one it runs in team-hub’s own suite (TEAM-24)', () => {
  assert.equal(exploreBlocker(settings), null);
  assert.equal(exploreBlocker({ ...settings, repo: null, projectRepo: 'acme/web' }), null);
  assert.equal(exploreBlocker({ ...settings, repo: null }), null);
  assert.equal(exploreBlocker({ ...settings, appUrl: null }), 'No app to explore is set for this project.');
});

test('a goal is some text, not longer than e2e takes, that e2e cannot take for an option', () => {
  assert.equal(goalProblem('Explore the checkout like a first-time buyer'), null);
  assert.equal(goalProblem(' \n '), 'Say what the exploration is to find out.');
  assert.equal(goalProblem('x'.repeat(GOAL_MAX)), null);
  assert.equal(goalProblem('x'.repeat(GOAL_MAX + 1)), 'At most 2000 characters.');
  assert.equal(goalProblem(' --max-steps 100'), 'The goal cannot start with -.');
});

type AgentSettings = NonNullable<Parameters<typeof modelWarning>[0]>;

/** Settings → AI agents as everyone in the organization reads them: Anthropic chosen, with a key. */
const agents: AgentSettings = {
  keyConfigured: true,
  keyHint: null,
  apiUrl: 'https://api.anthropic.com',
  defaultModel: 'claude-sonnet-5-5',
  models: [
    { id: 'claude-sonnet-5-5', name: 'Claude Sonnet 5.5', inputPrice: 2, outputPrice: 10 },
    { id: 'claude-haiku-5-5', name: 'Claude Haiku 5.5', inputPrice: 0.1, outputPrice: 0.5 },
  ],
  provider: 'anthropic',
  providers: [
    { id: 'anthropic', name: 'Anthropic', keyConfigured: true, keyHint: null, apiUrl: 'https://api.anthropic.com', defaultModel: 'claude-sonnet-5-5', models: [] },
    { id: 'openai', name: 'OpenAI', keyConfigured: false, keyHint: null, apiUrl: 'https://api.openai.com/v1', defaultModel: 'gpt-6.2-sol', models: [] },
  ],
  serverKinds: [],
  monthlyCapUsd: null,
  spentThisMonthUsd: 0,
  serverStatus: 'ready',
  exploreKeyToRunners: true,
};

test('an exploration takes the organization’s model when an owner set a key, and warns when there is none or its budget is spent', () => {
  // The provider by its name, its models, and its default.
  assert.deepEqual(organizationModel(agents), { provider: 'Anthropic', models: agents.models, defaultModel: 'claude-sonnet-5-5' });
  assert.equal(modelWarning(agents), null);

  // No key, or AI agents switched off: no model to pick, and a warning that the suite needs its own.
  for (const none of [{ ...agents, keyConfigured: false, serverStatus: 'no_key' }, null]) {
    assert.equal(organizationModel(none), null);
    assert.equal(
      modelWarning(none),
      'The organization has no model key: an owner sets it in Settings → AI agents. Unless your suite sets its own model, the exploration stops before its first step.',
    );
  }

  assert.match(modelWarning({ ...agents, serverStatus: 'cap_reached' }) ?? '', /spent this month’s budget for the model/);

  // A key an owner has not let runners have: no model to pick, and a warning that says so.
  const kept = { ...agents, exploreKeyToRunners: false };
  assert.equal(organizationModel(kept), null);
  assert.match(modelWarning(kept) ?? '', /not handed to runners: an owner allows it in Settings → AI agents/);
});

test('an exploration takes the provider and model an owner gave explorations, and falls back when its key is gone (TEAM-12)', () => {
  const luna = { id: 'gpt-6-luna', name: 'GPT-6 Luna', inputPrice: 0.1, outputPrice: 0.5 };
  const providers = agents.providers.map((provider) => (provider.id === 'openai' ? { ...provider, keyConfigured: true, models: [luna] } : provider));
  const entry = { activity: 'explore' as const, provider: 'openai' as const, model: 'gpt-6-luna', effectiveProvider: 'openai' as const, effectiveModel: 'gpt-6-luna', fallsBack: false, ready: true };
  const assigned = { ...agents, providers, activityModels: [entry] };

  assert.deepEqual(organizationModel(assigned), { provider: 'OpenAI', models: [luna], defaultModel: 'gpt-6-luna' });
  assert.equal(modelWarning(assigned), null);
  // The default with no key does not stop explorations that have a provider with one.
  assert.deepEqual(organizationModel({ ...assigned, keyConfigured: false, serverStatus: 'no_key' })?.provider, 'OpenAI');
  // The cap holds for them all the same.
  assert.match(modelWarning({ ...assigned, activityModels: [{ ...entry, ready: false }] }) ?? '', /spent this month’s budget for the model/);

  // Its key removed: the server says it falls back to the organization's default, and so does the dialog.
  const fallback = { ...agents, activityModels: [{ ...entry, effectiveProvider: 'anthropic' as const, effectiveModel: 'claude-sonnet-5-5', fallsBack: true }] };
  assert.deepEqual(organizationModel(fallback), { provider: 'Anthropic', models: agents.models, defaultModel: 'claude-sonnet-5-5' });
});

test('the model explorations were given is offered though OpenRouter’s catalog is not kept, so the dialog shows the model that runs (TEAM-12)', () => {
  // Until a picker fetched OpenRouter's catalog, the server lists only OpenRouter's own default.
  const stored = { id: 'anthropic/claude-sonnet-5.5', name: 'anthropic/claude-sonnet-5.5', inputPrice: null, outputPrice: null };
  const given = { id: 'openai/gpt-6-luna', name: 'openai/gpt-6-luna', inputPrice: null, outputPrice: null, contextLength: null, supportsTools: true, created: null, pricesAsOf: null };
  const openrouter = { id: 'openrouter' as const, name: 'OpenRouter', keyConfigured: true, keyHint: null, apiUrl: 'https://openrouter.ai/api/v1', defaultModel: stored.id, models: [stored] };
  const entry = { activity: 'explore' as const, provider: 'openrouter' as const, model: given.id, effectiveProvider: 'openrouter' as const, effectiveModel: given.id, fallsBack: false, ready: true };

  // Explorations given OpenRouter while Anthropic stays the default.
  const assigned = { ...agents, providers: [...agents.providers, openrouter], activityModels: [entry] };
  assert.deepEqual(organizationModel(assigned), { provider: 'OpenRouter', models: [given, stored], defaultModel: given.id });

  // OpenRouter is the default too: the same.
  const chosen = { ...assigned, provider: 'openrouter' as const, defaultModel: stored.id, models: [stored] };
  assert.deepEqual(organizationModel(chosen), { provider: 'OpenRouter', models: [given, stored], defaultModel: given.id });
});

test('a member starts an exploration once the app is set; until then an administrator is sent to set it', () => {
  assert.match(render(h(ExploreButton, { project: project('member'), settings })), /<button[^>]*>.*Explore the app<\/button>/);
  assert.doesNotMatch(render(h(ExploreButton, { project: project('member'), settings })), /disabled/);

  const unset = { ...settings, appUrl: null };
  const member = render(h(ExploreButton, { project: project('member'), settings: unset }));
  assert.match(member, /disabled=""/);
  assert.match(member, /A project administrator sets the app to explore in the project’s settings\./);
  assert.match(render(h(ExploreButton, { project: project('admin'), settings: unset })), /href="\/p\/WEB\/settings\/e2e"[^>]*>Set the app to explore</);

  // Somebody who only views the project starts nothing.
  assert.equal(render(h(ExploreButton, { project: project('viewer'), settings })), '');
});

test('an exploration goes to a runner that explores: the desktop app’s own, or the queue only when a runner there explores', () => {
  const runner = (id: string, fields: { userId?: number; interactive?: boolean; online?: boolean; pinnedOnly?: boolean; explores?: boolean }): Runner =>
    ({
      id,
      name: id,
      userId: fields.userId ?? 1,
      interactive: fields.interactive ?? true,
      shared: false,
      online: fields.online ?? true,
      lastSeenAt: '2026-12-08T10:00:00Z',
      version: null,
      work: [
        {
          module: 'e2e',
          what: fields.explores === false ? ['tests', 'test lists'] : ['tests', 'test lists', 'explorations'],
          projects: null,
          pinnedOnly: fields.pinnedOnly ?? false,
          online: fields.online ?? true,
          lastSeenAt: '2026-12-08T10:00:00Z',
          active: [],
        },
      ],
    }) as Runner;
  const names = (picked: { nameable: Runner[] }) => picked.nameable.map((entry) => entry.id);

  // One's own desktop app takes only what is sent to it: it is offered, and the queue has nobody.
  const desktop = explorers([runner('my-laptop', { pinnedOnly: true })], 1);
  assert.deepEqual([names(desktop), desktop.queueExplores], [['my-laptop'], false]);

  // A runner from before explorations is neither offered nor counted for the queue.
  const old = explorers([runner('old-laptop', { explores: false }), runner('old-service', { userId: 2, interactive: false, explores: false })], 1);
  assert.deepEqual([names(old), old.queueExplores], [[], false]);

  // Somebody else's computer is not offered; a connected service is, and a connected one that
  // takes the queue counts; an offline one neither.
  const team = explorers(
    [
      runner('olas-laptop', { userId: 2 }),
      runner('service', { userId: 2, interactive: false }),
      runner('gone-service', { userId: 2, interactive: false, online: false }),
      runner('my-offline-laptop', { online: false }),
    ],
    1,
  );
  assert.deepEqual([names(team), team.queueExplores], [['service', 'my-offline-laptop'], true]);
  assert.equal(explorers([runner('olas-laptop', { userId: 2, online: false })], 1).queueExplores, false);
});

test('a run that explored keeps its goal, why it ended, its summary and how much it found', () => {
  assert.equal(explorationOf(null), null);
  assert.deepEqual(
    explorationOf({
      goal: 'Explore the cart',
      ended: 'step-limit',
      summary: 'The total lags.',
      steps: [{}, {}],
      findings: [{ kind: 'issue' }, { kind: 'warning' }, { kind: 'issue' }, 'not a finding'],
    }),
    { goal: 'Explore the cart', ended: 'step-limit', summary: 'The total lags.', steps: 2, issues: 2, warnings: 1 },
  );
  // The framework's record as it came: whatever is missing or of another shape counts as nothing.
  assert.deepEqual(explorationOf({ goal: 7, findings: 'many' }), { goal: '', ended: null, summary: null, steps: 0, issues: 0, warnings: 0 });
});

test('"Create bug" is not offered for the result of an exploration, in a run that explored only or in a run of the suite that also explored', () => {
  // A run of the suite: its tests are filed, and so are they when an older server says nothing of explorations.
  assert.equal(canFileBug({ exploration: false }, { explored: false }), true);
  assert.equal(canFileBug({}, { explored: false }), true);
  // A run that explored only.
  assert.equal(canFileBug({ exploration: true }, { explored: true }), false);
  // ... also when an older server says nothing of the result being an exploration: the run decides.
  assert.equal(canFileBug({}, { explored: true }), false);
  assert.equal(canFileBug({ exploration: false }, { explored: true }), false);
  // A run of the suite that also explored: its own tests are filed, the `explore` result is not.
  assert.equal(canFileBug({ exploration: true }, { explored: false }), false);
  // The run of a scenario composed in team-hub (TEAM-84): its test is none of the suite's.
  assert.equal(canFileBug({ exploration: false }, { explored: false, scenarioRun: true }), false);
  assert.equal(canFileBug({ exploration: false }, { explored: false, scenarioRun: false }), true);
});

test('filing a bug makes the issue, then links the test; a result of an exploration makes none, and a failed link still says what was made', async () => {
  const failure = {
    testId: 7,
    title: 'the cart adds a product',
    file: 'tests/cart.e2e.ts',
    line: 3,
    message: 'expected 2, got 1',
    runId: 9,
    branch: 'main',
    commit: null,
    issues: [],
    exploration: false,
  };
  const calls: string[] = [];
  const create = async () => {
    calls.push('create');
    return { key: 'WEB-12' };
  };
  const linked = async (key: string) => {
    calls.push(`link ${key}`);
  };

  assert.deepEqual(await fileBug(failure, create, linked), { key: 'WEB-12', unlinked: null });
  assert.deepEqual(calls, ['create', 'link WEB-12']);

  // The server refuses the link of an exploration's result: no issue is made for it at all.
  calls.length = 0;
  await assert.rejects(fileBug({ ...failure, file: 'explore', exploration: true }, create, linked), /exploration is no test/);
  assert.deepEqual(calls, []);

  // A link refused for any other reason leaves an issue that is answered, not lost in an error.
  const refused = async () => {
    throw new Error('Not allowed');
  };
  assert.deepEqual(await fileBug(failure, create, refused), { key: 'WEB-12', unlinked: 'Not allowed' });
  assert.ok('Created {key}, but the test could not be linked to it: {reason}' in polish);
});

// ---------- the report of an exploration (TEAM-28) ----------

/** What `e2e explore` 0.26.1 could write (`modules/e2e/tests/fixtures/report-explore-findings.json`, valid against its schema). */
const fixture = JSON.parse(readFileSync(new URL('../fixtures/report-explore-findings.json', import.meta.url), 'utf8')) as {
  run: { explore: Record<string, unknown>; results: { attempts: { artifacts: { id: string }[] }[] }[] };
};
const explored = fixture.run.explore;
type Report = NonNullable<ReturnType<typeof reportOf>>;
type Artifact = Parameters<typeof evidenceOf>[1][number];

test('the report reads every step and finding of the record as the framework wrote it', () => {
  const report = reportOf(explored) as Report;

  assert.equal(report.goal, 'Explore the cart and checkout like a first-time buyer, stop before paying');
  assert.deepEqual([report.ended, report.maxSteps, report.timeoutMs, report.trimmed], ['step-limit', 8, 600000, null]);
  assert.deepEqual(
    report.steps.map((step) => [step.index, step.status, step.errorCode]),
    [
      [1, 'passed', null],
      [2, 'failed', 'ASSERTION_FAILED'],
      [3, 'blocked', 'CREDENTIALS_MISSING'],
      [4, 'passed', null],
      [5, 'exhausted', null],
    ],
  );
  assert.deepEqual(report.steps[1], {
    index: 2,
    title: 'Discount code',
    instruction: 'Apply the code WELCOME10 at the cart',
    status: 'failed',
    summary: 'The code is refused as invalid.',
    errorCode: 'ASSERTION_FAILED',
    startedAt: '2026-12-08T10:00:30.000Z',
    durationMs: 25000,
  });
  assert.deepEqual(report.findings[2], {
    key: 'finding-3',
    index: 2,
    kind: 'issue',
    severity: 5,
    title: 'A valid discount code is refused',
    expected: 'WELCOME10 takes 10% off',
    actual: '"This code is not valid" and the total is unchanged',
    reproduction: ['Open /cart', 'Type WELCOME10 into Discount code', 'Press Apply'],
    path: '/cart',
    step: 2,
    artifactId: '019b0a3e-2f10-7c41-8a6e-5d7f3c2b1a00:artifact:2',
  });
  assert.equal(stepsRun(report), 5);
  // Its screenshot is an artifact of the exploration's result.
  assert.ok(fixture.run.results[0].attempts[0].artifacts.some((artifact) => artifact.id === report.findings[2].artifactId));
});

test('the report takes what is missing or of another shape as not said, and leaves out a step without an index and a finding without a kind', () => {
  assert.equal(reportOf(null), null);
  assert.deepEqual(
    reportOf({
      goal: 7,
      ended: ['finished'],
      budgets: 'eight',
      steps: [{ index: 0, title: 'no index' }, { index: 2, title: 5, instruction: 'Go', status: 'weird', startedAt: 'not a time', durationMs: -1, errorCode: '' }, 'a step'],
      findings: [{ kind: 'bug', title: 'unknown kind' }, { kind: 'issue', severity: 9, reproduction: ['Open /', 3, ' '], step: 0, artifactId: 12 }, null],
      trimmed: { steps: 'some', findings: 2 },
    }),
    {
      goal: '',
      ended: null,
      summary: null,
      maxSteps: null,
      timeoutMs: null,
      steps: [{ index: 2, title: '', instruction: 'Go', status: null, summary: null, errorCode: null, startedAt: null, durationMs: null }],
      findings: [{ key: '#1', index: 1, kind: 'issue', severity: null, title: '', expected: '', actual: '', reproduction: ['Open /'], path: null, step: null, artifactId: null }],
      trimmed: { steps: 0, findings: 2 },
    },
  );
  // The steps a record over 2 MB lost still count among those the agent ran.
  assert.equal(stepsRun({ ...(reportOf({ goal: 'g', steps: [] }) as Report), trimmed: { steps: 7, findings: 0 } }), 7);
});

test('findings are listed issues first, the most severe first, then in the order reported', () => {
  const report = reportOf(explored) as Report;

  assert.deepEqual(
    orderFindings(report.findings).map((finding) => [finding.kind, finding.severity, finding.index]),
    [
      ['issue', 5, 2],
      ['issue', 4, 0],
      ['issue', 3, 4],
      ['issue', 1, 5],
      ['warning', 2, 1],
      ['warning', 1, 3],
    ],
  );
  // A severity the record does not give puts a finding last among its kind; the list itself is left as it was.
  const [first, second] = report.findings;
  const unknown = { ...first, severity: null, index: 9 };
  assert.deepEqual(orderFindings([unknown, second, first]).map((finding) => finding.index), [0, 9, 1]);
  assert.deepEqual(report.findings.map((finding) => finding.index), [0, 1, 2, 3, 4, 5]);
  assert.deepEqual(Object.keys(SEVERITY_TEXT), ['1', '2', '3', '4', '5']);
});

test('a step is found in the recording by when it started, as the player finds the steps of a test', () => {
  const report = reportOf(explored) as Report;
  const recording = (startedAt: string, url: string | null = '/video') => ({
    artifact: { ref: startedAt, kind: 'video', path: null, url: null, startedAt, artifactId: 1, size: 4, removed: false },
    url,
    startsAt: Date.parse(startedAt),
  });
  const shaped = report.steps.map(sessionStepOf);

  assert.deepEqual(
    shaped.map((step) => [step.index, step.label, step.status, step.durationMs]),
    [
      [1, 'Cart quantities', 'passed', 19000],
      [2, 'Discount code', 'failed', 25000],
      [3, 'Saved account', 'cancelled', 12000],
      [4, 'Checkout', 'passed', 90000],
      [5, 'Order history', 'cancelled', 60000],
    ],
  );
  const whole = recording('2026-12-08T10:00:00.000Z');
  assert.deepEqual(
    shaped.map((step) => offsetIn(step, whole)),
    [10, 30, 60, 75, 170],
  );
  // A second recording begun later is where the later steps are watched.
  assert.equal(recordingFor(shaped[4], [whole, recording('2026-12-08T10:02:00.000Z')], 0), 0);
  assert.equal(recordingFor(shaped[4], [recording('2026-12-08T09:00:00.000Z', null), recording('2026-12-08T10:02:00.000Z')], 0), 1);
  // A step that does not say when it started has no place in it.
  assert.equal(offsetIn(sessionStepOf({ ...report.steps[0], startedAt: null }), whole), null);
});

test('a finding shows its screenshot once the runner sent it, and says when it was removed or not sent', () => {
  const artifact = (ref: string, fields: Partial<Artifact>): Artifact => ({ ref, kind: 'screenshot', path: `${ref}.png`, url: null, startedAt: null, artifactId: null, size: null, removed: false, ...fields });
  const artifacts = [artifact('a:0', { artifactId: 41 }), artifact('a:1', { removed: true }), artifact('a:2', {})];
  const url = (id: number) => `/files/${id}`;

  assert.deepEqual(evidenceOf({ artifactId: 'a:0' }, artifacts, url), { state: 'shown', url: '/files/41' });
  assert.deepEqual(evidenceOf({ artifactId: 'a:1' }, artifacts, url), { state: 'removed' });
  assert.deepEqual(evidenceOf({ artifactId: 'a:2' }, artifacts, url), { state: 'not-sent' });
  assert.deepEqual(evidenceOf({ artifactId: 'elsewhere' }, artifacts, url), { state: 'none' });
  assert.deepEqual(evidenceOf({ artifactId: null }, artifacts, url), { state: 'none' });
});

/** Where the links of an issue lead: this instance, and the project's organization. */
const links = { baseUrl: 'https://hub.example.com/', orgId: 1 };

test('a bug filed from a failing test links its run whole, with the organization, from the Tests page and from a run or a session', () => {
  type Test = Parameters<typeof failureOfTest>[0];
  type Result = Parameters<typeof failureOfResult>[0];
  type Run = Parameters<typeof failureOfResult>[1];
  const failing = { id: 3, title: 'Cart > applies a code', file: 'tests/cart.e2e.ts', line: 12, message: 'Expected 90, got 100', lastRunId: 7, branch: 'main', commit: '0123456789abcdef', issues: [] } as unknown as Test;
  const expected = [
    'The end-to-end test **Cart > applies a code** fails.',
    '',
    '- File: `tests/cart.e2e.ts:12`',
    '- Run: [Run 7](https://hub.example.com/p/WEB/tests?run=7&org=1) (branch `main`, commit `0123456`)',
    '',
    '```',
    'Expected 90, got 100',
    '```',
  ].join('\n');

  assert.equal(bugDescription(project('member'), failureOfTest(failing, links)), expected);

  const result = { testId: 3, title: 'Cart > applies a code', file: 'tests/cart.e2e.ts', line: 12, message: 'Expected 90, got 100', issues: [], exploration: false } as unknown as Result;
  const run = { id: 7, branch: 'main', commit: '0123456789abcdef' } as unknown as Run;

  assert.equal(bugDescription(project('member'), failureOfResult(result, run, issueLinks({ baseUrl: 'https://hub.example.com', orgId: 1 }))), expected);
  // Before the page has its data, the link is the path alone, as it was.
  assert.match(bugDescription(project('member'), failureOfTest(failing, issueLinks(undefined))), /\[Run 7\]\(\/p\/WEB\/tests\?run=7\) /);
});

test('a bug filed from a finding says what was expected and what happened, how to get there, where, and links the run and the screenshot', () => {
  const report = reportOf(explored) as Report;
  const finding = { ...report.findings[2], actual: 'Shows ```"invalid"```' };

  assert.equal(
    findingDescription(project('member'), { finding, runId: 9, stepTitle: 'Discount code', screenshotUrl: '/api/m/e2e/artifacts/41', links }),
    [
      'An exploration of the app found this defect.',
      '',
      '- critical severity',
      '- Page: `/cart`',
      '- Run: [Run 9](https://hub.example.com/p/WEB/tests?run=9&org=1)',
      '- Step: 2 (Discount code)',
      '- Screenshot: [Open the screenshot](https://hub.example.com/api/m/e2e/artifacts/41)',
      '',
      '**Expected**',
      '',
      'WELCOME10 takes 10% off',
      '',
      '**Actual**',
      '',
      `Shows '''"invalid"'''`,
      '',
      '**Steps to reproduce**',
      '',
      '1. Open /cart',
      '2. Type WELCOME10 into Discount code',
      '3. Press Apply',
    ].join('\n'),
  );
  // Without a page, a step, a screenshot or steps to reproduce, those lines are left out.
  const bare = { ...report.findings[5], severity: null };
  assert.equal(
    findingDescription(project('member'), { finding: bare, runId: 9, stepTitle: null, screenshotUrl: null, links }),
    ['An exploration of the app found this defect.', '', '- Run: [Run 9](https://hub.example.com/p/WEB/tests?run=9&org=1)', '', '**Expected**', '', 'Only digits can be typed', '', '**Actual**', '', '"abc" can be typed and is shown as 0'].join('\n'),
  );
  // A warning says it is one.
  assert.equal(report.findings[1].kind, 'warning');
  assert.equal(
    findingDescription(project('member'), { finding: report.findings[1], runId: 9, stepTitle: null, screenshotUrl: null, links }).split('\n')[0],
    'An exploration of the app found this cosmetic warning.',
  );
});

test('"Create bug" on a finding is offered to those who may edit the project, not to viewers', () => {
  const report = reportOf(explored) as Report;
  const run = { id: 9, durationMs: 240000, costUsd: 0.4213 } as unknown as Parameters<typeof ExplorationReportView>[0]['run'];
  const page = (canEdit: boolean, bugTypeId: number | null) =>
    render(h(ExplorationReportView, { report, run, results: [], project: project(canEdit ? 'member' : 'viewer'), data: { canEdit, bugTypeId } as Parameters<typeof ExplorationReportView>[0]['data'], act: () => undefined }));
  const editor = page(true, 3);

  assert.equal(editor.match(/>Create bug</g)?.length, 6);
  assert.equal(page(true, null).match(/>Create issue</g)?.length, 6);
  // Only the permission differs: a viewer gets neither.
  assert.doesNotMatch(page(false, 3), />Create (bug|issue)</);
  assert.doesNotMatch(page(false, null), />Create (bug|issue)</);
  // The header: why it ended, the budgets, the cost; the findings in their order, with severity in words.
  assert.match(editor, /The agent used all its steps\./);
  assert.match(editor, /5 \/ 8/);
  assert.match(editor, /4 min 0 s \/ 10 min 0 s/);
  assert.match(editor, /\$0\.42/);
  assert.ok(editor.indexOf('A valid discount code is refused') < editor.indexOf('Cart total does not update'));
  assert.ok(editor.indexOf('The quantity field accepts letters') < editor.indexOf('Cart badge overlaps the logo'));
  assert.match(editor, /critical severity/);
});

test('the report tells what the exploration took: the run, or its own result when the run also ran the suite', () => {
  const report = reportOf(explored) as Report;
  type Props = Parameters<typeof ExplorationReportView>[0];
  const page = (run: Partial<Props['run']>, results: Partial<Props['results'][number]>[]) =>
    render(h(ExplorationReportView, { report, run: run as Props['run'], results: results as Props['results'], project: project('viewer'), data: undefined, act: () => undefined }));

  const alone = page({ id: 9, explored: true, durationMs: 240000, costUsd: 0.4213 }, []);
  assert.match(alone, /4 min 0 s \/ 10 min 0 s/);
  assert.match(alone, /\$0\.42/);

  const beside = page({ id: 9, explored: false, durationMs: 900000, costUsd: 3.5 }, [{ id: 5, exploration: false, durationMs: 1000, costUsd: 1 }, { id: 6, exploration: true, durationMs: 60000, costUsd: 0.25 }]);
  assert.match(beside, /1 min 0 s \/ 10 min 0 s/);
  assert.match(beside, /\$0\.25/);
  assert.doesNotMatch(beside, /15 min 0 s|\$3\.50/);
});

test('a report cut to 2 MB says what it did not keep', () => {
  type Props = Parameters<typeof ExplorationReportView>[0];
  const cut = { ...(reportOf(explored) as Report), steps: [], trimmed: { steps: 3, findings: 1 } };
  const page = render(h(ExplorationReportView, { report: cut, run: { id: 9, explored: true, durationMs: 1000, costUsd: null } as Props['run'], results: [], project: project('viewer'), data: undefined, act: () => undefined }));

  assert.match(page, /The report was over 2 MB, so the run did not keep 3 steps and 1 of the least severe findings\./);
  assert.match(page, /The steps were not kept: the report was over 2 MB\./);
  // The steps the agent ran still count: the three it lost of eight.
  assert.match(page, /3 \/ 8/);
  // A count of nothing lost is left out.
  const said = (trimmed: { steps: number; findings: number }) =>
    render(h(ExplorationReportView, { report: { ...cut, trimmed }, run: { id: 9, explored: true, durationMs: 1000, costUsd: null } as Props['run'], results: [], project: project('viewer'), data: undefined, act: () => undefined }));
  assert.match(said({ steps: 3, findings: 0 }), /The report was over 2 MB, so the run did not keep 3 steps\./);
  assert.match(said({ steps: 1, findings: 0 }), /the run did not keep 1 step\./);
  assert.match(said({ steps: 0, findings: 2 }), /The report was over 2 MB, so the run did not keep 2 of the least severe findings\./);
  assert.doesNotMatch(said({ steps: 3, findings: 0 }), /0 of the least severe/);
  assert.doesNotMatch(said({ steps: 0, findings: 2 }), /0 steps/);
  // A report kept whole says nothing of the kind.
  assert.doesNotMatch(render(h(ExplorationReportView, { report: reportOf(explored) as Report, run: { id: 9, explored: true, durationMs: 1000, costUsd: null } as Props['run'], results: [], project: project('viewer'), data: undefined, act: () => undefined })), /over 2 MB/);
});

test('a recording that cannot be watched says why: removed, or not sent yet', () => {
  type Part = Parameters<typeof recordingNote>[0][number];
  const part = (url: string | null, removed: boolean) => ({ url, startsAt: 0, artifact: { removed } }) as unknown as Part;

  assert.equal(recordingNote([]), null);
  assert.equal(recordingNote([part('/files/1', false)]), null);
  assert.equal(recordingNote([part(null, true), part('/files/2', false)]), null);
  assert.equal(recordingNote([part(null, true)]), 'The recording was removed: recordings of test runs are kept for 30 days');
  assert.equal(recordingNote([part(null, false)]), 'The runner has not sent the recording.');
  // Kept by the desktop app that explored: where it is on that computer.
  const local = { url: null, startsAt: 0, artifact: { removed: false, path: 'recordings/12/1.webm', url: null, artifactId: null } } as unknown as Part;
  assert.equal(recordingNote([local]), 'On the runner computer, open recordings/12/1.webm in the TeamHub data folder.');
});

test('the step the recording is at is marked for a screen reader too', () => {
  const step = (reportOf(explored) as Report).steps[0];

  assert.match(render(h(StepRow, { step, current: true, onSeek: null })), /<li[^>]*aria-current="step"/);
  assert.doesNotMatch(render(h(StepRow, { step, current: false, onSeek: null })), /aria-current/);
});

test('the list of explorations starts again only when its first page holds other explorations', () => {
  type Page = NonNullable<Parameters<typeof firstPageKey>[0]>;
  const page = (ids: number[], goal = 'Check out') => ({ explorations: ids.map((id) => ({ id, goal })), more: true }) as unknown as Page;
  const shown = firstPageKey(page([12, 11, 10]));

  // Loaded again on an issue moved or a test run: the same explorations, older pages stay.
  assert.equal(firstPageKey(page([12, 11, 10], 'Check out again')), shown);
  // A new exploration, or one gone: the list starts again.
  assert.notEqual(firstPageKey(page([13, 12, 11])), shown);
  assert.notEqual(firstPageKey(page([12, 10])), shown);
  assert.equal(firstPageKey(undefined), '');
});

test('a past exploration in the list opens its report on its run’s page and says what it found', () => {
  const row = render(
    h(ExplorationRow, {
      projectKey: 'WEB',
      item: {
        id: 12,
        startedAt: '2026-12-08T10:00:00.000Z',
        goal: 'Explore the cart',
        ended: 'stuck',
        issues: 2,
        warnings: 0,
        findingsNotKept: 3,
        steps: 7,
        status: 'failed',
        durationMs: 240_000,
        costUsd: 0.5,
        newFindings: 1,
        repeatedFindings: 1,
      },
    }),
  );

  assert.match(row, /href="\/p\/WEB\/tests\?run=12"/);
  assert.match(row, /Explore the cart/);
  assert.match(row, /2 issues/);
  assert.match(row, /3 not kept/);
  // Its steps, time and cost, and its findings new or repeated (TEAM-29).
  assert.match(row, /The agent got stuck\. · 7 steps · 4 min 0 s · \$0\.50/);
  assert.match(row, /1 new, 1 repeated/);
});

test('a project with only explorations lists them under its empty state; one with a run of the suite has its tabs', () => {
  const run = (explored: boolean) => ({ explored });

  assert.equal(explorationsOnly({ latestRun: null, runs: [run(true)] }), true);
  assert.equal(explorationsOnly({ latestRun: null, runs: [] }), false);
  assert.equal(explorationsOnly({ latestRun: { id: 1 }, runs: [run(true), run(false)] }), false);
});

test('every phrase of explorations has its Polish', () => {
  const phrases = (file: string) =>
    [...readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8').matchAll(/\bt\('((?:[^'\\]|\\.)*)'/g)].map((match) => match[1].replace(/\\'/g, "'"));
  // What a run's page says of an exploration, and the setting of its app.
  const elsewhere: Record<string, string[]> = {
    'actions.tsx': [
      'An exploration of the app found this {kind}.',
      'Page',
      'Step',
      'Screenshot',
      'Expected',
      'Actual',
      'Steps to reproduce',
      'Finding of an exploration',
      'Open the screenshot',
      'Created {key}',
      'The finding shows the new issue from now on. An exploration is no test: the issue is linked to none.',
      'Created {count} issues: {keys}',
      '{findings} already had an issue',
      '{findings} could not be filed: {reason}',
      'Create an issue for 1 finding',
      'Create issues for {count} findings',
      'Create {issues}',
      'Issue type',
      'Issues',
      'Each issue says what was expected and what happened, how to get there, the page, the run and the screenshot, as “Create issue” on one finding does.',
    ],
    'index.tsx': ['Explorations'],
    'settings.tsx': [
      'The address an exploration opens (Tests → Explore the app): the suite’s config is pointed at it, or team-hub’s own suite when the repository has none or there is no repository. The agent clicks freely and can change data, so give a test or staging copy, not production. Empty: no explorations.',
    ],
    'jobs.tsx': ['Signed in as', 'Model', 'Steps', 'Time limit'],
  };
  // What a job's page says of its model, which `modelFact` picks.
  const models = [
    ...new Set(
      ['queued', 'running'].flatMap((state) => [null, 'p'].flatMap((modelProvider) => [null, 'm'].map((model) => modelFact({ state, model, modelProvider })[0]))),
    ),
  ];
  const ours = [
    ...phrases('explore-dialog.tsx'),
    ...phrases('exploration-report.tsx'),
    ...Object.values(ENDED_TEXT),
    ...Object.values(STEP_STATUS_TEXT),
    ...Object.values(SEVERITY_TEXT),
    ...Object.values(KIND_TEXT),
    'App to explore',
    'Exploring the app',
    'Exploration #{id}',
    'exploration',
    'Goal',
    'App',
    'Exploration',
    ...Object.values(elsewhere).flat(),
    ...models,
    timeLimitFact(600_000)[0],
  ];
  // The phrases of explorations in pages that say more than that: still written there as listed.
  for (const [file, listed] of Object.entries(elsewhere)) {
    assert.deepEqual(
      listed.filter((phrase) => !phrases(file).includes(phrase)),
      [],
      file,
    );
  }
  // What the core already translates. Not its "Created" (`Utworzone`, a column of the issue list):
  // a filed finding says what the toast that filed it said (`Utworzono {key}`).
  const core = ['Cancel', 'No repository is set for this project’s tests.', 'Issues'];

  assert.deepEqual(
    ours.filter((phrase) => !core.includes(phrase) && !(phrase in polish)),
    [],
  );
});

test('a queued exploration says its model is decided when a runner takes it, not that it is the suite’s own (TEAM-27)', () => {
  const job = (state: string, model: string | null, modelProvider: string | null) => ({ state, model, modelProvider });

  // Nothing named and not taken yet: the organization's key may still go with the claim.
  assert.deepEqual(modelFact(job('queued', null, null)), ['decided when a runner takes the job', {}]);
  assert.deepEqual(modelFact(job('queued', 'claude-sonnet-5-5', null)), ['{model}, once a runner takes the job', { model: 'claude-sonnet-5-5' }]);
  // Taken with the key, or without it (or the runner said the suite's own ran).
  assert.deepEqual(modelFact(job('running', 'claude-sonnet-5-5', 'anthropic')), ['{model}, with the organization’s key', { model: 'claude-sonnet-5-5' }]);
  assert.deepEqual(modelFact(job('running', null, null)), ['the suite’s own', {}]);
  assert.deepEqual(modelFact(job('succeeded', 'claude-sonnet-5-5', null)), ['the suite’s own', {}]);

  for (const state of ['queued', 'running']) {
    for (const [text] of [modelFact(job(state, null, null)), modelFact(job(state, 'm', null)), modelFact(job(state, 'm', 'p'))]) {
      assert.ok(polish[text], text);
    }
  }
});

// ---------- findings filed as issues (TEAM-28 follow-up) ----------

type FindingIssue = Parameters<typeof issueOf>[1][number];

const filed = (finding: string, key: string, category: FindingIssue['category'] = 'todo'): FindingIssue => ({ finding, key, summary: `Summary of ${key}`, status: category === 'done' ? 'Done' : 'To Do', category });

test('a finding is known by the key the server knows it by: its id, else its index', () => {
  // The record of `findings::tests` on the server, read the same way.
  const record = { findings: [{ id: 'f-1', index: 0, kind: 'issue' }, { index: 4, kind: 'warning' }, { id: '  ', kind: 'issue' }, { id: 'f-9', kind: 'note' }, 'not a finding', { id: 'f-5', index: 5, kind: 'warning' }] };

  assert.deepEqual((reportOf(record) as Report).findings.map((finding) => finding.key), ['f-1', '#4', '#2', 'f-5']);
});

test('a finding filed as an issue shows the issue and its status in place of the button, to editors and viewers alike, also after a reload', () => {
  const report = reportOf(explored) as Report;
  const run = { id: 9, durationMs: 240000, costUsd: 0.4213 } as unknown as Parameters<typeof ExplorationReportView>[0]['run'];
  const issues = [filed('finding-3', 'WEB-41'), filed('finding-1', 'WEB-42', 'done')];
  const page = (canEdit: boolean, findingIssues: FindingIssue[]) =>
    render(
      h(ExplorationReportView, {
        report,
        run,
        results: [],
        findingIssues,
        project: project(canEdit ? 'member' : 'viewer'),
        data: { canEdit, bugTypeId: 3 } as Parameters<typeof ExplorationReportView>[0]['data'],
        act: () => undefined,
      }),
    );
  const editor = page(true, issues);

  // Four findings still have the button; the two filed show their issue, which opens it.
  assert.equal(editor.match(/>Create bug</g)?.length, 4);
  assert.match(editor, /Created <a[^>]*href="\/issue\/WEB-41"[^>]*>WEB-41<\/a>/);
  assert.match(editor, /href="\/issue\/WEB-42" class="issue-key issue-key-done"/);
  assert.match(editor, />To Do</);
  // The label's class is not that of a kind of finding (`e2e-finding-issue`), whose card it would restyle (TEAM-193).
  assert.match(editor, /<li class="e2e-finding e2e-finding-issue">/);
  assert.doesNotMatch(editor, /<span class="e2e-finding-(?:issue|warning)"/);
  assert.match(editor, />Done</);
  // Only findings without an issue can be chosen, and "Create issues" files those.
  assert.equal(editor.match(/type="checkbox"/g)?.length, 4);
  assert.match(editor, />Create issues for all \(4\)</);
  // A viewer sees the issues, but neither a button nor a box.
  const viewer = page(false, issues);
  assert.match(viewer, /Created <a[^>]*>WEB-41<\/a>/);
  assert.doesNotMatch(viewer, />Create (bug|issue)|type="checkbox"|Create issues for/);
  // Every finding filed: nothing is left to file at once.
  const all = page(true, report.findings.map((finding, n) => filed(finding.key, `WEB-${n + 1}`)));
  assert.doesNotMatch(all, />Create bug<|Create issues for|type="checkbox"/);
});

test('"Create issues" files the chosen findings, else all of them, never one that has its issue', () => {
  const findings = ['a', 'b', 'c', 'd'].map((key) => ({ key }));
  const issues = [filed('b', 'WEB-1')];
  const keys = (list: { key: string }[]) => list.map((finding) => finding.key);

  assert.deepEqual(keys(unfiled(findings, issues)), ['a', 'c', 'd']);
  assert.equal(issueOf({ key: 'b' }, issues)?.key, 'WEB-1');
  assert.equal(issueOf({ key: 'a' }, issues), null);
  // None chosen: all that have no issue.
  assert.deepEqual(keys(findingsToFile(findings, issues, new Set())), ['a', 'c', 'd']);
  // Some chosen: those, in the report's order; one chosen that got its issue meanwhile is left out.
  assert.deepEqual(keys(findingsToFile(findings, issues, new Set(['d', 'b', 'a']))), ['a', 'd']);
  // Only filed ones chosen: as if none were.
  assert.deepEqual(keys(findingsToFile(findings, issues, new Set(['b']))), ['a', 'c', 'd']);
  assert.deepEqual(keys(findingsToFile(findings, [...issues, filed('a', 'WEB-2'), filed('c', 'WEB-3'), filed('d', 'WEB-4')], new Set())), []);
  // A box ticks and unticks.
  const chosen = toggled(new Set(['a']), 'c');
  assert.deepEqual([...chosen].sort(), ['a', 'c']);
  assert.deepEqual([...toggled(chosen, 'a')], ['c']);
});

test('findings are filed as the project’s Bug when it has one, else its first type of its own, never an epic or a subtask', () => {
  const types = [
    { id: 1, level: 'epic', name: 'Epic' },
    { id: 2, level: 'standard', name: 'Task' },
    { id: 3, level: 'standard', name: 'Bug' },
    { id: 4, level: 'subtask', name: 'Subtask' },
  ];

  assert.deepEqual(findingTypes(types, 3), { types: [types[1], types[2]], chosen: 3 });
  assert.deepEqual(findingTypes(types, null).chosen, 2);
  assert.deepEqual(findingTypes(types, 4).chosen, 2);
  assert.deepEqual(findingTypes([types[0]], null), { types: [], chosen: null });
});

test('an issue filed from a finding, alone or with others, links the run and the screenshot whole, naming the organization', () => {
  const report = reportOf(explored) as Report;
  const bug = { finding: report.findings[2], runId: 9, stepTitle: 'Discount code', screenshotUrl: '/api/m/e2e/artifacts/41', links: issueLinks({ baseUrl: 'https://hub.example.com', orgId: 7 }) };
  const run = 'https://hub.example.com/p/WEB/tests?run=9&org=7';
  const screenshot = 'https://hub.example.com/api/m/e2e/artifacts/41';

  // The single dialog (`FindingBugDialog`) starts from this description; the bulk path
  // (`FindingsBugDialog`) sends the draft as it is.
  const shown = findingDescription(project('member'), bug);
  assert.ok(shown.includes(`[Run 9](${run})`) && shown.includes(`[Open the screenshot](${screenshot})`), shown);
  const sent = findingDraft(project('member'), bug).description;
  assert.ok(sent.includes(`[Run 9](${run})`) && sent.includes(`[Open the screenshot](${screenshot})`), sent);
  assert.doesNotMatch(sent, /\]\(\//, 'no link is a bare path');

  assert.deepEqual(issueLinks(undefined), { baseUrl: '', orgId: null });
  assert.equal(onInstance('https://hub.example.com//', '/p/WEB'), 'https://hub.example.com/p/WEB');
  assert.equal(onInstance('https://hub.example.com', 'https://files.example.com/x.png'), 'https://files.example.com/x.png');
});

test('a finding filed at once says what the single dialog says, and the toast tells what came of it', () => {
  const report = reportOf(explored) as Report;
  const bug = { finding: report.findings[2], runId: 9, stepTitle: 'Discount code', screenshotUrl: '/api/m/e2e/artifacts/41', links };

  assert.deepEqual(findingDraft(project('member'), bug), {
    finding: 'finding-3',
    summary: 'A valid discount code is refused',
    description: findingDescription(project('member'), bug),
  });
  assert.equal(findingDraft(project('member'), { ...bug, finding: { ...bug.finding, title: '' } }).summary, 'Finding of an exploration');
  assert.deepEqual(findingDraft(project('member'), bug, ' Edited ', 'Body').summary, ' Edited ');

  assert.deepEqual(filedText({ created: [filed('finding-3', 'WEB-7')], skipped: [], failed: [] }), { text: 'Created WEB-7', tone: undefined });
  assert.deepEqual(filedText({ created: [filed('a', 'WEB-7'), filed('b', 'WEB-8')], skipped: ['c'], failed: [] }), {
    text: 'Created 2 issues: WEB-7, WEB-8. 1 finding already had an issue',
    tone: undefined,
  });
  assert.deepEqual(filedText({ created: [], skipped: [], failed: [{ finding: 'a', error: 'Every finding needs a summary' }] }), {
    text: '1 finding could not be filed: Every finding needs a summary',
    tone: 'error',
  });
  // A dialog closes once anything came of it; with nothing but a failure it stays, with what was typed.
  assert.equal(keepsDialog({ created: [], skipped: [], failed: [{ finding: 'a', error: 'x' }] }), true);
  assert.equal(keepsDialog({ created: [filed('b', 'WEB-9')], skipped: [], failed: [{ finding: 'a', error: 'x' }] }), false);
  assert.equal(keepsDialog({ created: [], skipped: ['a'], failed: [] }), false);
});

test('older explorations follow only the first page they were loaded after, so a new first page never shows them twice', () => {
  type Older = Parameters<typeof olderPages>[0];
  const older: Older = { key: '12,11,10', items: [{ id: 9 }, { id: 8 }] as Older['items'], more: false };

  assert.equal(olderPages(older, '12,11,10'), older);
  // A new exploration arrived: the same render already leaves the older rows out (run 10 would be listed twice).
  assert.deepEqual(olderPages(older, '13,12,11'), { key: '13,12,11', items: [], more: null });
});

test('an exploration starts with what earlier runs left unless “Without knowledge from earlier runs” is ticked (TEAM-29)', () => {
  // Unticked by default: the request says it starts with it.
  assert.equal(explorePayload('Explore the cart', null, null, '').withoutBrief, false);
  assert.equal(explorePayload('Explore the cart', null, null, '', true).withoutBrief, true);
  // The goal stays as typed either way.
  assert.equal(explorePayload(' Explore the cart ', null, null, '', true).goal, 'Explore the cart');

  const unticked = render(h(WithoutBriefField, { value: false, onChange: () => undefined }));
  assert.match(unticked, /<label class="check"><input type="checkbox"\/><span>Without knowledge from earlier runs<\/span><\/label>/);
  assert.match(unticked, /library steps and the findings earlier explorations reported/);
  assert.match(render(h(WithoutBriefField, { value: true, onChange: () => undefined })), /<input type="checkbox" checked=""\/>/);
  assert.equal(polish['Without knowledge from earlier runs'], 'Bez wiedzy z poprzednich przebiegów');

  // The dialog shows the field and posts what it holds. It opens in a portal, which no markup
  // render reaches, so its source is read.
  const dialog = readFileSync(new URL('../../web/explore-dialog.tsx', import.meta.url), 'utf8');
  const body = dialog.slice(dialog.indexOf('function ExploreDialog('), dialog.indexOf('export function ExploreButton('));
  assert.match(body, /<WithoutBriefField value=\{withoutBrief\} onChange=\{setWithoutBrief\} \/>/);
  assert.match(body, /explorePayload\(goal, [^;]*, session, withoutBrief, budgets\)/);
});

test('an exploration takes the steps and the time limit typed in, whole numbers in what e2e takes, and none left empty (TEAM-133)', () => {
  // Empty: e2e's defaults (8 steps, 10 minutes), and the request names none, as before.
  assert.deepEqual(explorePayload('Explore the cart', null, null, '', false, { steps: '', minutes: ' ' }), {
    kind: 'explore',
    goal: 'Explore the cart',
    onRunner: null,
    model: null,
    session: null,
    withoutBrief: false,
  });
  // The time limit goes in ms, as `e2e explore --timeout` takes it.
  const both = explorePayload('Explore the cart', null, null, '', false, { steps: '100', minutes: '120' });
  assert.deepEqual([both.maxSteps, both.timeoutMs], [100, 7_200_000]);
  const one = explorePayload('Explore the cart', null, null, '', false, { steps: ' 12 ', minutes: '' });
  assert.deepEqual([one.maxSteps, 'timeoutMs' in one], [12, false]);
  assert.deepEqual([STEPS_RANGE, MINUTES_RANGE], [[1, 100], [3, 120]]);

  for (const fits of ['', ' ', '1', '8', '100']) {
    assert.equal(budgetProblem(fits, STEPS_RANGE), null, fits);
  }
  for (const wrong of ['0', '101', '2.5', '-3', '1e2', 'ten']) {
    assert.equal(budgetProblem(wrong, STEPS_RANGE), 'A whole number from 1 to 100.', wrong);
  }
  for (const fits of ['3', '10', '120']) {
    assert.equal(budgetProblem(fits, MINUTES_RANGE), null, fits);
  }
  for (const wrong of ['2', '121', '7.5']) {
    assert.equal(budgetProblem(wrong, MINUTES_RANGE), 'A whole number from 3 to 120.', wrong);
  }
  // A value that does not fit is never sent: the dialog does not let it go.
  assert.equal('maxSteps' in explorePayload('g', null, null, '', false, { steps: '0', minutes: '' }), false);

  // Two number fields, each saying what empty means; a value that does not fit says so instead.
  const empty = render(h(BudgetFields, { value: { steps: '', minutes: '' }, onChange: () => undefined }));
  assert.match(empty, /<input class="input input-number" type="number" min="1" max="100" step="1" placeholder="8" aria-label="Steps" value=""\/>/);
  assert.match(empty, /<input class="input input-number" type="number" min="3" max="120" step="1" placeholder="10" aria-label="Time limit, minutes" value=""\/>/);
  assert.match(empty, /1 to 100; 8 unless set\./);
  assert.match(empty, /3 to 120; 10 unless set\. e2e keeps the last minute for its assessment\./);
  const wrong = render(h(BudgetFields, { value: { steps: '101', minutes: '1' }, onChange: () => undefined }));
  assert.match(wrong, /A whole number from 1 to 100\./);
  assert.match(wrong, /A whole number from 3 to 120\./);
  assert.equal(polish['Time limit, minutes'], 'Limit czasu, minuty');

  // The dialog shows the fields, and a value that does not fit stops it like a goal that does not.
  const dialog = readFileSync(new URL('../../web/explore-dialog.tsx', import.meta.url), 'utf8');
  const body = dialog.slice(dialog.indexOf('function ExploreDialog('), dialog.indexOf('export function ExploreButton('));
  assert.match(body, /<BudgetFields value=\{budgets\} onChange=\{setBudgets\} \/>/);
  assert.match(body, /const problem = goalIssue \?\? budgetProblem\(budgets\.steps, STEPS_RANGE\) \?\? budgetProblem\(budgets\.minutes, MINUTES_RANGE\);/);
  // Left to the queue, a budgeted exploration says it waits for an up-to-date runner: the dialog
  // cannot tell which runners take budgets, so it says so whenever one is typed.
  assert.match(body, /\{!pinned && \(budgets\.steps\.trim\(\) !== '' \|\| budgets\.minutes\.trim\(\) !== ''\) && \(\s*<p className="e2e-hold">\s*<Icon name="alert" size=\{14\} \/>\s*\{t\('Steps and a time limit need an up-to-date desktop app or runner: an older one does not take this job, so it waits in the queue until one that can takes it\.'\)\}/);
  assert.match(polish['Steps and a time limit need an up-to-date desktop app or runner: an older one does not take this job, so it waits in the queue until one that can takes it.'], /poczeka ono w kolejce/);

  // The job's page shows them, in minutes.
  assert.deepEqual(timeLimitFact(7_200_000), ['{minutes} min', { minutes: '120' }]);
  assert.deepEqual(timeLimitFact(200_000), ['{minutes} min', { minutes: '3.3' }]);
  assert.deepEqual(timeLimitFact(200_000, 'pl'), ['{minutes} min', { minutes: '3,3' }]);
  assert.deepEqual(timeLimitFact(7_200_000, 'pl'), ['{minutes} min', { minutes: '120' }]);
  const jobs = readFileSync(new URL('../../web/jobs.tsx', import.meta.url), 'utf8');
  assert.match(jobs, /\{job\.maxSteps !== null && <Fact label=\{t\('Steps'\)\}>\{job\.maxSteps\}<\/Fact>\}/);
  assert.match(jobs, /\{job\.timeoutMs !== null && <Fact label=\{t\('Time limit'\)\}>\{t\(\.\.\.timeLimitFact\(job\.timeoutMs, currentLanguage\(\)\)\)\}<\/Fact>\}/);
});

test('what the server and the runner say of an exploration’s steps and time limit reads in Polish (TEAM-133)', () => {
  const pl = serverTranslator(exact, patterns);

  assert.equal(pl.translate('An exploration takes 1 to 100 steps'), 'Eksploracja ma od 1 do 100 kroków');
  assert.equal(
    pl.translate("An exploration's time limit is 3 minutes to 2 hours (180000 to 7200000 ms)"),
    'Limit czasu eksploracji to od 3 minut do 2 godzin (od 180000 do 7200000 ms)',
  );
  assert.equal(
    pl.translate("That runner is from an older desktop app or runner: it cannot set an exploration's steps or time limit. Update it, or leave the job to any runner that fits"),
    'Ten runner to starsza aplikacja desktopowa albo runner: nie umie ustawić liczby kroków ani limitu czasu eksploracji. Zaktualizuj go albo zostaw zadanie dowolnemu pasującemu runnerowi',
  );
  assert.equal(
    pl.translate("Stopped after 135 minutes, the exploration's time limit of 120 minutes plus 15 for cloning, installing and uploading."),
    'Zatrzymano po 135 min: to limit czasu eksploracji (120 min) i 15 min na pobranie kodu, instalację i wysłanie wyników.',
  );
  // The project's limit reads as before.
  assert.equal(pl.translate("Stopped after 30 minutes, the project's limit for a job."), 'Zatrzymano po 30 min: tyle wynosi limit projektu na jedno zadanie.');
  assert.equal(pl.translate('101 is not a number of steps an exploration can take: 1 to 100.'), '101 to nie jest liczba kroków, jaką może mieć eksploracja: od 1 do 100.');
  assert.equal(
    pl.translate('179999 ms is not a time limit an exploration can have: 180000 to 7200000 ms (3 minutes to 2 hours).'),
    '179999 ms to nie jest limit czasu, jaki może mieć eksploracja: od 180000 do 7200000 ms (od 3 minut do 2 godzin).',
  );
  assert.equal(
    pl.translate(
      'The exploration left no report at e2e/.e2e/report.json (e2e explore ended with exit code 1). Its output is in the log; exploring with steps or a time limit needs an e2e in the suite whose explore command takes --max-steps and --timeout.',
    ),
    'Eksploracja nie zostawiła raportu w e2e/.e2e/report.json (e2e explore zakończyło się: kod wyjścia 1). Jej wynik jest w logu; eksploracja z liczbą kroków albo limitem czasu wymaga w zestawie e2e, którego polecenie explore przyjmuje --max-steps i --timeout.',
  );
});

test('the report shows what the agent was handed of earlier runs, folded, and nothing when it was handed none (TEAM-29)', () => {
  const brief = 'What team-hub knows.\n\nKnown findings, already reported:\n- Cart total <b>0</b> (at /cart)';
  const shown = render(h(BriefNote, { brief }));

  assert.match(shown, /^<details class="e2e-brief"><summary>Knowledge from earlier runs<\/summary>/);
  // As text, whatever it holds: never markup.
  assert.match(shown, /<pre class="e2e-brief-text">What team-hub knows\.\n\nKnown findings, already reported:\n- Cart total &lt;b&gt;0&lt;\/b&gt; \(at \/cart\)<\/pre>/);
  assert.equal(render(h(BriefNote, { brief: null })), '');
  assert.equal(render(h(BriefNote, { brief: '  ' })), '');
  assert.equal(polish['Knowledge from earlier runs'], 'Wiedza z poprzednich przebiegów');

  // The report shows it with the rest, and nothing of it without one.
  type Props = Parameters<typeof ExplorationReportView>[0];
  const page = (handed: string | null) =>
    render(
      h(ExplorationReportView, {
        report: reportOf(explored) as Report,
        run: { id: 9, explored: true, durationMs: 1000, costUsd: null } as Props['run'],
        results: [],
        brief: handed,
        project: project('viewer'),
        data: undefined,
        act: () => undefined,
      }),
    );
  assert.match(page(brief), /<details class="e2e-brief"><summary>Knowledge from earlier runs<\/summary>/);
  assert.doesNotMatch(page(null), /e2e-brief/);
  // The run's page hands the report the brief of its detail.
  const runPage = readFileSync(new URL('../../web/run.tsx', import.meta.url), 'utf8');
  assert.match(runPage, /<ExplorationReportView [^>]*brief=\{detail\.data\.brief \?\? null\}/);
});

// ---------- an exploration on the person's own Codex (ChatGPT) sign-in (TEAM-134) ----------

test('the Codex sign-in is offered only for the person’s own desktop app whose agent work announces it', () => {
  const runner = (fields: { userId?: number; interactive?: boolean; shared?: boolean; engines?: string[]; module?: string; limitedUntil?: string }): Runner =>
    ({
      id: 'darias-laptop',
      name: 'Daria’s laptop',
      userId: fields.userId ?? 1,
      interactive: fields.interactive ?? true,
      shared: fields.shared ?? false,
      online: true,
      lastSeenAt: '2026-12-12T10:00:00Z',
      version: '0.7.4',
      work: [
        {
          module: 'e2e',
          what: ['tests', 'explorations'],
          projects: null,
          pinnedOnly: true,
          online: true,
          lastSeenAt: '2026-12-12T10:00:00Z',
          active: [],
          engines: [],
          codexLimitedUntil: fields.limitedUntil ?? null,
        },
        {
          module: fields.module ?? 'agents',
          what: ['implement'],
          projects: null,
          pinnedOnly: false,
          online: true,
          lastSeenAt: '2026-12-12T10:00:00Z',
          active: [],
          engines: fields.engines ?? ['claude-code/anthropic', 'codex-login/openai'],
          codexLimitedUntil: null,
        },
      ],
    }) as Runner;

  assert.equal(codexSignedIn(runner({}), 1), true);
  // Signed out: the app announces no codex-login.
  assert.equal(codexSignedIn(runner({ engines: ['claude-code/anthropic', 'codex/openai'] }), 1), false);
  // Somebody else's computer, a service, the team's runner: never.
  assert.equal(codexSignedIn(runner({ userId: 2 }), 1), false);
  assert.equal(codexSignedIn(runner({ interactive: false }), 1), false);
  assert.equal(codexSignedIn(runner({ shared: true }), 1), false);
  // Only the agent work's engines count; the queue (no runner) offers nothing.
  assert.equal(codexSignedIn(runner({ module: 'e2e' }), 1), false);
  assert.equal(codexSignedIn(null, 1), false);

  // At its usage limit the app announces no codex-login, but its test work says until when (TEAM-156):
  // the sign-in is still offered, and the exploration waits; once that time has passed, it is not.
  const now = Date.parse('2026-12-14T10:00:00Z');
  const signedOut = ['claude-code/anthropic', 'codex/openai'];
  assert.equal(codexSignedIn(runner({ engines: signedOut, limitedUntil: '2026-12-14T11:20:00.000Z' }), 1, now), true);
  assert.equal(codexSignedIn(runner({ engines: signedOut, limitedUntil: '2026-12-14T09:20:00.000Z' }), 1, now), false);
  assert.equal(codexSignedIn(runner({ engines: signedOut, limitedUntil: '2026-12-14T11:20:00.000Z', userId: 2 }), 1, now), false);
  assert.equal(codexSignedIn(runner({ engines: signedOut, limitedUntil: '2026-12-14T11:20:00.000Z', shared: true }), 1, now), false);

  // The dialog says so while the sign-in is picked.
  const dialog = readFileSync(new URL('../../web/explore-dialog.tsx', import.meta.url), 'utf8');
  assert.match(dialog, /const codexLimit = codexLogin \? runnerCodexLimit\(pinned, Date\.now\(\)\) : null;/);
  assert.match(dialog, /\{codexLimit !== null && \(/);
  assert.equal(polish['Your Codex sign-in has reached its usage limit: the exploration waits until {time}, then your desktop app takes it.'] !== undefined, true);
});

test('an exploration on the Codex sign-in posts where its model comes from and the Codex model, and nothing of it otherwise', () => {
  // Off: the payload is the one of before, model and all.
  const plain = { ...explorePayload('Explore the cart', 'darias-laptop', null, ''), ...codexLoginPayload(false, 'gpt-6.2-sol') };
  assert.deepEqual(plain, { kind: 'explore', goal: 'Explore the cart', onRunner: 'darias-laptop', model: null, session: null, withoutBrief: false });

  // On: the Codex model typed, or the default when empty, in place of the organization's.
  const on = { ...explorePayload('Explore the cart', 'darias-laptop', null, ''), ...codexLoginPayload(true, ' gpt-6.2-sol ') };
  assert.deepEqual([on.modelSource, on.model], ['codex-login', 'gpt-6.2-sol']);
  assert.deepEqual(codexLoginPayload(true, '  '), { modelSource: 'codex-login', model: 'gpt-6.3-astra' });
  assert.deepEqual([...CODEX_MODELS], ['gpt-6.3-astra', 'gpt-6.2-astra', 'gpt-6.2-sol', 'gpt-6-luna']);

  // As the server takes a Codex model id.
  for (const fits of ['', 'gpt-6.3-astra', 'gpt-6-luna', 'o9']) {
    assert.equal(codexModelProblem(fits), null, fits);
  }
  for (const wrong of ['GPT-6', 'openai/gpt-6', '-gpt', 'gpt 6', '6.3-astra', `g${'1'.repeat(64)}`]) {
    assert.equal(codexModelProblem(wrong), 'A Codex model is named like gpt-6.3-astra: lowercase letters, digits, “.” and “-”, at most 64 characters, starting with a letter.', wrong);
  }

  // The dialog adds it beside what it posted before, and shows the choice only for the own app signed in.
  const dialog = readFileSync(new URL('../../web/explore-dialog.tsx', import.meta.url), 'utf8');
  const body = dialog.slice(dialog.indexOf('function ExploreDialog('), dialog.indexOf('export function ExploreButton('));
  assert.match(body, /\.\.\.codexLoginPayload\(codexLogin, codexModel\)/);
  assert.match(body, /const codexOffered = codexSignedIn\(pinned, user\.id\);/);
  assert.match(body, /const codexLogin = codexOffered && source === 'codex-login';/);
  assert.match(body, /\{\(codexOffered \|\| claudeOffered\) && \(\s*<ModelSourceFields\s+codex=\{codexOffered\}/);
  // With the sign-in, neither the organization's warnings nor its spent budget hold the job back.
  assert.match(body, /const onSignIn = codexLogin \|\| claudeLogin;/);
  assert.match(body, /const warning = agents\.data === undefined \|\| onSignIn \? null : modelWarning\(agents\.data\);/);
  assert.match(body, /const capReached = !onSignIn && /);
});

test('the choice of model says what the Codex sign-in costs and what reaches the suite, with the suggested models', () => {
  const fields = (source: string, model: string) =>
    render(h(ModelSourceFields, { codex: true, claude: false, source: source as 'org', model, onSource: () => undefined, onModel: () => undefined }));
  const off = fields('org', '');
  assert.match(off, /the organization’s key/);
  assert.match(off, /my Codex \(ChatGPT\) sign-in/);
  assert.doesNotMatch(off, /my Claude subscription/);
  assert.doesNotMatch(off, /datalist/);

  const on = fields('codex-login', '');
  assert.match(on, /<input class="input" list="e2e-codex-models" placeholder="gpt-6.3-astra" aria-label="Codex model" value=""\/>/);
  assert.match(on, /<datalist id="e2e-codex-models"><option value="gpt-6.3-astra"><\/option><option value="gpt-6.2-astra"><\/option><option value="gpt-6.2-sol"><\/option><option value="gpt-6-luna"><\/option><\/datalist>/);
  assert.match(on, /runs on your ChatGPT plan/);
  assert.match(on, /access token reaches the suite’s code/);
  assert.match(fields('codex-login', 'GPT 6'), /A Codex model is named like gpt-6\.3-astra/);

  for (const phrase of [
    'the organization’s key',
    'my Codex (ChatGPT) sign-in',
    'Codex model',
    'A Codex model is named like gpt-6.3-astra: lowercase letters, digits, “.” and “-”, at most 64 characters, starting with a letter.',
    '{model} (Codex sign-in)',
  ]) {
    assert.ok(polish[phrase], phrase);
  }
});

test('a job on the Codex sign-in says so as its model, until a suite of its own ran instead', () => {
  const job = (state: string, modelSource: string | null, model: string | null = 'gpt-6.3-astra') => ({ state, model, modelProvider: null, modelSource });

  for (const state of ['queued', 'running', 'succeeded']) {
    assert.deepEqual(modelFact(job(state, 'codex-login')), ['{model} (Codex sign-in)', { model: 'gpt-6.3-astra' }], state);
  }
  // The runner said the suite's own model ran: the server forgets the sign-in, and so does the page.
  assert.deepEqual(modelFact(job('succeeded', null)), ['the suite’s own', {}]);
});

test('what the server and the runner say of an exploration on the Codex sign-in has its Polish', () => {
  const translate = serverTranslator(exact, patterns);
  for (const said of [
    "An exploration on your Codex sign-in goes to your own desktop app: pick it under Where it is carried out, or use the organization's key",
    "Your desktop app is not signed in to Codex: sign in under Settings → Codex (an older app: update it first), or use the organization's key",
    'An exploration runs on the organization\'s key ("org"), on your own Codex sign-in ("codex-login") or on your own Claude subscription ("claude-login")',
    "A Codex model is named like gpt-6.3-astra: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter",
    "A scheduled exploration runs on the organization's key: an exploration on your Codex sign-in is started by you, on your desktop app",
    "This computer is not signed in to Codex: sign in under Settings → Codex in the desktop app, then start the exploration again, or start it on the organization's key.",
    'Your Codex sign-in expires before this exploration would end: open a Codex thread in the desktop app to renew it, or sign in again under Settings → Codex.',
    'Exploring on a Codex sign-in needs an e2e in the suite that has e2e/oauth/chatgpt (0.25 or newer).',
  ]) {
    assert.notEqual(translate.translate(said), said, said);
  }
});

// ---------- an exploration on the person's own Claude subscription (TEAM-157) ----------

test('the Claude subscription is offered only for the person’s own desktop app whose test work announces it', () => {
  const runner = (fields: { userId?: number; interactive?: boolean; shared?: boolean; engines?: string[]; module?: string }): Runner =>
    ({
      id: 'darias-laptop',
      name: 'Daria’s laptop',
      userId: fields.userId ?? 1,
      interactive: fields.interactive ?? true,
      shared: fields.shared ?? false,
      online: true,
      lastSeenAt: '2026-12-14T10:00:00Z',
      version: '0.7.6',
      work: [
        {
          module: fields.module ?? 'e2e',
          what: ['tests', 'explorations'],
          projects: null,
          pinnedOnly: true,
          online: true,
          lastSeenAt: '2026-12-14T10:00:00Z',
          active: [],
          engines: fields.engines ?? ['claude-login'],
          codexLimitedUntil: null,
        },
      ],
    }) as Runner;

  assert.equal(claudeSubscribed(runner({}), 1), true);
  // Not on a subscription (signed out, or an API key): the app announces no claude-login.
  assert.equal(claudeSubscribed(runner({ engines: [] }), 1), false);
  // Somebody else's computer, a service, the team's runner: never.
  assert.equal(claudeSubscribed(runner({ userId: 2 }), 1), false);
  assert.equal(claudeSubscribed(runner({ interactive: false }), 1), false);
  assert.equal(claudeSubscribed(runner({ shared: true }), 1), false);
  // Only the test work's engines count: an agent engine on Claude Code is not the subscription's word.
  assert.equal(claudeSubscribed(runner({ module: 'agents', engines: ['claude-login', 'claude-code/anthropic'] }), 1), false);
  assert.equal(claudeSubscribed(null, 1), false);
  // A Codex sign-in is not a Claude subscription, nor the other way round.
  assert.equal(codexSignedIn(runner({}), 1), false);
});

test('an exploration on the Claude subscription posts where its model comes from and the Claude model, and nothing of it otherwise', () => {
  const plain = { ...explorePayload('Explore the cart', 'darias-laptop', null, ''), ...claudeLoginPayload(false, 'claude-opus-5-5') };
  assert.deepEqual(plain, { kind: 'explore', goal: 'Explore the cart', onRunner: 'darias-laptop', model: null, session: null, withoutBrief: false });

  const on = { ...explorePayload('Explore the cart', 'darias-laptop', null, ''), ...claudeLoginPayload(true, ' claude-opus-5-5 ') };
  assert.deepEqual([on.modelSource, on.model], ['claude-login', 'claude-opus-5-5']);
  assert.deepEqual(claudeLoginPayload(true, '  '), { modelSource: 'claude-login', model: 'claude-sonnet-5-5' });
  assert.deepEqual([...CLAUDE_MODELS], ['claude-sonnet-5-5', 'claude-opus-5-5', 'claude-haiku-5-5']);

  // As the server takes a Claude model id.
  for (const fits of ['', 'claude-sonnet-5-5', 'claude-haiku-5-5', 'claude-3.7-sonnet']) {
    assert.equal(claudeModelProblem(fits), null, fits);
  }
  for (const wrong of ['Claude-Sonnet', 'anthropic/claude-sonnet-5-5', '-claude', 'claude sonnet', '5-5-sonnet', `c${'1'.repeat(64)}`]) {
    assert.equal(
      claudeModelProblem(wrong),
      'A Claude model is named like claude-sonnet-5-5: lowercase letters, digits, “.” and “-”, at most 64 characters, starting with a letter.',
      wrong,
    );
  }

  // The dialog adds it beside the rest, offers it only for the own app on the subscription, and drops the
  // organization's model, warnings and spent budget with it.
  const dialog = readFileSync(new URL('../../web/explore-dialog.tsx', import.meta.url), 'utf8');
  const body = dialog.slice(dialog.indexOf('function ExploreDialog('), dialog.indexOf('export function ExploreButton('));
  assert.match(body, /\.\.\.claudeLoginPayload\(claudeLogin, claudeModel\)/);
  assert.match(body, /const claudeOffered = claudeSubscribed\(pinned, user\.id\);/);
  assert.match(body, /const claudeLogin = claudeOffered && source === 'claude-login';/);
  assert.match(body, /claude=\{claudeOffered\}/);
  assert.match(body, /orgModel && !onSignIn \? model : null/);
  assert.match(body, /\{!onSignIn && orgModel && orgModel\.models\.length > 0 && \(/);
  assert.match(body, /claudeLogin \? claudeModelProblem\(claudeModel\)/);
});

test('the choice of model offers the Claude subscription beside the others, with its suggested models and what it means', () => {
  const fields = (codex: boolean, source: string, model: string) =>
    render(h(ModelSourceFields, { codex, claude: true, source: source as 'org', model, onSource: () => undefined, onModel: () => undefined }));

  // One group of three choices when the app holds both sign-ins; two when it holds only the subscription.
  const both = fields(true, 'org', '');
  assert.equal(both.match(/name="e2e-explore-model-source"/g)?.length, 3);
  assert.match(both, /the organization’s key[\s\S]*my Codex \(ChatGPT\) sign-in[\s\S]*my Claude subscription/);
  assert.doesNotMatch(both, /datalist/);
  const alone = fields(false, 'org', '');
  assert.equal(alone.match(/name="e2e-explore-model-source"/g)?.length, 2);
  assert.doesNotMatch(alone, /Codex/);

  const on = fields(false, 'claude-login', '');
  assert.match(on, /<input class="input" list="e2e-claude-models" placeholder="claude-sonnet-5-5" aria-label="Claude model" value=""\/>/);
  assert.match(on, /<datalist id="e2e-claude-models"><option value="claude-sonnet-5-5"><\/option><option value="claude-opus-5-5"><\/option><option value="claude-haiku-5-5"><\/option><\/datalist>/);
  assert.match(on, /runs on your Claude subscription/);
  assert.match(on, /The login stays in the desktop app/);
  assert.doesNotMatch(on, /e2e-codex-models/);
  assert.match(fields(false, 'claude-login', 'Claude Sonnet'), /A Claude model is named like claude-sonnet-5-5/);
  // The Codex model field for the Codex sign-in, never the Claude one.
  assert.doesNotMatch(fields(true, 'codex-login', ''), /e2e-claude-models/);

  for (const phrase of [
    'my Claude subscription',
    'Claude model',
    'A Claude model is named like claude-sonnet-5-5: lowercase letters, digits, “.” and “-”, at most 64 characters, starting with a letter.',
    'It runs on your Claude subscription, through your desktop app’s Claude Code login, and costs the organization nothing. The login stays in the desktop app, but the suite’s code can ask the model through it while it explores: explore a branch whose code you trust.',
    '{model} (Claude subscription)',
  ]) {
    assert.ok(polish[phrase], phrase);
  }
});

test('a job on the Claude subscription says so as its model, until a suite of its own ran instead', () => {
  const job = (state: string, modelSource: string | null, model: string | null = 'claude-sonnet-5-5') => ({ state, model, modelProvider: null, modelSource });

  for (const state of ['queued', 'running', 'succeeded']) {
    assert.deepEqual(modelFact(job(state, 'claude-login')), ['{model} (Claude subscription)', { model: 'claude-sonnet-5-5' }], state);
  }
  assert.deepEqual(modelFact(job('succeeded', null)), ['the suite’s own', {}]);
});

test('what the server says of an exploration on the Claude subscription has its Polish', () => {
  const translate = serverTranslator(exact, patterns);
  for (const said of [
    "An exploration on your Claude subscription goes to your own desktop app: pick it under Where it is carried out, or use the organization's key",
    "Your desktop app does not see a Claude subscription: sign in to Claude Code with your Claude account on that computer (an older app: update it first), or use the organization's key",
    "A Claude model is named like claude-sonnet-5-5: lowercase letters, digits, '.' and '-', at most 64 characters, starting with a letter",
    "A scheduled exploration runs on the organization's key: an exploration on your Claude subscription is started by you, on your desktop app",
  ]) {
    assert.notEqual(translate.translate(said), said, said);
  }
});
