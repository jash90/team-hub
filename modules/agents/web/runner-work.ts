import type { RunnerWork } from '@/bindings/RunnerWork.ts';
import { t } from '@/i18n/index.ts';

import { enginesText, pairsAsEngines } from './engines.ts';

/**
 * How the Runners page names a runner's agent work: the kinds of run it takes and, since TEAM-39,
 * the engines it announced with their providers.
 */
export function runnerWorkText(work: Pick<RunnerWork, 'what' | 'engines'>): string {
  const kinds = t('Agent runs: {kinds}', { kinds: work.what.map((kind) => t(kind)).join(', ') });
  const engines = pairsAsEngines(work.engines);

  return engines.length === 0 ? kinds : `${kinds} · ${t('engines: {engines}', { engines: enginesText(engines) })}`;
}
