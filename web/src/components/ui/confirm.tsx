import { useRef, type ReactNode } from 'react';

import { t } from '../../i18n/index.ts';
import { useBusy } from './attempt.ts';
import { Button } from './button.tsx';
import { Dialog } from './dialog.tsx';

export function ConfirmDialog({ title, body, confirm, danger, onConfirm, onClose }: { title: string; body: ReactNode; confirm: string; danger?: boolean; onConfirm: () => void | Promise<void>; onClose: () => void }) {
  const [busy, run] = useBusy();
  const pending = useRef(false);

  async function submit() {
    if (pending.current) return;
    pending.current = true;
    try {
      await run(async () => {
        await onConfirm();
        onClose();
      });
    } finally {
      pending.current = false;
    }
  }

  return (
    <Dialog
      title={title}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant={danger ? 'danger' : 'primary'} disabled={busy} onClick={submit}>
            {confirm}
          </Button>
        </>
      }
    >
      <div className="dialog-text">{body}</div>
    </Dialog>
  );
}
