// Updating the app from the newest published release (`src-tauri/src/update.rs`): the notice
// at the top of the window when the look at start found one, and the Updates card in Settings.
// Both read one store, so a click in either shows in the other. What went wrong comes from the
// window as a reason code (`UpdateFailure`), put into words here, so it is in the interface's
// language; the tray menu's look that found nothing to offer shows in the notice too.
import { useEffect, useState, useSyncExternalStore } from 'react';

import { Button, ErrorNote, ProgressBar } from '@web/components/ui.tsx';
import { t } from '@web/i18n/index.ts';
import { inApp, openExternal, ShellError, updates, type UpdateFailure, type UpdateOffer, type UpdateProgress } from '../bridge.ts';

/** What a look that found nothing to offer says, and who asked for it. */
type Looked = {
  /** Asked from the tray menu (shown in the notice) or in Settings (shown in its card). */
  from: 'tray' | 'settings';
  /** This version is the newest one. */
  newest?: string;
  failure?: UpdateFailure;
};

type UpdateState = {
  offer: UpdateOffer | null;
  progress: UpdateProgress | null;
  /** The version whose notice was put away for this run of the app. */
  dismissed: string | null;
  looked: Looked | null;
};

const DISMISSED = 'team-hub:update-dismissed';

function readDismissed(): string | null {
  try {
    // Session storage lives as long as the window, also when the interface reloads.
    return window.sessionStorage.getItem(DISMISSED);
  } catch {
    return null;
  }
}

let state: UpdateState = { offer: null, progress: null, dismissed: readDismissed(), looked: null };
const subscribers = new Set<() => void>();
let started = false;

function setState(change: Partial<UpdateState>): void {
  state = { ...state, ...change };
  subscribers.forEach((notify) => notify());
}

/**
 * What a look found, at start or when asked (Settings, the tray menu): its notice shows
 * again, also after the interface reloads, and the error of an earlier failed install goes.
 */
function found(offer: UpdateOffer | null): void {
  try {
    window.sessionStorage.removeItem(DISMISSED);
  } catch {
    // Nothing was stored.
  }

  setState({ offer, dismissed: null, looked: null, ...(state.progress?.phase === 'failed' ? { progress: null } : {}) });
}

/** The sentence, in the interface's language, for why looking for or installing an update did not work. */
export function failureText(failure: UpdateFailure): string {
  const detail = failure.detail ?? '';

  switch (failure.reason) {
    case 'noUpdateFile':
      return t('The newest published release offers no update file (latest.json), so there is nothing to update to from here. Its page may still have a newer installer.');
    case 'noUpdateForSystem':
      return t('The newest published release has no update for this system. Its page may still have an installer for it.');
    case 'network':
      return t('TeamHub could not reach GitHub to look for updates ({detail}).', { detail });
    case 'signature':
      return t('The update’s signature does not match TeamHub’s key, so it was not installed ({detail}).', { detail });
    case 'other':
      return t('The update failed: {detail}.', { detail });
    case 'notLooked':
      return t('Look for updates first.');
    case 'package':
      return t('This copy of TeamHub was installed by a package; get the new version from its release page.');
    case 'busy':
      return t('The update is being installed already.');
    default: {
      // A reason added in update.rs without a sentence here fails the typecheck.
      const unknown: never = failure.reason;

      return t('The update failed: {detail}.', { detail: detail || String(unknown) });
    }
  }
}

function isFailure(value: unknown): value is UpdateFailure {
  return typeof value === 'object' && value !== null && typeof (value as { reason?: unknown }).reason === 'string';
}

/** What an updater command rejected with; anything that is not its reason code is quoted as it came. */
function failureOf(reason: unknown): UpdateFailure {
  if (reason instanceof ShellError && isFailure(reason.payload)) {
    return reason.payload;
  }

  return { reason: 'other', detail: reason instanceof Error ? reason.message : String(reason) };
}

/** Once per page: what the window found before the page was there, and what it finds later. */
function start(): void {
  if (started || !inApp) {
    return;
  }

  started = true;
  updates.onFound(found);
  updates.onProgress((progress) => setState({ progress }));
  // Nothing newer: the window no longer keeps an earlier offer either, so its notice goes.
  updates.onLooked(({ current, failure }) => setState(failure ? { looked: { from: 'tray', failure } } : { offer: null, looked: { from: 'tray', newest: current } }));
  void updates
    .offered()
    .then((offer) => offer && setState({ offer }))
    .catch(() => undefined);
}

function useUpdates(): UpdateState {
  useEffect(start, []);

  return useSyncExternalStore(
    (notify) => {
      subscribers.add(notify);

      return () => subscribers.delete(notify);
    },
    () => state,
  );
}

async function install(): Promise<void> {
  setState({ progress: { phase: 'downloading', downloaded: 0, total: null, failure: null, restarts: false } });

  try {
    await updates.install();
  } catch (reason) {
    // The window's own `failed` event may have come first, and knows whether the app restarts.
    if (state.progress?.phase !== 'failed') {
      setState({ progress: { phase: 'failed', downloaded: 0, total: null, failure: failureOf(reason), restarts: false } });
    }
  }
}

function megabytes(bytes: number): string {
  return (bytes / 1_000_000).toFixed(1);
}

