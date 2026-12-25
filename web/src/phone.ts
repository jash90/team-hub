import { useSyncExternalStore } from 'react';

function followWidth(changed: () => void): () => void {
  const phone = window.matchMedia('(max-width: 760px)');
  phone.addEventListener('change', changed);

  return () => phone.removeEventListener('change', changed);
}

/** Whether the window is a phone's: the width of the phone rules in styles.css. */
export function usePhone(): boolean {
  return useSyncExternalStore(followWidth, () => window.matchMedia('(max-width: 760px)').matches);
}
