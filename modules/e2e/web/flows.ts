// A test as the whole flow it ran: the setup tests that prepared it (a sign-in that saves a
// session), then the test itself. A setup test is not a point of its own on the page; it is
// the first part of each test after it. Pure, so `node --test` checks it
// (`modules/e2e/tests/web/flows.test.ts`).
//
// The framework's JSON report marks a setup with `kind: "setup"`, but it does not say which
// tests consume which session (only `e2e list` does), and the results stored before this
// carry no kind. So a setup is known by its file name (`auth.setup.e2e.ts`, the framework's
// convention), and every setup of a run is taken to prepare every other test of that run.

import type { E2eStatus } from '@/bindings/E2eStatus.ts';

/** What a part of a flow needs: where it is declared, what it is called, how it did and how long it took. */
export type Flowing = { file: string; title: string; status: E2eStatus | null; durationMs: number | null };

/**
 * A test with the setups before it. `file`, `title`, `status` and `durationMs` are the flow's,
 * so flows group and filter as tests do: the status is the worst a part gives the test, the
 * time is the setups' and the test's added up.
 */
export type Flow<T> = { file: string; title: string; status: E2eStatus | null; durationMs: number | null; test: T; setups: T[] };

/** Whether a file holds setup tests: `.setup.` in its name, as in `tests/auth.setup.e2e.ts`. */
export function isSetup(file: string): boolean {
  const name = file.split('/').pop() ?? file;

  return name.includes('.setup.');
}

/**
 * The status of a test with its setups. A failed setup fails the test (the runner skips the
 * tests after it); a test skipped for its own reason stays skipped; a flaky setup makes a
 * passing test flaky. A test that has not run has no status.
 */
export function flowStatus(test: E2eStatus | null, setups: (E2eStatus | null)[]): E2eStatus | null {
  if (test === null) {
    return null;
  }

  if (test === 'failed' || setups.includes('failed')) {
    return 'failed';
  }

  if (test === 'skipped') {
    return 'skipped';
  }

  return test === 'flaky' || setups.includes('flaky') ? 'flaky' : test;
}

function flowOf<T extends Flowing>(test: T, setups: T[]): Flow<T> {
  const times = [...setups, test].map((part) => part.durationMs);

  return {
    file: test.file,
    title: test.title,
    status: flowStatus(
      test.status,
      setups.map((setup) => setup.status),
    ),
    durationMs: test.durationMs === null ? null : times.reduce<number>((sum, time) => sum + (time ?? 0), 0),
    test,
    setups,
  };
}

/**
 * Tests as flows: each test that is not a setup, with the setups before it (every one, or
 * those `together` says ran with it). A setup that is before no test (a run of the sign-in
 * alone, or a sign-in whose tests ran later) is a flow of its own, so nothing that ran is hidden.
 */
export function flowsOf<T extends Flowing>(items: T[], together: (setup: T, test: T) => boolean = () => true): Flow<T>[] {
  const setups = items.filter((item) => isSetup(item.file));
  const flows = items.filter((item) => !isSetup(item.file)).map((test) => flowOf(test, setups.filter((setup) => together(setup, test))));
  const alone = setups.filter((setup) => !flows.some((flow) => flow.setups.includes(setup)));

  return [...flows, ...alone.map((setup) => flowOf(setup, []))];
}

/**
 * Whether a setup ran for a test of the same run: a setup of one target prepares that
 * target's tests (`chromium` for `chromium` and `chromium · agent`); a setup the run
 * names no target for prepares every test.
 */
export function sameTarget(setup: { variant: string }, test: { variant: string }): boolean {
  return setup.variant === '' || test.variant === setup.variant || test.variant.startsWith(`${setup.variant} · `);
}

/** The parts of a flow in the order they ran: its setups, then the test. */
export function partsOf<T>(flow: Flow<T>): T[] {
  return [...flow.setups, flow.test];
}
