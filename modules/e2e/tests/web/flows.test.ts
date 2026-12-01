// A test as the whole flow it ran: its setups, then the test (`modules/e2e/web/flows.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { flowStatus, flowsOf, isSetup, partsOf, sameTarget } from '../../web/flows.ts';

type Status = 'passed' | 'failed' | 'flaky' | 'skipped' | null;
type Item = { id: number; file: string; title: string; status: Status; durationMs: number | null; run?: number };

const item = (id: number, file: string, status: Status = 'passed', durationMs: number | null = 1000, run = 1): Item => ({ id, file, title: `test ${id}`, status, durationMs, run });

test('a setup is known by .setup. in its file name', () => {
  assert.equal(isSetup('tests/auth.setup.e2e.ts'), true);
  assert.equal(isSetup('tests/clients/personas.setup.e2e.ts'), true);
  assert.equal(isSetup('tests/clients.e2e.ts'), false);
  assert.equal(isSetup('tests/setup/clients.e2e.ts'), false);
});

test('every test gets every setup before it, and the setup is not a test of its own', () => {
  const flows = flowsOf([item(1, 'tests/auth.setup.e2e.ts', 'passed', 3800), item(2, 'tests/clients.e2e.ts', 'passed', 17600), item(3, 'tests/billing.e2e.ts')]);

  assert.deepEqual(
    flows.map((flow) => [flow.test.id, flow.setups.map((setup) => setup.id)]),
    [
      [2, [1]],
      [3, [1]],
    ],
  );
  assert.deepEqual(
    partsOf(flows[0]).map((part) => part.id),
    [1, 2],
  );
});

test('a flow takes the time of its parts added up, and the test file and title', () => {
  const [flow] = flowsOf([item(1, 'tests/auth.setup.e2e.ts', 'passed', 3800), item(2, 'tests/clients.e2e.ts', 'passed', 17600)]);

  assert.equal(flow.durationMs, 21400);
  assert.equal(flow.file, 'tests/clients.e2e.ts');
  assert.equal(flow.title, 'test 2');
});

test('a test that has not run has no time, whatever its setups took', () => {
  const [flow] = flowsOf([item(1, 'tests/auth.setup.e2e.ts'), item(2, 'tests/clients.e2e.ts', null, null)]);

  assert.equal(flow.durationMs, null);
  assert.equal(flow.status, null);
});

test('only setups: each is shown as a flow of its own', () => {
  const flows = flowsOf([item(1, 'tests/auth.setup.e2e.ts', 'failed')]);

  assert.deepEqual(
    flows.map((flow) => [flow.test.id, flow.setups.length, flow.status]),
    [[1, 0, 'failed']],
  );
});

test('setups can be kept to those that ran with the test', () => {
  const flows = flowsOf([item(1, 'tests/auth.setup.e2e.ts', 'passed', 1000, 7), item(2, 'tests/clients.e2e.ts', 'passed', 1000, 7), item(3, 'tests/old.e2e.ts', 'passed', 1000, 3)], (setup, one) => setup.run === one.run);

  assert.deepEqual(
    flows.map((flow) => flow.setups.length),
    [1, 0],
  );
});

test('a setup that is before no test is shown on its own, so a failed sign-in is not hidden', () => {
  const flows = flowsOf([item(1, 'tests/auth.setup.e2e.ts', 'failed', 1000, 9), item(2, 'tests/clients.e2e.ts', 'passed', 1000, 7)], (setup, one) => setup.run === one.run);

  assert.deepEqual(
    flows.map((flow) => [flow.test.id, flow.setups.length, flow.status]),
    [
      [2, 0, 'passed'],
      [1, 0, 'failed'],
    ],
  );
});

test("a setup of one target prepares that target's tests; one without a target prepares all", () => {
  assert.equal(sameTarget({ variant: '' }, { variant: 'firefox' }), true);
  assert.equal(sameTarget({ variant: 'chromium' }, { variant: 'chromium' }), true);
  assert.equal(sameTarget({ variant: 'chromium' }, { variant: 'chromium · buyer' }), true);
  assert.equal(sameTarget({ variant: 'chromium' }, { variant: 'firefox' }), false);
  assert.equal(sameTarget({ variant: 'chromium' }, { variant: 'chromium-mobile' }), false);
});

test('a failed setup fails the test the runner skipped after it', () => {
  assert.equal(flowStatus('skipped', ['failed']), 'failed');
  assert.equal(flowStatus('passed', ['failed']), 'failed');
});

test('the test decides, except that a flaky setup makes a passing test flaky', () => {
  assert.equal(flowStatus('passed', ['passed']), 'passed');
  assert.equal(flowStatus('failed', ['passed']), 'failed');
  assert.equal(flowStatus('skipped', ['passed']), 'skipped');
  assert.equal(flowStatus('skipped', ['flaky']), 'skipped');
  assert.equal(flowStatus('passed', ['flaky']), 'flaky');
  assert.equal(flowStatus('passed', []), 'passed');
  assert.equal(flowStatus(null, ['failed']), null);
});
