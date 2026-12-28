// The first setup of an instance: what it is called and whom it is for (TEAM-187). Signing up
// (TEAM-64): what the sign-up page, the page of a link to join, the lobby of an account in no
// organization and the form that adds people show and send in each state (`src/signup.ts`,
// `src/views/auth.tsx`, `src/views/lobby.tsx`); and the way to a new password from the pages that
// sign somebody in.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The views pull in the shared controls and the router, which listen to the browser when they
// load; the page of a link to join reads its code after the `#`.
Object.assign((globalThis as unknown as { window: object }).window, {
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
  location: { hash: '#a1b2c3', pathname: '/join', search: '' },
});

const { addPersonMode, invitationStep, joinCode, lobbyScreen, registration, signedOutJoin, signUpStep } = await import('../src/signup.ts');
const { Audience, ForgotView, JoinView, LoginView, RegisterView, SetupView } = await import('../src/views/auth.tsx');
const { ConfirmedNote, ConfirmView, LobbyView } = await import('../src/views/lobby.tsx');
const { pl } = await import('../src/i18n/pl.ts');

type Lobby = Parameters<typeof lobbyScreen>[0];

const nothing = async () => undefined;
const user = { id: 7, name: 'Nina Newcomer', email: 'nina@newco.dev', role: 'member' as const, active: true, color: '#888', githubLogin: null };
const base: Lobby = { user, needsConfirmation: false, pendingJoin: false, canFound: true, joinRequests: [], declinedRequests: [], companyOnly: [], invitations: [] };
const request = { id: 3, organization: 'Acme', createdAt: '2026-12-08T10:00:00.000Z' };
const form = { name: 'Nina', email: 'nina@newco.dev', password: 'long enough' };

test('the code is read out of a pasted link or taken as typed', () => {
  assert.equal(joinCode('https://hub.example/join#AbC123'), 'AbC123');
  assert.equal(joinCode('  abc123 '), 'abc123');
  assert.equal(joinCode('/join# abc '), 'abc');
  assert.equal(joinCode(''), '');
});

test('registering carries the code to join only for somebody who joins', () => {
  assert.deepEqual(registration(form, 'join', 'https://hub.example/join#abc123', 'pl'), { ...form, language: 'pl', joinCode: 'abc123' });
  assert.deepEqual(registration(form, 'found', 'abc123', 'en'), { ...form, language: 'en' }, 'founding asks nobody');
  assert.deepEqual(registration(form, 'join', '  ', 'en'), { ...form, language: 'en' }, 'an empty code is no code');
});

test('registering says the terms are accepted only once they are', () => {
  assert.deepEqual(registration(form, 'found', '', 'en', true), { ...form, language: 'en', acceptTerms: true });
  assert.deepEqual(registration(form, 'join', 'abc123', 'en', true), { ...form, language: 'en', joinCode: 'abc123', acceptTerms: true });
  assert.deepEqual(registration(form, 'found', '', 'en', false), { ...form, language: 'en' }, 'an instance without terms hears nothing of them');
});

test('the sign-up page says the instance takes no accounts, then asks how to start, then shows the form', () => {
  assert.equal(signUpStep(false, null), 'closed');
  assert.equal(signUpStep(false, 'join'), 'closed', 'a link to join opens no registration that is closed');
  assert.equal(signUpStep(true, null), 'choose');
  assert.equal(signUpStep(true, 'found'), 'form');
  assert.equal(signedOutJoin(true), 'choose');
  assert.equal(signedOutJoin(false), 'sign-in');
});

test('the lobby shows waiting requests, a request waiting on the address, or the choice', () => {
  assert.equal(lobbyScreen({ ...base, joinRequests: [request] }), 'waiting');
  assert.equal(lobbyScreen({ ...base, needsConfirmation: true, pendingJoin: true }), 'pending');
  assert.equal(lobbyScreen({ ...base, needsConfirmation: true }), 'choose', 'without a code from a link the forms show, waiting for the address');
  assert.equal(lobbyScreen({ ...base, pendingJoin: true }), 'choose', 'nothing to confirm: the forms show');
  assert.equal(lobbyScreen(base), 'choose');
});

test('the form that adds people invites everybody where its owners type no password, and whoever none is typed for', () => {
  assert.deepEqual(addPersonMode(true, 'typed anyway'), { invites: true, passwordField: 'hidden' });
  assert.deepEqual(addPersonMode(false, ''), { invites: true, passwordField: 'optional' });
  assert.deepEqual(addPersonMode(false, 'long enough'), { invites: false, passwordField: 'optional' });
});

