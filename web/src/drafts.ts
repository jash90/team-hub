// Texts somebody typed and has not sent yet, so that going to another page and coming back costs
// none of them. In the page's memory only: they are not left behind on a shared computer.
import { useSyncExternalStore } from 'react';

import { t } from './i18n/index.ts';

const drafts = new Map<string, unknown>();
const listeners = new Set<() => void>();

// Loading the page anew, or closing it, would lose them: the browser asks first.
const warn = (event: BeforeUnloadEvent) => event.preventDefault();

/** The draft under `key`, which names what it belongs to by its id in the database, or null. */
export function keptDraft<T>(key: string): T | null {
  return (drafts.get(key) as T | undefined) ?? null;
}

/** Keeps `draft` under `key`; null lets it go. */
export function keepDraft(key: string, draft: unknown): void {
  if (draft === null) {
    drafts.delete(key);
  } else {
    drafts.set(key, draft);
  }

  if (drafts.size > 0) {
    // The same listener once more changes nothing.
    window.addEventListener('beforeunload', warn);
  } else {
    window.removeEventListener('beforeunload', warn);
  }

  for (const listener of listeners) {
    listener();
  }
}

/**
 * Runs `change`, after which the person is signed out or in another organization and the page loads
 * anew. With drafts it asks before, while they can still be sent, and the browser then does not ask
 * again. False when the person stays: nothing has changed.
 */
export async function changeSession(change: () => Promise<unknown>): Promise<boolean> {
  if (drafts.size > 0 && !window.confirm(t('What you typed and have not sent yet will be lost. Continue?'))) {
    return false;
  }

  await change();
  drafts.clear();
  window.removeEventListener('beforeunload', warn);

  return true;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);

  return () => listeners.delete(listener);
}

/** The draft under `key`, and what replaces it (null lets it go). */
export function useDraft<T>(key: string): [T | null, (draft: T | null) => void] {
  return [useSyncExternalStore(subscribe, () => keptDraft<T>(key)), (draft) => keepDraft(key, draft)];
}
