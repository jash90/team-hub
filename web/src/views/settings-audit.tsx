import { useEffect, useState } from 'react';

import { api, errorMessage } from '../api.ts';
import type { AuditEntry } from '../bindings/AuditEntry.ts';
import type { AuditPage } from '../bindings/AuditPage.ts';
import { Button, Empty, ErrorNote, Picker, SettingsCard, SkeletonRows, useBusy } from '../components/ui.tsx';
import { formatDateTime, t } from '../i18n/index.ts';
import { useSession } from '../session.tsx';
import { AUDIT_GROUPS, auditActor, auditDetails, auditSummary } from './audit-log.ts';

function query(kind: string, actor: number | null, before: number | null): string {
  const parameters = new URLSearchParams();

  if (kind) {
    parameters.set('kind', kind);
  }

  if (actor !== null) {
    parameters.set('actor', String(actor));
  }

  if (before !== null) {
    parameters.set('before', String(before));
  }

  const text = parameters.toString();

  return text ? `/api/org/audit?${text}` : '/api/org/audit';
}

/**
 * The organization's audit log (TEAM-63), for its owners and the administrator of the instance:
 * who changed its people, settings, keys, connections and projects, and when, newest first.
 * Entries are kept for a year.
 */
export function AuditLog() {
  const { boot } = useSession();
  const [kind, setKind] = useState('');
  const [actor, setActor] = useState<number | null>(null);
  const [entries, setEntries] = useState<AuditEntry[] | null>(null);
  const [next, setNext] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, run] = useBusy();

  useEffect(() => {
    let current = true;
    setEntries(null);
    setError(null);
    api
      .get<AuditPage>(query(kind, actor, null))
      .then((page) => {
        if (current) {
          setEntries(page.entries);
          setNext(page.nextBefore);
        }
      })
      .catch((caught: unknown) => {
        if (current) {
          setError(errorMessage(caught));
        }
      });

    return () => {
      current = false;
    };
  }, [kind, actor]);

  function older(): void {
    if (next === null) {
      return;
    }

    void run(async () => {
      const page = await api.get<AuditPage>(query(kind, actor, next));
      setEntries((shown) => [...(shown ?? []), ...page.entries]);
      setNext(page.nextBefore);
    });
  }

  const people = [{ value: null, label: t('Anyone') }, ...boot.users.map((person) => ({ value: person.id as number | null, label: person.name }))];
  const groups = [{ value: '', label: t('Everything') }, ...AUDIT_GROUPS.map((group) => ({ value: group.value, label: t(group.label) }))];

  return (
    <SettingsCard
      title={t('Audit log')}
      lead={t('Who changed the people, settings, keys, connections and projects of this organization, and when. A key is only ever named, never shown. Entries are kept for a year.')}
    >
      <div className="inline-form">
        <Picker value={kind} options={groups} onChange={setKind} label={t('What')} />
        <Picker value={actor} options={people} onChange={setActor} label={t('Who')} />
      </div>
      {error ? (
        <ErrorNote message={error} />
      ) : entries === null ? (
        <SkeletonRows rows={6} />
      ) : entries.length === 0 ? (
        <Empty icon="search" title={t('Nothing recorded yet')} />
      ) : (
        <table className="table table-plain audit-table">
          <thead>
            <tr>
              <th>{t('When')}</th>
              <th>{t('Who')}</th>
              <th>{t('What')}</th>
            </tr>
          </thead>
          <tbody>
            {entries.map((entry) => (
              <tr key={entry.id}>
                <td title={entry.at}>{formatDateTime(entry.at)}</td>
                <td>{auditActor(entry)}</td>
                <td>
                  <div>{auditSummary(entry)}</div>
                  {auditDetails(entry).map((line, index) => (
                    <div key={index} className="muted">
                      {line}
                    </div>
                  ))}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {next !== null && entries !== null && (
        <div>
          <Button disabled={busy} onClick={older}>
            {t('Show older')}
          </Button>
        </div>
      )}
    </SettingsCard>
  );
}
