// What the screens of signing up show and send (TEAM-64): the sign-up page, the page of a link to
// join an organization, the lobby of an account in no organization yet, and the form that adds
// people. Kept apart from the views so that each decision is tested on its own.
import type { InvitationOffer } from './bindings/InvitationOffer.ts';
import type { Lobby } from './bindings/Lobby.ts';

/** How somebody signing up means to get into an organization: found their own, or join one. */
export type Intent = 'found' | 'join';

/**
 * The code out of what somebody typed or pasted: the code itself, or a link to join that ends in
 * `#<code>`, as the server reads it (`joining::clean_code`).
 */
export function joinCode(typed: string): string {
  const trimmed = typed.trim();
  const hash = trimmed.lastIndexOf('#');

  return (hash >= 0 ? trimmed.slice(hash + 1) : trimmed).trim();
}

/**
 * What the sign-up page shows: that the instance takes no new accounts (with the way to sign in),
 * the choice between founding an organization and joining one, or the form for the choice made.
 */
export function signUpStep(registrationOpen: boolean, intent: Intent | null): 'closed' | 'choose' | 'form' {
  if (!registrationOpen) {
    return 'closed';
  }

  return intent ? 'form' : 'choose';
}

/**
 * What the page of a link to join shows somebody signed out: while the instance takes new
 * accounts, the choice between creating one that asks with the link and signing in; otherwise
 * signing in alone, saying that no account can be created here.
 */
export function signedOutJoin(registrationOpen: boolean): 'choose' | 'sign-in' {
  return registrationOpen ? 'choose' : 'sign-in';
}

/**
 * What registering sends. The code to join goes along only when the person joins: the server
 * keeps it for the new account and asks with it once the account may ask (at once without mail,
 * once the address is confirmed with it), and an owner still answers. Accepting the terms goes
 * along once the person did, which only an instance that has terms asks for (TEAM-169).
 */
export function registration(
  form: { name: string; email: string; password: string },
  intent: Intent,
  code: string,
  language: string,
  acceptsTerms = false,
): { name: string; email: string; password: string; language: string; joinCode?: string; acceptTerms?: true } {
  const cleaned = intent === 'join' ? joinCode(code) : '';

  return { ...form, language, ...(cleaned && { joinCode: cleaned }), ...(acceptsTerms && { acceptTerms: true }) };
}

/**
 * What the lobby of an account in no organization shows:
 * - `waiting`: its requests to join wait for an owner's answer, with founding its own instead;
 * - `pending`: it registered with a code to join (typed, or out of a link) and confirms its address
 *   first, after which the request goes out by itself;
 * - `choose`: founding an organization or asking to join one.
 */
export function lobbyScreen(lobby: Lobby): 'waiting' | 'pending' | 'choose' {
  if (lobby.joinRequests.length > 0) {
    return 'waiting';
  }

  return lobby.needsConfirmation && lobby.pendingJoin ? 'pending' : 'choose';
}

/**
 * How the form that adds a person adds them: by invitation, or as an account with the password
 * typed, when there is one. Where the organization's owners type no password for anybody
 * (`invitesOnly`, while mail goes out), the field is not shown (`passwordField`) and the person
 * always gets an invitation, as the server holds them to.
 */
export function addPersonMode(invitesOnly: boolean, password: string): { invites: boolean; passwordField: 'hidden' | 'optional' } {
  return invitesOnly ? { invites: true, passwordField: 'hidden' } : { invites: password === '', passwordField: 'optional' };
}

/**
 * What the page of an invitation shows: signing in to the account it is for (or joining, once that
 * is done), or setting the password of a new one. A link an owner handed over does not say whether
 * the address has an account (`handedOver`), so somebody signed out says it themselves (`has`, once
 * they have). Somebody signed in to another account is shown the password, with a note.
 */
export function invitationStep(offer: Pick<InvitationOffer, 'needsPassword' | 'handedOver'>, signedIn: boolean, has: 'account' | 'none' | null): 'choose' | 'sign-in' | 'password' {
  if (offer.handedOver && !signedIn) {
    return has === null ? 'choose' : has === 'account' ? 'sign-in' : 'password';
  }

  return offer.needsPassword ? 'password' : 'sign-in';
}
