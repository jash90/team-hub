import type { ReactNode } from 'react';

import { t } from '../i18n/index.ts';
import { Button, ErrorNote } from './ui.tsx';

type Props = { title: string; lead: string; children: ReactNode; busy: boolean; failure?: string; answer: (choice: 'approve' | 'decline') => Promise<void> };

export function ConsentView({ title, lead, children, busy, failure, answer }: Props) {
  return (
    <div className="view view-narrow">
      <header className="view-head">
        <div>
          <h1>{title}</h1>
          <p className="muted">{lead}</p>
        </div>
      </header>
      {children}
      {failure && <ErrorNote message={failure} />}
      <div className="pair-actions">
        <Button variant="primary" disabled={busy} onClick={() => void answer('approve')}>
          {t('Connect')}
        </Button>
        <Button disabled={busy} onClick={() => void answer('decline')}>
          {t('Do not connect')}
        </Button>
      </div>
    </div>
  );
}
