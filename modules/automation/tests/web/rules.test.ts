// The project's rules on the screen: the list, the form with what the server refused, and the log.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { render } from '../../../../web/tests/render.ts';

import type { AutomationRule } from '@/bindings/AutomationRule.ts';
import type { Project } from '@/bindings/Project.ts';

Object.assign((globalThis as unknown as { window: object }).window, { location: { reload: () => undefined }, addEventListener: () => undefined, removeEventListener: () => undefined });

const { createElement: h } = await import('react');
const { addTranslations, setLanguage } = await import('../../../../web/src/i18n/index.ts');
const { SessionProvider } = await import('../../../../web/src/session.tsx');
const { RuleRow } = await import('../../web/settings.tsx');
const { RuleFields } = await import('../../web/rule-dialog.tsx');
const { RunList } = await import('../../web/rule-log.tsx');
const { FIELDS, draftOf, inputOf } = await import('../../web/rule.ts');
const { polish } = await import('../../web/pl.ts');

addTranslations(polish);

const status = (id: number, name: string) => ({ id, name, category: 'todo', color: 'gray', position: id });
const project = (role: string) => ({ id: 1, key: 'WEB', name: 'Web shop', role, statuses: [status(1, 'To do'), status(2, 'Done')], labels: ['vip'] }) as unknown as Project;
const ada = { id: 1, name: 'Ada', email: 'ada@example.com', active: true };
// A name that is also a phrase of the interface.
const label = { id: 2, name: 'Labels', email: 'labels@example.com', active: true };
const zoe = { id: 3, name: 'Zoe', email: 'zoe@example.com', active: false };
const boot = { user: { id: 1 }, users: [ada, label, zoe], formerUsers: [], modules: [], projects: [] } as never;

const rule = (changes: Partial<AutomationRule> = {}): AutomationRule => ({
  id: 7,
  projectId: 1,
  name: 'Bugs first',
  trigger: { kind: 'statusChanged', to: 2 },
  condition: 'type = Bug',
  actions: [{ kind: 'setStatus', statusId: 1 }, { kind: 'assign', userId: 2 }],
  enabled: true,
  runAsId: 1,
  failures: 0,
  offReason: null,
  createdAt: '2026-12-01T10:00:00Z',
  updatedAt: '2026-12-01T10:00:00Z',
  ...changes,
});

// A one-letter word of Polish is joined to the next one with a space that does not break.
const show = (element: Parameters<typeof render>[0]) => render(h(SessionProvider, { boot, refresh: async () => undefined }, element)).replaceAll('\u00a0', ' ');
const row = (changes: Partial<AutomationRule> = {}, role = 'admin') => show(h(RuleRow, { rule: rule(changes), project: project(role), onSwitch: () => undefined, onOpen: () => undefined }));
const fields = (draft: ReturnType<typeof draftOf>, refusal: { code: string; message: string } | null = null) =>
  show(h(RuleFields, { project: project('admin'), draft, refusal, onChange: () => undefined }));

function inPolish(check: () => void): void {
  setLanguage('pl');
  try {
    check();
  } finally {
    setLanguage('en');
  }
}

/** The part of the form a refusal's code names, up to the next part. */
const part = (html: string, code: string) => html.split(`data-part="${code}"`)[1]?.split('data-part=')[0] ?? assert.fail(`no part ${code}`);
/** The tag that holds `text`. */
const tag = (html: string, text: string) => html.match(new RegExp(`<[^>]*${text}[^>]*>`))?.[0] ?? assert.fail(`no tag with ${text}`);

test('an administrator switches and changes a rule, anybody else reads it and its log', () => {
  const admin = row();
  assert.doesNotMatch(tag(admin, 'role="switch"'), /disabled/);
  assert.match(tag(admin, 'role="switch"'), /aria-label="Rule “Bugs first”"/);
  assert.match(admin, /aria-label="Edit the rule “Bugs first”"/);
  assert.match(admin, /aria-label="Delete the rule “Bugs first”"/);

  for (const role of ['member', 'viewer']) {
    const reader = row({}, role);
    assert.match(tag(reader, 'role="switch"'), /disabled/, role);
    assert.doesNotMatch(reader, /(Edit|Delete) the rule/, role);
    assert.doesNotMatch(tag(reader, 'aria-label="Log of the rule “Bugs first”"'), /disabled/, role);
    assert.match(reader, /type = Bug/, role);
  }
});

