// Clicking an example of a field adds it to the query (`src/components/query-hints.tsx`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import './render.ts';

// The shared controls listen to the browser when they load.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined });

const { withClause } = await import('../src/components/query-hints.tsx');

test('an example goes in front of the query, and clicked again does not double its clause', () => {
  const once = withClause('', 'type = Bug');
  assert.equal(once, 'type = Bug');
  assert.equal(withClause(once, 'type = Bug'), once);

  const both = withClause(once, 'key in (WEB-1, WEB-2)');
  assert.equal(both, 'key in (WEB-1, WEB-2) AND type = Bug');
  assert.equal(withClause(both, 'type = Bug'), both);
  assert.equal(withClause(both, 'key in (WEB-1, WEB-2)'), both);
  assert.equal(withClause('status = Done and type = Bug order by priority', 'type = Bug'), 'status = Done and type = Bug order by priority');
});

test('a clause that only looks the same is added: another value, one side of an OR, inside a NOT', () => {
  for (const query of ['type = Bugfix', 'NOT type = Bug', 'label = a OR type = Bug AND label = b', 'NOT (label = a AND type = Bug AND label = b)', 'ORDER BY priority']) {
    assert.equal(withClause(query, 'type = Bug'), `type = Bug AND ${query}`);
  }
});
