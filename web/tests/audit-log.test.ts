// The organization's audit log as its owners read it (`src/views/audit-log.ts`, `src/views/settings-audit.tsx`, TEAM-63).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import './render.ts';

const { AUDIT_GROUPS, AUDIT_KINDS, auditActor, auditDetails, auditSummary } = await import('../src/views/audit-log.ts');
const { pl } = await import('../src/i18n/pl.ts');

type Entry = Parameters<typeof auditSummary>[0];

const base: Entry = {
  id: 1,
  at: '2026-12-08T10:00:00.000Z',
  actorId: 7,
  actorName: 'Anna Owner',
  actorLabel: null,
  kind: 'member.role_changed',
  targetType: 'user',
  targetId: 9,
  targetLabel: 'Kate Member',
  project: null,
  detail: {},
};

test('every kind the server writes has words, and the words name the target', () => {
  const source = readFileSync(new URL('../src/bindings/AuditKind.ts', import.meta.url), 'utf8');
  const kinds = [...source.matchAll(/"([a-z_.]+)"/g)].map((match) => match[1]);

  assert.ok(kinds.length > 40);
  assert.deepEqual(kinds.filter((kind) => !(kind in AUDIT_KINDS)), []);
  assert.equal(auditSummary(base), 'Changed the role in the organization: Kate Member');
});

test('every kind the server writes falls in a group the log can be narrowed to', () => {
  const groups = new Set(AUDIT_GROUPS.map((group) => group.value));

  assert.deepEqual(Object.keys(AUDIT_KINDS).filter((kind) => !groups.has(kind.split('.')[0])), []);
});

test('every phrase of the log has Polish', () => {
  const page = readFileSync(new URL('../src/views/settings-audit.tsx', import.meta.url), 'utf8');
  const logic = readFileSync(new URL('../src/views/audit-log.ts', import.meta.url), 'utf8');
  const phrases = [...`${page}\n${logic}`.matchAll(/\bt\(\s*'((?:[^'\\]|\\.)*)'/g)].map((match) => match[1]);
  const words = [...Object.values(AUDIT_KINDS), ...AUDIT_GROUPS.map((group) => group.label)];

  assert.ok(phrases.length > 10);
  assert.deepEqual([...phrases, ...words].filter((phrase) => !(phrase in pl)), []);
});

test('what changed reads as before → after, field by field', () => {
  assert.deepEqual(auditDetails({ ...base, detail: { role: { from: 'member', to: 'owner' } } }), ['role: member → owner']);
  assert.deepEqual(
    auditDetails({ ...base, kind: 'project.updated', project: 'WEB', detail: { changes: { archived: { from: 0, to: 1 }, lead: { from: null, to: 'Anna' } } } }),
    ['Project: WEB', 'archived: 0 → 1', 'lead: — → Anna'],
  );
  assert.deepEqual(auditDetails({ ...base, kind: 'module.switched', detail: { enabled: false } }), ['switched off']);
  assert.deepEqual(auditDetails({ ...base, kind: 'secret.set', detail: {} }), []);
  assert.deepEqual(
    auditDetails({ ...base, kind: 'settings.changed', project: 'WEB', detail: { changes: { env: { added: ['BASE_URL'], removed: ['OLD', 'GONE'] } } } }),
    ['Project: WEB', 'env added: BASE_URL', 'env removed: OLD, GONE'],
  );
  // The switches of single sign-on in words, whose names in the database say nothing to an owner.
  const switched = { enabled: { from: false, to: true }, jit: { from: true, to: false }, required: { from: false, to: true } };
  assert.deepEqual(auditDetails({ ...base, kind: 'org.sso_changed', detail: { changes: { ...switched, issuer: { from: null, to: 'https://login.example' } } } }), [
    'Sign-in with a company account: no → yes',
    'Joining from there without an invitation: yes → no',
    'Company account only: no → yes',
    'issuer: — → https://login.example',
  ]);
  // A storage quota in bytes, or none for the instance's default.
  assert.deepEqual(auditDetails({ ...base, kind: 'org.quota_changed', detail: { quota: { from: null, to: 1610612736 } } }), ['Quota: Default → 1.5\u00a0GB']);
  // A project's limits (its quota, per file and per run) in bytes, or none for the default.
  assert.deepEqual(
    auditDetails({ ...base, kind: 'project.storage_limits_changed', project: 'WEB', detail: { quota: { from: 1073741824, to: null }, maxFile: { from: null, to: 52428800 }, maxRun: { from: 209715200, to: 104857600 } } }),
    ['Project: WEB', 'Quota: 1\u00a0GB → Default', 'Limit per file: Default → 50\u00a0MB', 'Limit per run: 200\u00a0MB → 100\u00a0MB'],
  );
});

test('a system, the instance and an invited person are named without an account', () => {
  assert.equal(auditActor(base), 'Anna Owner');
  assert.equal(auditActor({ ...base, actorId: null, actorName: null, actorLabel: 'instance' }), 'The administrator of this instance');
  assert.equal(auditActor({ ...base, actorId: null, actorName: null, actorLabel: 'invited' }), 'The invited person');
  assert.equal(auditActor({ ...base, actorId: null, actorName: null, actorLabel: 'GitHub' }), 'GitHub');
});

test('a request to delete the organization says when it goes, and the undo has words of its own', () => {
  const lines = auditDetails({ ...base, kind: 'org.deletion_requested', targetType: 'organization', detail: { deleteAfter: '2026-12-15T10:00:00.000Z' } });

  assert.equal(lines.length, 1);
  assert.match(lines[0], /^To be deleted after: \d/);
  assert.ok(!lines[0].includes('T10:00'), 'a date as people read it, not the stored one');
  assert.equal(auditSummary({ ...base, kind: 'org.deletion_cancelled', targetLabel: 'Acme' }), 'Kept the organization instead of deleting it: Acme');
});

test('a suspension says why, and by whom without an account', () => {
  const entry = { ...base, actorId: null, actorName: null, actorLabel: 'instance', kind: 'org.suspended' as const, targetType: 'organization', targetLabel: 'Acme', detail: { reason: 'Spam' } };

  assert.equal(auditSummary(entry), 'Suspended the organization: Acme');
  assert.equal(auditActor(entry), 'The administrator of this instance');
  assert.deepEqual(auditDetails(entry), ['Reason: Spam']);
  assert.equal(auditSummary({ ...entry, kind: 'org.restored', detail: {} }), 'Restored the organization: Acme');
});
