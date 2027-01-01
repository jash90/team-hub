import { api } from '@/api.ts';
import type { AutomationRule } from '@/bindings/AutomationRule.ts';
import type { AutomationRun } from '@/bindings/AutomationRun.ts';
import { Icon } from '@/components/icon.tsx';
import { openIssue } from '@/components/issue-bits.tsx';
import { Dialog, ErrorNote, SkeletonRows } from '@/components/ui.tsx';
import { formatDateTime, t } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link } from '@/router.tsx';
import { useRemote } from '@/session.tsx';

/** What the rule did lately, and why it could not where it failed. */
export function RuleLog({ rule, onClose }: { rule: AutomationRule; onClose: () => void }) {
  const runs = useRemote(() => api.get<AutomationRun[]>(`/api/m/automation/rules/${rule.id}/runs`), [rule.id]);

  return (
    <Dialog title={t('Log of the rule “{name}”', { name: rule.name })} onClose={onClose} losesNothing>
      <p className="muted automation-log-lead">{t('The 100 newest runs of the last 30 days. An issue that does not meet the condition leaves no entry.')}</p>
      {!runs.data && !runs.error && <SkeletonRows rows={4} />}
      {runs.error && !runs.data && <ErrorNote message={runs.error} />}
      {runs.data?.length === 0 && <p>{t('The rule has not run yet.')}</p>}
      {runs.data && runs.data.length > 0 && <RunList runs={runs.data} onClose={onClose} />}
    </Dialog>
  );
}

export function RunList({ runs, onClose }: { runs: AutomationRun[]; onClose: () => void }) {
  return (
    <ul className="automation-log">
      {runs.map((run) => (
        <li key={run.id} className={`automation-run automation-run-${run.state}`}>
          <Icon name={run.state === 'done' ? 'check' : 'alert'} />
          <span className="automation-run-issue">
            {run.issueKey ? <RunIssue issueKey={run.issueKey} onClose={onClose} /> : <span className="muted">{t('an issue no longer in this project')}</span>}
          </span>
          <span className="automation-run-text">{run.state === 'pending' ? t('Awaiting delivery') : run.state === 'done' ? t('Done') : t('Failed: {reason}', { reason: t(translateServer(run.message ?? '')) })}</span>
          <time className="muted" dateTime={run.at}>
            {formatDateTime(run.at)}
          </time>
        </li>
      ))}
    </ul>
  );
}

/** The issue opens beside the rules, so the log makes room for it. */
function RunIssue({ issueKey, onClose }: { issueKey: string; onClose: () => void }) {
  return (
    <Link
      href={`/issue/${issueKey}`}
      className="issue-key"
      onClick={(event) => {
        if (event.button === 0 && !event.metaKey && !event.ctrlKey) {
          event.preventDefault();
          onClose();
          openIssue(issueKey);
        }
      }}
    >
      {issueKey}
    </Link>
  );
}
