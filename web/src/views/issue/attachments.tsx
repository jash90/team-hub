// The attachments of an issue as a grid of thumbnails, and a full-screen preview that steps
// through all of them (←/→ and the arrow buttons) without downloading anything. What each file
// shows is decided in `attachment-kind.ts`; every non-image is previewed from bytes the page
// fetches itself, because the server sends it only as a download (see that file).
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import type { PDFDocumentProxy } from 'pdfjs-dist';

import type { OpenPdf } from './pdf.ts';

import type { Attachment } from '../../bindings/Attachment.ts';
import { Icon, type IconName } from '../../components/icon.tsx';
import { AskButton, Button } from '../../components/ui.tsx';
import { Skeleton } from '../../components/ui/skeleton.tsx';
import { useEscape } from '../../components/ui/use-escape.ts';
import { countOf, formatSize, t, timeAgo } from '../../i18n/index.ts';
import { PDF_THUMBNAIL_LIMIT, previewOf, step, tooLarge, type Preview } from './attachment-kind.ts';

const url = (attachment: Attachment) => `/api/attachments/${attachment.id}`;

// The bytes of the last few files, shared by a thumbnail and its preview. Attachments never
// change once uploaded, so an id always means the same bytes.
const CACHE_SIZE = 8;
const cache = new Map<number, Promise<Blob>>();

function bytesOf(attachment: Attachment): Promise<Blob> {
  const hit = cache.get(attachment.id);

  if (hit) {
    cache.delete(attachment.id);
    cache.set(attachment.id, hit);

    return hit;
  }

  const request = fetch(url(attachment), { credentials: 'same-origin' }).then((response) => {
    if (!response.ok) {
      throw new Error(`HTTP ${response.status}`);
    }

    return response.blob();
  });
  request.catch(() => cache.delete(attachment.id));
  cache.set(attachment.id, request);

  while (cache.size > CACHE_SIZE) {
    cache.delete(cache.keys().next().value as number);
  }

  return request;
}

type Load<T> = { state: 'loading' } | { state: 'ready'; value: T } | { state: 'failed' };

/** The file's bytes as a blob URL of `type` (from the allowlist), revoked when unused. */
function useBlobUrl(attachment: Attachment, type: string, enabled: boolean): Load<string> {
  const [load, setLoad] = useState<Load<string>>({ state: 'loading' });

  useEffect(() => {
    if (!enabled) {
      return undefined;
    }

    let live = true;
    let made: string | null = null;
    setLoad({ state: 'loading' });
    bytesOf(attachment).then(
      (blob) => {
        if (live) {
          made = URL.createObjectURL(new Blob([blob], { type }));
          setLoad({ state: 'ready', value: made });
        }
      },
      () => live && setLoad({ state: 'failed' }),
    );

    return () => {
      live = false;

      if (made) {
        URL.revokeObjectURL(made);
      }
    };
  }, [attachment.id, type, enabled]);

  return load;
}

/** An opened PDF, destroyed when the component goes or the file changes. */
function usePdf(attachment: Attachment, enabled: boolean): Load<PDFDocumentProxy> {
  const [load, setLoad] = useState<Load<PDFDocumentProxy>>({ state: 'loading' });

  useEffect(() => {
    if (!enabled) {
      return undefined;
    }

    let live = true;
    let opened: OpenPdf | null = null;
    setLoad({ state: 'loading' });
    bytesOf(attachment)
      .then((blob) => import('./pdf.ts').then((pdf) => pdf.openPdf(blob)))
      .then(
        (pdf) => {
          opened = pdf;

          if (live) {
            setLoad({ state: 'ready', value: pdf.document });
          } else {
            pdf.destroy();
          }
        },
        () => live && setLoad({ state: 'failed' }),
      );

    return () => {
      live = false;
      opened?.destroy();
    };
  }, [attachment.id, enabled]);

  return load;
}

/** pdf.js rejects a page render that was cancelled because its canvas went away: not a failure. */
function cancelled(error: unknown): boolean {
  return error instanceof Error && error.name === 'RenderingCancelledException';
}

