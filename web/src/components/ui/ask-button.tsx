import { useState, type ComponentProps, type ReactNode } from 'react';

import { Button } from './button.tsx';
import { ConfirmDialog } from './confirm.tsx';

type AskButtonProps = Omit<ComponentProps<typeof Button>, 'onClick'> & {
  /** Names what goes, and says what goes with it. */
  question: { title: string; body: ReactNode; confirm: string };
  onConfirm: () => void | Promise<void>;
};

/** A button that takes something away: it asks first, because on a phone it is easily tapped by mistake. */
export function AskButton({ question, onConfirm, ...button }: AskButtonProps) {
  const [asking, setAsking] = useState(false);

  // It opens a dialog of its own, which in a dialog around it counts as no change (`dialog-changes.ts`).
  return (
    <>
      <Button {...button} aria-haspopup="dialog" onClick={() => setAsking(true)} />
      {asking && <ConfirmDialog {...question} danger onConfirm={onConfirm} onClose={() => setAsking(false)} />}
    </>
  );
}
