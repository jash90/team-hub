// The organization's connection to Atlassian Cloud as its owners see it (`src/views/settings-atlassian.tsx`, TEAM-56).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { createElement as h } from 'react';

import { render } from './render.ts';

// The page pulls in the shared controls, which listen to the browser when they load: give the bare
// window of `render.ts` what they reach for.
Object.assign((globalThis as unknown as { window: object }).window, { addEventListener: () => undefined, removeEventListener: () => undefined });

const { ConnectionView, ReturnNote, problemText, returnError } = await import('../src/views/settings-atlassian.tsx');
const { pl } = await import('../src/i18n/pl.ts');

type Connection = Parameters<typeof problemText>[0];

const nothing = () => undefined;
const site = { cloudId: 'cloud-acme', name: 'Acme', url: 'https://acme.atlassian.net' };
const base: Connection = {
  appReady: true,
  state: 'none',
  site: null,
  sites: [],
  connectedBy: null,
  connectedAt: null,
  problem: null,
  problemDetail: null,
  problemAt: null,
};

const view = (data: Connection, returned = '') => render(h(ConnectionView, { data, returned, busy: false, onConnect: nothing, onDisconnect: nothing, onChoose: nothing }));

test('a broken connection says why, keeps the site and who connected, and offers to connect again', () => {
  const html = view({ ...base, state: 'broken', site, connectedBy: 'Bartek Admin', problem: 'refused', problemDetail: 'Unknown or invalid refresh token.' });

  assert.match(html, /needs reconnecting/);
  assert.match(html, /Atlassian no longer renews the access: Unknown or invalid refresh token\./);
  assert.match(html, /Connected by Bartek Admin/);
  assert.match(html, /href="https:\/\/acme\.atlassian\.net"/);
  assert.match(html, /Connect again/);
  assert.doesNotMatch(html, /Connect to Atlassian</);
});

test('an access that ran out with nothing to renew it is told apart from a refusal', () => {
  assert.equal(problemText({ ...base, state: 'broken', problem: 'expired' }), 'The access ran out and Atlassian gave nothing to renew it with.');
  assert.equal(problemText({ ...base, state: 'broken', problem: 'refused' }), 'Atlassian no longer renews the access.');
});

test('the sites to choose from are listed, and connecting waits for the app', () => {
  const choosing = view({ ...base, state: 'choosing', sites: [site, { cloudId: 'cloud-beta', name: 'Beta', url: 'https://beta.atlassian.net' }] });
  assert.equal(choosing.split('Use this site').length - 1, 2);

  const waiting = view({ ...base, appReady: false });
  assert.match(waiting, /has not set up the Atlassian app yet/);
  assert.match(waiting, /<button[^>]*disabled=""[^>]*>Connect to Atlassian/);
});

test('the return from Atlassian is shown once, an error by its code in the words of the interface', () => {
  assert.match(render(h(ReturnNote, { returned: '?atlassian=connected' })), /The organization is connected to Atlassian\./);
  assert.match(render(h(ReturnNote, { returned: '?error=declined' })), /The access was not granted on Atlassian\./);
  assert.equal(render(h(ReturnNote, { returned: '' })), '');
});

test('an address someone else wrote does not choose what the page says', () => {
  const crafted = '?error=Your%20session%20expired%2C%20sign%20in%20again%20at%20https%3A%2F%2Fevil.example';

  assert.equal(render(h(ReturnNote, { returned: crafted })), '');
  assert.equal(returnError('Your session expired'), null);
});

test('every code the server sends back has words', () => {
  const source = readFileSync(new URL('../../crates/hub-app/src/services/atlassian.rs', import.meta.url), 'utf8');
  const body = source.slice(source.indexOf('pub fn return_code'));
  const codes = [...body.slice(0, body.indexOf('\n}\n')).matchAll(/=> "([a-z-]+)"/g)].map((match) => match[1]);

  assert.ok(codes.length >= 7);
  assert.deepEqual(codes.filter((code) => returnError(code) === null), []);
});

test('every phrase of the page has Polish', () => {
  const source = readFileSync(new URL('../src/views/settings-atlassian.tsx', import.meta.url), 'utf8');
  const phrases = [...source.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);
  const lead = source.match(/const LEAD =\s*'([^']*)'/)?.[1];

  assert.ok(phrases.length > 20);
  assert.deepEqual([...phrases, lead].filter((phrase) => phrase !== undefined && !(phrase in pl)), []);
});

test('the page says that, once connected, Jira and Confluence Cloud go through the connection, and when the token still serves', () => {
  const source = readFileSync(new URL('../src/views/settings-atlassian.tsx', import.meta.url), 'utf8');
  const lead = source.match(/const LEAD =\s*'([^']*)'/)?.[1] ?? '';

  assert.match(lead, /Once it is connected, imports, syncs and changes sent to Jira Cloud and Confluence Cloud go through it/);
  // A connection granted less than the app asks for now still leaves the address and API token in use.
  assert.match(lead, /serve only until then, while the connection lacks a permission the app now needs, and for Server and Data Center/);
  assert.doesNotMatch(lead, /still use/);
  assert.match(pl[lead] ?? '', /Po połączeniu importy, synchronizacje i zmiany wysyłane do Jira Cloud i Confluence Cloud przechodzą przez nie/);
  assert.match(pl[lead] ?? '', /gdy połączeniu brakuje uprawnienia, którego aplikacja teraz potrzebuje/);
});

test('a connected site without Jira or Confluence is named in Polish, with no address to check', async () => {
  const { serverTranslator } = await import('../src/i18n/server-match.ts');
  const { exact, patterns } = await import('../src/i18n/server.pl.ts');
  const translator = serverTranslator(exact, patterns);
  const site = 'https://acme.atlassian.net';

  assert.equal(
    translator.translate(`The connected Atlassian site ${site} has no Confluence; add Confluence to that site, or connect a site that has it`),
    `Połączona witryna Atlassiana ${site} nie ma Confluence; dodaj Confluence do tej witryny albo połącz witrynę, która je ma`,
  );
  assert.equal(
    translator.translate(`The connected Atlassian site ${site} has no Confluence space DOC`),
    `Połączona witryna Atlassiana ${site} nie ma przestrzeni Confluence DOC`,
  );
  assert.equal(
    translator.translate(`The connected Atlassian site ${site} has no Jira; add Jira to that site, or connect a site that has it`),
    `Połączona witryna Atlassiana ${site} nie ma Jiry; dodaj Jirę do tej witryny albo połącz witrynę, która ją ma`,
  );
  assert.equal(
    translator.translate('Confluence on the connected Atlassian site does not have that page or space, or does not show it to the account that connected'),
    'Confluence na połączonej witrynie Atlassiana nie ma tej strony ani przestrzeni albo nie pokazuje jej kontu, które się połączyło',
  );
  assert.equal(
    translator.translate('Jira on the connected Atlassian site does not have that project or issue, or does not show it to the account that connected'),
    'Jira na połączonej witrynie Atlassiana nie ma tego projektu ani zadania albo nie pokazuje go kontu, które się połączyło',
  );
  // An address and a token keep the advice to check them.
  assert.equal(
    translator.translate('Confluence has nothing at that address; check the address and the space key'),
    'Pod tym adresem Confluence nic nie ma; sprawdź adres i klucz przestrzeni',
  );
});
