import type { CheckState } from '@/bindings/CheckState.ts';
import type { PrState } from '@/bindings/PrState.ts';
import type { ReviewState } from '@/bindings/ReviewState.ts';
import type { IconName } from '@/components/icon.tsx';
import { Tag } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';

export const STATE_ICON: Record<PrState, IconName> = { open: 'pullRequest', merged: 'merge', closed: 'pullRequest' };

export function checkMark(checks: CheckState | null): string {
  return checks === 'passing' ? '✓' : checks === 'failing' ? '✕' : checks === 'running' ? '●' : '';
}

export function ChecksTag({ checks }: { checks: CheckState | null }) {
  if (!checks) {
    return null;
  }

  return <Tag tone={checks === 'passing' ? 'green' : checks === 'failing' ? 'red' : 'amber'}>{checks === 'passing' ? t('checks pass') : checks === 'failing' ? t('checks fail') : t('checks running')}</Tag>;
}

export function ReviewTag({ review }: { review: ReviewState | null }) {
  if (!review || review === 'pending') {
    return null;
  }

  // Reviewed with comments only: no verdict, so neither green nor amber.
  if (review === 'commented') {
    return <Tag>{t('commented')}</Tag>;
  }

  return <Tag tone={review === 'approved' ? 'green' : 'amber'}>{review === 'approved' ? t('approved') : t('changes requested')}</Tag>;
}
