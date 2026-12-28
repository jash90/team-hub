import { useEffect, useState, type FormEvent } from 'react';

import { api } from '../api.ts';
import type { InstanceLimit } from '../bindings/InstanceLimit.ts';
import type { InstanceLimits } from '../bindings/InstanceLimits.ts';
import type { InstanceStorage } from '../bindings/InstanceStorage.ts';
import type { OrgAiLimits } from '../bindings/OrgAiLimits.ts';
import type { OrgAiView } from '../bindings/OrgAiView.ts';
import type { OrgLimits } from '../bindings/OrgLimits.ts';
import { gbToBytes } from '../bytes.ts';
import { Button, ErrorNote, Field, Picker, SettingsCard, SkeletonForm, Tag, useBusy } from '../components/ui.tsx';
import { formatGb, formatSize, t } from '../i18n/index.ts';
import { translateServer } from '../i18n/server.ts';
import { useRemote } from '../session.tsx';

type Knob = 'serverAgentRuns' | 'comparisonsAtOnce' | 'maxRunTokens' | 'maxOutputTokens' | 'maxSteps' | 'mailPerSecond' | 'invitationsPerDay' | 'orgPeople' | 'orgProjects' | 'orgQuotaBytes';

/** How a limit is written into its field, read back from it (`null` when it says none), and shown beside it. */
interface Unit {
  inputMode: 'numeric' | 'decimal';
  write: (value: number) => string;
  read: (text: string) => number | null;
  show: (value: number) => string;
}

const COUNT: Unit = {
  inputMode: 'numeric',
  write: String,
  read: (text) => (text.trim() !== '' && Number.isInteger(Number(text)) ? Number(text) : null),
  show: String,
};

/** A size: the server counts bytes, the field gigabytes. */
export const GIGABYTES: Unit = { inputMode: 'decimal', write: formatGb, read: gbToBytes, show: (bytes) => formatSize(bytes, 2) };

/** The numbers of the whole instance, each with what it is called and what it does. */
const KNOBS: { key: Knob; label: () => string; hint: () => string; unit?: Unit }[] = [
  { key: 'serverAgentRuns', label: () => t('Agent runs at once'), hint: () => t('How many runs the server’s own agent carries out at the same time, for every organization together.') },
  { key: 'comparisonsAtOnce', label: () => t('Comparisons at once'), hint: () => t('Comparisons of a downloaded file with its expected file; each may take 2 GB of memory.') },
  { key: 'maxRunTokens', label: () => t('Most tokens of a run'), hint: () => t('A run of the server’s agent that uses more is stopped.') },
  { key: 'maxOutputTokens', label: () => t('Most tokens of an answer'), hint: () => t('A run that turns a description into issues keeps its own 16,000.') },
  { key: 'maxSteps', label: () => t('Most steps of a run'), hint: () => t('How many times a run asks the model; a run that turns a description into issues keeps its own 8.') },
  { key: 'mailPerSecond', label: () => t('Mails a second'), hint: () => t('How fast the queue of mail about issues is sent.') },
  { key: 'invitationsPerDay', label: () => t('Invitations a day for each organization'), hint: () => t('Invitations and links to set a new password the owners of one organization send.') },
  {
    key: 'orgPeople',
    label: () => t('Default limit of people in an organization'),
    hint: () => t('0 means no limit. Holds for every organization without a limit of its own. One that already has more keeps everybody: only adding is refused.'),
  },
  {
    key: 'orgProjects',
    label: () => t('Default limit of projects in an organization'),
    hint: () => t('0 means no limit. Archived projects count too. Holds for every organization without a limit of its own. One that already has more keeps them all: only adding is refused.'),
  },
  {
    key: 'orgQuotaBytes',
    label: () => t('Default storage quota of an organization (GB)'),
    hint: () => t('Holds for every organization without a quota of its own. One that already uses more loses nothing: only its new files are refused.'),
    unit: GIGABYTES,
  },
];

/** The operator's limits: the instance's, and each organization's. */
export function LimitsSettings() {
  // An organization without a limit of its own shows the instance's, so a save above loads it again.
  const [saves, setSaves] = useState(0);

  return (
    <>
      <InstanceLimitsCard onSaved={() => setSaves((count) => count + 1)} />
      <OrgLimitsCard instanceSaves={saves} />
    </>
  );
}

