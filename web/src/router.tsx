import { useSyncExternalStore, type AnchorHTMLAttributes, type MouseEvent } from 'react';

import { closeForBack, whenOpens } from './components/ui/use-escape.ts';

/** What an entry of the browser's history keeps: its number, and how far down its page was when it was left. */
type Step = { n: number; y?: number };

const listeners = new Set<() => void>();

const step = () => window.history.state as Step | null;

// The page on the screen. Between Back pressed over a dialog and the return to the page under it,
// the browser's address is another page's: whatever renders in that moment must not follow it.
let at = step()?.n ?? 0;
let { pathname: path, search } = window.location;

// How far down the pages left since this one was loaded were: Back changes the entry before it can
// be written to. In that moment over a dialog the browser would also scroll to the other page's place.
const places = new Map<number, number>();
window.history.scrollRestoration = 'manual';

/** Remembers how far down the page on the screen is, also for after a reload. */
function markPlace(): void {
  places.set(at, window.scrollY);
  window.history.replaceState({ n: at, y: window.scrollY } satisfies Step, '');
}

function notify(): void {
  ({ pathname: path, search } = window.location);

  for (const listener of listeners) {
    listener();
  }
}

window.addEventListener('popstate', () => {
  const now = step()?.n ?? 0;
  const close = closeForBack();
  const samePage = window.location.pathname + window.location.search === path + search;

  // An entry with no number is a page the desktop app has just opened, not Back.
  if (close && step() && now !== at) {
    window.history.go(at - now);
  } else if (samePage && now === at) {
    // Back on the page Back was pressed on: only now, because closing may itself go to another page.
    close?.();
  } else if (samePage && step() && now === 0 && at === 1) {
    // From the second entry of the first page (below) to its first: the same page, so Back goes on.
    at = 0;
    window.history.back();
  } else {
    // Also an entry with no number, left by the interface from before there were any.
    places.set(at, window.scrollY);
    at = now;
    notify();
    returnTo(places.get(at) ?? step()?.y ?? 0);
  }
});

window.addEventListener('pagehide', markPlace);

// From the page a tab starts at, Back leaves the interface without a word. Once something opens on it that
// page gets a second entry, so that Back closes what is open there as well.
whenOpens(() => {
  if (at === 0) {
    markPlace();
    at = 1;
    window.history.pushState({ n: at } satisfies Step, '');
  }
});

/** Scrolls to where the page was left, once what it loads has made it long enough; the person's own move ends it. */
function returnTo(y: number): void {
  const until = performance.now() + 3000;
  const entry = at;
  const moved = new AbortController();

  for (const type of ['pointerdown', 'wheel', 'keydown']) {
    window.addEventListener(type, () => moved.abort(), { signal: moved.signal, passive: true });
  }

  function scroll(): void {
    if (moved.signal.aborted) {
      return;
    }

    if (at === entry) {
      window.scrollTo(0, y);

      if (window.scrollY < y - 1 && performance.now() < until) {
        requestAnimationFrame(scroll);

        return;
      }
    }

    moved.abort();
  }

  requestAnimationFrame(scroll);
}

const left = step()?.y;

if (left) {
  // Loaded anew, or come back to from another site.
  returnTo(left);
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);

  return () => listeners.delete(listener);
}

export function navigate(to: string, options: { replace?: boolean } = {}): void {
  if (to === path + search) {
    return;
  }

  if (options.replace) {
    window.history.replaceState(step(), '', to);
    notify();

    return;
  }

  const from = path;
  markPlace();
  at += 1;
  window.history.pushState({ n: at } satisfies Step, '', to);
  notify();

  if (path !== from) {
    window.scrollTo(0, 0);
  }
}

export function usePath(): string {
  return useSyncExternalStore(subscribe, () => path);
}

export function useSearchParams(): URLSearchParams {
  return new URLSearchParams(useSyncExternalStore(subscribe, () => search));
}

/** Sets or removes one query parameter, keeping the path and the others. */
export function setParam(name: string, value: string | null, options: { replace?: boolean } = {}): void {
  const params = new URLSearchParams(search);

  if (value === null || value === '') {
    params.delete(name);
  } else {
    params.set(name, value);
  }

  const text = params.toString();
  navigate(path + (text ? `?${text}` : ''), options);
}

export type Params = Record<string, string>;

/** Matches `/p/:key/settings/:tab?` style patterns; `*` at the end takes the rest. */
export function matchRoute(pattern: string, path: string): Params | null {
  const wanted = pattern.split('/').filter(Boolean);
  const given = path.split('/').filter(Boolean);
  const params: Params = {};

  for (let index = 0; index < wanted.length; index += 1) {
    const part = wanted[index];

    if (part === '*') {
      params.rest = given.slice(index).map(decodeURIComponent).join('/');

      return params;
    }

    const optional = part.endsWith('?');
    const value = given[index];

    if (value === undefined) {
      if (optional) {
        continue;
      }

      return null;
    }

    if (part.startsWith(':')) {
      params[part.slice(1).replace('?', '')] = decodeURIComponent(value);
    } else if (part !== value) {
      return null;
    }
  }

  return given.length > wanted.length ? null : params;
}

type LinkProps = AnchorHTMLAttributes<HTMLAnchorElement> & { href: string };

export function Link({ href, onClick, children, ...rest }: LinkProps) {
  function handle(event: MouseEvent<HTMLAnchorElement>): void {
    onClick?.(event);

    const plain = event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;

    if (event.defaultPrevented || !plain || rest.target === '_blank' || !href.startsWith('/')) {
      return;
    }

    event.preventDefault();
    navigate(href);
  }

  return (
    <a href={href} onClick={handle} {...rest}>
      {children}
    </a>
  );
}
