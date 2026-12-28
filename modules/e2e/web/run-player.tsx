import { useEffect, useMemo, useRef, useState } from 'react';

import { api } from '@/api.ts';
import type { E2eRunResult } from '@/bindings/E2eRunResult.ts';
import type { E2eSession } from '@/bindings/E2eSession.ts';
import type { Project } from '@/bindings/Project.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, Skeleton, SkeletonGroup } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { Link } from '@/router.tsx';

import { partLabel } from './flow.tsx';
import { partsOf, type Flow } from './flows.ts';
import { Player, recordingsOf, type Recording } from './player.tsx';
import { localRecording, nextPlayable, partsToWatch } from './recordings.ts';
import { BASE, StatusMark, sessionPath } from './shared.tsx';

/** What is known of a result's recordings: not yet fetched, fetched, or not to be had. */
type Loaded = Recording[] | 'failed';

/** Where a test's recordings are on the desktop runner that kept them, when none can be played. */
function localPath(recordings: Recording[]): string | null {
  return recordings.map((recording) => (recording.url === null ? localRecording(recording.artifact) : null)).find((path) => path !== null) ?? null;
}

/**
 * A flow's recordings, its setups' before its test's, once all of them are fetched. A part
 * that could not be fetched adds nothing. The same file can be a part of several flows, so
 * each part is told apart by the result it belongs to.
 */
function flowRecordings(flow: Flow<E2eRunResult>, loaded: Record<number, Loaded>): Recording[] | undefined {
  const parts = partsOf(flow);

  if (parts.some((part) => loaded[part.id] === undefined)) {
    return undefined;
  }

  return parts.flatMap((part) => {
    const found = loaded[part.id];

    return Array.isArray(found) ? found.map((recording) => ({ ...recording, artifact: { ...recording.artifact, ref: `${part.id}:${recording.artifact.ref}` } })) : [];
  });
}

/**
 * The recordings of a run's tests, one test after another, as one long watch. The framework
 * records each attempt on its own, so this is a playlist: each test after its setups, of each
 * the latest attempt that has a recording, all its parts in order. The player stays the same element from test to
 * test, so full screen and the speed carry over. A result's session is fetched when it is about to play (and the next
 * one with it), so a large run costs no more than what is watched. A result whose recording
 * has not arrived is passed over.
 */
