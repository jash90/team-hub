// Project settings → Tests (`modules/e2e/web/settings.tsx`), TEAM-96: a repository no GitHub App
// installation of the organization reaches is refused at save, the form shows the server's message
// with the way to keep it for people's own runners, and the page warns while one is saved.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { render } from '../../../../web/tests/render.ts';

Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { ApiError } = await import('../../../../web/src/api.ts');
const { failedSave, repoRefusal, RepoRefusal, RepoUnreachableNote, UNREACHABLE_REPO } = await import('../../web/settings.tsx');
const { createElement: h } = await import('react');
const { polish } = await import('../../web/pl.ts');

const REFUSAL =
  "No GitHub App installation of the organization reaches acme/pdf in this project, so a shared runner gets nothing to clone it with; connect the repository in the project's GitHub settings, or leave the field empty";
// TEAM-103: a repository connected to the project that no installation reaches is refused too, naming what is missing.
const CONNECTED_REFUSAL =
  "acme/pdf is connected to this project, but no GitHub App installation of the organization reaches it, so a shared runner gets nothing to clone it with; install the organization's GitHub App on the repository, or lift the installation's suspension";

test('only the refusal of an unreachable repository is shown at the field; any other failure is not', () => {
  assert.equal(UNREACHABLE_REPO, 'repo_unreachable');
  assert.equal(repoRefusal(new ApiError(400, 'repo_unreachable', REFUSAL)), REFUSAL);
  assert.equal(repoRefusal(new ApiError(400, 'bad_request', 'Write the repository as owner/name, for example acme/shop')), null);
  assert.equal(repoRefusal(new Error(REFUSAL)), null);
  assert.equal(repoRefusal(null), null);
});

test('a refused save is shown at the field and still fails, so it is toasted by the Save button, far below the field', () => {
  const refused = new ApiError(400, 'repo_unreachable', REFUSAL);
  const shown: string[] = [];

  assert.throws(() => failedSave(refused, (message) => shown.push(message)), (error) => error === refused);
  assert.deepEqual(shown, [REFUSAL]);

  const other = new ApiError(500, 'internal', 'Something went wrong');

  assert.throws(() => failedSave(other, (message) => shown.push(message)), (error) => error === other);
  assert.deepEqual(shown, [REFUSAL], 'any other failure is only toasted');
});

test('the form shows the server’s message, which names the fix, and offers to keep the repository for own runners', () => {
  const html = render(h(RepoRefusal, { message: REFUSAL, onKeep: () => undefined }));

  assert.ok(html.includes('role="alert"'), html);
  assert.ok(html.includes('reaches acme/pdf in this project'), html);
  assert.ok(html.includes('connect the repository in the project&#x27;s GitHub settings, or leave the field empty'), html);
  assert.ok(html.includes('Save anyway, for our own runners'), html);
  assert.ok(render(h(RepoRefusal, { message: REFUSAL, disabled: true, onKeep: () => undefined })).includes('disabled=""'), 'not while a save is going');
});

test('a connected repository no installation reaches is refused at the field with what is missing, and can be kept for own runners', () => {
  const refused = new ApiError(400, 'repo_unreachable', CONNECTED_REFUSAL);
  const shown: string[] = [];

  assert.throws(() => failedSave(refused, (message) => shown.push(message)), (error) => error === refused);
  assert.deepEqual(shown, [CONNECTED_REFUSAL]);

  const html = render(h(RepoRefusal, { message: CONNECTED_REFUSAL, onKeep: () => undefined }));

  assert.ok(html.includes('acme/pdf is connected to this project'), html);
  assert.ok(html.includes('install the organization&#x27;s GitHub App on the repository'), html);
  assert.ok(!html.includes('connect the repository'), 'connecting it again would not help: ' + html);
  assert.ok(html.includes('Save anyway, for our own runners'), html);
});

test('a saved repository nothing reaches is named in a warning on the page', () => {
  const html = render(h(RepoUnreachableNote, { repo: 'acme/pdf' }));

  assert.ok(html.includes('role="status"'), html);
  assert.ok(html.includes('No GitHub App installation of the organization reaches acme/pdf'), html);
  // It may be connected already, with the installation missing or suspended, or be the project's
  // own repository, which an empty field falls back to: the note names every condition instead.
  assert.ok(html.includes('installed on it and not suspended, and the repository connected in the project’s GitHub settings'), html);
  assert.ok(!html.includes('leave the field empty'), html);
});

test('the refusal and the page’s words are in Polish too', () => {
  const pl = serverTranslator(exact, patterns);

  assert.equal(
    pl.translate(REFUSAL),
    'Żadna instalacja aplikacji GitHub organizacji nie sięga do acme/pdf w tym projekcie, więc wspólny runner nie ma czym go sklonować; połącz repozytorium w ustawieniach GitHub projektu albo zostaw pole puste',
  );

  assert.equal(
    pl.translate(CONNECTED_REFUSAL),
    'Repozytorium acme/pdf jest podłączone do tego projektu, ale żadna instalacja aplikacji GitHub organizacji do niego nie sięga, więc wspólny runner nie ma czym go sklonować; zainstaluj aplikację GitHub organizacji na tym repozytorium albo cofnij zawieszenie instalacji',
  );

  for (const phrase of [
    'People’s own runners and the desktop app clone it as the person who runs them, so they can still test it.',
    'Save anyway, for our own runners',
    'No GitHub App installation of the organization reaches {repo}: a shared runner cannot clone it, only people’s own runners and the desktop app can. For a shared runner to clone it, the organization’s GitHub App has to be installed on it and not suspended, and the repository connected in the project’s GitHub settings.',
  ]) {
    assert.ok(phrase in polish, phrase);
  }
});
