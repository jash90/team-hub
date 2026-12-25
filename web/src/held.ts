// A long text somebody may be reading (TEAM-195): when it changes elsewhere it is not replaced under
// their eyes. The page says that there is a newer version, and shows it when they ask.
import { useState } from 'react';

type Held<T> = { id: number; value: T };

/**
 * What to show once `latest` is there: the version held, or the latest when holding on serves nobody.
 * That is when another document is open now, when the text is the same (what else is known of it may
 * have changed), when there was nothing to read, and when the new text was `written` on this page.
 * To somebody `editing`, also an empty text is one they began from.
 */
export function heldOr<T>(held: Held<T>, id: number, latest: T, textOf: (value: T) => string, written: string | null, editing = false): Held<T> {
  const shown = textOf(held.value);
  const text = textOf(latest);

  return held.id !== id || shown === text || (shown.trim() === '' && !editing) || text === written ? { id, value: latest } : held;
}

export type HeldText<T> = {
  /** The version on screen. */
  shown: T;
  /** Whether to say that there is a newer one: until it is shown, or that was closed. */
  newer: boolean;
  /** Shows the latest there is when the page is next drawn, which may have been loaded since. */
  show: () => void;
  /** Closes the notification; the next version brings it back. */
  close: () => void;
  /** Says that `text` is about to be saved from this page, so that it is shown as soon as it is there. */
  writing: (text: string) => void;
};

/**
 * Holds on to the version of the document `id` that is on screen while newer ones arrive as `latest`.
 * `start` is the version a draft kept from an earlier visit began from.
 */
export function useHeld<T>(id: number, latest: T, textOf: (value: T) => string, editing = false, start?: T): HeldText<T> {
  // Nothing, before the latest is taken.
  const [held, setHeld] = useState<Held<T> | null>(start === undefined ? null : { id, value: start });
  const [written, setWritten] = useState<string | null>(null);
  const [closed, setClosed] = useState<string | null>(null);
  const next = held ? heldOr(held, id, latest, textOf, written, editing) : { id, value: latest };

  if (next.id !== held?.id || next.value !== held.value) {
    setHeld(next);
  }

  const text = textOf(latest);

  return {
    shown: next.value,
    newer: textOf(next.value) !== text && closed !== text,
    show: () => setHeld(null),
    close: () => setClosed(text),
    writing: setWritten,
  };
}