function iconOf(preview: Preview): IconName {
  switch (preview.kind) {
    case 'video':
    case 'audio':
      return 'play';
    case 'text':
    case 'pdf':
      return 'page';
    default:
      return 'paperclip';
  }
}

/** The file's type in a word under its icon: its extension, or "FILE". */
function badge(filename: string): string {
  const dot = filename.lastIndexOf('.');
  const extension = dot > 0 ? filename.slice(dot + 1) : '';

  return extension && extension.length <= 5 ? extension.toUpperCase() : t('File').toUpperCase();
}

function IconTile({ attachment, preview }: { attachment: Attachment; preview: Preview }) {
  return (
    <span className="attachment-icon">
      <Icon name={iconOf(preview)} size={28} />
      <span className="attachment-badge">{badge(attachment.filename)}</span>
    </span>
  );
}

// ——— thumbnails ———

function ImageThumb({ attachment, preview }: { attachment: Attachment; preview: Preview }) {
  const blob = useBlobUrl(attachment, preview.type, !preview.direct);
  const [shown, setShown] = useState<'loading' | 'ready' | 'failed'>('loading');
  const src = preview.direct ? url(attachment) : blob.state === 'ready' ? blob.value : null;

  if (shown === 'failed' || blob.state === 'failed') {
    return <IconTile attachment={attachment} preview={{ ...preview, kind: 'none' }} />;
  }

  return (
    <>
      {shown === 'loading' && <Skeleton className="attachment-skeleton" />}
      {/* Never `hidden`: a lazy image that takes no space is never loaded. The skeleton lies over it. */}
      {src && <img src={src} alt="" loading="lazy" decoding="async" className={shown === 'ready' ? undefined : 'attachment-loading'} onLoad={() => setShown('ready')} onError={() => setShown('failed')} />}
    </>
  );
}

function PdfThumb({ attachment, preview }: { attachment: Attachment; preview: Preview }) {
  const pdf = usePdf(attachment, true);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [drawn, setDrawn] = useState<'loading' | 'ready' | 'failed'>('loading');

  useEffect(() => {
    if (pdf.state !== 'ready' || !canvas.current) {
      return undefined;
    }

    let task: { cancel: () => void } | null = null;
    let live = true;
    const target = canvas.current;
    Promise.all([import('./pdf.ts'), pdf.value.getPage(1)])
      .then(([module, page]) => {
        if (!live) {
          return undefined;
        }

        const render = module.drawPage(page, target, 200);
        task = render;

        return render.promise;
      })
      .then(
        () => live && setDrawn('ready'),
        (error: unknown) => live && !cancelled(error) && setDrawn('failed'),
      );

    return () => {
      live = false;
      task?.cancel();
    };
  }, [pdf]);

  if (pdf.state === 'failed' || drawn === 'failed') {
    return <IconTile attachment={attachment} preview={preview} />;
  }

  return (
    <>
      {drawn !== 'ready' && <Skeleton className="attachment-skeleton" />}
      <canvas ref={canvas} className="attachment-page" hidden={drawn !== 'ready'} />
    </>
  );
}

function Thumb({ attachment }: { attachment: Attachment }) {
  const preview = previewOf(attachment.filename, attachment.mime);

  if (tooLarge(preview, attachment.size) === 'file') {
    return <IconTile attachment={attachment} preview={preview} />;
  }

  switch (preview.kind) {
    case 'image':
    case 'svg':
      return <ImageThumb attachment={attachment} preview={preview} />;
    case 'pdf':
      return attachment.size <= PDF_THUMBNAIL_LIMIT ? <PdfThumb attachment={attachment} preview={preview} /> : <IconTile attachment={attachment} preview={preview} />;
    default:
      return <IconTile attachment={attachment} preview={preview} />;
  }
}