test('a rule reads the same in Polish, but for the names people gave', () => {
  assert.match(row(), /The status changes to “Done”/);
  assert.match(row(), /Status: To do.*Assignee: Labels/);

  inPolish(() => {
    const html = row();
    assert.match(html, /Status zmienia się na „Done”/);
    assert.match(html, /Status: To do.*Wykonawca: Labels/);
    assert.match(row({ condition: '', trigger: { kind: 'fieldChanged', fields: ['labels', 'due'] } }), /Zmienia się pole: Etykiety, Termin.*zawsze/);
  });
});

test('a rule that switched itself off says why, and who may switch it on is told what that means', () => {
  const off = { enabled: false, failures: 5, offReason: 'It failed five times in a row' };
  assert.match(row(off), /This rule switched itself off: It failed five times in a row\. Its log says what went wrong\. Once you switch it on again, it acts with your permissions\./);
  assert.doesNotMatch(row(off, 'member'), /Once you switch it on/);
  assert.doesNotMatch(tag(row(off), 'role="switch"'), /disabled|checked/);
  // Switched off by a person, it has nothing to explain.
  assert.doesNotMatch(row({ enabled: false }), /switched itself off/);

  inPolish(() => assert.match(row(off), /Ta reguła sama się wyłączyła: Nie udała się pięć razy z rzędu\. W jej dzienniku/));
});

test('failures in a row are counted while the rule still runs', () => {
  assert.doesNotMatch(row(), /in a row/);
  assert.match(row({ failures: 1 }), /1 failed run in a row/);
  assert.match(row({ failures: 3 }), /3 failed runs in a row/);
  assert.doesNotMatch(row({ failures: 5, enabled: false }), /in a row/);

  inPolish(() => {
    assert.match(row({ failures: 1 }), /1 nieudane uruchomienie z rzędu/);
    assert.match(row({ failures: 3 }), /3 nieudane uruchomienia z rzędu/);
    assert.match(row({ failures: 5 }), /5 nieudanych uruchomień z rzędu/);
  });
});

test('a rule comes back from the form as it was', () => {
  const actions: AutomationRule['actions'] = [
    { kind: 'setStatus', statusId: 2 },
    { kind: 'assign', userId: 1 },
    { kind: 'setPriority', priority: 1 },
    { kind: 'addLabels', labels: ['vip', 'urgent'] },
    { kind: 'removeLabels', labels: ['later'] },
    { kind: 'addComment', body: 'Thank you\n' },
  ];
  const triggers: AutomationRule['trigger'][] = [{ kind: 'issueCreated' }, { kind: 'commentAdded' }, { kind: 'statusChanged', to: null }, { kind: 'statusChanged', to: 2 }, { kind: 'fieldChanged', fields: ['sprint', 'due'] }];

  for (const trigger of triggers) {
    assert.deepEqual(inputOf(draftOf(rule({ trigger, actions }))), { name: 'Bugs first', trigger, condition: 'type = Bug', actions });
  }

  for (const kind of ['assignReporter', 'unassign'] as const) {
    assert.deepEqual(inputOf(draftOf(rule({ actions: [{ kind }] }))).actions, [{ kind }]);
  }

  // Nothing is chosen for a new rule: that it needs an action is the server's to say.
  assert.deepEqual(inputOf(draftOf(null)), { name: '', trigger: { kind: 'issueCreated' }, condition: '', actions: [] });
  assert.deepEqual(inputOf({ ...draftOf(null), addLabels: ' , a,, b ', comment: '  ' }).actions, [{ kind: 'addLabels', labels: ['a', 'b'] }]);
});

