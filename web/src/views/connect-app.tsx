import { useState } from 'react';

import { api, errorMessage } from '../api.ts';
import type { OAuthConsent } from '../bindings/OAuthConsent.ts';
import { Button, ErrorNote, Skeleton, SkeletonGroup, SkeletonText } from '../components/ui.tsx';
import { formatDateTime, t } from '../i18n/index.ts';
import { useSearchParams } from '../router.tsx';
import { useRemote, useSession } from '../session.tsx';

/**
 * An app such as ChatGPT or Claude.ai asks, through OAuth, to act as whoever is signed in here
 * (TEAM-83, `docs/oauth.md`). The server sent the browser here from `/oauth/authorize`; either
 * answer sends it back to the app, which gets tokens only after a yes.
 */
export function ConnectAppView() {
  const { user } = useSession();
  const request = useSearchParams().get('request') ?? '';
  const consent = useRemote(() => api.get<OAuthConsent>(`/api/oauth/requests/${encodeURIComponent(request)}`), [request]);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | undefined>();

  async function answer(what: 'approve' | 'decline'): Promise<void> {
    setBusy(true);
    setFailure(undefined);

    try {
      const { redirect } = await api.post<{ redirect: string }>(`/api/oauth/requests/${encodeURIComponent(request)}/${what}`);
      window.location.assign(redirect);
    } catch (caught) {
      setFailure(errorMessage(caught));
      setBusy(false);
    }
  }

  if (consent.error && !consent.data) {
    return (
      <div className="view view-narrow">
        <header className="view-head">
          <h1>{t('Connect an app')}</h1>
        </header>
        <ErrorNote message={consent.error} />
      </div>
    );
  }

  if (!consent.data) {
    return (
      <SkeletonGroup className="view view-narrow">
        <header className="view-head">
          <div>
            <h1>{t('Connect an app')}</h1>
            <SkeletonText lines={2} />
          </div>
        </header>
        {/* Where the answer goes, and the two answers. */}
        <SkeletonGroup className="skeleton-text">
          <Skeleton width="90%" />
          <Skeleton width="75%" />
          <Skeleton width={96} height={32} />
        </SkeletonGroup>
      </SkeletonGroup>
    );
  }

  return (
    <div className="view view-narrow">
      <header className="view-head">
        <div>
          <h1>{t('Connect an app')}</h1>
          <p className="muted">
            {t('Connect “{name}” to your account, {user}, in the organization {org}? It will work as you there: read and change what you can, through the tools of the MCP server.', {
              name: consent.data.clientName,
              user: user.name,
              org: consent.data.orgName,
            })}
          </p>
        </div>
      </header>
      <p>{t('The answer goes to {host}. Go on only if you started connecting this app yourself, a moment ago, and that is its address.', { host: consent.data.redirectHost })}</p>
      <p className="muted">
        {t('The app chose its own name, so the name proves nothing; the address does. You can disconnect it at any time under Settings → API tokens. This request ends {when}.', {
          when: formatDateTime(consent.data.expiresAt),
        })}
      </p>
      {failure && <ErrorNote message={failure} />}
      <div className="pair-actions">
        <Button variant="primary" disabled={busy} onClick={() => void answer('approve')}>
          {t('Connect')}
        </Button>
        <Button disabled={busy} onClick={() => void answer('decline')}>
          {t('Do not connect')}
        </Button>
      </div>
    </div>
  );
}
