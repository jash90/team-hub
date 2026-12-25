import { useState, type FormEvent } from 'react';

import { api } from '@/api.ts';
import type { AgentActivity } from '@/bindings/AgentActivity.ts';
import type { AgentActivityModel } from '@/bindings/AgentActivityModel.ts';
import type { AgentInfo } from '@/bindings/AgentInfo.ts';
import type { AgentProvider } from '@/bindings/AgentProvider.ts';
import type { AgentProposalKind } from '@/bindings/AgentProposalKind.ts';
import type { AgentRunChoice } from '@/bindings/AgentRunChoice.ts';
import type { AgentRunDefaults } from '@/bindings/AgentRunDefaults.ts';
import type { AgentRunKind } from '@/bindings/AgentRunKind.ts';
import type { AgentRunner } from '@/bindings/AgentRunner.ts';
import type { AgentSettings } from '@/bindings/AgentSettings.ts';
import type { AgentToolInfo } from '@/bindings/AgentToolInfo.ts';
import type { AgentTrust } from '@/bindings/AgentTrust.ts';
import type { Project } from '@/bindings/Project.ts';
import type { JsonValue } from '@/bindings/serde_json/JsonValue.ts';
import { Icon } from '@/components/icon.tsx';
import { Button, ErrorNote, Field, Picker, SettingsCard, SkeletonForm, SkeletonRows, SkeletonText, Tag, attempt, copyText, useBusy } from '@/components/ui.tsx';
import { t } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link } from '@/router.tsx';
import { useRemote, useSession } from '@/session.tsx';

import { ACTIVITIES, activityChange, activityEntry, allowedModels, assignableProviders, fallbackPhrase, providerAllowed, serverState } from './activities.ts';
import { EngineFields } from './engine-fields.tsx';
import { FALLBACK_CHOICE, choiceLine, pairDefaultModel, pickablePairs } from './engines.ts';
import { ModelPicker } from './model-picker.tsx';
import { hasCatalog } from './models.ts';
import { BASE, RunnerLine, kindLabel, proposalLabel, useAgentSettings, useProviderModels } from './runs.tsx';
import { serverSave } from './server-save.ts';

const OWN_MODULE = 'agents';

type Schema = { [key: string]: JsonValue };
type Argument = { name: string; type: string; required: boolean; description: string };

function asSchema(value: JsonValue | undefined): Schema | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value) ? value : null;
}

/** "string", "number or null", "list of string": a JSON Schema type the way a person says it. */
function typeText(schema: Schema): string {
  const names = (Array.isArray(schema.type) ? schema.type : [schema.type]).filter((name): name is string => typeof name === 'string');
  const items = asSchema(schema.items);
  const described = names.map((name) => (name === 'array' && items ? t('list of {type}', { type: typeText(items) }) : name));

  return described.length > 0 ? described.join(` ${t('or')} `) : t('any');
}

/** The arguments a tool takes, read from the JSON Schema of its input. */
function argumentsOf(schema: JsonValue): Argument[] {
  const root = asSchema(schema);
  const properties = asSchema(root?.properties);
  const required = Array.isArray(root?.required) ? root.required : [];

  const fields = Object.entries(properties ?? {}).map(([name, value]) => {
    const property = asSchema(value) ?? {};
    const choices = Array.isArray(property.enum) ? property.enum.map(String) : [];
    const description = typeof property.description === 'string' ? property.description : '';

    return {
      name,
      type: typeText(property),
      required: required.includes(name),
      description: [description, choices.length > 0 ? t('One of: {values}', { values: choices.join(', ') }) : ''].filter(Boolean).join('. '),
    };
  });

  // A schema lists properties in no particular order; what must be given comes first.
  return [...fields.filter((field) => field.required), ...fields.filter((field) => !field.required)];
}

function CopyRow({ text, label }: { text: string; label: string }) {
  return (
    <span className="copy-row">
      <code className="code-block">{text}</code>
      <Button icon="copy" aria-label={label} title={label} onClick={() => void copyText(text)} />
    </span>
  );
}

