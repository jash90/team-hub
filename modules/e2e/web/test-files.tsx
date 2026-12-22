// Test files of a project (TEAM-89): the section of Project settings → Tests that lists them, uploads
// new ones and deletes those no scenario step uses. The built-in upload step of the library uploads
// one of them on the runner (`docs/e2e-jobs.md` → "Test files").
import { useRef, useState } from 'react';

import { api, errorMessage } from '@/api.ts';
import type { E2eTestFile } from '@/bindings/E2eTestFile.ts';
import type { E2eTestFiles } from '@/bindings/E2eTestFiles.ts';
import type { Project } from '@/bindings/Project.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, ConfirmDialog, ErrorNote, SettingsCard, SkeletonRows, nameShown, toast } from '@/components/ui.tsx';
import { formatDateTime, formatSize, t, timeAgo } from '@/i18n/index.ts';
import { useRemote } from '@/session.tsx';

import { deleteBlocked, expectation, testFileEvent, testFilePath, testFilesPath, uploadAll, usage, type UploadProblem } from './test-files.ts';

/** One file: its name a download link, what it is, and, for who edits, deleting it unless a step uses it or a scenario expects it. */
export function FileRow({ file, canEdit, onDelete }: { file: E2eTestFile; canEdit: boolean; onDelete: () => void }) {
  const [phrase, vars] = usage(file);
  const expected = expectation(file);
  const blocked = deleteBlocked(file);

  return (
    <li className="e2e-test-file">
      <Icon name="paperclip" size={14} />
      <a className="e2e-test-file-name" href={testFilePath(file.id)} download={file.name}>
        {file.name}
      </a>
      <span className="muted" title={formatDateTime(file.createdAt)}>
        {[formatSize(file.size), file.uploadedBy && nameShown(file.uploadedBy), timeAgo(file.createdAt), t(phrase, vars), expected ? t(expected[0], expected[1]) : ''].filter(Boolean).join(' · ')}
      </span>
      {canEdit && (
        <span className="e2e-test-file-actions" title={blocked ? t(blocked[0], blocked[1]) : undefined}>
          <Button size="sm" variant="ghost" icon="trash" aria-label={t('Delete “{name}”', { name: file.name })} disabled={blocked !== null} onClick={onDelete} />
        </span>
      )}
    </li>
  );
}

/** The project's test files: for anyone who sees the project; uploading and deleting take editing it. */
export function TestFiles({ project }: { project: Project }) {
  const files = useRemote(() => api.get<E2eTestFiles>(testFilesPath(project.key)), [project.key], testFileEvent(project.id));
  const input = useRef<HTMLInputElement>(null);
  const [uploading, setUploading] = useState(false);
  const [problems, setProblems] = useState<UploadProblem[]>([]);
  const [deleting, setDeleting] = useState<E2eTestFile | null>(null);

  async function upload(list: FileList | null): Promise<void> {
    const picked = Array.from(list ?? []);

    if (picked.length === 0 || !files.data) {
      return;
    }

    setUploading(true);

    try {
      const done = await uploadAll(
        picked,
        files.data.maxBytes,
        (index) => api.upload(testFilesPath(project.key), picked[index]),
        (name) => t('{name} is larger than {size}, the most a test file may be', { name, size: formatSize(files.data?.maxBytes ?? 0) }),
        errorMessage,
      );
      setProblems(done.problems);

      if (done.uploaded > 0) {
        toast(t('Test files uploaded: {count}', { count: done.uploaded }));
      }

      await files.reload();
    } finally {
      setUploading(false);
    }
  }

  return (
    <SettingsCard
      title={t('Test files')}
      lead={t('Files a scenario uploads into the app, such as an invoice or a spreadsheet: the upload step of the library names one, and the runner puts it in fixtures/ of team-hub’s own suite before the run. They count toward the organization’s storage and are kept until someone deletes them.')}
      action={
        files.data?.canEdit ? (
          <Button size="sm" icon="upload" disabled={uploading} onClick={() => input.current?.click()}>
            {t('Upload files')}
          </Button>
        ) : undefined
      }
    >
      {files.error && <ErrorNote message={files.error} />}
      {!files.data && !files.error && <SkeletonRows rows={2} />}
      {files.data && (
        <>
          {files.data.files.length === 0 ? (
            <p className="muted">{t('No test file yet.')}</p>
          ) : (
            <ul className="e2e-test-files">
              {files.data.files.map((file) => (
                <FileRow key={file.id} file={file} canEdit={files.data?.canEdit ?? false} onDelete={() => setDeleting(file)} />
              ))}
            </ul>
          )}
          {problems.map((problem) => (
            <p key={problem.name} className="e2e-library-warning">
              {t('{name} was not uploaded: {reason}', { name: problem.name, reason: problem.message })}
            </p>
          ))}
          <p className="muted">{t('At most {size} a file; a name is a plain file name that does not start with a dot.', { size: formatSize(files.data.maxBytes) })}</p>
        </>
      )}
      <input ref={input} type="file" multiple hidden aria-label={t('Upload files')} onChange={(event) => void upload(event.target.files).then(() => (event.target.value = ''))} />
      {deleting && (
        <ConfirmDialog
          title={t('Delete “{name}”?', { name: deleting.name })}
          body={t('The file goes from team-hub. Runs that uploaded it keep its name.')}
          confirm={t('Delete')}
          danger
          onConfirm={async () => {
            try {
              await api.del(testFilePath(deleting.id));
              toast(t('Test file deleted'));
              await files.reload();
            } catch (error) {
              toast(errorMessage(error), 'error');
            }

            setDeleting(null);
          }}
          onClose={() => setDeleting(null)}
        />
      )}
    </SettingsCard>
  );
}
