// Test files of a project (TEAM-89, `docs/e2e-jobs.md` → "Test files"): what the section of Project
// settings → Tests lists, and how it uploads several files one after another. Pure, so `node --test`
// checks it (`modules/e2e/tests/web/test-files.test.ts`); the screen is `test-files.tsx`.
import type { E2eTestFile } from '@/bindings/E2eTestFile.ts';

/** The module's API, as `shared.tsx` names it (`BASE`), which a test cannot import. */
const BASE = '/api/m/e2e';

export const testFilesPath = (projectKey: string) => `${BASE}/projects/${encodeURIComponent(projectKey)}/test-files`;
export const testFilePath = (id: number) => `${BASE}/test-files/${id}`;

/** A live event that changes the project's test files: one uploaded or deleted. */
export function testFileEvent(projectId: number): (event: { projectId: number | null; kind: string }) => boolean {
  return (event) => event.projectId === projectId && event.kind === 'e2e.test_file';
}

/** How a file is used, in words with `{count}`: by scenario steps, or by none. */
export function usage(file: Pick<E2eTestFile, 'usedBy'>): [string, Record<string, number>] {
  if (file.usedBy === 1) {
    return ['used in 1 step', {}];
  }

  return file.usedBy > 0 ? ['used in {count} steps', { count: file.usedBy }] : ['not used by any step', {}];
}

/** The scenarios that expect a file as their result (TEAM-89), in words with `{count}`; null for none. */
export function expectation(file: Partial<Pick<E2eTestFile, 'expectedBy'>>): [string, Record<string, number>] | null {
  if (file.expectedBy === 1) {
    return ['expected result of 1 scenario', {}];
  }

  return (file.expectedBy ?? 0) > 0 ? ['expected result of {count} scenarios', { count: file.expectedBy ?? 0 }] : null;
}

/** Why a file cannot be deleted now, in words with `{count}`, or null when it can: a step uploads it, or a scenario expects it. */
export function deleteBlocked(file: Pick<E2eTestFile, 'usedBy'> & Partial<Pick<E2eTestFile, 'expectedBy'>>): [string, Record<string, number>] | null {
  if (file.usedBy === 1) {
    return ['Used by 1 scenario step: take it out of that step before deleting it', {}];
  }

  if (file.usedBy > 0) {
    return ['Used by {count} scenario steps: take it out of them before deleting it', { count: file.usedBy }];
  }

  if (file.expectedBy === 1) {
    return ['The expected result of 1 scenario: take it out of that scenario before deleting it', {}];
  }

  return (file.expectedBy ?? 0) > 0 ? ['The expected result of {count} scenarios: take it out of them before deleting it', { count: file.expectedBy ?? 0 }] : null;
}

/** What went wrong with one file of an upload: its name and the reason. */
export type UploadProblem = { name: string; message: string };

/**
 * Uploads `files` one after another with `send`, each on its own: a file larger than `maxBytes` is
 * not sent, and one the server refuses (its quota, a name taken) does not stop the others. Answers
 * how many went up and what went wrong with the rest.
 */
export async function uploadAll(
  files: readonly { name: string; size: number }[],
  maxBytes: number,
  send: (index: number) => Promise<unknown>,
  tooLarge: (name: string) => string,
  messageOf: (error: unknown) => string,
): Promise<{ uploaded: number; problems: UploadProblem[] }> {
  const problems: UploadProblem[] = [];
  let uploaded = 0;

  for (const [index, file] of files.entries()) {
    if (file.size > maxBytes) {
      problems.push({ name: file.name, message: tooLarge(file.name) });
      continue;
    }

    try {
      await send(index);
      uploaded += 1;
    } catch (error) {
      problems.push({ name: file.name, message: messageOf(error) });
    }
  }

  return { uploaded, problems };
}