function InstanceLimitsCard({ onSaved }: { onSaved: () => void }) {
  const limits = useRemote(() => api.get<InstanceLimits>('/api/admin/limits'), []);
  const data = limits.data;

  function saved(next: InstanceLimits): void {
    limits.set(next);
    onSaved();
  }

  return (
    <SettingsCard
      title={t('Limits of the instance')}
      lead={t('Each holds at once, without a restart. Until you set one, the value from the server’s environment holds; Default gives it back.')}
    >
      {limits.error && !data && <ErrorNote message={limits.error} />}
      {!data && !limits.error && <SkeletonForm fields={4} />}
      {data && (
        <div className="form">
          {KNOBS.map((knob) => (
            <KnobRow key={knob.key} name={knob.key} label={knob.label()} hint={knob.hint()} unit={knob.unit} limit={data[knob.key]} onSaved={saved} />
          ))}
          <RegistrationRow limits={data} onSaved={saved} />
          <p className="muted">{t('Kept free on the disk for the database: {size}. Only the server’s environment sets it (TEAM_HUB_DISK_RESERVE).', { size: formatSize(data.diskReserveBytes) })}</p>
        </div>
      )}
    </SettingsCard>
  );
}

interface KnobRowProps<T> {
  name: string;
  label: string;
  hint: string;
  unit?: Unit;
  limit: InstanceLimit;
  /** The organization whose own limit this is; none: the instance's. */
  orgId?: number;
  onSaved: (limits: T) => void;
}

export function KnobRow<T = InstanceLimits>({ name, label, hint, unit = COUNT, limit, orgId, onSaved }: KnobRowProps<T>) {
  const [text, setText] = useState(unit.write(limit.value));
  const [busy, run] = useBusy();
  const value = unit.read(text);
  const valid = value !== null && value >= limit.min && value <= limit.max;
  // The field rounds a size to two decimals, so it may read back as slightly more or less than the
  // limit: left as it came, it changes nothing. The default saved as an organization's own stays
  // when the default changes.
  const changed = value !== unit.read(unit.write(limit.value)) || (orgId !== undefined && !limit.custom);

  useEffect(() => setText(unit.write(limit.value)), [unit, limit.value]);

  function save(change: number | null): void {
    const path = orgId === undefined ? '/api/admin/limits' : `/api/admin/orgs/${orgId}/limits`;

    void run(async () => onSaved(await api.put<T>(path, { [name]: change })), t('Saved'));
  }

  function submit(event: FormEvent): void {
    event.preventDefault();

    if (valid) {
      save(value);
    }
  }

  return (
    <form className="inline-form" onSubmit={submit}>
      <Field label={label} hint={`${hint} ${t('Default {value}; from {min} to {max}.', { value: unit.show(limit.default), min: unit.show(limit.min), max: unit.show(limit.max) })}`}>
        <input className="input input-number" inputMode={unit.inputMode} value={text} onChange={(event) => setText(event.target.value)} />
      </Field>
      <Button type="submit" disabled={busy || !valid || !changed}>
        {t('Save')}
      </Button>
      {limit.custom && (
        <Button disabled={busy} onClick={() => save(null)}>
          {t('Default')}
        </Button>
      )}
    </form>
  );
}

function RegistrationRow({ limits, onSaved }: { limits: InstanceLimits; onSaved: (limits: InstanceLimits) => void }) {
  const [busy, run] = useBusy();
  const save = (registration: boolean | null) => void run(async () => onSaved(await api.put<InstanceLimits>('/api/admin/limits', { registration })), t('Saved'));

  return (
    <div className="inline-form">
      <label className="check">
        <input type="checkbox" checked={limits.registration} disabled={busy} onChange={(event) => save(event.target.checked)} />
        <span>{t('Anybody may register an account and found an organization')}</span>
      </label>
      {limits.registrationCustom && (
        <Button disabled={busy} onClick={() => save(null)}>
          {t('Default')}
        </Button>
      )}
    </div>
  );
}

/** One organization's limits, picked from all of them; its AI is shown without any key. */
function OrgLimitsCard({ instanceSaves }: { instanceSaves: number }) {
  const orgs = useRemote(() => api.get<InstanceStorage>('/api/admin/orgs'), []);
  const [picked, setPicked] = useState<number | null>(null);
  const orgId = picked ?? orgs.data?.organizations[0]?.orgId ?? null;

  return (
    <SettingsCard
      title={t('Limits of an organization')}
      lead={t('How many people and projects an organization may have, what its AI may do and which modules it has. You see its AI settings without any key, and nothing of its projects, issues or pages. Every change is written to its audit log.')}
    >
      {orgs.error && !orgs.data && <ErrorNote message={orgs.error} />}
      {!orgs.data && !orgs.error && <SkeletonForm fields={2} />}
      {orgs.data && orgId !== null && (
        <>
          <Field label={t('Organization')}>
            <Picker<number> value={orgId} options={orgs.data.organizations.map((org) => ({ value: org.orgId, label: org.name }))} onChange={setPicked} />
          </Field>
          <OrgLimitsForm key={orgId} orgId={orgId} instanceSaves={instanceSaves} />
        </>
      )}
    </SettingsCard>
  );
}

