/** A way back from what the toast reports, e.g. "Undo". */
export type ToastAction = { label: string; run: () => void };
/** One with `onClose` stays until it is closed; the others go by themselves. */
export type Toast = { id: number; text: string; kind: 'info' | 'error'; action?: ToastAction; onClose?: () => void };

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

export function subscribe(listener: () => void) {
  toastListeners.add(listener);
  return () => { toastListeners.delete(listener); };
}

export const snapshot = () => toasts;

export function standing(text: string, action: ToastAction | undefined, onClose: () => void) {
  const id = nextToast++;
  publishToasts([...toasts, { id, text, kind: 'info', action, onClose }]);
  return () => dismiss(id);
}

export function runAction(item: Toast) {
  if (!item.onClose) dismiss(item.id);
  item.action?.run();
}