/** The grid of an issue's attachments; a click on one opens the preview on it. */
export function AttachmentGrid({ attachments, uploaderName, onDelete }: { attachments: Attachment[]; uploaderName: (id: number | null) => string; onDelete?: (attachment: Attachment) => Promise<void> }) {
  const [openId, setOpenId] = useState<number | null>(null);
  const buttons = useRef(new Map<number, HTMLButtonElement>());
  const opener = useRef<number | null>(null);

  function close() {
    const back = opener.current;
    setOpenId(null);
    // Focus goes back to the thumbnail the preview was opened from, or to the one it ended on.
    requestAnimationFrame(() => (buttons.current.get(back ?? -1) ?? buttons.current.values().next().value)?.focus());
  }

  // A file deleted (here, or live from someone else) while its preview is open closes the
  // preview; focus goes back to the thumbnail it was opened from, or to the first one.
  const index = attachments.findIndex((attachment) => attachment.id === openId);
  useEffect(() => {
    if (openId !== null && index === -1) {
      close();
    }
  }, [openId, index]);

  return (
    <>
      <ul className="attachment-grid">
        {attachments.map((attachment) => (
          <li key={attachment.id} className="attachment-tile">
            <button
              type="button"
              className="attachment-open"
              ref={(element) => {
                if (element) {
                  buttons.current.set(attachment.id, element);
                } else {
                  buttons.current.delete(attachment.id);
                }
              }}
              onClick={() => {
                opener.current = attachment.id;
                setOpenId(attachment.id);
              }}
              aria-label={t('Preview {name}', { name: attachment.filename })}
              title={`${attachment.filename} · ${formatSize(attachment.size)} · ${uploaderName(attachment.uploaderId)} · ${timeAgo(attachment.createdAt)}`}
            >
              <span className="attachment-thumb">
                <Thumb attachment={attachment} />
              </span>
              <span className="attachment-name">{attachment.filename}</span>
              <span className="attachment-meta muted">
                {formatSize(attachment.size)} · {timeAgo(attachment.createdAt)}
              </span>
            </button>
            {onDelete && (
              <AskButton
                className="attachment-delete"
                size="sm"
                variant="ghost"
                icon="trash"
                aria-label={t('Delete {name}', { name: attachment.filename })}
                question={{ title: t('Delete “{name}”?', { name: attachment.filename }), body: t('The file is removed for good.'), confirm: t('Delete') }}
                onConfirm={() => onDelete(attachment)}
              />
            )}
          </li>
        ))}
      </ul>
      {index !== -1 && (
        <Lightbox
          attachments={attachments}
          index={index}
          uploaderName={uploaderName}
          onMove={(next) => {
            opener.current = attachments[next].id;
            setOpenId(attachments[next].id);
          }}
          onClose={close}
        />
      )}
    </>
  );
}

// ——— the preview ———

function Lightbox({ attachments, index, uploaderName, onMove, onClose }: { attachments: Attachment[]; index: number; uploaderName: (id: number | null) => string; onMove: (index: number) => void; onClose: () => void }) {
  const attachment = attachments[index];
  const count = attachments.length;
  const closeButton = useRef<HTMLButtonElement>(null);
  const latest = useRef({ index, count, onMove });
  latest.current = { index, count, onMove };
  useEscape(onClose);

  useEffect(() => {
    closeButton.current?.focus();
    const previous = document.body.style.overflow;
    document.body.style.overflow = 'hidden';

    function onKey(event: KeyboardEvent) {
      const { index: at, count: total, onMove: move } = latest.current;
      const target = event.target as HTMLElement | null;

      // Arrows keep working inside a video's or audio's controls (seek, volume).
      if (event.altKey || event.ctrlKey || event.metaKey || target?.closest('video, audio, input, textarea, select')) {
        return;
      }

      if (event.key === 'ArrowRight' && total > 1) {
        event.preventDefault();
        move(step(at, total, 1));
      } else if (event.key === 'ArrowLeft' && total > 1) {
        event.preventDefault();
        move(step(at, total, -1));
      }
    }

    window.addEventListener('keydown', onKey);

    return () => {
      window.removeEventListener('keydown', onKey);
      document.body.style.overflow = previous;
    };
  }, []);

  return createPortal(
    <div className="lightbox" role="dialog" aria-modal="true" aria-label={t('Preview of {name}', { name: attachment.filename })} onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <header className="lightbox-head">
        <div className="lightbox-title">
          <strong title={attachment.filename}>{attachment.filename}</strong>
          <span className="lightbox-meta">
            {formatSize(attachment.size)} · {uploaderName(attachment.uploaderId)} · {timeAgo(attachment.createdAt)}
          </span>
        </div>
        <span className="lightbox-count" aria-live="polite">
          {index + 1} / {count}
        </span>
        <a className="button button-default button-md lightbox-download" href={url(attachment)} download={attachment.filename}>
          <Icon name="download" /> <span>{t('Download')}</span>
        </a>
        <button ref={closeButton} type="button" className="button button-ghost button-md button-icon" aria-label={t('Close')} onClick={onClose}>
          <Icon name="x" />
        </button>
      </header>
      <div className="lightbox-stage" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
        {count > 1 && <Button className="lightbox-nav lightbox-prev" variant="ghost" icon="chevronLeft" aria-label={t('Previous attachment')} onClick={() => onMove(step(index, count, -1))} />}
        <Viewer key={attachment.id} attachment={attachment} />
        {count > 1 && <Button className="lightbox-nav lightbox-next" variant="ghost" icon="chevronRight" aria-label={t('Next attachment')} onClick={() => onMove(step(index, count, 1))} />}
      </div>
    </div>,
    document.body,
  );
}

