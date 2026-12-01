import { useEffect, useState } from 'react';

import { api } from '@/api.ts';
import type { E2eRunDetail } from '@/bindings/E2eRunDetail.ts';
import type { E2eRunResult } from '@/bindings/E2eRunResult.ts';
import type { E2eSession } from '@/bindings/E2eSession.ts';
import type { E2eStatus } from '@/bindings/E2eStatus.ts';
import { t } from '@/i18n/index.ts';

import { isSetup, sameTarget } from './flows.ts';
import { recordingsOf, type Recording } from './player.tsx';
import { partsToWatch } from './recordings.ts';
import { BASE, StatusMark, duration } from './shared.tsx';

/** A setup that ran before a test, and the recording of it to watch before the test's. */
export type SetupPart = { result: E2eRunResult; recordings: Recording[] };

/** None, the same array each time, so what is built from it is not built again on every render. */
const NONE: SetupPart[] = [];

/**
 * The setups of the run a result is in, each with its recordings, for a result that is not a
 * setup itself. Undefined while they are being fetched; none when there are none or they
 * cannot be had, so the test can still be watched.
 */
export function useSetups(session: E2eSession | undefined): SetupPart[] | undefined {
  const [found, setFound] = useState<{ key: string; parts: SetupPart[] } | null>(null);
  const runId = session?.run.id ?? null;
  const resultId = session?.result.id ?? null;
  const own = session !== undefined && isSetup(session.result.file);
  const key = `${runId}:${resultId}`;

  useEffect(() => {
    if (runId === null || resultId === null || own) {
      return;
    }

    let alive = true;

    async function load(): Promise<SetupPart[]> {
      const detail = await api.get<E2eRunDetail>(`${BASE}/runs/${runId}`);
      const self = detail.results.find((result) => result.id === resultId);
      const setups = detail.results.filter((result) => result.id !== resultId && isSetup(result.file) && (!self || sameTarget(result, self)));

      return Promise.all(
        setups.map(async (result): Promise<SetupPart> => {
          const recordings =
            result.videos > 0
              ? await api
                  .get<E2eSession>(`${BASE}/results/${result.id}`)
                  .then((setup) => partsToWatch(setup.attempts, recordingsOf))
                  .catch((): Recording[] => [])
              : [];

          // The player tells parts apart by their ref, and a setup's may repeat the test's.
          return { result, recordings: recordings.map((recording) => ({ ...recording, artifact: { ...recording.artifact, ref: `setup:${result.id}:${recording.artifact.ref}` } })) };
        }),
      );
    }

    load()
      .catch((): SetupPart[] => [])
      .then((parts) => {
        if (alive) {
          setFound({ key, parts });
        }
      });

    return () => {
      alive = false;
    };
  }, [key, runId, resultId, own]);

  if (session === undefined) {
    return undefined;
  }

  return own ? NONE : found?.key === key ? found.parts : undefined;
}

/** A stretch of the whole recording: a setup or the test, and which of the parts are its. */
export type Stage = { label: string; status: E2eStatus | null; durationMs: number; from: number; to: number };

/**
 * The stages of the whole recording side by side, as wide as each took: the setups, then the
 * test. The one playing is marked; a click plays a stage from its start.
 */
export function FlowStrip({ stages, index, onGo }: { stages: Stage[]; index: number; onGo: (stage: Stage) => void }) {
  const total = stages.reduce((sum, stage) => sum + stage.durationMs, 0);

  return (
    <div className="e2e-flow-strip" role="group" aria-label={t('Stages of the recording')}>
      {stages.map((stage, number) => {
        const on = index >= stage.from && index < stage.to;

        return (
          <button
            key={number}
            type="button"
            className={number < stages.length - 1 ? 'e2e-flow-stage e2e-flow-stage-setup' : 'e2e-flow-stage'}
            aria-pressed={on}
            disabled={stage.from === stage.to}
            style={{ flexGrow: Math.max(stage.durationMs, total / 12) }}
            title={stage.from === stage.to ? t('Nothing was recorded for this stage') : stage.label}
            onClick={() => onGo(stage)}
          >
            <span className="e2e-flow-number">{number + 1}</span>
            <StatusMark status={stage.status} label={false} />
            <span className="e2e-flow-stage-label">{stage.label}</span>
            <span className="muted">{duration(stage.durationMs)}</span>
          </button>
        );
      })}
    </div>
  );
}
