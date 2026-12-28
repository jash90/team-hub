// What a tab says when only loading the page again helps (TEAM-195). None of it reloads by itself:
// what somebody typed and has not saved stays on screen until they choose to.
import { useState } from 'react';

import { t } from '../i18n/index.ts';
import { buildDiffers } from '../live.ts';
import { useReloadRequest, useSession } from '../session.tsx';
import { Button, StandingToast } from './ui.tsx';

/** Why a tab can no longer work: its session acts in another organization, or is over or another person's. */
export type Stale = 'org' | 'session';

/** Over every page of a tab the server refuses now. */
export function StaleNotice({ why }: { why: Stale | null }) {
  if (!why) {
    return null;
  }

  return (
    <div className="org-changed" role="alert">
      <span>
        {why === 'org'
          ? t('This tab shows another organization than the one you work in now. Copy anything you have not saved, then reload.')
          : t('You are signed out here, or somebody else signed in. Copy anything you have not saved, then reload.')}
      </span>
      <Button variant="primary" onClick={() => window.location.reload()}>
        {t('Reload')}
      </Button>
    </div>
  );
}

/** The build of the interface this page was loaded from, written into it by `vite build`; `null` under Vite's own server. */
const ownBuild = (): string | null => document.querySelector<HTMLMetaElement>('meta[name="team-hub-build"]')?.content ?? null;

/**
 * A notification while the server has another build of the interface than this page's, or the
 * instance's administrator asked everybody to load the page again. Once closed, the next build or
 * request brings it back.
 */
export function ReloadNotice() {
  const { boot } = useSession();
  const [asked, setAsked] = useState(false);
  const [closed, setClosed] = useState<string | null>(null);
  const served = boot.webBuild ?? null;

  useReloadRequest(() => setAsked(true));

  if (!asked && (!buildDiffers(ownBuild(), served) || closed === served)) {
    return null;
  }

  return (
    <StandingToast
      text={
        asked
          ? t('The administrator of this TeamHub asks everybody to reload the page. Save what you are writing first.')
          : t('There is a newer version of TeamHub. Reload the page when it suits you; save what you are writing first.')
      }
      action={{ label: t('Reload'), run: () => window.location.reload() }}
      onClose={() => {
        setAsked(false);
        setClosed(served);
      }}
    />
  );
}