function NoPreview({ attachment, children }: { attachment: Attachment; children?: ReactNode }) {
  const preview = previewOf(attachment.filename, attachment.mime);

  return (
    <div className="lightbox-none">
      <IconTile attachment={attachment} preview={preview} />
      <p>{children ?? t('No preview')}</p>
      <a className="button button-primary button-md" href={url(attachment)} download={attachment.filename}>
        <Icon name="download" /> {t('Download')}
      </a>
    </div>
  );
}

function Failed({ attachment }: { attachment: Attachment }) {
  return <NoPreview attachment={attachment}>{t('The preview could not be loaded.')}</NoPreview>;
}

function Viewer({ attachment }: { attachment: Attachment }) {
  const preview = previewOf(attachment.filename, attachment.mime);
  const large = tooLarge(preview, attachment.size);

  if (large) {
    return <NoPreview attachment={attachment}>{t('The file is too large to preview ({size}).', { size: formatSize(attachment.size) })}</NoPreview>;
  }

  switch (preview.kind) {
    case 'image':
    case 'svg':
      return <ImageView attachment={attachment} preview={preview} />;
    case 'pdf':
      return <PdfView attachment={attachment} />;
    case 'text':
      return <TextView attachment={attachment} />;
    case 'video':
    case 'audio':
      return <MediaView attachment={attachment} preview={preview} />;
    default:
      return <NoPreview attachment={attachment} />;
  }
}

function StageSkeleton() {
  return <Skeleton className="lightbox-skeleton" />;
}

function ImageView({ attachment, preview }: { attachment: Attachment; preview: Preview }) {
  const blob = useBlobUrl(attachment, preview.type, !preview.direct);
  const [shown, setShown] = useState<'loading' | 'ready' | 'failed'>('loading');
  const src = preview.direct ? url(attachment) : blob.state === 'ready' ? blob.value : null;

  if (shown === 'failed' || blob.state === 'failed') {
    return <Failed attachment={attachment} />;
  }

  return (
    <>
      {shown === 'loading' && <StageSkeleton />}
      {src && <img className="lightbox-image" src={src} alt={attachment.filename} hidden={shown !== 'ready'} onLoad={() => setShown('ready')} onError={() => setShown('failed')} />}
    </>
  );
}

function MediaView({ attachment, preview }: { attachment: Attachment; preview: Preview }) {
  const blob = useBlobUrl(attachment, preview.type, true);
  const [failed, setFailed] = useState(false);

  if (failed || blob.state === 'failed') {
    return <NoPreview attachment={attachment}>{t('This browser cannot play the file.')}</NoPreview>;
  }

  if (blob.state === 'loading') {
    return <StageSkeleton />;
  }

  return preview.kind === 'video' ? (
    <video className="lightbox-video" src={blob.value} controls onError={() => setFailed(true)} />
  ) : (
    <audio className="lightbox-audio" src={blob.value} controls onError={() => setFailed(true)} />
  );
}

