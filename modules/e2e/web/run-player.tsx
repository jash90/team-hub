import { useEffect, useRef, useState } from 'react';

import { api } from '@/api.ts';
import type { E2eRunResult } from '@/bindings/E2eRunResult.ts';
import type { E2eSession } from '@/bindings/E2eSession.ts';
import type { Project } from '@/bindings/Project.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, Spinner } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { Link } from '@/router.tsx';

import { Player, recordingsOf, type Recording } from './player.tsx';
import { nextPlayable, partsToWatch } from './recordings.ts';
import { BASE, StatusMark, sessionPath } from './shared.tsx';

/** What is known of a result's recordings: not yet fetched, fetched, or not to be had. */
type Loaded = Recording[] | 'failed';

/**
 * The recordings of a run's tests, one test after another, as one long watch. The framework
 * records each attempt on its own, so this is a playlist: of each result the latest attempt
 * that has a recording, all its parts in order. The player stays the same element from test to
 * test, so full screen and the speed carry over. A result's session is fetched when it is about to play (and the next
 * one with it), so a large run costs no more than what is watched. A result whose recording
 * has not arrived is passed over.
 */
export function RunPlayer({ results, project, onClose }: { results: E2eRunResult[]; project: Project; onClose: () => void }) {
  const [at, setAt] = useState(0);
  const [part, setPart] = useState(0);
  // After a recording has played to its end, the next one starts by itself.
  const [carryOn, setCarryOn] = useState(false);
  const [loaded, setLoaded] = useState<Record<number, Loaded>>({});
  const asked = useRef(new Set<number>());
  const videoRef = useRef<HTMLVideoElement>(null);
  // Which way a result with nothing to play is passed over: on, back, or not at all when it was picked from the list.
  const direction = useRef<1 | -1 | 0>(1);
  const result = results[at];
  const recordings = result ? loaded[result.id] : undefined;

  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;

    return () => {
      alive.current = false;
    };
  }, []);

  // The result playing and the two after it are fetched; each once.
  useEffect(() => {
    for (const wanted of [results[at], results[at + 1], results[at + 2]]) {
      if (!wanted || asked.current.has(wanted.id)) {
        continue;
      }

      asked.current.add(wanted.id);
      api
        .get<E2eSession>(`${BASE}/results/${wanted.id}`)
        .then((session): Loaded => partsToWatch(session.attempts, recordingsOf))
        .catch((): Loaded => 'failed')
        .then((found) => {
          if (alive.current) {
            setLoaded((before) => ({ ...before, [wanted.id]: found }));
          }
        });
    }
  }, [at, results]);

  /** Whether a fetched result has nothing to play. */
  function empty(index: number): boolean {
    const found = results[index] ? loaded[results[index].id] : undefined;

    return found === 'failed' || (Array.isArray(found) && nextPlayable(found, -1) === null);
  }

  /**
   * Goes to a result, at its first part that can be played. `way` is how a result with nothing
   * to play is passed over; the ones already known to be empty are passed over at once, so the
   * player is not taken down in between.
   */
  function go(index: number, play: boolean, way: 1 | -1 | 0 = index < at ? -1 : 1): void {
    let target = index;

    while (way !== 0 && empty(target) && target + way >= 0 && target + way < results.length) {
      target += way;
    }

    const found = results[target] ? loaded[results[target].id] : undefined;

    direction.current = way;
    setCarryOn(play);
    setAt(target);
    setPart(Array.isArray(found) ? (nextPlayable(found, -1) ?? 0) : 0);
  }

  // A result fetched without anything to play is passed over, the way the watcher was going.
  const nothing = empty(at);

  useEffect(() => {
    const next = at + direction.current;

    if (nothing && direction.current !== 0 && next >= 0 && next < results.length) {
      go(next, carryOn, direction.current);
    }
    // Only arriving at a result with nothing to play moves on; `go` reads the latest state.
  }, [nothing, at]);

  // The first playable part, once the recordings of the result arrive.
  useEffect(() => {
    if (Array.isArray(recordings) && recordings[part]?.url == null) {
      setPart(nextPlayable(recordings, -1) ?? 0);
    }
  }, [recordings, part]);

  function ended(): void {
    if (!Array.isArray(recordings)) {
      return;
    }

    const next = nextPlayable(recordings, part);

    if (next !== null) {
      setCarryOn(true);
      setPart(next);
    } else if (at < results.length - 1) {
      go(at + 1, true);
    }
  }

  if (!result) {
    return null;
  }

  return (
    <section className="e2e-run-player" aria-label={t('Recordings of the run')}>
      <header className="e2e-run-player-head">
        <StatusMark status={result.status} label={false} />
        <span className="e2e-run-player-title">
          <strong>{result.title}</strong>
          <span className="muted mono">{result.file}</span>
        </span>
        <span className="filter-spacer" />
        <span className="muted">{t('{number} of {count}', { number: at + 1, count: results.length })}</span>
        <Button size="sm" icon="chevronLeft" disabled={at === 0} aria-label={t('Previous test')} title={t('Previous test')} onClick={() => go(at - 1, carryOn)} />
        <Button size="sm" icon="chevronRight" disabled={at >= results.length - 1} aria-label={t('Next test')} title={t('Next test')} onClick={() => go(at + 1, carryOn)} />
        <Link href={sessionPath(project.key, result.id)} className="e2e-more">
          {t('Open this test')}
        </Link>
        <Button size="sm" variant="ghost" icon="x" aria-label={t('Close')} title={t('Close')} onClick={onClose} />
      </header>
      <div className="e2e-run-player-body">
        <div className="e2e-run-player-stage">
          {recordings === undefined ? (
            <div className="e2e-stage-empty">
              <Spinner />
            </div>
          ) : !Array.isArray(recordings) || nothing ? (
            <div className="e2e-stage-empty">
              <strong>{t('The recording of this test has not arrived')}</strong>
            </div>
          ) : (
            <Player
              recordings={recordings}
              index={part}
              onIndex={(index) => {
                setCarryOn(false);
                setPart(index);
              }}
              videoRef={videoRef}
              steps={[]}
              current={null}
              onTime={() => undefined}
              autoPlay={carryOn}
              onEnded={ended}
              large
            />
          )}
        </div>
        <ol className="e2e-playlist" aria-label={t('Tests in the order they play')}>
          {results.map((item, index) => {
            const missing = empty(index);

            return (
              <li key={item.id}>
                <button type="button" className="e2e-playlist-item" aria-current={index === at ? 'true' : undefined} onClick={() => go(index, true, 0)}>
                  <span className="e2e-playlist-number muted">{index + 1}</span>
                  <StatusMark status={item.status} label={false} />
                  <span className="e2e-playlist-title" title={item.title}>
                    {item.title}
                  </span>
                  {missing && (
                    <span className="muted" title={t('The runner has not sent this file')}>
                      <Icon name="clock" size={12} />
                    </span>
                  )}
                </button>
              </li>
            );
          })}
        </ol>
      </div>
    </section>
  );
}