function OrgLimitsForm({ orgId, instanceSaves }: { orgId: number; instanceSaves: number }) {
  const limits = useRemote(() => api.get<OrgLimits>(`/api/admin/orgs/${orgId}/limits`), [orgId]);
  const { reload } = limits;
  const [busy, run] = useBusy();
  const [ceiling, setCeiling] = useState<string | null>(null);
  const data = limits.data;

  useEffect(() => {
    if (instanceSaves > 0) {
      void reload();
    }
  }, [instanceSaves, reload]);

  if (!data) {
    return limits.error ? <ErrorNote message={limits.error} /> : <SkeletonForm fields={3} />;
  }

  const ai = data.ai;
  const save = (change: Partial<OrgAiLimits>) => void run(async () => limits.set(await api.put<OrgLimits>(`/api/admin/orgs/${orgId}/ai`, { ...ai, ...change })), t('Saved'));
  const switchModule = (id: string, enabled: boolean) => void run(async () => limits.set(await api.put<OrgLimits>(`/api/admin/orgs/${orgId}/modules/${id}`, { enabled })), t('Saved'));
  const allowed = (id: string) => ai.allowedProviders === null || ai.allowedProviders.includes(id);
  const ceilingText = ceiling ?? (ai.monthlyCeilingUsd === null ? '' : String(ai.monthlyCeilingUsd));
  const ceilingValue = ceilingText.trim() === '' ? null : Number(ceilingText.replace(',', '.'));

  function toggleProvider(id: string, on: boolean): void {
    const current = ai.allowedProviders ?? data!.providers.map((provider) => provider.id);
    save({ allowedProviders: on ? [...current, id] : current.filter((each) => each !== id) });
  }

  function setModels(id: string, models: string[] | null): void {
    const next = { ...ai.allowedModels };

    if (models === null) {
      delete next[id];
    } else {
      next[id] = models;
    }

    save({ allowedModels: next });
  }

  return (
    <div className="form">
      <KnobRow
        name="people"
        label={t('Limit of people')}
        hint={t('0 means no limit. Deactivated people do not count. Nobody is taken away when there are more: only adding is refused.')}
        limit={data.people}
        orgId={orgId}
        onSaved={limits.set}
      />
      <KnobRow
        name="projects"
        label={t('Limit of projects')}
        hint={t('0 means no limit. Archived projects count too. Nothing is deleted when there are more: only adding is refused.')}
        limit={data.projects}
        orgId={orgId}
        onSaved={limits.set}
      />
      <label className="check">
        <input type="checkbox" checked={ai.aiOff} disabled={busy} onChange={(event) => save({ aiOff: event.target.checked })} />
        <span>{t('Turn AI off for this organization: no runs, no explorations, no key to any runner')}</span>
      </label>
      <div className="agents-kinds">
        <span className="field-label">{t('Providers it may use')}</span>
        <label className="check">
          <input type="checkbox" checked={ai.allowedProviders === null} disabled={busy} onChange={(event) => save({ allowedProviders: event.target.checked ? null : data.providers.map((provider) => provider.id) })} />
          <span>{t('Every provider')}</span>
        </label>
        {ai.allowedProviders !== null &&
          data.providers.map((provider) => (
            <label key={provider.id} className="check">
              <input type="checkbox" checked={allowed(provider.id)} disabled={busy} onChange={(event) => toggleProvider(provider.id, event.target.checked)} />
              <span>{provider.name}</span>
            </label>
          ))}
      </div>
      {data.providers
        .filter((provider) => allowed(provider.id))
        .map((provider) => (
          <ProviderModels key={provider.id} provider={provider} models={ai.allowedModels[provider.id] ?? null} busy={busy} onChange={(models) => setModels(provider.id, models)} />
        ))}
      <form
        className="inline-form"
        onSubmit={(event) => {
          event.preventDefault();

          if (ceilingValue === null || Number.isFinite(ceilingValue)) {
            save({ monthlyCeilingUsd: ceilingValue });
            setCeiling(null);
          }
        }}
      >
        <Field label={t('Monthly ceiling (US dollars)')} hint={t('Its owners set their own cap under it; without one of theirs, the ceiling is the cap. Blank means no ceiling.')}>
          <input className="input input-number" inputMode="decimal" value={ceilingText} onChange={(event) => setCeiling(event.target.value)} />
        </Field>
        <Button type="submit" disabled={busy || ceiling === null}>
          {t('Save')}
        </Button>
      </form>
      <div className="module-list">
        <span className="field-label">{t('Modules of this organization')}</span>
        {data.modules
          .filter((module) => module.enabled)
          .map((module) => (
            <div key={module.id} className="module-row">
              <div>
                <strong>{translateServer(module.name)}</strong>
                {module.offInOrg && <Tag tone="amber">{t('off for this organization')}</Tag>}
              </div>
              <label className="switch">
                <input type="checkbox" checked={!module.offInOrg} disabled={busy} onChange={(event) => switchModule(module.id, event.target.checked)} aria-label={translateServer(module.name)} />
                <span />
              </label>
            </div>
          ))}
      </div>
      {data.aiView ? <AiView view={data.aiView} /> : <p className="muted">{t('This build has no AI module, or it is switched off for the instance.')}</p>}
    </div>
  );
}