test('a link an owner handed over asks whether the person has an account, and any other link knows', () => {
  const handed = { needsPassword: true, handedOver: true };
  assert.equal(invitationStep(handed, false, null), 'choose');
  assert.equal(invitationStep(handed, false, 'account'), 'sign-in');
  assert.equal(invitationStep(handed, false, 'none'), 'password');
  assert.equal(invitationStep(handed, true, null), 'password', 'signed in to another account: the note says what to do');

  assert.equal(invitationStep({ needsPassword: true, handedOver: false }, false, null), 'password');
  assert.equal(invitationStep({ needsPassword: false, handedOver: false }, false, null), 'sign-in');
  assert.equal(invitationStep({ needsPassword: false, handedOver: false }, true, null), 'sign-in', 'the account it is for joins');
});

test('the setup page needs a name for the organization and an answer to whom the instance is for, and chooses none', () => {
  const html = render(h(SetupView, { onDone: nothing, tokenRequired: false }));

  assert.match(html, /<input[^>]*required=""[^>]*autoComplete="organization"/);
  assert.equal((html.match(/type="radio"[^>]*required=""/g) ?? []).length, 2);
  assert.doesNotMatch(html, /type="radio"[^>]*checked/);
  assert.doesNotMatch(html, /Setup token/);
  assert.match(html, /Settings → Organization/);
  assert.match(html, /Settings → Limits/);
  assert.match(render(h(SetupView, { onDone: nothing, tokenRequired: true })), /Setup token/);
});

test('each answer says what a visitor sees, also where the server has decided that whatever the answer', () => {
  const company = /For my company.*A visitor sees (the [^.]+)\..*Open to others.*A visitor sees (the [^.]+)\./;
  const seen = (landingShown?: boolean) => company.exec(render(h(Audience, { open: null, landingShown, onChange: () => undefined })))?.slice(1);

  assert.deepEqual(seen(), ['the sign-in page', 'the page about TeamHub'], 'the page follows registration');
  assert.deepEqual(seen(true), ['the page about TeamHub', 'the page about TeamHub'], 'TEAM_HUB_LANDING=on');
  assert.deepEqual(seen(false), ['the sign-in page', 'the sign-in page'], 'TEAM_HUB_LANDING=off, or no page there');
});

