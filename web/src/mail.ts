// What Settings → E-mail asks for and sends (TEAM-185), with either way mail goes out. Kept apart
// from the view so that each decision is tested on its own.
import type { MailSettings } from './bindings/MailSettings.ts';
import type { MailTransport } from './bindings/MailTransport.ts';
import type { SmtpSecurity } from './bindings/SmtpSecurity.ts';
import type { SmtpSettings } from './bindings/SmtpSettings.ts';

/** What the screen holds. The stored key, signing secret and password never come here. */
export type MailForm = {
  transport: MailTransport;
  from: string;
  apiKey: string;
  webhookSecret: string;
  host: string;
  port: string;
  security: SmtpSecurity;
  username: string;
  password: string;
};

/** What `PUT /api/admin/mail` takes: what is left out stays as it is stored. */
export type MailPatch = {
  transport?: MailTransport;
  from?: string;
  apiKey?: string;
  webhookSecret?: string;
  smtp?: Omit<SmtpSettings, 'passwordStored'> & { password?: string };
};

/** The port a mail server usually has for each encryption. */
export const USUAL_PORT: Record<SmtpSecurity, number> = { starttls: 587, tls: 465, none: 25 };

/** The form as the stored settings fill it in. */
export function mailForm({ transport, from, smtp }: MailSettings): MailForm {
  const security = smtp?.security ?? 'starttls';

  return {
    transport,
    from,
    apiKey: '',
    webhookSecret: '',
    host: smtp?.host ?? '',
    port: String(smtp?.port ?? USUAL_PORT[security]),
    security,
    username: smtp?.username ?? '',
    password: '',
  };
}

/** `form` with another encryption. The port goes along, unless somebody typed one that is not the usual one. */
export function withSecurity(form: MailForm, security: SmtpSecurity): MailForm {
  const usual = form.port.trim() === '' || Number(form.port) === USUAL_PORT[form.security];

  return { ...form, security, port: usual ? String(USUAL_PORT[security]) : form.port };
}

/** The server of the form as the server of TeamHub stores it. Without encryption there is no user name: a password would follow it. */
function smtpServer(form: MailForm): Omit<SmtpSettings, 'passwordStored'> {
  return {
    host: form.host.trim().toLowerCase().replace(/\.+$/, ''),
    port: Number(form.port),
    security: form.security,
    username: form.security === 'none' ? '' : form.username.trim(),
  };
}

/**
 * Whether the password has to be typed before a save, as the server holds it to (`smtp::save`):
 * - `none`: nobody signs in, so there is no password;
 * - `new`: somebody does, and no password is stored;
 * - `elsewhere`: the stored one was entered for another server, port or user, and goes to no other;
 * - `stored`: the stored one stays unless another is typed.
 */
export function passwordFor(form: MailForm, stored: SmtpSettings | null): 'none' | 'new' | 'elsewhere' | 'stored' {
  const { host, port, username } = smtpServer(form);

  if (username === '') {
    return 'none';
  }

  if (!stored?.passwordStored) {
    return 'new';
  }

  return host === stored.host && port === stored.port && username === stored.username ? 'stored' : 'elsewhere';
}

/**
 * What saving the form sends: only what is new, and of the two ways mail goes out only the one
 * chosen, whose fields are on the screen. The settings of the other stay as they are stored.
 */
export function mailPatch(form: MailForm, settings: MailSettings): MailPatch {
  const patch: MailPatch = {
    ...(form.transport !== settings.transport && { transport: form.transport }),
    ...(form.from.trim() !== settings.from && { from: form.from }),
  };

  if (form.transport === 'resend') {
    return { ...patch, ...(form.apiKey.trim() && { apiKey: form.apiKey }), ...(form.webhookSecret.trim() && { webhookSecret: form.webhookSecret }) };
  }

  const server = smtpServer(form);
  const { smtp: stored } = settings;
  const same = stored?.host === server.host && stored.port === server.port && stored.security === server.security && stored.username === server.username;
  // One typed before the user name or the encryption went belongs to nobody any more.
  const password = server.username && form.password;

  return same && !password ? patch : { ...patch, smtp: { ...server, ...(password && { password }) } };
}
