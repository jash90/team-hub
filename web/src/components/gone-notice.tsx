import { useState } from 'react';

import { t } from '../i18n/index.ts';
import { StandingToast } from './ui.tsx';

/**
 * What is on screen can no longer be loaded: deleted, or closed to this person (TEAM-195). What they
 * read or write stays, and they are told. `name` is the issue's key or the page's title.
 */
export function GoneNotice({ name, error }: { name: string; error: string | null }) {
  const [closed, setClosed] = useState<string | null>(null);

  return error !== null && error !== closed ? <StandingToast text={t('{key} could not be loaded again: {reason}', { key: name, reason: error })} onClose={() => setClosed(error)} /> : null;
}
