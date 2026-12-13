import type { ReactNode } from 'react';

import { Icon, type IconName } from '../icon.tsx';

/**
 * Work that is under way and has nothing to sketch yet (an archive being made, a task running, a
 * runner on its way): a dot that pulses, not a wheel, next to what is going on. A wait for
 * content shows a skeleton in its shape instead (`skeleton.tsx`).
 */
export function Working({ label, className, children }: { label?: ReactNode; className?: string; children?: ReactNode }) {
  return (
    <div className={className ? `working ${className}` : 'working'} role="status">
      <span className="pulse-dot" aria-hidden="true" />
      {label && <span className="muted">{label}</span>}
      {children}
    </div>
  );
}

export function Empty({ icon, title, children }: { icon?: IconName; title: string; children?: ReactNode }) {
  return (
    <div className="empty">
      {icon && <Icon name={icon} size={28} />}
      <strong>{title}</strong>
      {children && <div className="muted">{children}</div>}
    </div>
  );
}

export function ErrorNote({ message }: { message: string }) {
  return (
    <div className="note note-error" role="alert">
      <Icon name="alert" />
      <span>{message}</span>
    </div>
  );
}
