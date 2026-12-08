// Links across organizations (`web/src/links.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { onSite, withOrg } from '../src/links.ts';

const ORIGIN = 'https://hub.example';

test('a link names its organization, after any other parameter', () => {
  assert.equal(withOrg('/issue/WEB-1', 2), '/issue/WEB-1?org=2');
  assert.equal(withOrg('/p/WEB/tests?run=5', 2), '/p/WEB/tests?run=5&org=2');
  assert.equal(withOrg('/wiki/DOC/7', null), '/wiki/DOC/7', 'an older server names none');
});

test('the page loaded after a switch is one of this site', () => {
  assert.equal(onSite('/issue/WEB-1?tab=history', ORIGIN), 'https://hub.example/issue/WEB-1?tab=history');
  assert.equal(onSite('/', ORIGIN), 'https://hub.example/');
});

test('a path that reads as another site address leads to the start page', () => {
  for (const to of ['//evil.example/login', '/\\evil.example/login', '\\\\evil.example/login', 'https://evil.example/login', 'javascript:alert(1)']) {
    assert.equal(onSite(to, ORIGIN), 'https://hub.example/', to);
  }
});