function Installing({ progress }: { progress: UpdateProgress }) {
  if (progress.phase === 'failed') {
    return (
      <>
        <ErrorNote message={progress.failure ? failureText(progress.failure) : t('The update could not be installed.')} />
        {progress.restarts && <p className="muted">{t('TeamHub starts again as it was in a few seconds.')}</p>}
      </>
    );
  }

  if (progress.phase === 'installing') {
    return (
      <div className="desk-update-actions" role="status">
        <span className="pulse-dot" aria-hidden="true" />
        <span>{t('Installing the update; TeamHub restarts when it is done.')}</span>
      </div>
    );
  }

  return (
    <div className="desk-update-progress">
      <span className="muted">
        {progress.total
          ? t('Downloading the update: {done} of {total} MB', { done: megabytes(progress.downloaded), total: megabytes(progress.total) })
          : t('Downloading the update…')}
      </span>
      {progress.total ? <ProgressBar done={progress.downloaded} total={progress.total} /> : null}
    </div>
  );
}

/** What a newer release is, and the button that installs it or the page that has it. */
function OfferDetails({ offer, progress }: { offer: UpdateOffer; progress: UpdateProgress | null }) {
  // Also while a Windows app whose installer could not start waits to start again.
  const busy = progress !== null && (progress.phase !== 'failed' || progress.restarts);

  return (
    <>
      {offer.notes && <p className="muted desk-update-notes">{offer.notes}</p>}
      {!offer.installable && (
        <p className="muted">{t('TeamHub was installed here from a .deb or .rpm package, which your system’s package manager updates: download the new package from the release page.')}</p>
      )}
      <div className="desk-update-actions">
        {offer.installable && (
          <Button variant="primary" size="sm" icon="download" disabled={busy} onClick={() => void install()}>
            {t('Update')}
          </Button>
        )}
        <Button size="sm" icon="external" onClick={() => void openExternal(offer.page)}>
          {t('Open the release page')}
        </Button>
      </div>
      {progress && <Installing progress={progress} />}
    </>
  );
}

/** What a look that found nothing to offer says. */
function LookedText({ looked }: { looked: Looked }) {
  if (looked.failure) {
    return <ErrorNote message={failureText(looked.failure)} />;
  }

  return <p className="muted">{t('TeamHub {version} is the newest version.', { version: looked.newest ?? '' })}</p>;
}

/**
 * The notice at the top of the window, once an update was found without being asked for, or
 * when the tray menu's look found none (this is the newest version, or why the look failed).
 */
export function UpdateNotice() {
  const { offer, progress, dismissed, looked } = useUpdates();

  if (!offer || dismissed === offer.version) {
    if (looked?.from !== 'tray') {
      return null;
    }

    return (
      <section className="desk-update" aria-live="polite">
        <div className="desk-update-text">
          <LookedText looked={looked} />
        </div>
        <Button size="sm" variant="ghost" icon="x" onClick={() => setState({ looked: null })} aria-label={t('Later')} title={t('Later')} />
      </section>
    );
  }

  function later(): void {
    try {
      window.sessionStorage.setItem(DISMISSED, (offer as UpdateOffer).version);
    } catch {
      // Put away for as long as this page is shown.
    }

    setState({ dismissed: (offer as UpdateOffer).version, looked: null });
  }

  return (
    <section className="desk-update" aria-live="polite">
      <div className="desk-update-text">
        <div>
          <strong>{t('TeamHub {version} is available', { version: offer.version })}</strong>
          <span className="muted"> · {t('you have {version}', { version: offer.current })}</span>
        </div>
        {looked?.from === 'tray' && <LookedText looked={looked} />}
        <OfferDetails offer={offer} progress={progress} />
      </div>
      {(progress === null || progress.phase === 'failed') && <Button size="sm" variant="ghost" icon="x" onClick={later} aria-label={t('Later')} title={t('Later')} />}
    </section>
  );
}

/** Settings → Updates: the version, looking by hand, and installing what was found. */
export function UpdatesCard({ fallback }: { fallback: string }) {
  const { offer, progress, looked } = useUpdates();
  const [version, setVersion] = useState(fallback);
  const [checking, setChecking] = useState(false);

  // The window's own version, which the updater compares with; the core's may differ.
  useEffect(() => {
    void updates
      .version()
      .then((own) => own && setVersion(own))
      .catch(() => undefined);
  }, []);

  async function check(): Promise<void> {
    setChecking(true);
    setState({ looked: null });

    try {
      const offer = await updates.check();

      found(offer);

      if (!offer) {
        setState({ looked: { from: 'settings', newest: version } });
      }
    } catch (reason) {
      setState({ looked: { from: 'settings', failure: failureOf(reason) } });
    } finally {
      setChecking(false);
    }
  }

  return (
    <section className="panel settings-card">
      <header className="panel-head">
        <h2>{t('Updates')}</h2>
      </header>
      <p className="muted">
        {t('TeamHub looks for a newer published release when it starts and when you ask, and installs it only when you click Update. The update is checked against TeamHub’s signing key, then the app restarts; threads that are working stop, as when you quit.')}
      </p>
      {inApp ? (
        <>
          <div className="list-row">
            <span>{t('This is TeamHub {version}.', { version })}</span>
            <Button size="sm" icon="refresh" disabled={checking} onClick={() => void check()}>
              {checking ? t('Looking…') : t('Check for updates')}
            </Button>
          </div>
          {looked?.from === 'settings' && <LookedText looked={looked} />}
          {offer && (
            <>
              <p>
                <strong>{t('TeamHub {version} is available', { version: offer.version })}</strong>
              </p>
              <OfferDetails offer={offer} progress={progress} />
            </>
          )}
        </>
      ) : (
        <p className="muted">{t('Updates are looked for inside the app.')}</p>
      )}
    </section>
  );
}
