import { useEffect, useLayoutEffect, useRef, useSyncExternalStore } from 'react';

import { t } from '../../i18n/index.ts';
import { Icon } from '../icon.tsx';
import { noticeLift, whileMoving } from './place.ts';
import { runAction, snapshot, standing as showStanding, subscribe, type Toast, type ToastAction } from './toast-store.ts';

export { toast } from './toast-store.ts';

/**
 * A notification that stays while this is mounted: something the person should know of, without
 * being taken off what they read or write (TEAM-195). `onClose` is called when they close it; whoever
 * shows it stops then.
 */
export function StandingToast({ text, action, onClose }: { text: string; action?: ToastAction; onClose: () => void }) {
  const latest = useRef({ action, onClose });
  latest.current = { action, onClose };
  const label = action?.label;

  useEffect(
    () => showStanding(text, label === undefined ? undefined : { label, run: () => latest.current.action?.run() }, () => latest.current.onClose()),
    [text, label],
  );

  return null;
}

/** The buttons a notice on a phone must leave free; the last of them is of the dialog on top. */
const BUTTONS = '.selection-bar, .dialog-body .button-primary, .dialog-foot';

export function Toaster() {
  const box = useRef<HTMLDivElement>(null);
  const items = useSyncExternalStore(subscribe, snapshot);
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
        <button type="button" className="toast-action" onClick={() => runAction(item)}>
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