function TextView({ attachment }: { attachment: Attachment }) {
  const [load, setLoad] = useState<Load<string>>({ state: 'loading' });

  useEffect(() => {
    let live = true;
    bytesOf(attachment)
      .then((blob) => blob.arrayBuffer())
      .then(
        (buffer) => live && setLoad({ state: 'ready', value: new TextDecoder('utf-8').decode(buffer) }),
        () => live && setLoad({ state: 'failed' }),
      );

    return () => {
      live = false;
    };
  }, [attachment.id]);

  if (load.state === 'failed') {
    return <Failed attachment={attachment} />;
  }

  if (load.state === 'loading') {
    return <StageSkeleton />;
  }

  // Plain text only: React writes it as text, so markup in the file is never interpreted.
  return <pre className="lightbox-text">{load.value}</pre>;
}

function PdfView({ attachment }: { attachment: Attachment }) {
  const pdf = usePdf(attachment, true);
  const [shape, setShape] = useState<number | null>(null);

  useEffect(() => {
    if (pdf.state !== 'ready') {
      return;
    }

    let live = true;
    Promise.all([import('./pdf.ts'), pdf.value.getPage(1)]).then(
      ([module, page]) => live && setShape(module.pageShape(page)),
      () => live && setShape(1.414),
    );

    return () => {
      live = false;
    };
  }, [pdf]);

  if (pdf.state === 'failed') {
    return <Failed attachment={attachment} />;
  }

  if (pdf.state === 'loading' || shape === null) {
    return <StageSkeleton />;
  }

  return (
    <div className="lightbox-pdf" tabIndex={0} aria-label={countOf(pdf.value.numPages, 'page', 'pages')}>
      {Array.from({ length: pdf.value.numPages }, (_, page) => (
        <PdfPage key={page} document={pdf.value} number={page + 1} shape={shape} />
      ))}
    </div>
  );
}

const PAGE_WIDTH = 860;

/** One page, drawn when it scrolls near the view, so a long PDF does not draw every page up front. */
function PdfPage({ document, number, shape }: { document: PDFDocumentProxy; number: number; shape: number }) {
  const box = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [near, setNear] = useState(number === 1);
  const [drawn, setDrawn] = useState<'waiting' | 'ready' | 'failed'>('waiting');

  useEffect(() => {
    if (near || !box.current) {
      return undefined;
    }

    const observer = new IntersectionObserver((entries) => entries.some((entry) => entry.isIntersecting) && setNear(true), { rootMargin: '600px 0px' });
    observer.observe(box.current);

    return () => observer.disconnect();
  }, [near]);

  useEffect(() => {
    if (!near || !canvas.current) {
      return undefined;
    }

    let live = true;
    let task: { cancel: () => void } | null = null;
    const target = canvas.current;
    const width = Math.min(PAGE_WIDTH, (box.current?.clientWidth ?? PAGE_WIDTH) || PAGE_WIDTH);
    Promise.all([import('./pdf.ts'), document.getPage(number)])
      .then(([module, page]) => {
        if (!live) {
          return undefined;
        }

        const render = module.drawPage(page, target, width);
        task = render;

        return render.promise;
      })
      .then(
        () => live && setDrawn('ready'),
        (error: unknown) => live && !cancelled(error) && setDrawn('failed'),
      );

    return () => {
      live = false;
      task?.cancel();
    };
  }, [near, document, number]);

  return (
    <div className="lightbox-pdf-page" ref={box} style={drawn === 'ready' ? undefined : { aspectRatio: `1 / ${shape}` }}>
      {drawn === 'waiting' && <Skeleton className="lightbox-page-skeleton" />}
      {drawn === 'failed' && <p className="muted">{t('Page {number} could not be drawn.', { number })}</p>}
      <canvas ref={canvas} hidden={drawn !== 'ready'} aria-label={t('Page {number}', { number })} />
    </div>
  );
}
