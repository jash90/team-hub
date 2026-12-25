import { useSyncExternalStore } from 'react';

/** A phone's window, upright or held sideways: the query of the phone rules in the stylesheets. */
const PHONE = '(max-width: 760px), (max-width: 1023px) and (max-height: 500px) and (pointer: coarse)';

function follow(changed: () => void): () => void {
  const phone = window.matchMedia(PHONE);
  phone.addEventListener('change', changed);

  return () => phone.removeEventListener('change', changed);
}

/** For a click, which needs the answer once. */
export function isPhone(): boolean {
  return window.matchMedia(PHONE).matches;
}

export function usePhone(): boolean {
  return useSyncExternalStore(follow, isPhone, () => false);
}
