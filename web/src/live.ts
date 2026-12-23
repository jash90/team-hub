// The live connection of a tab (TEAM-195): it comes back by itself, notices when it has died in
// silence, and says when changes may have been missed. The browser gives it everything it needs
// (`Surroundings`), so that it can be tested without one; `session.tsx` puts it to use.
//
// Changes missed are never sent again: whoever shows data loads it again (`missed`), and each request
// checks by itself what the person may see.

/** An open stream of server-sent events: in the browser an `EventSource`. */
export type Source = {
  addEventListener: (name: string, listener: (event: { data?: unknown }) => void) => void;
  close: () => void;
};

/**
 * What the server says of the tab's session: it is good (`in`), it acts in another organization
 * now (`moved`), or it is over (`out`). `unknown` is everything else: no answer, or one that is not
 * the server's own, such as a proxy's 502 while the server restarts.
 */
export type Standing = 'in' | 'moved' | 'out' | 'unknown';

export type Surroundings = {
  open: () => Source;
  /** Asked before the stream is opened again: an `EventSource` does not say why it was refused. */
  standing: () => Promise<Standing>;
  now: () => number;
  /** From 0 up to 1, as `Math.random`. */
  random: () => number;
  /** Does `work` after `ms`; what it returns calls that off. */
  later: (work: () => void, ms: number) => () => void;
};

export type Told = {
  /** A change, as the server wrote it. */
  change: (data: string) => void;
  /** Changes may have gone by unheard: what is on screen is to be loaded again. */
  missed: () => void;
  /** The administrator of the instance asks everybody to load the page again. */
  reload: () => void;
  /** The server refuses this tab's session, so the connection stays closed. */
  refused: (standing: 'moved' | 'out') => void;
};

export type Live = {
  start: () => void;
  stop: () => void;
  /** The tab may have slept: it is back on screen, or back on the network. */
  wake: () => void;
  /**
   * Loading again after a change or a gap failed in passing. True when it will be asked for once more;
   * false when it has failed too often, or nothing will come.
   */
  again: () => boolean;
  /** The server took a request for nobody's: asks it how the session stands, while the stream still runs. */
  doubt: () => void;
};

/** The server says something at least every 15 seconds; three times that in silence is a dead connection. */
export const SILENCE_MS = 45_000;
/** A connection that has lasted this long has come back for good. */
const STEADY_MS = 60_000;
/** Everything on screen is loaded again at most this often. */
export const SPACING_MS = 10_000;
/** A gap the server tells of concerns every open tab at the same moment: each waits up to this long. */
const SPREAD_MS = 3_000;
/** How often in a row loading again is repeated when it fails, and when an old failure is forgotten. */
const REPEATS = 5;
const FORGET_MS = 120_000;

/**
 * How long to wait before the try after `failures` failed ones: from 1-2 seconds, twice as long each
 * time, up to 15-30. The chance in it keeps the tabs a restart cut off from coming back all at once.
 */
export function retryDelay(failures: number, random: number): number {
  const longest = Math.min(30_000, 2_000 * 2 ** Math.min(failures, 10));

  return Math.round(longest * (0.5 + random / 2));
}

/**
 * Whether the server serves another build of the interface than the one this page was loaded from.
 * When either is not known (Vite's own server, a server run without the built files), nothing is.
 */
export function buildDiffers(own: string | null | undefined, served: string | null | undefined): boolean {
  return Boolean(own) && Boolean(served) && own !== served;
}

