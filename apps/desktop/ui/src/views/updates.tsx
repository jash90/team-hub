// Updating the app from the newest published release (`src-tauri/src/update.rs`): the notice
// at the top of the window when the look at start found one, and the Updates card in Settings.
// Both read one store, so a click in either shows in the other.
import { useEffect, useState, useSyncExternalStore } from 'react';

import { Button, ErrorNote, ProgressBar, Spinner } from '@web/components/ui.tsx';
import { t } from '@web/i18n/index.ts';
import { inApp, openExternal, updates, type UpdateOffer, type UpdateProgress } from '../bridge.ts';

type UpdateState = {
  offer: UpdateOffer | null;
  progress: UpdateProgress | null;
  /** The version whose notice was put away for this run of the app. */
  dismissed: string | null;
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

let state: UpdateState = { offer: null, progress: null, dismissed: readDismissed() };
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

  setState({ offer, dismissed: null, ...(state.progress?.phase === 'failed' ? { progress: null } : {}) });
}

/** Once per page: what the window found before the page was there, and what it finds later. */
function start(): void {
  if (started || !inApp) {
    return;
  }

  started = true;
  updates.onFound(found);
  updates.onProgress((progress) => setState({ progress }));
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
  setState({ progress: { phase: 'downloading', downloaded: 0, total: null, error: null } });

  try {
    await updates.install();
  } catch (reason) {
    setState({ progress: { phase: 'failed', downloaded: 0, total: null, error: reason instanceof Error ? reason.message : String(reason) } });
  }
}

function megabytes(bytes: number): string {
  return (bytes / 1_000_000).toFixed(1);
}

function Installing({ progress }: { progress: UpdateProgress }) {
  if (progress.phase === 'failed') {
    return <ErrorNote message={progress.error ?? t('The update could not be installed.')} />;
  }

  if (progress.phase === 'installing') {
    return (
      <div className="desk-update-actions">
        <Spinner />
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
  const busy = progress !== null && progress.phase !== 'failed';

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

/** The notice at the top of the window, once an update was found without being asked for. */
export function UpdateNotice() {
  const { offer, progress, dismissed } = useUpdates();

  if (!offer || dismissed === offer.version) {
    return null;
  }

  function later(): void {
    try {
      window.sessionStorage.setItem(DISMISSED, (offer as UpdateOffer).version);
    } catch {
      // Put away for as long as this page is shown.
    }

    setState({ dismissed: (offer as UpdateOffer).version });
  }

  return (
    <section className="desk-update" aria-live="polite">
      <div className="desk-update-text">
        <div>
          <strong>{t('TeamHub {version} is available', { version: offer.version })}</strong>
          <span className="muted"> · {t('you have {version}', { version: offer.current })}</span>
        </div>
        <OfferDetails offer={offer} progress={progress} />
      </div>
      {(progress === null || progress.phase === 'failed') && <Button size="sm" variant="ghost" icon="x" onClick={later} aria-label={t('Later')} title={t('Later')} />}
    </section>
  );
}

/** Settings → Updates: the version, looking by hand, and installing what was found. */
export function UpdatesCard({ fallback }: { fallback: string }) {
  const { offer, progress } = useUpdates();
  const [version, setVersion] = useState(fallback);
  const [checking, setChecking] = useState(false);
  const [result, setResult] = useState<{ newest?: true; error?: string } | undefined>();

  // The window's own version, which the updater compares with; the core's may differ.
  useEffect(() => {
    void updates
      .version()
      .then((own) => own && setVersion(own))
      .catch(() => undefined);
  }, []);

  async function check(): Promise<void> {
    setChecking(true);
    setResult(undefined);

    try {
      const offer = await updates.check();

      found(offer);
      setResult(offer ? undefined : { newest: true });
    } catch (reason) {
      setResult({ error: reason instanceof Error ? reason.message : String(reason) });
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
          {result?.newest && <p className="muted">{t('TeamHub {version} is the newest version.', { version })}</p>}
          {result?.error && <ErrorNote message={result.error} />}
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