test('only opening the instance to others tells what it needs first', () => {
  const chosen = (open: boolean | null) => render(h(Audience, { open, onChange: () => undefined }));

  assert.match(chosen(true), /Registration opens as soon as you finish here/);
  assert.match(chosen(true), /href="https:\/\/github\.com\/jash90\/team-hub\/blob\/main\/docs\/self-hosting\.md#/);
  for (const open of [null, false]) {
    assert.doesNotMatch(chosen(open), /Registration opens|self-hosting/);
  }
});

test('the sign-up page offers founding an organization or joining one', () => {
  const html = render(h(RegisterView, { open: true, onDone: nothing }));

  assert.match(html, /Found an organization/);
  assert.match(html, /Join with a code or link/);
  assert.doesNotMatch(html, /type="password"/, 'the form comes after the choice');
});

test('while the instance takes no accounts the sign-up page says so and offers signing in', () => {
  const html = render(h(RegisterView, { open: false, onDone: nothing }));

  assert.match(html, /does not take new accounts/);
  assert.match(html, /Sign in/);
  assert.doesNotMatch(html, /<form/);
});

test('opened from a link to join, the sign-up page asks for the account alone and keeps the code', () => {
  const html = render(h(RegisterView, { open: true, code: 'a1b2c3', onDone: nothing }));

  assert.match(html, /Join an organization/);
  assert.match(html, /link you opened/);
  assert.match(html, /type="password"/);
  assert.doesNotMatch(html, /Code or link/, 'the code comes from the link');
  assert.doesNotMatch(html, /Choose another way/);
});

test('somebody signed out on a link to join creates an account there or signs in', () => {
  const html = render(h(JoinView, { signedIn: null, registrationOpen: true, onSignedIn: nothing }));

  assert.match(html, /Create an account and ask to join/);
  assert.match(html, /I have an account/);
});

test('while the instance takes no accounts, the link to join offers signing in alone', () => {
  const html = render(h(JoinView, { signedIn: null, registrationOpen: false, onSignedIn: nothing }));

  assert.match(html, /does not take new accounts/);
  assert.match(html, /type="password"/);
  assert.doesNotMatch(html, /Create one|Create an account/);
});

test('a lobby whose request waits names the organization and offers withdrawing and founding instead', () => {
  const html = render(h(LobbyView, { lobby: { ...base, joinRequests: [request] }, onChange: nothing, onCompany: () => undefined }));

  assert.match(html, /Waiting for an answer/);
  assert.match(html, /Acme/);
  assert.match(html, /Withdraw/);
  assert.match(html, /Found my own instead/);
  assert.doesNotMatch(html, /Organization name/, 'founding is a click away, not on the page');

  const founded = render(h(LobbyView, { lobby: { ...base, canFound: false, joinRequests: [request] }, onChange: nothing, onCompany: () => undefined }));
  assert.doesNotMatch(founded, /Found my own instead/, 'an account founds one organization');
});

test('a lobby that registered with a code says the request goes out once the address is confirmed', () => {
  const html = render(h(LobbyView, { lobby: { ...base, needsConfirmation: true, pendingJoin: true }, onChange: nothing, onCompany: () => undefined }));

  assert.match(html, /goes to its owners by itself/);
  // The code may have been typed as well as come in a link: the page does not say which.
  const lead = 'You asked to join an organization when you signed up. Once your e-mail address is confirmed, the request goes to its owners by itself.';
  assert.ok(html.includes(lead), html);
  assert.doesNotMatch(html, /through its link/);
  assert.doesNotMatch(pl[lead], /link/);
  assert.match(html, /Confirm your e-mail address first/);
  assert.doesNotMatch(html, /Ask to join/);
  assert.doesNotMatch(html, /Organization name/);
});

test('a lobby that may not found an organization offers joining alone', () => {
  const html = render(h(LobbyView, { lobby: { ...base, canFound: false }, onChange: nothing, onCompany: () => undefined }));

  assert.doesNotMatch(html, /Found one of your own|Organization name/);
  assert.match(html, /Join with a code or link/);
  assert.match(render(h(LobbyView, { lobby: base, onChange: nothing, onCompany: () => undefined })), /Organization name/);
});

test('founding an organization says how much room for files it gets, as the server says', () => {
  const room = /You become its owner\. It starts empty\. It has 1\.25\u00a0GB of room for files\./;
  const lobby = { ...base, orgQuotaBytes: 1.25 * 1024 ** 3 };

  assert.match(render(h(LobbyView, { lobby, onChange: nothing, onCompany: () => undefined })), room);
  assert.doesNotMatch(render(h(LobbyView, { lobby: base, onChange: nothing, onCompany: () => undefined })), /room for files/, 'a server that does not say');
  assert.doesNotMatch(render(h(LobbyView, { lobby: { ...lobby, canFound: false }, onChange: nothing, onCompany: () => undefined })), /room for files/, 'nothing to found');
  assert.ok('It has {size} of room for files.' in pl);
});

test('a confirmed address tells whether the request to join it registered with went out with it', () => {
  const asked = render(h(ConfirmedNote, { asked: true }));
  assert.match(asked, /now have your request to join/);
  assert.match(asked, /If the code you signed up with is right/, 'a typed code as well as one out of a link');
  assert.doesNotMatch(asked, /link you opened/);
  assert.match(render(h(ConfirmedNote, { asked: false })), /found an organization or ask to join one now/);
});

test('every page that signs somebody in leads to a new password', () => {
  const pages = [
    h(LoginView, { onDone: nothing }),
    h(LoginView, { onDone: nothing, registrationOpen: true }),
    h(JoinView, { signedIn: null, registrationOpen: false, onSignedIn: nothing }),
    h(ConfirmView, { signedIn: null, onSignedIn: nothing }),
  ];

  for (const page of pages) {
    assert.match(render(page), /Forgot your password\?/);
  }
});

test('the page of a forgotten password asks for the address, or names the command where no mail goes', () => {
  const asks = render(h(ForgotView, { mailReady: true }));
  assert.match(asks, /type="email"/);
  assert.match(asks, /Mail me the link/);
  assert.doesNotMatch(asks, /reset-password/);

  const without = render(h(ForgotView, { mailReady: false }));
  assert.match(without, /sends no e-mail/);
  assert.match(without, /team-hub reset-password &lt;e-mail&gt;/);
  assert.doesNotMatch(without, /<form/, 'nothing to send');
});

test('every phrase of the sign-up screens has its Polish', () => {
  const files = ['../src/views/auth.tsx', '../src/components/legal.tsx', '../src/views/lobby.tsx', '../src/views/settings-people.tsx'];
  const phrases = files.flatMap((file) => [...readFileSync(new URL(file, import.meta.url), 'utf8').matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((found) => found[1].replace(/\\'/g, "'")));

  assert.ok(phrases.length > 50, `${phrases.length} phrases read`);
  assert.deepEqual(phrases.filter((phrase) => !(phrase in pl)), []);
});
