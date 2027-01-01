import { useCallback, useState } from 'react';

import { ApiError, SSO_REQUIRED, errorMessage } from '../../api.ts';
import { toast } from './toast-store.ts';

/** Runs something that talks to the server; a failure becomes a toast, or goes to `failed`, instead of an unhandled rejection. */
export async function attempt<T>(work: () => Promise<T>, done?: string, failed: (message: string) => void = (message) => toast(message, 'error')): Promise<T | undefined> {
  try {
    const result = await work();

    if (done) {
      toast(done);
    }

    return result;
  } catch (error) {
    if (!(error instanceof ApiError && error.code === SSO_REQUIRED)) {
      failed(errorMessage(error));
    }

    return undefined;
  }
}

/** `[busy, run]`: `run` wraps `attempt` and tells whether it is still going. */
export function useBusy(): [boolean, typeof attempt] {
  const [busy, setBusy] = useState(false);
  const run = useCallback(async <T,>(work: () => Promise<T>, done?: string, failed?: (message: string) => void) => {
    setBusy(true);

    try {
      return await attempt(work, done, failed);
    } finally {
      setBusy(false);
    }
  }, []);

  return [busy, run];
}
