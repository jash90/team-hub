import { useEffect, useRef, type ReactNode, type SyntheticEvent } from 'react';
import { createPortal } from 'react-dom';

import { t } from '../../i18n/index.ts';
import { Button } from './button.tsx';
import { changesDialog } from './dialog-changes.ts';
import { useEscape } from './use-escape.ts';

export function Dialog({ title, onClose, children, footer, wide }: { title: string; onClose: () => void; children: ReactNode; footer?: ReactNode; wide?: boolean }) {
  const panel = useRef<HTMLDivElement>(null);
  // Holds something of the person's: a tap beside it, easily made by mistake on a phone, then no longer closes it.
  const changed = useRef(false);
  useEscape(onClose);

  useEffect(() => {
    const first = panel.current?.querySelector<HTMLElement>('[autofocus], input:not([type=hidden]), textarea, select');
    // Without scrolling to it: what a dialog says before its first field is there to be read first.
    first?.focus({ preventScroll: true });
  }, []);

  // React brings here also what happens in a list open over the dialog.
  function note(event: SyntheticEvent & { key?: string }): void {
    changed.current ||= changesDialog(event);
  }

  return createPortal(
    <div className="overlay" onInput={note} onClick={note} onKeyDown={note} onMouseDown={(event) => event.target === event.currentTarget && !changed.current && onClose()}>
      <div className={wide ? 'dialog dialog-wide' : 'dialog'} role="dialog" aria-modal="true" aria-label={title} ref={panel}>
        <header className="dialog-head">
          <h2>{title}</h2>
          <Button variant="ghost" icon="x" onClick={onClose} aria-label={t('Close')} />
        </header>
        <div className="dialog-body">{children}</div>
        {footer && <footer className="dialog-foot">{footer}</footer>}
      </div>
    </div>,
    document.body,
  );
}
