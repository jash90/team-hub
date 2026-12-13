// pdf.js, fetched only when a PDF is to be drawn: it is a chunk of its own, and so is its
// worker, which Vite emits as a file under /assets (`?url`). The PDF is parsed in that worker
// from bytes the page fetched itself; the server keeps sending it as a download.
import type { PDFDocumentProxy, PDFPageProxy, RenderTask } from 'pdfjs-dist';

import type { PDFWorker } from 'pdfjs-dist';

let library: Promise<typeof import('pdfjs-dist')> | null = null;
// One worker for every PDF on the page: without it each document starts a Web Worker of its own.
let worker: PDFWorker | null = null;

function load(): Promise<typeof import('pdfjs-dist')> {
  library ??= Promise.all([import('pdfjs-dist'), import('pdfjs-dist/build/pdf.worker.min.mjs?url')]).then(([pdfjs, worker]) => {
    pdfjs.GlobalWorkerOptions.workerSrc = worker.default;

    return pdfjs;
  });

  return library;
}

export type OpenPdf = { document: PDFDocumentProxy; destroy: () => void };

/** Opens a PDF from its bytes. The caller calls `destroy` when done, which frees the worker's copy. */
export async function openPdf(blob: Blob): Promise<OpenPdf> {
  const pdfjs = await load();
  // pdf.js takes the buffer over, so each document gets its own copy of the bytes.
  const data = new Uint8Array(await blob.arrayBuffer());
  if (!worker || worker.destroyed) {
    worker = new pdfjs.PDFWorker();
  }

  // A worker passed in stays alive when the document is destroyed.
  const task = pdfjs.getDocument({ data, enableXfa: false, worker });
  const destroy = () => void task.destroy();

  try {
    return { document: await task.promise, destroy };
  } catch (error) {
    destroy();
    throw error;
  }
}

/**
 * Draws `page` on `canvas` at `width` CSS pixels wide, sharp on dense screens. Returns the task,
 * which the caller cancels when the canvas goes away first.
 */
export function drawPage(page: PDFPageProxy, canvas: HTMLCanvasElement, width: number): RenderTask {
  const base = page.getViewport({ scale: 1 });
  const viewport = page.getViewport({ scale: width / base.width });
  const ratio = window.devicePixelRatio || 1;
  canvas.width = Math.floor(viewport.width * ratio);
  canvas.height = Math.floor(viewport.height * ratio);
  canvas.style.aspectRatio = `${viewport.width} / ${viewport.height}`;

  return page.render({ canvas, viewport, transform: ratio === 1 ? undefined : [ratio, 0, 0, ratio, 0, 0] });
}

/** Height over width of a page, for a placeholder of the right shape before it is drawn. */
export function pageShape(page: PDFPageProxy): number {
  const viewport = page.getViewport({ scale: 1 });

  return viewport.height / viewport.width;
}
