import type { ReactNode } from 'react';

import { t } from '../i18n/index.ts';
import { Button, Dialog, copyText } from './ui.tsx';

export function SecretDialog({ title, value, onClose, children }: { title: string; value: string; onClose: () => void; children?: ReactNode }) {
  return (
    <Dialog
      title={title}
      onClose={onClose}
      footer={
        <>
          <Button icon="copy" onClick={() => void copyText(value)}>
            {t('Copy')}
          </Button>
          <Button variant="primary" onClick={onClose}>
            {t('Done')}
          </Button>
        </>
      }
    >
      <div className="form">
        <p>{t('Copy it now. It is shown only this once; afterwards only its last characters are visible.')}</p>
        <code className="code-block">{value}</code>
        {children}
      </div>
    </Dialog>
  );
}
