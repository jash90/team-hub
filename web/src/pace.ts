/** How long the first change waits, so that what is changed together is asked for once. */
const SETTLE_MS = 200;

export type Pace = {
  /**
   * Something changed: runs soon, or once the interval since the last run is over. For what cannot
   * wait that long, `within` is a shorter interval; it does not count right after `ran`, which has
   * brought it already: whoever writes asks for the list, and then hears of their own change.
   */
  ask: (within?: number) => void;
  /** It has just run some other way: what was waiting is in it, and the interval starts now. */
  ran: () => void;
  cancel: () => void;
};

/**
 * Calls `run` at most once in `every` ms however often it is asked to, and always once more
 * after the last time it was asked.
 */
export function paced(run: () => void, every: number): Pace {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let due = Infinity;
  let last = -Infinity;
  let elsewhere = -Infinity;

  function cancel(): void {
    clearTimeout(timer);
    due = Infinity;
  }

  function ran(): void {
    cancel();
    last = elsewhere = Date.now();
  }

  function ask(within = every): void {
    const interval = Date.now() - elsewhere < within ? every : within;
    // A clock that was set back does not put it off by more than the interval.
    const wait = Math.max(SETTLE_MS, Math.min(interval, last + interval - Date.now()));

    if (Date.now() + wait >= due) {
      return;
    }

    clearTimeout(timer);
    due = Date.now() + wait;
    timer = setTimeout(() => {
      due = Infinity;
      last = Date.now();
      run();
    }, wait);
  }

  return { ask, ran, cancel };
}
