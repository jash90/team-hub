import { t } from './i18n/index.ts';
import { translateServer } from './i18n/server.ts';
import type { Standing } from './live.ts';

/** A refusal from the server. `message` is in the language of the interface: the server's English is translated on arrival. */
export class ApiError extends Error {
  status: number;
  code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
  }
}

let csrfToken: string | null = null;

export function setCsrf(token: string | null): void {
  csrfToken = token;
}

/**
 * The organization this tab shows, from its bootstrap, sent with every request (`X-Org`). Kept in
 * memory only: a tab that loads again learns it anew, so it never names one its session has left.
 */
let shownOrg: number | null = null;

export function setShownOrg(id: number | null): void {
  shownOrg = id;
}

/** The refusal of a request from a tab whose session acts in another organization now. */
export const ORG_CHANGED = 'org_changed';

let orgChanged: (() => void) | null = null;

/**
 * Who is told that this tab's session moved to another organization (in another tab, or by a
 * link). The tab does not load again by itself: whatever someone typed and has not saved stays
 * on screen until they choose to reload. Without anyone listening, the page loads again.
 */
export function onOrgChanged(listener: (() => void) | null): void {
  orgChanged = listener;
}

let sessionEnded: (() => void) | null = null;

/** Who is told that this tab's session is over, or somebody else's now (TEAM-195): signed out, or in again as another person, in another tab. */
export function onSessionEnded(listener: (() => void) | null): void {
  sessionEnded = listener;
}

export function tellSessionEnded(): void {
  sessionEnded?.();
}

/** The refusal of a write to an organization that is to be deleted (TEAM-63) or suspended (TEAM-178). */
export const ORG_FROZEN = 'org_frozen';

let orgFrozen: (() => void) | null = null;

/**
 * Who is told that a write was refused because the organization is to be deleted or suspended: the
 * page loads the organization again, and shows that its data can only be read.
 */
export function onOrgFrozen(listener: (() => void) | null): void {
  orgFrozen = listener;
}

/** The refusal of a password by organizations that let their members in only with a company account (TEAM-220). */
export const SSO_REQUIRED = 'sso_required';

/** Which organizations those are and whose password it was, with the password itself where the refused request carried it. */
export type CompanyAsked = { email: string; organizations: { id: number; name: string }[]; password: string };

let companyAsked: ((asked: CompanyAsked) => void) | null = null;

/** Who shows the way to the company's page, in place of the page whose request was refused. */
export function onCompanyAsked(listener: ((asked: CompanyAsked) => void) | null): void {
  companyAsked = listener;
}

type ErrorBody = { error?: { code?: string; message?: string; about?: Omit<CompanyAsked, 'password'> } };

function parse(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

async function send<T>(method: string, path: string, body?: BodyInit, headers: Record<string, string> = {}, password = ''): Promise<T> {
  if (csrfToken && method !== 'GET') {
    headers['x-csrf-token'] = csrfToken;
  }

  if (shownOrg !== null) {
    headers['x-org'] = String(shownOrg);
  }

  // Chromium answers equal requests that may be cached one after another, those of all tabs together: while
  // changes keep coming, several tabs ask faster than that, and a new one waits behind them, blank.
  const response = await fetch(path, { method, headers, body, credentials: 'same-origin', cache: 'no-store' }).catch(() => {
    // The browser's own words for it are English and short.
    throw new Error(t('No connection to the server. Check the internet connection and try again.'));
  });
  const text = await response.text();
  const data = text ? parse(text) : null;

  if (!response.ok) {
    const error = (data as ErrorBody | null)?.error;

    // The session was switched to another organization (in another tab): what this one shows,
    // its live stream too, belongs to the old one. The request is refused either way; the
    // person is told, and reloads once they have kept what they typed.
    if (response.status === 409 && error?.code === ORG_CHANGED) {
      if (orgChanged) {
        orgChanged();
      } else {
        window.location.reload();
      }
    }

    if (response.status === 423 && error?.code === ORG_FROZEN) {
      orgFrozen?.();
    }

    if (error?.code === SSO_REQUIRED && error.about) {
      companyAsked?.({ ...error.about, password });
    }

    // The server's own messages are English; this is the one place they all come through.
    const message = error?.message ? translateServer(error.message) : typeof data === 'string' && data ? data : response.statusText;

    throw new ApiError(response.status, error?.code ?? 'error', message);
  }

  return data as T;
}

/** How long the server gets to say whether the session is good. */
const STANDING_MS = 10_000;

/**
 * What the server says of this tab's session, in the organization it shows. Asked by the live
 * connection while it is away, so nothing here loads the page again or counts as a refused request. Only
 * the server's own words end a session: a 403 can also be a proxy's.
 */
export async function standing(): Promise<Standing> {
  try {
    const headers: Record<string, string> = shownOrg === null ? {} : { 'x-org': String(shownOrg) };
    const response = await fetch('/api/org', { headers, credentials: 'same-origin', cache: 'no-store', signal: AbortSignal.timeout(STANDING_MS) });

    if (response.ok) {
      return 'in';
    }

    const code = (parse(await response.text()) as ErrorBody | null)?.error?.code;

    return code === ORG_CHANGED ? 'moved' : code === 'unauthorized' || code === 'no_organization' ? 'out' : 'unknown';
  } catch {
    return 'unknown';
  }
}

/** Tells whoever listens that the session acts in another organization now. */
export function tellOrgChanged(): void {
  orgChanged?.();
}

function json<T>(method: string, path: string, body: unknown): Promise<T> {
  const { password } = (body ?? {}) as { password?: unknown };

  return send<T>(method, path, JSON.stringify(body), { 'content-type': 'application/json' }, typeof password === 'string' ? password : '');
}

export const api = {
  get: <T>(path: string) => send<T>('GET', path),
  post: <T>(path: string, body: unknown = {}) => json<T>('POST', path, body),
  patch: <T>(path: string, body: unknown) => json<T>('PATCH', path, body),
  put: <T>(path: string, body: unknown) => json<T>('PUT', path, body),
  del: <T>(path: string) => send<T>('DELETE', path),
  /** The file is the request body; its name travels in a header. */
  upload: <T>(path: string, file: File) =>
    send<T>('POST', path, file, { 'content-type': file.type || 'application/octet-stream', 'x-filename': encodeURIComponent(file.name) }),
};

/** `?a=1&b=two`, skipping empty values. */
export function query(params: Record<string, string | number | boolean | null | undefined>): string {
  const search = new URLSearchParams();

  for (const [key, value] of Object.entries(params)) {
    if (value !== null && value !== undefined && value !== '') {
      search.set(key, String(value));
    }
  }

  const text = search.toString();

  return text ? `?${text}` : '';
}

/** Whether asking again may well succeed: the server could not be reached, or is not itself for a moment. */
export function passing(error: unknown): boolean {
  return !(error instanceof ApiError) || error.status >= 500 || error.status === 429;
}

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
