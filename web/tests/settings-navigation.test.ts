import assert from 'node:assert/strict';
import test from 'node:test';
import { createElement as h } from 'react';
import { render } from './render.ts';

Object.assign(window, { addEventListener: () => undefined, removeEventListener: () => undefined });
const { settingsGroups, filterSettings, SettingsNavigation } = await import('../src/views/settings-navigation.tsx');

const entry = (id: string, adminOnly = false, operator = false) => ({ id, label: () => id, render: () => null, adminOnly, operator });
const modules = [entry('agents'), entry('jira', true), entry('github', true, true)];

test('search and settings share the same permitted destinations', () => {
  for (const [owner, operator, expected] of [
    [false, false, ['agents']],
    [false, true, ['agents', 'github']],
    [true, false, ['agents', 'jira', 'github']],
    [true, true, ['agents', 'jira', 'github']],
  ] as const) {
    const { groups, moduleTabs } = settingsGroups(owner, operator, true, modules);
    assert.deepEqual(moduleTabs.map((entry) => entry.id), expected);
    const ids = groups.flatMap((group) => group.links.map((link) => link.id));
    assert.equal(ids.includes('audit'), owner || operator);
    assert.equal(ids.includes('storage'), operator);
    assert.equal(ids.includes('sso'), owner);
    assert.equal(filterSettings(groups, 'JIRA').length, owner ? 1 : 0);
  }
  assert.equal(settingsGroups(false, false, false, []).groups.length, 2);
});

test('filter matches Polish names, group names and multiple words without changing the route list', () => {
  const links = [{ id: 'audit', label: 'Dziennik zmian' }, { id: 'sso', label: 'Logowanie jednokrotne' }];
  const groups = [{ title: 'Bieżąca organizacja', links }];
  assert.deepEqual(filterSettings(groups, '  ZMIAN biezaca '), [{ title: groups[0].title, links: [links[0]] }]);
  assert.deepEqual(filterSettings(groups, 'inne'), []);
  assert.deepEqual(filterSettings(groups, ' '), groups);
});

test('the mobile disclosure and desktop menu share one set of navigable links', () => {
  const { groups } = settingsGroups(true, true, true, modules);
  const html = render(h(SettingsNavigation, { groups, current: groups[0].links[1] }));
  assert.match(html, /aria-expanded="false" aria-controls="([^"]+)"[^>]*>Notifications[\s\S]*id="\1"/);
  assert.match(html, /type="search"[^>]+aria-label="Search settings"/);
  assert.match(html, /href="\/settings\/notifications" aria-current="page"/);
  assert.equal(html.match(/aria-current=/g)?.length, 1);
  assert.match(html, /href="\/settings\/organization">Current organization/);
  assert.match(html, /href="\/settings\/organizations">All organizations/);
});
