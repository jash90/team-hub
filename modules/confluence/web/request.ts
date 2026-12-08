// What an import from Confluence asks the server for, from the settings page and from the New space
// dialog. Kept free of JSX and of runtime imports so that `npm test` can read it.
import type { ConfluenceImportMode } from '@/bindings/ConfluenceImportMode.ts';
import type { ConfluenceImportReport } from '@/bindings/ConfluenceImportReport.ts';
import type { ConfluenceImportRequest } from '@/bindings/ConfluenceImportRequest.ts';

/** What a key of a knowledge base space looks like. */
export const SPACE_KEY = /^[A-Z][A-Z0-9]{1,9}$/;

/** The key a new space gets unless another is typed: the Confluence space's, when it can be one here. */
export function suggestedKey(spaceKey: string | null): string {
  const key = (spaceKey ?? '').toUpperCase();

  return SPACE_KEY.test(key) ? key : '';
}

/**
 * The body of `POST /api/m/confluence/import`. Without a mode (the settings page) the space stays a
 * mirror, as before; `copy` lets go of Confluence once the pages are copied, `sync` keeps the new
 * space in sync both ways.
 */
export function importRequest(
  spaceKey: string,
  targetSpaceKey: string,
  mode: ConfluenceImportMode | null,
  limits: { rootPageId?: string; exclude?: string[] } = {},
): ConfluenceImportRequest {
  const rootPageId = limits.rootPageId?.trim();
  const body: ConfluenceImportRequest = { spaceKey, targetSpaceKey, ...(rootPageId ? { rootPageId } : {}), ...(limits.exclude ? { exclude: limits.exclude } : {}) };

  return mode ? { ...body, mode } : body;
}

/** A space the New space dialog made opens at once, unless pages were left out: the dialog lists them first. */
export function opensAtOnce(report: Pick<ConfluenceImportReport, 'failed' | 'tie'>): boolean {
  return report.failed.length === 0 && report.tie !== 'kept';
}

/**
 * Runs `work` (an import the New space dialog started), telling `busy` that it runs and, however it
 * ends, that it no longer does: meanwhile the dialog keeps its other ways and its closing locked.
 */
export async function whileBusy<T>(busy: (running: boolean) => void, work: () => Promise<T>): Promise<T> {
  busy(true);

  try {
    return await work();
  } finally {
    busy(false);
  }
}
