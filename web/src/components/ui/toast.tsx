import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';

import { errorMessage } from '../../api.ts';
import { t } from '../../i18n/index.ts';
import { Icon } from '../icon.tsx';

/** A way back from what the toast reports, e.g. "Undo". */
type ToastAction = { label: string; run: () => void };
/** One with `onClose` stays until it is closed; the others go by themselves. */
type Toast = { id: number; text: string; kind: 'info' | 'error'; action?: ToastAction; onClose?: () => void };

let toasts: Toast[] = [];
let nextToast = 1;
const toastListeners = new Set<() => void>();

function publishToasts(next: Toast[]): void {
  toasts = next;

  for (const listener of toastListeners) {
    listener();
  }
}

function dismiss(id: number): void {
  publishToasts(toasts.filter((item) => item.id !== id));
}

export function toast(text: string, kind: Toast['kind'] = 'info', action?: ToastAction): void {
  const id = nextToast++;
  publishToasts([...toasts, { id, text, kind, action }]);
  // A toast with something to click stays long enough to reach it.
  window.setTimeout(() => dismiss(id), kind === 'error' || action ? 7000 : 3500);
}

/**
 * A notification that stays while this is mounted: something the person should know of, without
 * being taken off what they read or write (TEAM-195). `onClose` is called when they close it; whoever
 * shows it stops then.
 */
export function StandingToast({ text, action, onClose }: { text: string; action?: ToastAction; onClose: () => void }) {
  const latest = useRef({ action, onClose });
  latest.current = { action, onClose };
  const label = action?.label;

  useEffect(() => {
    const id = nextToast++;

    publishToasts([
      ...toasts,
      { id, text, kind: 'info', action: label === undefined ? undefined : { label, run: () => latest.current.action?.run() }, onClose: () => latest.current.onClose() },
    ]);

    return () => dismiss(id);
  }, [text, label]);

  return null;
}

export function Toaster() {
  const items = useSyncExternalStore(
    (listener) => {
      toastListeners.add(listener);

      return () => toastListeners.delete(listener);
    },
    () => toasts,
  );

  const standing = items.filter((item) => item.onClose);

  return (
    <>
      <div className="toaster" role="status" aria-live="polite">
        {items.map((item) => !item.onClose && <ToastBox key={item.id} item={item} />)}
      </div>
      {/* Across from the passing ones, where an issue open at the side has nothing to press. */}
      <div className="toaster toaster-standing" role="status" aria-live="polite">
        {standing.map((item) => (
          <ToastBox key={item.id} item={item} />
        ))}
      </div>
    </>
  );
}

function ToastBox({ item }: { item: Toast }) {
  return (
    <div className={`toast toast-${item.kind}`}>
      <Icon name={item.kind === 'error' ? 'alert' : item.onClose ? 'info' : 'check'} />
      <span>{item.text}</span>
      {item.action && (
        <button
          type="button"
          className="toast-action"
          onClick={() => {
            // A standing one goes when whoever shows it has done what was asked.
            if (!item.onClose) {
              dismiss(item.id);
            }

            item.action?.run();
          }}
        >
          {item.action.label}
        </button>
      )}
      {item.onClose && (
        <button type="button" className="toast-close" aria-label={t('Close')} title={t('Close')} onClick={item.onClose}>
          <Icon name="x" size={14} />
        </button>
      )}
    </div>
  );
}

/** Runs something that talks to the server; a failure becomes a toast instead of an unhandled rejection. */
export async function attempt<T>(work: () => Promise<T>, done?: string): Promise<T | undefined> {
  try {
    const result = await work();

    if (done) {
      toast(done);
    }

    return result;
  } catch (error) {
    toast(errorMessage(error), 'error');

    return undefined;
  }
}

/** `[busy, run]`: `run` wraps `attempt` and tells whether it is still going. */
export function useBusy(): [boolean, <T>(work: () => Promise<T>, done?: string) => Promise<T | undefined>] {
  const [busy, setBusy] = useState(false);
  const run = useCallback(async <T,>(work: () => Promise<T>, done?: string) => {
    setBusy(true);

    try {
      return await attempt(work, done);
    } finally {
      setBusy(false);
    }
  }, []);

  return [busy, run];
}
