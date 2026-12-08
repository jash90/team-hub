import type { AgentProvider } from '@/bindings/AgentProvider.ts';

/** The server card's form: what is typed, the provider whose fields are shown, and the one picked if it is not the one the server asks. */
export type ServerForm = {
  picked: AgentProvider | null;
  active: AgentProvider;
  keyConfigured: boolean;
  apiKey: string;
  apiUrl: string | null;
  cap: string | null;
};

/**
 * What Save sends, or null while there is nothing to save, or while the provider picked has no
 * key stored and none is typed: the server would stop taking runs. The provider goes only when
 * one was picked, so a page loaded before another owner switched does not switch back.
 */
export function serverSave(form: ServerForm): Record<string, unknown> | null {
  const typedKey = form.apiKey.trim() !== '';

  if (form.picked !== null && !form.keyConfigured && !typedKey) {
    return null;
  }

  if (!typedKey && form.apiUrl === null && form.cap === null && form.picked === null) {
    return null;
  }

  const amount = form.cap === null ? undefined : form.cap.trim() === '' ? null : Number(form.cap.replace(',', '.'));

  return {
    ...(form.picked === null ? {} : { provider: form.picked }),
    providers: [{ id: form.active, apiKey: form.apiKey, apiUrl: form.apiUrl ?? undefined }],
    monthlyCapUsd: amount,
  };
}
