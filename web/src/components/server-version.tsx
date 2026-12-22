import { useState } from 'react';

import { t } from '../i18n/index.ts';
import { useRemote, useSession } from '../session.tsx';
import { Markdown } from './markdown.tsx';
import { Dialog } from './ui.tsx';

/**
 * The version of the server and what is new in it (TEAM-183). The changelog comes with the interface,
 * not from GitHub: a server built from source runs code between two releases, which no tag there
 * describes and which may not be on the main branch yet, so a link would lead nowhere or to other changes.
 */
export function ServerVersion() {
  const { boot } = useSession();
  const [open, setOpen] = useState(false);

  return (
    <footer className="server-version">
      <span>TeamHub {boot.version}</span>
      <button type="button" className="link-button" onClick={() => setOpen(true)}>
        {t('Changelog')}
      </button>
      {open && <Changelog onClose={() => setOpen(false)} />}
    </footer>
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