/** The models of one provider an organization may use: every one, or those ticked (typed, for a catalog). */
function ProviderModels({ provider, models, busy, onChange }: { provider: OrgLimits['providers'][number]; models: string[] | null; busy: boolean; onChange: (models: string[] | null) => void }) {
  const [typed, setTyped] = useState<string | null>(null);
  const text = typed ?? (models ?? []).join(', ');

  return (
    <div className="agents-kinds">
      <span className="field-label">{t('Models of {provider} it may use', { provider: provider.name })}</span>
      <label className="check">
        <input type="checkbox" checked={models === null} disabled={busy} onChange={(event) => onChange(event.target.checked ? null : provider.catalog ? [] : provider.models.map((model) => model.id))} />
        <span>{t('Every model')}</span>
      </label>
      {models !== null &&
        !provider.catalog &&
        provider.models.map((model) => (
          <label key={model.id} className="check">
            <input
              type="checkbox"
              checked={models.includes(model.id)}
              disabled={busy}
              onChange={(event) => onChange(event.target.checked ? [...models, model.id] : models.filter((each) => each !== model.id))}
            />
            <span>{model.name}</span>
          </label>
        ))}
      {models !== null && provider.catalog && (
        <form
          className="inline-form"
          onSubmit={(event) => {
            event.preventDefault();
            onChange(text.split(/[\s,]+/).filter((id) => id !== ''));
            setTyped(null);
          }}
        >
          <Field label={t('Model ids, vendor/model, separated by commas')}>
            <input className="input input-mono" value={text} onChange={(event) => setTyped(event.target.value)} />
          </Field>
          <Button type="submit" disabled={busy || typed === null}>
            {t('Save')}
          </Button>
        </form>
      )}
    </div>
  );
}

const STATUS: Record<string, { tone: 'green' | 'amber' | 'red'; label: () => string }> = {
  ready: { tone: 'green', label: () => t('ready for runs') },
  no_key: { tone: 'amber', label: () => t('no key') },
  cap_reached: { tone: 'amber', label: () => t('cap used up') },
  ai_off: { tone: 'red', label: () => t('AI turned off') },
  not_allowed: { tone: 'red', label: () => t('model not allowed') },
};

function dollars(amount: number | null): string {
  return amount === null ? '—' : `$${amount.toFixed(amount < 1 ? 4 : 2)}`;
}

/** The organization's AI as its owners set it up: no key, no hint of one. */
function AiView({ view }: { view: OrgAiView }) {
  const status = STATUS[view.status] ?? { tone: 'amber' as const, label: () => view.status };
  const name = (id: string) => view.providers.find((provider) => provider.id === id)?.name ?? id;

  return (
    <section className="agents-activities">
      <h3>
        {t('Its AI as its owners set it up')} <Tag tone={status.tone}>{status.label()}</Tag>
      </h3>
      <p className="muted">
        {t('Default provider: {provider}. Spent this month: {spent}; its owners’ cap: {cap}; the cap that holds: {effective}.', {
          provider: name(view.provider),
          spent: dollars(view.spentThisMonthUsd),
          cap: dollars(view.monthlyCapUsd),
          effective: dollars(view.effectiveCapUsd),
        })}
      </p>
      <table className="table table-plain">
        <thead>
          <tr>
            <th>{t('Provider')}</th>
            <th>{t('Key')}</th>
            <th>{t('Default model')}</th>
          </tr>
        </thead>
        <tbody>
          {view.providers.map((provider) => (
            <tr key={provider.id}>
              <td>{provider.name}</td>
              <td>{provider.keyConfigured ? t('yes') : t('no')}</td>
              <td className="input-mono">{provider.defaultModel}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <table className="table table-plain">
        <thead>
          <tr>
            <th>{t('Activity')}</th>
            <th>{t('Asks')}</th>
            <th>{t('Refused')}</th>
          </tr>
        </thead>
        <tbody>
          {view.activities.map((entry) => (
            <tr key={entry.activity}>
              <td>{entry.activity}</td>
              <td>{`${name(entry.provider)} · ${entry.model}`}</td>
              <td>{entry.refusal ? translateServer(entry.refusal) : '—'}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="muted">{t('Kinds of run the server carries out for it: {kinds}', { kinds: view.serverKinds.join(', ') || '—' })}</p>
    </section>
  );
}