export function RunPlayer({ flows, project, onClose }: { flows: Flow<E2eRunResult>[]; project: Project; onClose: () => void }) {
  const [at, setAt] = useState(0);
  const [part, setPart] = useState(0);
  // After a recording has played to its end, the next one starts by itself.
  const [carryOn, setCarryOn] = useState(false);
  const [loaded, setLoaded] = useState<Record<number, Loaded>>({});
  const asked = useRef(new Set<number>());
  const videoRef = useRef<HTMLVideoElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  // Which way a result with nothing to play is passed over: on, back, or not at all when it was picked from the list.
  const direction = useRef<1 | -1 | 0>(1);
  const flow = flows[at];
  // The same array while nothing new arrives, so the player is not handed a new one each render.
  const recordings = useMemo(() => (flow ? flowRecordings(flow, loaded) : undefined), [flow, loaded]);
  const localHere = Array.isArray(recordings) ? localPath(recordings) : null;

  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;

    return () => {
      alive.current = false;
    };
  }, []);

  // The parts of the flow playing and of the two after it are fetched; each once.
  useEffect(() => {
    for (const wanted of [flows[at], flows[at + 1], flows[at + 2]].flatMap((next) => (next ? partsOf(next) : []))) {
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
  }, [at, flows]);

  /** Whether a fetched flow has nothing to play. */
  function empty(index: number): boolean {
    const found = flows[index] ? flowRecordings(flows[index], loaded) : undefined;

    return found !== undefined && nextPlayable(found, -1) === null;
  }

  /** Whether every recording of the test was there once, and was removed once it was old. */
  function removed(index: number): boolean {
    const found = flows[index] ? flowRecordings(flows[index], loaded) : undefined;

    return found !== undefined && found.length > 0 && found.every((recording) => recording.artifact.removed);
  }

  /** Whether the test's recordings stayed on the desktop runner that ran it. */
  function local(index: number): boolean {
    const found = flows[index] ? flowRecordings(flows[index], loaded) : undefined;

    return found !== undefined && found.length > 0 && found.every((recording) => recording.url === null && localRecording(recording.artifact) !== null);
  }

  /**
   * Goes to a result, at its first part that can be played. `way` is how a result with nothing
   * to play is passed over; the ones already known to be empty are passed over at once, so the
   * player is not taken down in between.
   */
  function go(index: number, play: boolean, way: 1 | -1 | 0 = index < at ? -1 : 1): void {
    let target = index;

    while (way !== 0 && empty(target) && target + way >= 0 && target + way < flows.length) {
      target += way;
    }

    const found = flows[target] ? flowRecordings(flows[target], loaded) : undefined;

    direction.current = way;
    setCarryOn(play);
    setAt(target);
    setPart(Array.isArray(found) ? (nextPlayable(found, -1) ?? 0) : 0);
  }

  // A result fetched without anything to play is passed over, the way the watcher was going.
  const nothing = empty(at);

  useEffect(() => {
    const next = at + direction.current;

    if (nothing && direction.current !== 0 && next >= 0 && next < flows.length) {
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
    } else if (at < flows.length - 1) {
      go(at + 1, true);
    }
  }

  if (!flow) {
    return null;
  }

  const result = flow.test;
  // Which part of the flow is playing: the recordings are its parts' in order.
  const shown = Array.isArray(recordings) ? recordings[part] : undefined;
  const playingPart = shown && flow.setups.length > 0 ? partsOf(flow).find((piece) => shown.artifact.ref.startsWith(`${piece.id}:`)) : undefined;

  return (
    <section className="e2e-run-player" aria-label={t('Recordings of the run')}>
      <header className="e2e-run-player-head">
        <StatusMark status={flow.status} label={false} />
        <span className="e2e-run-player-title">
          <strong>{result.title}</strong>
          <span className="muted mono">{result.file}</span>
          {playingPart && <span className="muted">{t('Now: {part}', { part: partLabel(flow, playingPart) })}</span>}
        </span>
        <span className="filter-spacer" />
        <span className="muted">{t('{number} of {count}', { number: at + 1, count: flows.length })}</span>
        <Button size="sm" icon="chevronLeft" disabled={at === 0} aria-label={t('Previous test')} title={t('Previous test')} onClick={() => go(at - 1, carryOn)} />
        <Button size="sm" icon="chevronRight" disabled={at >= flows.length - 1} aria-label={t('Next test')} title={t('Next test')} onClick={() => go(at + 1, carryOn)} />
        <Link href={sessionPath(project.key, result.id)} className="e2e-more">
          {t('Open this test')}
        </Link>
        <Button size="sm" variant="ghost" icon="x" aria-label={t('Close')} title={t('Close')} onClick={onClose} />
      </header>
      <div className="e2e-run-player-body">
        <div className="e2e-run-player-stage" ref={stage}>
          {recordings === undefined ? (
            <SkeletonGroup>
              <Skeleton width="100%" height={220} />
            </SkeletonGroup>
          ) : !Array.isArray(recordings) || nothing ? (
            <div className="e2e-stage-empty">
              {localHere ? (
                <>
                  <strong>{t('Recording saved locally')}</strong>
                  <span className="muted">{t('On the runner computer, open {path} in the TeamHub data folder.', { path: localHere })}</span>
                </>
              ) : (
                <strong>{t('The recording of this test has not arrived')}</strong>
              )}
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
          {flows.map((item, index) => {
            const missing = empty(index);

            return (
              <li key={item.test.id}>
                <button
                  type="button"
                  className="e2e-playlist-item"
                  aria-current={index === at ? 'true' : undefined}
                  onClick={() => {
                    go(index, true, 0);
                    // On a narrow screen the list stands under the film, which may be out of sight. Once drawn: the title above it may take fewer lines.
                    requestAnimationFrame(() => stage.current?.scrollIntoView({ block: 'nearest', behavior: 'smooth' }));
                  }}
                >
                  <span className="e2e-playlist-number muted">{index + 1}</span>
                  <StatusMark status={item.status} label={false} />
                  <span className="e2e-playlist-title" title={item.title}>
                    {item.title}
                  </span>
                  {item.setups.length > 0 && (
                    <span className="muted" title={item.setups.map((setup) => setup.title).join(', ')}>
                      {t('+ setup')}
                    </span>
                  )}
                  {missing && (
                    <span className="muted" title={local(index) ? t('Recording saved locally') : removed(index) ? t('The recording was removed: recordings of test runs are kept for 30 days') : t('The runner has not sent this file')}>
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