export function createLive(around: Surroundings, tell: Told): Live {
  let phase: 'stopped' | 'open' | 'waiting' | 'asking' | 'refused' = 'stopped';
  // Raised by everything that starts or ends a try, so that what an older one still waits for (an
  // answer, a timer, an event of its stream) no longer counts, and there are never two streams.
  let turn = 0;
  let source: Source | null = null;
  let opened = false;
  // Whether this connection's server says that it is alive. One from before TEAM-195 does so in
  // a way the page cannot hear, so its silence means nothing.
  let speaks = false;
  let heardAt = 0;
  let failures = 0;
  let lost = false;
  let timers: (() => void)[] = [];
  let loading: (() => void) | null = null;
  let loadedAt = Number.NEGATIVE_INFINITY;
  let repeats = 0;
  let failedAt = Number.NEGATIVE_INFINITY;

  /** Begins another turn: closes the stream and calls off what the last one waited for. */
  function next(): number {
    source?.close();
    source = null;
    timers.forEach((cancel) => cancel());
    timers = [];

    return ++turn;
  }

  /** `work` after `ms`, unless another turn has begun by then. */
  function after(ms: number, work: () => void): void {
    timers.push(around.later(work, ms));
  }

  /** Has everything loaded again, `wait` from now at the earliest. One on its way covers this gap too. */
  function loadAgain(wait: number): void {
    loading ??= around.later(
      () => {
        loading = null;
        loadedAt = around.now();
        tell.missed();
      },
      // A clock that was set back does not put it off by as much.
      Math.max(wait, Math.min(SPACING_MS, loadedAt + SPACING_MS - around.now())),
    );
  }

  function silent(): boolean {
    return (speaks || !opened) && around.now() - heardAt >= SILENCE_MS;
  }

  function listen(): void {
    after(SILENCE_MS, () => {
      if (silent()) {
        void ask();
      } else {
        listen();
      }
    });
  }

  function connect(): void {
    const mine = next();
    const stream = around.open();
    const on = (name: string, work: (data: string) => void) =>
      stream.addEventListener(name, (event) => {
        if (mine === turn) {
          heardAt = around.now();
          work(typeof event.data === 'string' ? event.data : '');
        }
      });

    phase = 'open';
    source = stream;
    opened = false;
    speaks = false;
    heardAt = around.now();

    on('open', () => {
      opened = true;
      after(STEADY_MS, () => (failures = 0));

      if (lost) {
        lost = false;
        loadAgain(0);
      }
    });
    on('change', tell.change);
    on('alive', () => (speaks = true));
    on('gap', () => loadAgain(around.random() * SPREAD_MS));
    on('reload', tell.reload);
    // Whatever went wrong, the browser would come back at its own fixed pace, or after a 502 never.
    on('error', wait);
    listen();
  }

  function wait(): void {
    next();
    phase = 'waiting';
    lost = true;
    after(retryDelay(failures++, around.random()), () => void ask());
  }

  async function ask(): Promise<void> {
    const mine = next();
    phase = 'asking';
    lost = true;

    const standing = await around.standing().catch((): Standing => 'unknown');

    if (mine !== turn) {
      return;
    }

    if (standing === 'in') {
      connect();
    } else if (standing === 'unknown') {
      wait();
    } else {
      phase = 'refused';
      tell.refused(standing);
    }
  }

  return {
    start() {
      // The page was told a moment ago who is signed in, so nobody is asked first.
      if (phase === 'stopped') {
        failures = 0;
        lost = false;
        connect();
      }
    },
    stop() {
      next();
      phase = 'stopped';
      loading?.();
      loading = null;
    },
    wake() {
      if (phase === 'waiting' || phase === 'refused' || (phase === 'open' && silent())) {
        void ask();
      }
    },
    doubt() {
      if (phase === 'open') {
        void ask();
      }
    },
    again() {
      if (phase === 'stopped' || phase === 'refused') {
        return false;
      }

      // The stream's return has everything loaded again, and so has what is on its way.
      if (phase !== 'open' || lost || loading) {
        return true;
      }

      if (around.now() - failedAt > FORGET_MS) {
        repeats = 0;
      }

      failedAt = around.now();

      if (repeats >= REPEATS) {
        return false;
      }

      loadAgain(retryDelay(repeats++, around.random()));

      return true;
    },
  };
}
