import type { AutomationAction } from '@/bindings/AutomationAction.ts';
import type { AutomationField } from '@/bindings/AutomationField.ts';
import type { AutomationRule } from '@/bindings/AutomationRule.ts';
import type { AutomationRuleInput } from '@/bindings/AutomationRuleInput.ts';
import type { AutomationTrigger } from '@/bindings/AutomationTrigger.ts';
import type { Project } from '@/bindings/Project.ts';
import { priorityName } from '@/components/issue-bits.tsx';
import { t } from '@/i18n/index.ts';

/** The fields a rule can wait for, in the words the rest of the interface has for them. */
export const FIELDS: Record<AutomationField, string> = {
  summary: 'Summary',
  description: 'Description',
  type: 'Type',
  parent: 'Parent',
  priority: 'Priority',
  assignee: 'Assignee',
  reporter: 'Reporter',
  sprint: 'Sprint',
  version: 'Fix version',
  points: 'Story points',
  due: 'Due date',
  estimate: 'Estimate',
  labels: 'Labels',
  components: 'Components',
};

/** The triggers, as the form offers them. */
export const TRIGGERS: Record<AutomationTrigger['kind'], string> = {
  issueCreated: 'An issue is created',
  statusChanged: 'The status changes',
  fieldChanged: 'A field changes',
  commentAdded: 'A comment is added',
};

/** A rule as the form edits it: one line for each thing a rule can set, null or empty for what it leaves alone. */
export type Draft = {
  name: string;
  trigger: AutomationTrigger['kind'];
  /** The status the issue has to come to; null for any. */
  to: number | null;
  fields: AutomationField[];
  condition: string;
  statusId: number | null;
  assignee: number | 'reporter' | 'nobody' | null;
  priority: number | null;
  /** Labels as they are typed, with commas between them. */
  addLabels: string;
  removeLabels: string;
  comment: string;
  webhook: boolean;
};

export function draftOf(rule: AutomationRule | null): Draft {
  const draft: Draft = {
    name: rule?.name ?? '',
    trigger: rule?.trigger.kind ?? 'issueCreated',
    to: rule?.trigger.kind === 'statusChanged' ? rule.trigger.to : null,
    fields: rule?.trigger.kind === 'fieldChanged' ? rule.trigger.fields : [],
    condition: rule?.condition ?? '',
    statusId: null,
    assignee: null,
    priority: null,
    addLabels: '',
    removeLabels: '',
    comment: '',
    webhook: false,
  };

  for (const action of rule?.actions ?? []) {
    if (action.kind === 'setStatus') {
      draft.statusId = action.statusId;
    } else if (action.kind === 'assign') {
      draft.assignee = action.userId;
    } else if (action.kind === 'assignReporter') {
      draft.assignee = 'reporter';
    } else if (action.kind === 'unassign') {
      draft.assignee = 'nobody';
    } else if (action.kind === 'setPriority') {
      draft.priority = action.priority;
    } else if (action.kind === 'addLabels') {
      draft.addLabels = action.labels.join(', ');
    } else if (action.kind === 'removeLabels') {
      draft.removeLabels = action.labels.join(', ');
    } else if (action.kind === 'webhook') {
      draft.webhook = true;
    } else {
      draft.comment = action.body;
    }
  }

  return draft;
}

function labelList(text: string): string[] {
  return text
    .split(',')
    .map((label) => label.trim())
    .filter(Boolean);
}

/** The draft as the server takes it. What is missing or wrong in it is the server's to say. */
export function inputOf(draft: Draft): AutomationRuleInput {
  const actions: AutomationAction[] = [];
  const [addLabels, removeLabels] = [labelList(draft.addLabels), labelList(draft.removeLabels)];

  if (draft.statusId !== null) {
    actions.push({ kind: 'setStatus', statusId: draft.statusId });
  }

  if (draft.assignee !== null) {
    actions.push(draft.assignee === 'reporter' ? { kind: 'assignReporter' } : draft.assignee === 'nobody' ? { kind: 'unassign' } : { kind: 'assign', userId: draft.assignee });
  }

  if (draft.priority !== null) {
    actions.push({ kind: 'setPriority', priority: draft.priority });
  }

  if (addLabels.length > 0) {
    actions.push({ kind: 'addLabels', labels: addLabels });
  }

  if (removeLabels.length > 0) {
    actions.push({ kind: 'removeLabels', labels: removeLabels });
  }

  if (draft.webhook) actions.push({ kind: 'webhook' });
  if (draft.comment.trim()) {
    actions.push({ kind: 'addComment', body: draft.comment });
  }

  const trigger: AutomationTrigger =
    draft.trigger === 'statusChanged' ? { kind: 'statusChanged', to: draft.to } : draft.trigger === 'fieldChanged' ? { kind: 'fieldChanged', fields: draft.fields } : { kind: draft.trigger };

  return { name: draft.name, trigger, condition: draft.condition, actions };
}

function statusName(project: Project, id: number): string {
  return project.statuses.find((status) => status.id === id)?.name ?? '?';
}

/** What the rule waits for, in words. */
export function triggerText(trigger: AutomationTrigger, project: Project): string {
  if (trigger.kind === 'statusChanged' && trigger.to !== null) {
    return t('The status changes to “{status}”', { status: statusName(project, trigger.to) });
  }

  if (trigger.kind === 'fieldChanged') {
    return t('A field changes: {fields}', { fields: trigger.fields.map((field) => t(FIELDS[field])).join(', ') });
  }

  return t(TRIGGERS[trigger.kind]);
}

/** One thing the rule does, under the name the form has for it. */
export function actionText(action: AutomationAction, project: Project, personName: (id: number) => string): string {
  const [label, value] = ((): [string, string] => {
    switch (action.kind) {
      case 'setStatus':
        return [t('Status'), statusName(project, action.statusId)];
      case 'assign':
        return [t('Assignee'), personName(action.userId)];
      case 'assignReporter':
        return [t('Assignee'), t('the reporter')];
      case 'unassign':
        return [t('Assignee'), t('nobody')];
      case 'setPriority':
        return [t('Priority'), priorityName(action.priority)];
      case 'addLabels':
        return [t('Add labels'), action.labels.join(', ')];
      case 'removeLabels':
        return [t('Remove labels'), action.labels.join(', ')];
      case 'webhook':
        return [t('Webhook'), t('Approved project endpoint')];
      case 'addComment':
        return [t('Add a comment'), action.body];
    }
  })();

  return `${label}: ${value}`;
}
