import { Fragment } from 'react';

import type { E2eStatus } from '@/bindings/E2eStatus.ts';
import { t } from '@/i18n/index.ts';
import { Link } from '@/router.tsx';

import { partsOf, type Flow } from './flows.ts';
import { splitTitle } from './grouping.ts';
import { StatusMark, duration } from './shared.tsx';

type Part = { id?: number; title: string; status: E2eStatus | null; durationMs: number | null };

/** How a part of a flow is named: a setup by its own title, the test as itself. */
export function partLabel<T extends Part>(flow: Flow<T>, part: T): string {
  return part === flow.test ? t('The test') : splitTitle(part.title).own;
}

/**
 * The parts of a flow in the order they ran (its setups, then the test), each with how it did
 * and how long it took, and a bar of their times side by side. Nothing for a test without setups.
 */
export function FlowParts<T extends Part>({ flow, href }: { flow: Flow<T>; href?: (part: T) => string | null }) {
  if (flow.setups.length === 0) {
    return null;
  }

  const parts = partsOf(flow);
  const total = parts.reduce((sum, part) => sum + (part.durationMs ?? 0), 0);

  return (
    <span className="e2e-flow" aria-label={t('The whole flow of this test')}>
      <span className="e2e-flow-parts">
        {parts.map((part, index) => {
          const label = partLabel(flow, part);
          const link = href?.(part) ?? null;

          return (
            <Fragment key={part.id ?? index}>
              {index > 0 && <span className="e2e-flow-arrow" aria-hidden="true">→</span>}
              <span className={part === flow.test ? 'e2e-flow-part' : 'e2e-flow-part e2e-flow-setup'}>
                <span className="e2e-flow-number">{index + 1}</span>
                <StatusMark status={part.status} label={false} />
                {link ? (
                  <Link href={link} title={part.title}>
                    {label}
                  </Link>
                ) : (
                  <span title={part.title}>{label}</span>
                )}
                {part.status === 'skipped' ? <span className="muted">{t('skipped')}</span> : part.durationMs !== null && <span className="muted">{duration(part.durationMs)}</span>}
              </span>
            </Fragment>
          );
        })}
      </span>
      {total > 0 && (
        <span className="e2e-flow-bar" aria-hidden="true">
          {parts.map((part, index) => (
            <i key={part.id ?? index} className={part === flow.test ? 'e2e-flow-bar-test' : 'e2e-flow-bar-setup'} style={{ flexGrow: Math.max(part.durationMs ?? 0, total / 50) }} />
          ))}
        </span>
      )}
    </span>
  );
}
