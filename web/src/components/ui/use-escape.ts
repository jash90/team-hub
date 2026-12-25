import { useEffect, useRef } from 'react';

type Open = { close: () => void; back: boolean };

/** What Escape closes, outermost first: a drawer, the dialog over it, the popover in that. */
const open: Open[] = [];

window.addEventListener(
  'keydown',
  (event) => {
    const innermost = open[open.length - 1];

    if (event.key === 'Escape' && innermost) {
      event.stopPropagation();
      innermost.close();
    }
  },
  true,
);

let onOpen = (): void => undefined;

/** Has the router told whenever something opens that Back is to close. */
export function whenOpens(tell: () => void): void {
  onOpen = tell;
}

/** Puts something on top of what is open; the result takes it away. */
export function opens(entry: Open): () => void {
  open.push(entry);

  if (entry.back) {
    onOpen();
  }

  return () => void open.splice(open.indexOf(entry), 1);
}

/** Closes what Back closes instead of leaving the page: the innermost of what is open. Null when Back is to leave. */
export function closeForBack(): (() => void) | null {
  const innermost = open[open.length - 1];

  return innermost?.back ? innermost.close : null;
}

/**
 * Calls `onEscape` when Escape is pressed, before anything underneath sees the key. Of the
 * things that are open at once, only the innermost hears it: Escape in a list of choices
 * closes the list, not the dialog whose form it belongs to. The browser's Back does the same
 * (`router.tsx`), unless `back` is false: for what has an address of its own, which Back leaves anyway.
 */
export function useEscape(onEscape: () => void, active = true, back = true): void {
  const latest = useRef(onEscape);
  latest.current = onEscape;

  useEffect(() => {
    if (!active) {
      return undefined;
    }

    // Its place is decided when it opens; a new `onEscape` on a later render does not move it.
    return opens({ close: () => latest.current(), back });
  }, [active, back]);
}
