// The texts and the contact of whoever runs the instance (TEAM-169), as the server says what of them
// there is: the links at the bottom of the signed-out screens and of the settings, the terms accepted
// while making an account, and whom to ask for more room. An instance whose operator set none of
// them shows nothing of it.
import type { Legal } from './bindings/Legal.ts';

const NOTHING: Legal = { terms: false, privacy: false, contact: null };

let current = NOTHING;

/** Keeps what the server said, with every bootstrap (as `setCsrf` does); nothing from an older server. */
export function setLegal(legal: Legal | undefined): void {
  current = legal ?? NOTHING;
}

export function legal(): Legal {
  return current;
}

/** Where one of the texts is, in the language of the interface: a page of the server, not of this application. */
export function textAddress(text: 'terms' | 'privacy', language: string): string {
  return language === 'pl' ? `/pl/${text}` : `/${text}`;
}

/** Where a click on the contact leads: the page it is, or a new message to the address it is. */
export function contactAddress(contact: string): string {
  return contact.startsWith('https://') ? contact : `mailto:${contact}`;
}