function Tool({ tool }: { tool: AgentToolInfo }) {
  const fields = argumentsOf(tool.inputSchema);

  return (
    <details className="agents-tool">
      <summary>
        <code className="agents-tool-name">{tool.name}</code>{' '}
        {tool.readOnly ? <Tag title={t('Calling it changes nothing')}>{t('read-only')}</Tag> : <Tag tone="amber" title={t('Calling it changes data, as the person whose token the agent uses')}>{t('writes')}</Tag>}
      </summary>
      <p>{tool.description}</p>
      {fields.length === 0 ? (
        <p className="muted">{t('Takes no arguments.')}</p>
      ) : (
        <table className="table table-plain agents-arguments">
          <thead>
            <tr>
              <th>{t('Argument')}</th>
              <th>{t('Type')}</th>
              <th>{t('Description')}</th>
            </tr>
          </thead>
          <tbody>
            {fields.map((field) => (
              <tr key={field.name}>
                <td>
                  <code>{field.name}</code>
                  {field.required && <span className="agents-required">{t('required')}</span>}
                </td>
                <td className="muted">{field.type}</td>
                <td>{field.description}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </details>
  );
}

export function AgentsSettings() {
  const info = useRemote(() => api.get<AgentInfo>('/api/m/agents/info'), []);
  const tools = useRemote(() => api.get<AgentToolInfo[]>('/api/m/agents/tools'), []);
  const { boot } = useSession();
  const groups = [...new Set((tools.data ?? []).map((tool) => tool.module))];
  const moduleName = (id: string) => (id === OWN_MODULE ? t('Issues and projects') : translateServer(boot.modules.find((module) => module.id === id)?.name ?? id));

  return (
    <>
      <ServerSettings />
      <PersonalRunDefault />
      <SettingsCard
        title={t('Connect an AI agent')}
        lead={t('TeamHub speaks MCP (Model Context Protocol), the standard way for coding agents such as Claude Code to use the tools of other systems. A connected agent can read, create and update issues from inside a repository, as you and with your permissions.')}
      >
        {info.error && <ErrorNote message={info.error} />}
        {!info.data && !info.error && <SkeletonText lines={6} />}
        {info.data && (
          <ol className="agents-steps">
            <li>
              <strong>{t('Create an API token')}</strong>
              <p className="muted">
                {t('The agent signs in with a token of yours. A token is shown once, when you create it.')} <Link href="/settings/tokens">{t('Open Settings → API tokens')}</Link>
              </p>
            </li>
            <li>
              <strong>{t('Register the server with Claude Code')}</strong>
              <p className="muted">{t('Run this in the repository, with your token in place of <token>.')}</p>
              <CopyRow text={info.data.exampleCommand} label={t('Copy the command')} />
            </li>
            <li>
              <strong>{t('Or point any other MCP client at the endpoint')}</strong>
              <p className="muted">{t('Streamable HTTP, with the header Authorization: Bearer <token>.')}</p>
              <CopyRow text={info.data.endpoint} label={t('Copy the address')} />
            </li>
          </ol>
        )}
      </SettingsCard>

      <RunnersCard />

      <SettingsCard
        title={t('Tools')}
        lead={t('What a connected agent can call. Every tool runs as the person whose token the agent uses; modules that are switched on add their own.')}
        action={tools.data && <span className="tab-count">{tools.data.length}</span>}
      >
        {tools.error && <ErrorNote message={tools.error} />}
        {!tools.data && !tools.error && <SkeletonRows rows={6} />}
        {groups.map((group) => (
          <section key={group} className="agents-group">
            <h3>{moduleName(group)}</h3>
            {(tools.data ?? [])
              .filter((tool) => tool.module === group)
              .map((tool) => (
                <Tool key={tool.name} tool={tool} />
              ))}
          </section>
        ))}
      </SettingsCard>
    </>
  );
}

const SERVER_KINDS: AgentRunKind[] = ['refine', 'breakdown', 'summarize', 'triage', 'custom', 'intake'];

function statusText(settings: AgentSettings): string {
  if (serverState(settings) === 'ai_off') {
    return t('The administrator of this instance has turned AI off for this organization: the server takes no runs, no run can be started and no exploration gets a key.');
  }

  if (serverState(settings) === 'not_allowed') {
    return t('The administrator of this instance does not allow the provider or model the server would ask; choose one they allow.');
  }

  if (serverState(settings) === 'no_key') {
    return t('No model key is set, so runs for the server wait in the queue.');
  }

  if (serverState(settings) === 'cap_reached') {
    return t('This month’s spending cap is used up; the server takes no more runs until next month or a higher cap.');
  }

  return t('The server carries out runs with {model}.', { model: settings.models.find((model) => model.id === settings.defaultModel)?.name ?? settings.defaultModel });
}

function dollars(amount: number): string {
  return `$${amount.toFixed(amount < 1 ? 4 : 2)}`;
}

/** What a key of each provider looks like, where one is made, and what else its address may be set to. */
const KEY_PLACES: Record<AgentProvider, { placeholder: string; where: () => string; address?: () => string }> = {
  anthropic: { placeholder: 'sk-ant-…', where: () => t('No key is stored. Create one in the Claude Console.') },
  openai: { placeholder: 'sk-…', where: () => t('No key is stored. Create one in the OpenAI dashboard.') },
  openrouter: { placeholder: 'sk-or-…', where: () => t('No key is stored. Create one in the OpenRouter settings.') },
  zai: {
    placeholder: '…',
    where: () => t('No key is stored. Create one among the API keys of your Z.AI account.'),
    address: () => t('For a GLM Coding Plan, set https://api.z.ai/api/coding/paas/v4; otherwise only change this to go through a gateway of your own. It must be https.'),
  },
};

/** The server as an agent: which provider and model it asks, with whose key, for what, up to how much. */
function ServerSettings() {
  const settings = useAgentSettings();
  const { user } = useSession();
  const admin = user.orgRole === 'owner';
  const [apiKey, setApiKey] = useState('');
  const [apiUrl, setApiUrl] = useState<string | null>(null);
  const [cap, setCap] = useState<string | null>(null);
  // The provider picked here; the server goes on asking the one it asks until Save.
  const [picked, setPicked] = useState<AgentProvider | null>(null);
  const [busy, run] = useBusy();
  const shown = settings.data ? (settings.data.providers.find((provider) => provider.id === (picked ?? settings.data?.provider)) ?? settings.data.providers[0]) : undefined;
  // OpenRouter's models are its catalog, read live; the others' are those the settings list.
  const offered = useProviderModels(shown?.id, shown?.apiUrl, shown?.models ?? []);

  if (!settings.data) {
    return settings.error ? <ErrorNote message={settings.error} /> : <SkeletonForm fields={3} />;
  }

  const data = settings.data;
  const chosen = picked ?? data.provider;
  // Whose key, model and address are edited here: the provider picked, else the one the server asks.
  const active = data.providers.find((provider) => provider.id === chosen) ?? data.providers[0];
  const save = (change: Record<string, unknown>, done?: string) => run(async () => settings.set(await api.put<AgentSettings>(`${BASE}/settings`, change)), done);
  const saveProvider = (change: Record<string, unknown>, done?: string) => save({ providers: [{ id: active.id, ...change }] }, done);
  // The key and the choice go together: a provider without a key cannot be chosen.
  const change = serverSave({ picked, active: active.id, keyConfigured: active.keyConfigured, apiKey, apiUrl, cap });

  function pick(provider: AgentProvider): void {
    setApiKey('');
    setApiUrl(null);
    setPicked(provider === data.provider ? null : provider);
  }

  function submit(event: FormEvent): void {
    event.preventDefault();

    if (change === null) {
      return;
    }

    void save(change, t('Saved')).then(() => {
      setApiKey('');
      setApiUrl(null);
      setCap(null);
      setPicked(null);
    });
  }

  return (
    <SettingsCard
      title={t('The server’s own agent')}
      lead={t('Work that needs no repository (refining a description, breaking an issue down, summarising, triage) is done by the server itself, with a model of the provider chosen here. It only ever proposes; people decide.')}
      action={<Tag tone={serverState(data) === 'ready' ? 'green' : 'amber'}>{serverState(data) === 'ready' ? t('ready for runs') : t('not taking runs')}</Tag>}
    >
      <p className="muted settings-lead">
        {statusText(data)} {t('Spent this month: {spent}', { spent: dollars(data.spentThisMonthUsd) })}
        {(data.effectiveCapUsd ?? data.monthlyCapUsd) !== null && ` / ${dollars((data.effectiveCapUsd ?? data.monthlyCapUsd) as number)}`}
      </p>
      {data.limits?.aiOff && (
        <p className="agents-hold">
          <Icon name="alert" size={14} />
          {t('AI was turned off for this organization by the administrator of this instance. Your settings stay as they are until it is turned on again.')}
        </p>
      )}
      {admin && (
        <form className="form" onSubmit={submit}>
          <Field label={t('Model provider')} hint={t('Each provider has its own key, models and address; the server uses the one chosen here once it is saved.')}>
            <Picker
              value={chosen}
              options={data.providers
                .filter((provider) => providerAllowed(data, provider.id) || provider.id === chosen)
                .map((provider) => ({ value: provider.id, label: providerLabel(data, provider) }))}
              onChange={(provider) => pick(provider as AgentProvider)}
            />
          </Field>
          <Field
            label={t('{provider} API key', { provider: active.name })}
            hint={active.keyHint ? t('A key ending in {hint} is stored, encrypted. Leave blank to keep it.', { hint: active.keyHint }) : KEY_PLACES[active.id].where()}
          >
            <input className="input input-mono" type="password" autoComplete="off" value={apiKey} placeholder={KEY_PLACES[active.id].placeholder} onChange={(event) => setApiKey(event.target.value)} />
          </Field>
          <Field
            label={t('Default model')}
            hint={
              hasCatalog(active.id)
                ? t('Each run can choose another. The list comes from OpenRouter and holds its models that can call tools; search by name, id or vendor, filter by vendor and sort. Prices are per million tokens, input / output, then how many tokens the model reads at once; refresh them from OpenRouter in the list.')
                : t('Each run can choose another. Prices are per million tokens, input / output, as of the date shown in the list, then how many tokens the model reads at once where its provider says.')
            }
          >
            <ModelPicker
              provider={active.id}
              models={onlyAllowed(offered.models, allowedModels(data, active.id))}
              value={active.defaultModel}
              onChange={(defaultModel) => defaultModel !== null && void saveProvider({ defaultModel }, t('Saved'))}
              onRefresh={offered.refresh}
              refreshing={offered.refreshing}
              refreshNote={offered.note}
              disabled={busy}
              label={t('Default model')}
            />
            {offered.error && <ErrorNote message={offered.error} />}
            {allowedModels(data, active.id) !== null && (
              <span className="field-hint">{t('The administrator of this instance allows only these models of {provider}: {models}.', { provider: active.name, models: allowedModels(data, active.id)?.join(', ') || '—' })}</span>
            )}
          </Field>
          <div className="agents-kinds">
            <span className="field-label">{t('What the server may do')}</span>
            {SERVER_KINDS.map((kind) => (
              <label key={kind} className="check">
                <input
                  type="checkbox"
                  checked={data.serverKinds.includes(kind)}
                  disabled={busy}
                  onChange={(event) => void save({ serverKinds: SERVER_KINDS.filter((other) => (other === kind ? event.target.checked : data.serverKinds.includes(other))) }, t('Saved'))}
                />
                <span>{kindLabel(kind)}</span>
              </label>
            ))}
          </div>
          <Field
            label={t('Monthly spending cap (US dollars)')}
            hint={
              data.limits?.monthlyCeilingUsd != null
                ? t('Once this month’s runs, and explorations with the organization’s key, have cost this much, the server takes no more runs and no exploration gets the key. The administrator of this instance set a ceiling of {ceiling} a month: the cap cannot be above it, and without one of yours the ceiling holds.', { ceiling: dollars(data.limits.monthlyCeilingUsd) })
                : t('Once this month’s runs, and explorations with the organization’s key, have cost this much, the server takes no more runs and no exploration gets the key. Blank means no cap.')
            }
          >
            <input className="input input-number" inputMode="decimal" value={cap ?? (data.monthlyCapUsd === null ? '' : String(data.monthlyCapUsd))} onChange={(event) => setCap(event.target.value)} />
          </Field>
          <Field label={t('API address')} hint={KEY_PLACES[active.id].address?.() ?? t('Only change this to go through a gateway of your own. It must be https.')}>
            <input className="input input-mono" value={apiUrl ?? active.apiUrl} onChange={(event) => setApiUrl(event.target.value)} />
          </Field>
          <div className="inline-form">
            <Button variant="primary" type="submit" disabled={busy || change === null}>
              {t('Save')}
            </Button>
            {active.keyConfigured && (
              <Button variant="danger" disabled={busy} onClick={() => void saveProvider({ clearApiKey: true }, t('Key removed'))}>
                {t('Remove key')}
              </Button>
            )}
          </div>
        </form>
      )}
      <ActivityModels settings={data} admin={admin} onSaved={settings.set} />
    </SettingsCard>
  );
}

/** A provider as the picker offers it: with no key yet, or not allowed by the administrator of the instance. */
function providerLabel(settings: AgentSettings, provider: AgentSettings['providers'][number]): string {
  if (!providerAllowed(settings, provider.id)) {
    return t('{provider} (not allowed by the administrator)', { provider: provider.name });
  }

  return provider.keyConfigured ? provider.name : t('{provider} (no key yet)', { provider: provider.name });
}

/** Of `models`, those the administrator of the instance allows; all of them while they name none. */
function onlyAllowed<T extends { id: string }>(models: T[], allowed: string[] | null): T[] {
  return allowed === null ? models : models.filter((model) => allowed.includes(model.id));
}

/** What an activity is called: a kind of run, or explorations. */
function activityLabel(activity: AgentActivity): string {
  return activity === 'explore' ? t('Explorations') : kindLabel(activity);
}

/**
 * "Model for each activity" (TEAM-12): each activity asks the organization's default, or a
 * provider of its own with one of its models. Everyone sees whom each asks; owners change it.
 */
export function ActivityModels({ settings, admin, onSaved }: { settings: AgentSettings; admin: boolean; onSaved: (settings: AgentSettings) => void }) {
  return (
    <section className="agents-activities">
      <h3>{t('Model for each activity')}</h3>
      <p className="muted">
        {t('Each activity asks the organization’s default unless it is given a provider and model of its own. Only a provider with a key can be given; a run that names a model still gets it.')}
      </p>
      {ACTIVITIES.map((activity) => (
        <ActivityRow key={activity} settings={settings} entry={activityEntry(settings, activity)} admin={admin} onSaved={onSaved} />
      ))}
    </section>
  );
}

function ActivityRow({ settings, entry, admin, onSaved }: { settings: AgentSettings; entry: AgentActivityModel; admin: boolean; onSaved: (settings: AgentSettings) => void }) {
  const [busy, run] = useBusy();
  const assigned = entry.provider === null ? undefined : settings.providers.find((provider) => provider.id === entry.provider);
  const offered = useProviderModels(assigned?.id, assigned?.apiUrl, assigned?.models ?? []);
  const effective = settings.providers.find((provider) => provider.id === entry.effectiveProvider);
  const effectiveModel = effective?.models.find((model) => model.id === entry.effectiveModel)?.name ?? entry.effectiveModel;
  const fallback = fallbackPhrase(entry);
  const save = (provider: AgentProvider | null, model: string | null) =>
    run(async () => onSaved(await api.put<AgentSettings>(`${BASE}/settings`, activityChange(entry.activity, provider, model))), t('Saved'));
  const label = activityLabel(entry.activity);
  // Only the provider assigned is offered without a key: its key was removed since.
  const providers = [
    { value: null, label: t('Organization’s default') },
    ...assignableProviders(settings, entry).map((provider) => ({
      value: provider.id,
      label: !providerAllowed(settings, provider.id)
        ? t('{provider} (not allowed by the administrator)', { provider: provider.name })
        : provider.keyConfigured
          ? provider.name
          : t('{provider} (no key)', { provider: provider.name }),
    })),
  ];
  const chosen = providers.find((option) => option.value === entry.provider)?.label ?? '';

  return (
    <div className="agents-activity">
      <span className="agents-activity-name">{label}</span>
      <div className="agents-activity-choice">
        <Picker<AgentProvider | null>
          value={entry.provider}
          label={`${t('{activity}: provider', { activity: label })}: ${chosen}`}
          disabled={!admin || busy}
          options={providers}
          onChange={(provider) => void save(provider, null)}
        />
        {assigned ? (
          <ModelPicker
            provider={assigned.id}
            models={onlyAllowed(offered.models, allowedModels(settings, assigned.id))}
            value={entry.model}
            orgDefault={assigned.defaultModel}
            defaultLabel={t('{provider}’s default', { provider: assigned.name })}
            onChange={(model) => void save(assigned.id, model)}
            onRefresh={offered.refresh}
            refreshing={offered.refreshing}
            refreshNote={offered.note}
            disabled={!admin || busy}
            label={t('{activity}: model', { activity: label })}
          />
        ) : (
          <span className="muted">{`${effective?.name ?? entry.effectiveProvider} · ${effectiveModel}`}</span>
        )}
      </div>
      {offered.error && <ErrorNote message={offered.error} />}
      {entry.activity === 'explore' && admin && (
        // The key handed is that of the provider explorations ask, so the consent names it; once
        // they ask another, the server reads it as off until an owner agrees again.
        <Field label={t('Key for explorations')} hint={t('The key goes, in plain text, to the runner of each exploration: the computer of any member who can edit a project, who can then use it outside team-hub and its cap. Leave this off to keep the key on the server.')}>
          <label className="check">
            <input
              type="checkbox"
              checked={settings.exploreKeyToRunners}
              disabled={busy}
              onChange={(event) => void run(async () => onSaved(await api.put<AgentSettings>(`${BASE}/settings`, { exploreKeyToRunners: event.target.checked })), t('Saved'))}
            />
            <span>{t('Hand the {provider} key to the runners of explorations', { provider: effective?.name ?? entry.effectiveProvider })}</span>
          </label>
        </Field>
      )}
      {entry.refusal && (
        <p className="agents-hold">
          <Icon name="alert" size={14} />
          {translateServer(entry.refusal)}
        </p>
      )}
      {fallback && (
        <p className="agents-hold">
          <Icon name="alert" size={14} />
          {t(fallback, { provider: assigned?.name ?? entry.provider ?? '', model: `${effective?.name ?? entry.effectiveProvider} · ${effectiveModel}` })}
        </p>
      )}
    </div>
  );
}

/** Runners: the programs that carry out work in code. */
function RunnersCard() {
  const runners = useRemote(() => api.get<AgentRunner[]>(`${BASE}/runners`), [], (event) => event.kind === 'agent.run');
  const { userById } = useSession();

  return (
    <SettingsCard
      title={t('Runners')}
      lead={t('Work in a repository (implementing an issue, reviewing a pull request) is carried out by a runner: the TeamHub desktop app, a container, or a coding agent connected as above, which finds its work with the list_my_runs tool.')}
      action={<Link href="/runners">{t('How to connect a runner')}</Link>}
    >
      {runners.error && <ErrorNote message={runners.error} />}
      {runners.data?.length === 0 && <p className="muted">{t('No runner has connected yet.')}</p>}
      {runners.data?.map((runner) => (
        <RunnerLine key={runner.id} runner={runner} owner={userById(runner.userId)?.name} />
      ))}
    </SettingsCard>
  );
}

/** The person's own default for runs in code, in this organization (TEAM-39). */
function PersonalRunDefault() {
  const defaults = useRemote(() => api.get<AgentRunDefaults>(`${BASE}/run-defaults`), []);

  return (
    <SettingsCard
      title={t('Your default for runs in code')}
      lead={t('The engine, model provider and model your runs in code start with when you order one. It wins over the project’s default and only fills in the choice, which you can always change before ordering. Without one: the project’s default, else Claude Code with Anthropic.')}
    >
      {defaults.error && <ErrorNote message={defaults.error} />}
      {!defaults.data && !defaults.error && <SkeletonForm fields={3} />}
      {defaults.data && <RunDefaultForm name="agents-personal" defaults={defaults.data} current={defaults.data.personal} path={`${BASE}/run-defaults/personal`} editable onSaved={defaults.set} />}
    </SettingsCard>
  );
}

/** A project's default for runs in code (TEAM-39), set by its administrators. */
function ProjectRunDefault({ project }: { project: Project }) {
  const defaults = useRemote(() => api.get<AgentRunDefaults>(`${BASE}/run-defaults?project=${encodeURIComponent(project.key)}`), [project.key]);

  return (
    <SettingsCard
      title={t('Default for runs in code')}
      lead={t('The engine, model provider and model a run in code of this project starts with when it is ordered. A person’s own default wins over it, and either only fills in the choice, which can always be changed before ordering. Without one: Claude Code with Anthropic.')}
    >
      {defaults.error && <ErrorNote message={defaults.error} />}
      {!defaults.data && !defaults.error && <SkeletonForm fields={3} />}
      {defaults.data && (
        <RunDefaultForm
          name="agents-project"
          defaults={defaults.data}
          current={defaults.data.project}
          path={`${BASE}/projects/${project.key}/run-default`}
          editable={project.role === 'admin'}
          onSaved={defaults.set}
        />
      )}
    </SettingsCard>
  );
}

type RunDefaultFormProps = {
  name: string;
  defaults: AgentRunDefaults;
  /** What is stored; null: none. */
  current: AgentRunChoice | null;
  path: string;
  editable: boolean;
  onSaved: (defaults: AgentRunDefaults) => void;
};

function RunDefaultForm({ name, defaults, current, path, editable, onSaved }: RunDefaultFormProps) {
  const settings = useAgentSettings();
  const [draft, setDraft] = useState<AgentRunChoice | null>(null);
  const [busy, run] = useBusy();
  const value = draft ?? current ?? FALLBACK_CHOICE;
  const provider = settings.data?.providers.find((entry) => entry.id === value.provider);
  const models = useProviderModels(value.provider, provider?.apiUrl, provider?.models ?? []);

  function save(choice: AgentRunChoice | null, done: string): void {
    void run(async () => {
      onSaved(await api.put<AgentRunDefaults>(path, choice));
      setDraft(null);
    }, done);
  }

  return (
    <div className="form">
      <p className="muted">{current ? t('Set: {pair}', { pair: choiceLine(current) }) : t('Not set.')}</p>
      <EngineFields
        name={name}
        pairs={pickablePairs(defaults)}
        value={value}
        onChange={setDraft}
        defaultModel={pairDefaultModel(defaults, value)}
        models={models.models}
        modelsError={models.error}
        onRefresh={models.refresh}
        refreshing={models.refreshing}
        refreshNote={models.note}
        disabled={busy || !editable}
      />
      {editable && (
        <div className="inline-form">
          <Button variant="primary" disabled={busy || (draft === null && current !== null)} onClick={() => save(value, t('Saved'))}>
            {t('Save')}
          </Button>
          {current && (
            <Button disabled={busy} onClick={() => save(null, t('Default removed'))}>
              {t('Remove the default')}
            </Button>
          )}
        </div>
      )}
    </div>
  );
}

const TRUSTABLE: AgentProposalKind[] = ['comment', 'transition', 'update_fields', 'create_subtasks', 'create_issue', 'log_work'];

/** Which kinds of proposal a project applies without waiting for a person. */
export function ProjectTrust({ project }: { project: Project }) {
  const trust = useRemote(() => api.get<AgentTrust>(`${BASE}/projects/${project.key}/trust`), [project.key]);
  const admin = project.role === 'admin';

  if (!trust.data) {
    return trust.error ? <ErrorNote message={trust.error} /> : <SkeletonForm fields={3} />;
  }

  const kinds = trust.data.kinds;

  return (
    <fieldset className="settings-body" disabled={!admin}>
      <SettingsCard
        title={t('What agents may do without asking')}
        lead={t('An agent proposes and a person decides. For the kinds ticked here, this project skips the decision: the proposal is applied at once, in the name of whoever asked for the run. Leave everything unticked to review every change.')}
      >
        <div className="agents-kinds">
          {TRUSTABLE.map((kind) => (
            <label key={kind} className="check">
              <input
                type="checkbox"
                checked={kinds.includes(kind)}
                onChange={(event) =>
                  void attempt(
                    () => api.put<AgentTrust>(`${BASE}/projects/${project.key}/trust`, { kinds: TRUSTABLE.filter((other) => (other === kind ? event.target.checked : kinds.includes(other))) }),
                    t('Saved'),
                  ).then((saved) => saved && trust.set(saved))
                }
              />
              <span>{proposalLabel(kind)}</span>
            </label>
          ))}
        </div>
        {kinds.length > 0 && (
          <p className="agents-hold">
            {t('Trusted changes still appear in each issue’s history, labelled as the agent’s.')}
          </p>
        )}
      </SettingsCard>
      <ProjectRunDefault project={project} />
    </fieldset>
  );
}
