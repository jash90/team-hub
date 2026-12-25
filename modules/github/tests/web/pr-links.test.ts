// Where a pull request's chip on cards and rows leads (`modules/github/web/pr-links.ts`).
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { chipLinks, inHostWords, pullName, pullPage, pullPath } from '../../web/pr-links.ts';

const pr = { id: 42, host: 'github' as const, projectKey: 'WEB', repo: 'acme/web', number: 7, url: 'https://github.com/acme/web/pull/7' };
const merge = { ...pr, id: 43, host: 'gitlab' as const, repo: 'acme/tools/web', url: 'https://gitlab.example/acme/tools/web/-/merge_requests/7' };
const projects = [{ key: 'WEB', disabledModules: [] }];

test('the number opens the pull request’s page in Teamhub, under the project of its repository', () => {
  assert.equal(chipLinks(pr, projects).page, '/p/WEB/code/pulls/42');
  assert.equal(chipLinks(pr, projects).page, pullPath(pr), 'the same page the Development section and the Code view open');
});

test('the GitHub icon opens it on GitHub and names it, since it does not show the number', () => {
  assert.equal(chipLinks(pr, projects).external, 'https://github.com/acme/web/pull/7');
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

test('a merge request is named and opened the way GitLab does, and has no page in Teamhub', () => {
  assert.deepEqual(chipLinks(merge, projects), { page: null, external: 'https://gitlab.example/acme/tools/web/-/merge_requests/7', name: 'acme/tools/web!7' });
  assert.equal(pullName(pr), 'acme/web#7');
});

test('a text about pull requests speaks of the hosts it is about, in both languages', () => {
  const said = (text: string, or = 'or') => [inHostWords(text, ['github', 'github'], or), inHostWords(text, ['gitlab'], or), inHostWords(text, ['gitlab', 'github'], or)];

  assert.deepEqual(said('Pull requests'), ['Pull requests', 'Merge requests', 'Pull or merge requests']);
  assert.deepEqual(said('Done, but a pull request is still open'), [
    'Done, but a pull request is still open',
    'Done, but a merge request is still open',
    'Done, but a pull or merge request is still open',
  ]);
  assert.deepEqual(said('W pull requeście od dawna nic się nie dzieje', 'lub'), [
    'W pull requeście od dawna nic się nie dzieje',
    'W merge requeście od dawna nic się nie dzieje',
    'W pull lub merge requeście od dawna nic się nie dzieje',
  ]);
  // Where nothing is connected and no host is known, the text stays as it is.
  assert.equal(inHostWords('Pull requesty', [], 'lub'), 'Pull requesty');
});
