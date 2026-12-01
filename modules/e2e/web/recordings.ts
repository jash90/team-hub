// The order recordings are watched in: the parts of one attempt one after another, and the
// tests of a run one after another. Pure, so `node --test` checks it
// (`modules/e2e/tests/web/recordings.test.ts`).

/** The next part after `index` that can be played, or null when none is left. */
export function nextPlayable(parts: { url: string | null }[], index: number): number | null {
  const next = parts.findIndex((part, at) => at > index && part.url !== null);

  return next === -1 ? null : next;
}

/** The results that have a recording to watch, in the order given. */
export function playlistOf<T extends { videos: number }>(results: T[]): T[] {
  return results.filter((result) => result.videos > 0);
}

/**
 * The parts of the latest attempt that has one to play. A test that passed on a retry under
 * `retain-on-failure` kept only its failed attempt's recording, so the last attempt can have
 * none while an earlier one does. None at all gives the last attempt's parts, or nothing.
 */
export function partsToWatch<A, P extends { url: string | null }>(attempts: A[], partsOf: (attempt: A) => P[]): P[] {
  const all = attempts.map(partsOf);
  const playable = all.findLast((parts) => parts.some((part) => part.url !== null));

  return playable ?? all.at(-1) ?? [];
}