test('what the server refused stands at its field, which names it as its description', () => {
  const draft = draftOf(rule({ actions: [{ kind: 'setStatus', statusId: 9 }] }));
  const message = 'That status does not belong to this project';

  // The trigger and the action name a status: the code tells them apart.
  for (const [code, other] of [['rule_status', 'rule_trigger'], ['rule_trigger', 'rule_status']] as const) {
    const html = fields(draft, { code, message });
    assert.ok(part(html, code).includes(message), code);
    assert.match(part(html, code), /<select[^>]*aria-invalid="true" aria-describedby="automation-problem"/, code);
    assert.ok(!part(html, other).includes(message), code);
    assert.equal(html.split('role="alert"').length, 2, code);
  }

  for (const code of ['rule_name', 'rule_assignee', 'rule_priority', 'rule_add_labels', 'rule_remove_labels', 'rule_comment']) {
    assert.match(part(fields(draft, { code, message: 'No' }), code), /<(input|select|textarea)[^>]*aria-invalid="true" aria-describedby="automation-problem"/, code);
  }

  const condition = 'The condition cannot be understood at character 18: Unknown field "colour"';
  assert.match(part(fields(draft, { code: 'rule_condition', message: condition }), 'rule_condition'), /aria-invalid="true".*at character 18: Unknown field/);
  assert.match(fields(draft, { code: 'rule_actions', message: 'The rule needs at least one action' }), /The rule needs at least one action/);
  assert.doesNotMatch(fields(draft), /role="alert"|aria-invalid="true"/);
});

test('the form keeps a status that is gone in sight, and offers nobody who has left', () => {
  const html = fields(draftOf(rule({ trigger: { kind: 'statusChanged', to: 9 }, actions: [{ kind: 'setStatus', statusId: 2 }, { kind: 'assign', userId: 3 }] })));
  assert.match(part(html, 'rule_trigger'), /<option value="9" selected="">\?<\/option>/);
  assert.match(part(html, 'rule_status'), /<option value="2" selected="">Done<\/option>/);
  assert.match(part(html, 'rule_assignee'), /<option value="3" selected="">Zoe<\/option>/);
  assert.doesNotMatch(fields(draftOf(null)), /Zoe/);

  // Statuses and people keep their names, whatever the interface says for the same words.
  inPolish(() => {
    const polish = fields(draftOf(rule()));
    assert.match(part(polish, 'rule_status'), /Bez zmian<.*>To do<.*>Done</);
    assert.match(part(polish, 'rule_assignee'), /Zgłaszający<.*>Labels</);
  });
});

test('the form says what a rule does not see and what a change of many issues brings', () => {
  const html = fields({ ...draftOf(null), trigger: 'fieldChanged' });
  assert.match(html, /When many issues change at once, the rule acts on each of them: people may get a notification and an e-mail for every one\./);
  assert.match(html, /id="automation-bulk-moves"[^>]*>Sprint and Fix version: the rule does not see/);
  // The note belongs to the two fields it is about.
  assert.equal(html.split('aria-describedby="automation-bulk-moves"').length, 3);
  const choices = html.split('class="automation-fields"')[1].split('</div>')[0];
  assert.equal(choices.split('type="checkbox"').length - 1, Object.keys(FIELDS).length);
  assert.doesNotMatch(fields(draftOf(null)), /automation-bulk-moves/);
});

test('the log says what happened without the issue being opened, also when the issue is gone', () => {
  const at = '2026-12-01T10:00:00Z';
  const runs = [
    { id: 3, issueKey: 'WEB-4', at, state: 'done' as const, message: null },
    { id: 2, issueKey: 'WEB-3', at, state: 'failed' as const, message: 'That status does not belong to this project' },
    { id: 1, issueKey: null, at, state: 'done' as const, message: null },
  ];
  const html = show(h(RunList, { runs, onClose: () => undefined }));
  assert.match(html, /href="\/issue\/WEB-4"[^>]*>WEB-4<.*Done.*WEB-3.*Failed: That status does not belong to this project.*an issue no longer in this project/);

  inPolish(() => assert.match(show(h(RunList, { runs, onClose: () => undefined })), /Gotowe.*Nie udało się: Ten status nie należy do tego projektu.*zadanie, którego nie ma już w tym projekcie/));
});

test('the approved endpoint is a switch, never an address or secret in a rule', () => {
  const draft = draftOf(null);
  draft.webhook = true;
  const input = inputOf(draft);
  assert.deepEqual(input.actions, [{ kind: 'webhook' }]);
  assert.equal(draftOf({ ...input, actions: input.actions }).webhook, true);
});
