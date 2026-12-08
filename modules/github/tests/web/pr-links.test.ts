// Where a pull request's chip on cards and rows leads (`modules/github/web/pr-links.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { chipLinks, pullPath } from '../../web/pr-links.ts';

const pr = { id: 42, projectKey: 'WEB', repo: 'acme/web', number: 7, url: 'https://github.com/acme/web/pull/7' };

test('the number opens the pull request’s page in Teamhub, under the project of its repository', () => {
  assert.equal(chipLinks(pr).page, '/p/WEB/code/pulls/42');
  assert.equal(chipLinks(pr).page, pullPath(pr), 'the same page the Development section and the Code view open');
});

test('the GitHub icon opens it on GitHub and names it, since it does not show the number', () => {
  assert.equal(chipLinks(pr).github, 'https://github.com/acme/web/pull/7');
  assert.equal(chipLinks(pr).name, 'acme/web#7');
});

test('the page is the pull request’s own id, not its number on GitHub', () => {
  assert.equal(chipLinks({ ...pr, id: 3, number: 3000 }).page, '/p/WEB/code/pulls/3');
});
