import { localDay } from '../../calendar.ts';
import { formatDate, formatShortDate, t } from '../../i18n/index.ts';
import { Icon } from '../icon.tsx';

export function DueDate({ date, done, short }: { date: string | null; done?: boolean; short?: boolean }) {
  if (!date) {
    return null;
  }

  const overdue = !done && date < localDay();

  return (
    <span className={overdue ? 'due due-late' : 'due'} title={t('Due date')}>
      <Icon name="calendar" size={12} />
      {short ? formatShortDate(date) : formatDate(date)}
    </span>
  );
}
