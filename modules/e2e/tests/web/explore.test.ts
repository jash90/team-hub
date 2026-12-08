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
const { ExploreButton, exploreBlocker, goalProblem, GOAL_MAX } = await import('../../web/explore-dialog.tsx');
const { ENDED_TEXT, explorationOf } = await import('../../web/exploration.ts');
const { polish } = await import('../../web/pl.ts');

type Settings = Parameters<typeof exploreBlocker>[0];
type Project = Parameters<typeof ExploreButton>[0]['project'];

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

test('every phrase of explorations has its Polish', () => {
  const phrases = (file: string) =>
    [...readFileSync(new URL(`../../web/${file}`, import.meta.url), 'utf8').matchAll(/\bt\('((?:[^'\\]|\\.)*)'/g)].map((match) => match[1].replace(/\\'/g, "'"));
  const ours = [...phrases('explore-dialog.tsx'), ...Object.values(ENDED_TEXT), 'App to explore', 'Exploring the app', 'Exploration #{id}', 'exploration', 'Goal', 'App', 'Exploration'];
  // What the core already translates.
  const core = ['Cancel', 'No repository is set for this project’s tests.'];

  assert.deepEqual(
    ours.filter((phrase) => !core.includes(phrase) && !(phrase in polish)),
    [],
  );
});
