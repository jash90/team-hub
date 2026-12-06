import type { MouseEvent } from 'react';

import { t } from '../../i18n/index.ts';
import { Link } from '../../router.tsx';
import { openIssue } from './issue-key.tsx';

type EpicChipProps = {
  epicKey: string;
  summary: string | null;
  /**
   * The chip sits inside a button (a board card, a picker), where a link may not go.
   * It is then a plain span that opens the epic on a click of its own.
   */
  nested?: boolean;
};

/** The epic an issue belongs to: its name, which opens the epic beside the current view. */
export function EpicChip({ epicKey, summary, nested }: EpicChipProps) {
  const label = summary || epicKey;
  const title = t('Open the epic {key}', { key: epicKey });

  function open(event: MouseEvent): void {
    event.stopPropagation();

    if (event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) {
      event.preventDefault();
      openIssue(epicKey);
    }
  }

  if (nested) {
    return (
      <span className="epic-chip epic-chip-link" title={title} onClick={open}>
        {label}
      </span>
    );
  }

  return (
    <Link href={`/issue/${epicKey}`} className="epic-chip epic-chip-link" title={title} onClick={open}>
      {label}
    </Link>
  );
}
