import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';

import { ApiError, SSO_REQUIRED, errorMessage } from '../../api.ts';
import { t } from '../../i18n/index.ts';
import { Icon } from '../icon.tsx';
import { noticeLift, whileMoving } from './place.ts';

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

/** The buttons a notice on a phone must leave free; the last of them is of the dialog on top. */
const BUTTONS = '.selection-bar, .dialog-body .button-primary, .dialog-foot';

export function Toaster() {
  const box = useRef<HTMLDivElement>(null);
  const items = useSyncExternalStore(
    (listener) => {
      toastListeners.add(listener);

      return () => toastListeners.delete(listener);
    },
    () => toasts,
  );

  const standing = items.filter((item) => item.onClose);
  const shown = items.length > 0;

  // On a phone a notice is as wide as the screen, and `--lift` keeps it over the buttons at the bottom.
  useLayoutEffect(() => {
    const own = box.current;

    if (!shown || !own) {
      return undefined;
    }

    const place = () => {
      const buttons = Array.from(document.querySelectorAll(BUTTONS)).at(-1)?.getBoundingClientRect();
      own.style.setProperty('--lift', `${noticeLift(buttons, own.offsetHeight, window.innerHeight)}px`);
    };

    place();

    // A dialog may open, close or grow while the notice is there.
    const observer = new MutationObserver(place);
    observer.observe(document.body, { childList: true, subtree: true });
    const stop = whileMoving(own, place);

    return () => {
      observer.disconnect();
      stop();
    };
  }, [shown]);

  return (
    <div className="toaster" ref={box}>
      <div className="toaster-standing" role="status" aria-live="polite">
        {standing.map((item) => (
          <ToastBox key={item.id} item={item} />
        ))}
      </div>
      <div className="toaster-passing" role="status" aria-live="polite">
        {items.map((item) => !item.onClose && <ToastBox key={item.id} item={item} />)}
      </div>
    </div>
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

/** Runs something that talks to the server; a failure becomes a toast, or goes to `failed`, instead of an unhandled rejection. */
export async function attempt<T>(work: () => Promise<T>, done?: string, failed: (message: string) => void = (message) => toast(message, 'error')): Promise<T | undefined> {
  try {
    const result = await work();

    if (done) {
      toast(done);
    }

    return result;
  } catch (error) {
    // The page that leads to the company's says it.
    if (!(error instanceof ApiError && error.code === SSO_REQUIRED)) {
      failed(errorMessage(error));
    }

    return undefined;
  }
}

/** `[busy, run]`: `run` wraps `attempt` and tells whether it is still going. */
export function useBusy(): [boolean, typeof attempt] {
  const [busy, setBusy] = useState(false);
  const run = useCallback(async <T,>(work: () => Promise<T>, done?: string, failed?: (message: string) => void) => {
    setBusy(true);

    try {
      return await attempt(work, done, failed);
    } finally {
      setBusy(false);
    }
  }, []);

  return [busy, run];
}
