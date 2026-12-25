import { useEffect, useRef, useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { InstanceMessage } from '../bindings/InstanceMessage.ts';
import type { InstanceMessageInput } from '../bindings/InstanceMessageInput.ts';
import type { InstanceOrganization } from '../bindings/InstanceOrganization.ts';
import type { MessageAudience } from '../bindings/MessageAudience.ts';
import type { MessagePreview } from '../bindings/MessagePreview.ts';
import { Button, Dialog, ErrorNote, Field, Picker, SettingsCard, SkeletonRows, useBusy } from '../components/ui.tsx';
import { countOf, currentLanguage, formatDate, t } from '../i18n/index.ts';
import { useRemote } from '../session.tsx';

/** The longest the server takes (`services::messages`). */
const LONGEST_SUBJECT = 200;
const LONGEST_BODY = 50_000;

/**
 * What the administrator of the instance writes to every account or to owners of organizations, and what
 * became of it (TEAM-200), in numbers: it names nobody it went to.
 */
export function MessagesCard() {
  const remote = useRemote(() => api.get<InstanceMessage[]>('/api/admin/messages'), []);
  const [writing, setWriting] = useState(false);
  const messages = remote.data;

  return (
    <SettingsCard
      title={t('Messages')}
      lead={t('A message about the contract by e-mail: new terms, lower limits, the end of the service. It goes to people who switched notifications off too, and to suspended accounts.')}
      action={<Button onClick={() => setWriting(true)}>{t('New message')}</Button>}
    >
      <p className="muted settings-lead">
        {t('Sent means that the mail server took it. That it came back later is known only with Resend and its webhook set up; over SMTP, or without the webhook, nobody tells TeamHub. TeamHub forgets whom a message went to 30 days after it went.')}
      </p>
      {remote.error && !messages && <ErrorNote message={remote.error} />}
      {!messages && !remote.error && <SkeletonRows rows={2} />}
      {messages?.length === 0 && <p className="muted">{t('No message in the last 30 days.')}</p>}
      {messages && messages.length > 0 && (
        <table className="table table-plain people-table">
          <tbody>
            {messages.map((message) => (
              <MessageRow key={message.id} message={message} />
            ))}
          </tbody>
        </table>
      )}
      {writing && <MessageDialog onClose={() => setWriting(false)} onDone={remote.reload} />}
    </SettingsCard>
  );
}

const subjectOf = ({ subjectPl, subjectEn }: { subjectPl: string; subjectEn: string }): string => (currentLanguage() === 'pl' ? subjectPl : subjectEn);

function audienceOf({ audience, organization }: InstanceMessage): string {
  if (audience === 'accounts') {
    return t('All accounts');
  }

  if (audience === 'owners') {
    return t('Owners of all organizations');
  }

  return organization ? t('Owners of {name}', { name: organization }) : t('Owners of an organization deleted since');
}

/** One message of the card. */
export function MessageRow({ message }: { message: InstanceMessage }) {
  const { sent, waiting, undelivered } = message;

  return (
    <tr>
      <td>
        <strong>{subjectOf(message)}</strong>
        <br />
        <span className="muted">
          {audienceOf(message)} · {formatDate(message.createdAt)}
        </span>
        <br />
        <span className="muted">{t('sent: {sent} · waiting: {waiting} · not delivered: {undelivered}', { sent, waiting, undelivered })}</span>
      </td>
    </tr>
  );
}

/** Writing a message, then seeing it as it goes out and to how many, and only then sending it. */
function MessageDialog({ onClose, onDone }: { onClose: () => void; onDone: () => void }) {
  const [busy, run] = useBusy();
  const [preview, setPreview] = useState<MessagePreview | null>(null);
  const [message, setMessage] = useState<InstanceMessageInput>(() => ({ key: newKey(), audience: 'accounts', subjectPl: '', bodyPl: '', subjectEn: '', bodyEn: '' }));

  const content = useRef<HTMLDivElement>(null);

  // A button disabled while it works drops the focus out of the dialog: it comes back to what the dialog shows.
  useEffect(() => {
    if (!busy && document.activeElement === document.body) {
      content.current?.focus({ preventScroll: true });
    }
  }, [busy]);

  function look(event: FormEvent): void {
    event.preventDefault();
    void run(async () => setPreview(await api.post<MessagePreview>('/api/admin/messages/preview', message)));
  }

  function send(): void {
    void run(async () => {
      await api.post('/api/admin/messages', message);
      onClose();
      onDone();
    }, t('The message is on its way'));
  }

  return (
    <Dialog
      title={preview ? t('Send the message?') : t('New message')}
      onClose={onClose}
      wide
      footer={
        preview ? (
          <>
            <Button disabled={busy} onClick={() => setPreview(null)}>
              {t('Back')}
            </Button>
            <Button variant="primary" disabled={busy} onClick={send}>
              {t('Send to {accounts}', { accounts: countOf(preview.recipients, 'account', 'accounts') })}
            </Button>
          </>
        ) : (
          <>
            <Button onClick={onClose}>{t('Cancel')}</Button>
            <Button variant="primary" type="submit" form="write-message" disabled={busy || (message.audience === 'organization' && message.orgId === undefined)}>
              {t('Preview')}
            </Button>
          </>
        )
      }
    >
      <div className="message-content" ref={content} tabIndex={-1}>
        {preview ? <Letters preview={preview} /> : <MessageForm message={message} onChange={setMessage} onSubmit={look} />}
      </div>
    </Dialog>
  );
}

function MessageForm({ message, onChange, onSubmit }: { message: InstanceMessageInput; onChange: (message: InstanceMessageInput) => void; onSubmit: (event: FormEvent) => void }) {
  const organizations = useRemote(() => api.get<InstanceOrganization[]>('/api/admin/organizations'), []);

  return (
    <form id="write-message" className="form" onSubmit={onSubmit}>
      <Field label={t('Who gets it')}>
        <Picker<MessageAudience>
          value={message.audience}
          options={[
            { value: 'accounts', label: t('All accounts') },
            { value: 'owners', label: t('Owners of all organizations') },
            { value: 'organization', label: t('Owners of one organization') },
          ]}
          onChange={(audience) => onChange({ ...message, audience, orgId: undefined })}
        />
      </Field>
      {message.audience === 'organization' && (
        <Field label={t('Organization')}>
          {organizations.error && !organizations.data ? (
            <ErrorNote message={organizations.error} />
          ) : (
            <Picker<number | null>
              value={message.orgId ?? null}
              options={(organizations.data ?? []).map(({ id, name }) => ({ value: id, label: name }))}
              placeholder={t('Choose an organization')}
              onChange={(orgId) => onChange({ ...message, orgId: orgId ?? undefined })}
            />
          )}
        </Field>
      )}
      <p className="muted">{t('Everybody gets it in the language of their account, as plain text with your line breaks. TeamHub puts a greeting above it, and under it a link to TeamHub, why they get it and that it cannot be switched off.')}</p>
      <Field label={t('Subject in Polish')}>
        <input className="input" lang="pl" required maxLength={LONGEST_SUBJECT} value={message.subjectPl} onChange={(event) => onChange({ ...message, subjectPl: event.target.value })} />
      </Field>
      <Field label={t('Text in Polish')}>
        <textarea className="input" lang="pl" rows={8} required maxLength={LONGEST_BODY} value={message.bodyPl} onChange={(event) => onChange({ ...message, bodyPl: event.target.value })} />
      </Field>
      <Field label={t('Subject in English')}>
        <input className="input" lang="en" required maxLength={LONGEST_SUBJECT} value={message.subjectEn} onChange={(event) => onChange({ ...message, subjectEn: event.target.value })} />
      </Field>
      <Field label={t('Text in English')}>
        <textarea className="input" lang="en" rows={8} required maxLength={LONGEST_BODY} value={message.bodyEn} onChange={(event) => onChange({ ...message, bodyEn: event.target.value })} />
      </Field>
    </form>
  );
}

/** The mail in both languages as the server composed it, and how many accounts get it. */
export function Letters({ preview: { recipients, letters } }: { preview: MessagePreview }) {
  return (
    <div className="form letters">
      <p>
        {t('It goes to {accounts}, one after another in the background. What was sent cannot be taken back.', { accounts: countOf(recipients, 'account', 'accounts') })}
      </p>
      {letters.map(({ language, subject, html }) => (
        <section key={language}>
          <h3 className="settings-subhead">{language === 'pl' ? t('In Polish') : t('In English')}</h3>
          <strong lang={language}>{subject}</strong>
          {/* Nothing runs in it and it reaches nothing of the page's: the text is what somebody typed. */}
          <iframe className="mail-preview" lang={language} sandbox="" srcDoc={html} title={subject} />
        </section>
      ))}
    </div>
  );
}

/** One for each time the dialog opens: the server makes one message of all requests with the same key. */
function newKey(): string {
  // Not `crypto.randomUUID`: a browser has it over https only.
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, '0')).join('');
}
