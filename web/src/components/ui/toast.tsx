import { useCallback, useState, useSyncExternalStore } from 'react';

import { errorMessage } from '../../api.ts';
import { Icon } from '../icon.tsx';

/** A way back from what the toast reports, e.g. "Undo". */
type ToastAction = { label: string; run: () => void };
type Toast = { id: number; text: string; kind: 'info' | 'error'; action?: ToastAction };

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

export function Toaster() {
  const items = useSyncExternalStore(
    (listener) => {
      toastListeners.add(listener);

      return () => toastListeners.delete(listener);
    },
    () => toasts,
  );

  return (
    <div className="toaster" role="status" aria-live="polite">
      {items.map((item) => (
        <div key={item.id} className={`toast toast-${item.kind}`}>
          <Icon name={item.kind === 'error' ? 'alert' : 'check'} />
          <span>{item.text}</span>
          {item.action && (
            <button
              type="button"
              className="toast-action"
              onClick={() => {
                dismiss(item.id);
                item.action?.run();
              }}
            >
              {item.action.label}
            </button>
          )}
        </div>
      ))}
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
