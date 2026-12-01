// Tests by module, file and describe block (`modules/e2e/web/grouping.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { countsOf, groupByModule, moduleOf, splitTitle } from '../../web/grouping.ts';

type Item = { file: string; title: string; status: 'passed' | 'failed' | 'flaky' | 'skipped' | null };

const item = (file: string, title: string, status: Item['status'] = 'passed'): Item => ({ file, title, status });

test('the module is the first folder under tests/', () => {
  assert.deepEqual(moduleOf('tests/clients/list.e2e.ts'), { name: 'clients', dir: 'tests/clients' });
  assert.deepEqual(moduleOf('tests/clients/deep/edit.e2e.ts'), { name: 'clients', dir: 'tests/clients' });
  assert.deepEqual(moduleOf('./tests/auth/sign-in.e2e.ts'), { name: 'auth', dir: 'tests/auth' });
});

test('a file right in tests/, or outside it, has no module', () => {
  assert.equal(moduleOf('tests/clients.e2e.ts'), null);
  assert.equal(moduleOf('e2e/clients/list.e2e.ts'), null);
  assert.equal(moduleOf('list.e2e.ts'), null);
});

test('a title splits into its describe titles and its own', () => {
  assert.deepEqual(splitTitle('Clients > list > adds a client'), { describe: ['Clients', 'list'], own: 'adds a client' });
  assert.deepEqual(splitTitle('signs in'), { describe: [], own: 'signs in' });
});

test('counts say how many tests have each result, and how many have not run', () => {
  assert.deepEqual(countsOf([item('a', 'x'), item('a', 'y', 'failed'), item('a', 'z', null)]), { failed: 1, flaky: 0, passed: 1, skipped: 0, none: 1 });
});

test('tests group by module, then file, then describe block', () => {
  const groups = groupByModule([
    item('tests/clients/list.e2e.ts', 'Clients > adds a client'),
    item('tests/auth.setup.e2e.ts', 'signs in'),
    item('tests/clients/list.e2e.ts', 'Clients > removes a client'),
    item('tests/clients/edit.e2e.ts', 'renames a client'),
    item('tests/clients/list.e2e.ts', 'Filters > by name'),
  ]);

  assert.deepEqual(
    groups.map((group) => group.module?.name ?? null),
    ['clients', null],
  );

  const [clients, loose] = groups;

  assert.deepEqual(
    clients.files.map((file) => file.file),
    ['tests/clients/edit.e2e.ts', 'tests/clients/list.e2e.ts'],
  );
  assert.equal(clients.items.length, 4);
  assert.equal(clients.counts.passed, 4);

  const list = clients.files[1];

  assert.deepEqual(
    list.describes.map((block) => [block.describe.join(' > '), block.items.length]),
    [
      ['Clients', 2],
      ['Filters', 1],
    ],
  );
  assert.deepEqual(
    loose.files.map((file) => file.file),
    ['tests/auth.setup.e2e.ts'],
  );
});

test('the worst result comes first, among modules and among files; files without a module come last', () => {
  const groups = groupByModule([
    item('tests/zz.e2e.ts', 'loose', 'failed'),
    item('tests/auth/sign-in.e2e.ts', 'signs in'),
    item('tests/billing/pay.e2e.ts', 'pays', 'flaky'),
    item('tests/billing/refund.e2e.ts', 'refunds', 'failed'),
    item('tests/clients/list.e2e.ts', 'lists', null),
  ]);

  assert.deepEqual(
    groups.map((group) => group.key),
    ['tests/billing', 'tests/auth', 'tests/clients', ''],
  );
  assert.deepEqual(
    groups[0].files.map((file) => file.file),
    ['tests/billing/refund.e2e.ts', 'tests/billing/pay.e2e.ts'],
  );
});

test('nothing to group gives no groups', () => {
  assert.deepEqual(groupByModule([]), []);
});
