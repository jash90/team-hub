// “Explore the app” (`modules/e2e/web/explore-dialog.tsx`) and what a run's page says of an
// exploration (`modules/e2e/web/exploration.ts`), TEAM-25.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

// The shared controls listen to the browser when they load: give the bare window of `render.ts`
// what they reach for. React is imported only now, once `render.ts` takes its packages from `web/`.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { ExploreButton, exploreBlocker, explorers, goalProblem, GOAL_MAX } = await import('../../web/explore-dialog.tsx');
const { ENDED_TEXT, canFileBug, explorationOf } = await import('../../web/exploration.ts');
const { fileBug } = await import('../../web/actions.tsx');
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
};
const project = (role: string) => ({ id: 1, key: 'WEB', name: 'Web', role }) as unknown as Project;

test('an exploration needs a repository, whose config it runs with, and an app to explore', () => {
  assert.equal(exploreBlocker(settings), null);
  assert.equal(exploreBlocker({ ...settings, repo: null, projectRepo: 'acme/web' }), null);
  assert.equal(exploreBlocker({ ...settings, repo: null }), 'No repository is set for this project’s tests.');
  assert.equal(exploreBlocker({ ...settings, appUrl: null }), 'No app to explore is set for this project.');
});

test('a goal is some text, not longer than e2e takes, that e2e cannot take for an option', () => {
  assert.equal(goalProblem('Explore the checkout like a first-time buyer'), null);
  assert.equal(goalProblem(' \n '), 'Say what the exploration is to find out.');
  assert.equal(goalProblem('x'.repeat(GOAL_MAX)), null);
  assert.equal(goalProblem('x'.repeat(GOAL_MAX + 1)), 'At most 2000 characters.');
  assert.equal(goalProblem(' --max-steps 100'), 'The goal cannot start with -.');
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

test('every phrase of explorations has its Polish', () => {
  const phrases = (file: string) =>
    [...readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8').matchAll(/\bt\('((?:[^'\\]|\\.)*)'/g)].map((match) => match[1].replace(/\\'/g, "'"));
  // What a run's page says of an exploration, and the setting of its app.
  const elsewhere: Record<string, string[]> = {
    'run.tsx': ['{count} issues', '{count} warnings', '{count} steps', 'nothing found'],
    'settings.tsx': [
      'The address an exploration opens (Tests → Explore the app): the suite’s config is pointed at it. The agent clicks freely and can change data, so give a test or staging copy, not production. Empty: no explorations.',
    ],
  };
  const ours = [
    ...phrases('explore-dialog.tsx'),
    ...Object.values(ENDED_TEXT),
    'App to explore',
    'Exploring the app',
    'Exploration #{id}',
    'exploration',
    'Goal',
    'App',
    'Exploration',
    ...Object.values(elsewhere).flat(),
  ];
  // The phrases of explorations in pages that say more than that: still written there as listed.
  for (const [file, listed] of Object.entries(elsewhere)) {
    assert.deepEqual(
      listed.filter((phrase) => !phrases(file).includes(phrase)),
      [],
      file,
    );
  }
  // What the core already translates.
  const core = ['Cancel', 'No repository is set for this project’s tests.'];

  assert.deepEqual(
    ours.filter((phrase) => !core.includes(phrase) && !(phrase in polish)),
    [],
  );
});
