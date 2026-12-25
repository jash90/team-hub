import { useState, type ReactNode } from 'react';

import { api } from '@/api.ts';
import type { AutomationRule } from '@/bindings/AutomationRule.ts';
import type { Project } from '@/bindings/Project.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, ConfirmDialog, Empty, ErrorNote, SettingsCard, SkeletonRows, Tag, attempt, personName } from '@/components/ui.tsx';
import { countOf, t } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { useRemote, useSession } from '@/session.tsx';

import { RuleDialog } from './rule-dialog.tsx';
import { RuleLog } from './rule-log.tsx';
import { actionText, triggerText } from './rule.ts';

/** A project's rules. Everybody in the project reads them and their logs; its administrators change them. */
export function AutomationSettings({ project }: { project: Project }) {
  const rules = useRemote(() => api.get<AutomationRule[]>(`/api/m/automation/projects/${project.key}/rules`), [project.key]);
  const [open, setOpen] = useState<{ what: 'form'; rule: AutomationRule | null } | { what: 'log' | 'delete'; rule: AutomationRule } | null>(null);
  const admin = project.role === 'admin';
  const close = () => setOpen(null);

  return (
    <SettingsCard
      title={t('Automation')}
      lead={t('Rules change an issue by themselves when something happens to it. A rule never sets off another rule, and what comes from Jira sets off none.')}
      action={
        admin && (
          <Button icon="plus" onClick={() => setOpen({ what: 'form', rule: null })}>
            {t('New rule')}
          </Button>
        )
      }
    >
      {!rules.data && !rules.error && <SkeletonRows rows={3} />}
      {rules.error && !rules.data && <ErrorNote message={rules.error} />}
      {rules.data?.length === 0 && <Empty icon="refresh" title={t('This project has no rules yet')} />}
      {rules.data && rules.data.length > 0 && (
        <ul className="automation-rules">
          {rules.data.map((rule) => (
            <RuleRow
              key={rule.id}
              rule={rule}
              project={project}
              onSwitch={(enabled) => void attempt(() => api.patch(`/api/m/automation/rules/${rule.id}`, { enabled })).then(rules.reload)}
              onOpen={(what) => setOpen({ what, rule })}
            />
          ))}
        </ul>
      )}
      {open?.what === 'form' && <RuleDialog project={project} rule={open.rule} onClose={close} onSaved={rules.reload} />}
      {open?.what === 'log' && <RuleLog rule={open.rule} onClose={close} />}
      {open?.what === 'delete' && (
        <ConfirmDialog
          title={t('Delete “{name}”?', { name: open.rule.name })}
          body={t('The rule is deleted with its log. What it changed stays as it is.')}
          confirm={t('Delete')}
          danger
          onClose={close}
          onConfirm={async () => {
            await api.del(`/api/m/automation/rules/${open.rule.id}`);
            await rules.reload();
          }}
        />
      )}
    </SettingsCard>
  );
}

type RuleRowProps = { rule: AutomationRule; project: Project; onSwitch: (enabled: boolean) => void; onOpen: (what: 'form' | 'log' | 'delete') => void };

export function RuleRow({ rule, project, onSwitch, onOpen }: RuleRowProps) {
  const { userById } = useSession();
  const admin = project.role === 'admin';
  const nameOf = (id: number): string => {
    const person = userById(id);

    return person ? personName(person) : '?';
  };

  return (
    <li className={rule.enabled ? 'automation-rule' : 'automation-rule automation-rule-off'}>
      <label className="switch">
        <input type="checkbox" role="switch" checked={rule.enabled} disabled={!admin} aria-label={t('Rule “{name}”', { name: rule.name })} onChange={(event) => onSwitch(event.target.checked)} />
        <span />
      </label>
      <div className="automation-rule-body">
        <h3>
          {rule.name} {rule.enabled && rule.failures > 0 && <Tag tone="amber">{countOf(rule.failures, 'failed run in a row', 'failed runs in a row')}</Tag>}
        </h3>
        <dl>
          <Line label={t('When')}>{triggerText(rule.trigger, project)}</Line>
          <Line label={t('Only if')}>{rule.condition ? <code>{rule.condition}</code> : <span className="muted">{t('always')}</span>}</Line>
          <Line label={t('Then')}>
            {rule.actions.map((action) => (
              <span key={action.kind} className="automation-action">
                {actionText(action, project, nameOf)}
              </span>
            ))}
          </Line>
        </dl>
        {rule.offReason && (
          <p className="note">
            <Icon name="alert" />
            <span>
              {t('This rule switched itself off: {reason}.', { reason: translateServer(rule.offReason) })} {t('Its log says what went wrong.')}{' '}
              {admin && t('Once you switch it on again, it acts with your permissions.')}
            </span>
          </p>
        )}
        <p className="muted automation-runs-as">{t('runs as {name}', { name: nameOf(rule.runAsId) })}</p>
      </div>
      <div className="automation-rule-side">
        <Button size="sm" icon="history" aria-label={t('Log of the rule “{name}”', { name: rule.name })} onClick={() => onOpen('log')}>
          {t('Log')}
        </Button>
        {admin && (
          <>
            <Button size="sm" variant="ghost" icon="edit" aria-label={t('Edit the rule “{name}”', { name: rule.name })} title={t('Edit')} onClick={() => onOpen('form')} />
            <Button size="sm" variant="ghost" icon="trash" aria-label={t('Delete the rule “{name}”', { name: rule.name })} title={t('Delete')} onClick={() => onOpen('delete')} />
          </>
        )}
      </div>
    </li>
  );
}

function Line({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div>
      <dt>{label}</dt>
      <dd>{children}</dd>
    </div>
  );
}
