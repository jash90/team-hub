// Where a pull request's chip on cards and rows leads (`modules/github/web/pr-links.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { chipLinks, pullPage, pullPath } from '../../web/pr-links.ts';

const pr = { id: 42, projectKey: 'WEB', repo: 'acme/web', number: 7, url: 'https://github.com/acme/web/pull/7' };
const projects = [{ key: 'WEB', disabledModules: [] }];

test('the number opens the pull request’s page in Teamhub, under the project of its repository', () => {
  assert.equal(chipLinks(pr, projects).page, '/p/WEB/code/pulls/42');
  assert.equal(chipLinks(pr, projects).page, pullPath(pr), 'the same page the Development section and the Code view open');
});

test('the GitHub icon opens it on GitHub and names it, since it does not show the number', () => {
  assert.equal(chipLinks(pr, projects).github, 'https://github.com/acme/web/pull/7');
  assert.equal(chipLinks(pr, projects).name, 'acme/web#7');
});

test('the page is the pull request’s own id, not its number on GitHub', () => {
  assert.equal(chipLinks({ ...pr, id: 3, number: 3000 }, projects).page, '/p/WEB/code/pulls/3');
});

test('there is no page for a viewer who cannot open the project of its repository', () => {
  // The pull request's repository is in API, a private project the viewer is not in; it named WEB-1.
  const elsewhere = { ...pr, projectKey: 'API' };

  assert.equal(pullPage(elsewhere, projects), null);
  assert.equal(chipLinks(elsewhere, projects).page, null);
});

test('there is no page where the GitHub module is off in the project of its repository', () => {
  const off = [...projects, { key: 'API', disabledModules: ['github'] }];

  assert.equal(pullPage({ ...pr, projectKey: 'API' }, off), null);
  assert.equal(pullPage(pr, off), '/p/WEB/code/pulls/42', 'the module is still on in WEB');
});
