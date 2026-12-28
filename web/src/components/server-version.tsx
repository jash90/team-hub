import { useState } from 'react';

import { api } from '../api.ts';
import { t } from '../i18n/index.ts';
import { useRemote, useSession } from '../session.tsx';
import { Markdown } from './markdown.tsx';
import { ConfirmDialog, Dialog, toast } from './ui.tsx';

/**
 * The version of the server and what is new in it (TEAM-183). The changelog comes with the interface,
 * not from GitHub: a server built from source runs code between two releases, which no tag there
 * describes and which may not be on the main branch yet, so a link would lead nowhere or to other changes.
 * Beside it the instance's administrator can ask everybody to load the page again (TEAM-195).
 */
export function ServerVersion() {
  const { boot, user } = useSession();
  const [open, setOpen] = useState(false);

  return (
    <footer className="server-version">
      <span>TeamHub {boot.version}</span>
      <button type="button" className="link-button" onClick={() => setOpen(true)}>
        {t('Changelog')}
      </button>
      {user.role === 'admin' && <AskToReload />}
      {open && <Changelog onClose={() => setOpen(false)} />}
    </footer>
  );
}

function AskToReload() {
  const [asking, setAsking] = useState(false);

  return (
    <>
      <button type="button" className="link-button" onClick={() => setAsking(true)}>
        {t('Ask everybody to reload')}
      </button>
      {asking && (
        <ConfirmDialog
          title={t('Ask everybody to reload the page?')}
          body={t('Everybody who has TeamHub open now, in every organization, sees a notification with a button that reloads the page. Nothing reloads by itself. Whoever is not connected at this moment does not see it.')}
          confirm={t('Ask everybody to reload')}
          onClose={() => setAsking(false)}
          onConfirm={async () => {
            await api.post('/api/admin/reload');
            toast(t('Everybody was asked to reload the page'));
          }}
        />
      )}
    </>
  );
}

function Changelog({ onClose }: { onClose: () => void }) {
  // Fetched when somebody opens it: nobody else has a use for the text.
  const changelog = useRemote(async () => (await import('../../../CHANGELOG.md?raw')).default, []);

  return (
    <Dialog title={t('Changelog')} onClose={onClose} wide>
      {changelog.error && <p className="muted">{changelog.error}</p>}
      {changelog.data && <Markdown text={changelog.data} />}
    </Dialog>
  );
}
