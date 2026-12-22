import type { ReactNode } from 'react';

import { currentLanguage, t } from '../i18n/index.ts';
import { contactAddress, legal, textAddress } from '../legal.ts';

/**
 * A link to one of the operator's texts. It opens beside the page, which may hold a half-filled form;
 * the desktop app, which has one window, hands these addresses to the browser (`stage.rs`), except up
 * to 0.7.9, which shows the text in place of the page.
 */
function TextLink({ text, children }: { text: 'terms' | 'privacy'; children: ReactNode }) {
  return (
    <a href={textAddress(text, currentLanguage())} target="_blank" rel="noreferrer">
      {children}
    </a>
  );
}

/**
 * A link to write to whoever runs the instance: a mail program opens by itself, a page beside this one.
 * The address is its title too, for whoever has no mail program to open.
 */
export function ContactLink({ contact, children }: { contact: string; children: ReactNode }) {
  const address = contactAddress(contact);

  return (
    <a href={address} title={contact} {...(address.startsWith('mailto:') ? {} : { target: '_blank', rel: 'noreferrer' })}>
      {children}
    </a>
  );
}

/** The operator's terms, privacy policy and contact (TEAM-169), each only when it is set. */
export function LegalLinks() {
  const { terms, privacy, contact } = legal();

  if (!terms && !privacy && !contact) {
    return null;
  }

  return (
    <footer className="legal-links">
      {terms && <TextLink text="terms">{t('Terms')}</TextLink>}
      {privacy && <TextLink text="privacy">{t('Privacy policy')}</TextLink>}
      {contact && <ContactLink contact={contact}>{t('Contact')}</ContactLink>}
    </footer>
  );
}

/**
 * What somebody making an account agrees to (TEAM-169): the terms, without which the server makes
 * none while the instance has any. The privacy policy only informs, so it is a link.
 */
export function AcceptTerms({ accepted, onChange }: { accepted: boolean; onChange: (accepted: boolean) => void }) {
  const { terms, privacy } = legal();

  return (
    <>
      {terms && (
        <label className="check">
          <input type="checkbox" required checked={accepted} onChange={(event) => onChange(event.target.checked)} />
          <span>
            {t('I accept the')} <TextLink text="terms">{t('terms')}</TextLink>
          </span>
        </label>
      )}
      {privacy && (
        <p className="muted">
          {t('How your data is handled:')} <TextLink text="privacy">{t('Privacy policy')}</TextLink>
        </p>
      )}
    </>
  );
}
