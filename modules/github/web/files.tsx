import { useMemo, useState } from 'react';

import { api } from '@/api.ts';
import type { FileChange } from '@/bindings/FileChange.ts';
import type { GithubPrFile } from '@/bindings/GithubPrFile.ts';
import type { GithubPrFiles } from '@/bindings/GithubPrFiles.ts';
import { Icon } from '@/components/icon.tsx';
import { SkeletonRows, Tag } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { useRemote } from '@/session.tsx';

import { initiallyOpen, parsePatch } from './diff.ts';

const CHANGE_TONE: Partial<Record<FileChange, 'green' | 'red' | 'amber'>> = { added: 'green', removed: 'red', renamed: 'amber', copied: 'amber' };

/** The tag of a file's change. Its own keys (`added|file`), because plain `added` and `removed` mean other things elsewhere. */
function changeLabel(change: FileChange): string {
  const key = `${change}|file`;
  const text = t(key);

  return text === key ? change : text;
}

/**
 * The files a pull request changes, each with its unified diff, loaded apart from the rest of the
 * page. Large files start folded so a big pull request does not stall the page.
 */
export function PullFiles({ id, url }: { id: number; url: string }) {
  const files = useRemote(() => api.get<GithubPrFiles>(`/api/m/github/pulls/${id}/files`), [id]);
  // Null until somebody folds or unfolds a file: until then the files that fit start open.
  const [open, setOpen] = useState<Set<string> | null>(null);
  const initial = useMemo(() => initiallyOpen(files.data?.files ?? []), [files.data]);
  const shown = open ?? initial;
  const list = files.data?.files ?? [];
  const added = list.reduce((sum, file) => sum + file.additions, 0);
  const deleted = list.reduce((sum, file) => sum + file.deletions, 0);
  const toggle = (path: string) =>
    setOpen((current) => {
      const next = new Set(current ?? initial);

      if (!next.delete(path)) {
        next.add(path);
      }

      return next;
    });

  return (
    <section className="panel pr-section">
      <header className="panel-head">
        <h2>{t('Files changed')}</h2>
        {files.data && <span className="tab-count">{list.length}</span>}
        {files.data && list.length > 0 && (
          <span className="muted mono">
            +{added} −{deleted}
          </span>
        )}
      </header>
      {files.error && !files.data ? (
        <p className="muted">{t('Read from GitHub, which could not be asked: {reason}', { reason: translateServer(files.error) })}</p>
      ) : !files.data ? (
        <SkeletonRows rows={4} />
      ) : list.length === 0 ? (
        <p className="muted">{t('No files changed.')}</p>
      ) : (
        <>
          {files.data.truncated && (
            <p className="muted">
              {t('Only the first {count} files are shown.', { count: list.length })}{' '}
              <a href={`${url}/files`} target="_blank" rel="noreferrer">
                {t('All of them on GitHub')}
              </a>
            </p>
          )}
          {list.map((file) => (
            <FileDiff key={file.path} file={file} open={shown.has(file.path)} onToggle={() => toggle(file.path)} url={url} />
          ))}
        </>
      )}
    </section>
  );
}

function FileDiff({ file, open, onToggle, url }: { file: GithubPrFile; open: boolean; onToggle: () => void; url: string }) {
  const tone = CHANGE_TONE[file.change];

  return (
    <div className="pr-file">
      <button type="button" className="pr-file-head" onClick={onToggle} aria-expanded={open}>
        <Icon name={open ? 'chevronDown' : 'chevronRight'} size={14} />
        {tone && <Tag tone={tone}>{changeLabel(file.change)}</Tag>}
        <span className="pr-file-path mono" title={file.path}>
          {file.previousPath && file.previousPath !== file.path && <span className="muted">{file.previousPath} → </span>}
          {file.path}
        </span>
        <span className="mono">
          <span className="diff-plus">+{file.additions}</span> <span className="diff-minus">−{file.deletions}</span>
        </span>
      </button>
      {open && <FileBody file={file} url={url} />}
    </div>
  );
}

function FileBody({ file, url }: { file: GithubPrFile; url: string }) {
  const lines = useMemo(() => (file.patch === null ? [] : parsePatch(file.patch)), [file.patch]);

  if (file.patch === null) {
    const why =
      file.omitted === 'no_text_changes'
        ? t('No text changes to show: a binary or empty file, or only its mode changed.')
        : file.omitted === 'no_content_change'
          ? t('Moved without changes to its content.')
          : t('This diff is too large to show here.');

    return (
      <p className="pr-file-note muted">
        {why}{' '}
        {file.omitted === 'too_large' && (
          <a href={`${url}/files`} target="_blank" rel="noreferrer">
            {t('Open on GitHub')}
          </a>
        )}
      </p>
    );
  }

  return (
    <div className="diff" role="table" aria-label={file.path}>
      {lines.map((line, index) =>
        line.kind === 'hunk' ? (
          <div key={index} className="diff-line diff-hunk" role="row">
            <span className="diff-text">{line.text}</span>
          </div>
        ) : line.kind === 'note' ? (
          <div key={index} className="diff-line diff-note" role="row">
            <span className="diff-num" />
            <span className="diff-num" />
            <span className="diff-text">{line.text}</span>
          </div>
        ) : (
          <div key={index} className={`diff-line diff-${line.kind}`} role="row">
            <span className="diff-num">{line.kind === 'add' ? '' : line.oldLine}</span>
            <span className="diff-num">{line.kind === 'del' ? '' : line.newLine}</span>
            <span className="diff-text">
              {line.kind === 'add' ? '+' : line.kind === 'del' ? '-' : ' '}
              {line.text}
            </span>
          </div>
        ),
      )}
    </div>
  );
}
