import { useRef, useState, type ReactNode } from 'react';

import { api } from '@/api.ts';
import type { AgentModel } from '@/bindings/AgentModel.ts';
import type { AgentModelsRefresh } from '@/bindings/AgentModelsRefresh.ts';
import type { AgentProposal } from '@/bindings/AgentProposal.ts';
import type { AgentProposalKind } from '@/bindings/AgentProposalKind.ts';
import type { AgentProvider } from '@/bindings/AgentProvider.ts';
import type { AgentRun } from '@/bindings/AgentRun.ts';
import type { AgentRunChanges } from '@/bindings/AgentRunChanges.ts';
import type { AgentRunChoice } from '@/bindings/AgentRunChoice.ts';
import type { AgentRunDefaults } from '@/bindings/AgentRunDefaults.ts';
import type { AgentRunDetail } from '@/bindings/AgentRunDetail.ts';
import type { AgentRunEvent } from '@/bindings/AgentRunEvent.ts';
import type { AgentRunKind } from '@/bindings/AgentRunKind.ts';
import type { AgentRunState } from '@/bindings/AgentRunState.ts';
import type { AgentRunner } from '@/bindings/AgentRunner.ts';
import type { PersonalKeyState } from '@/bindings/PersonalKeyState.ts';
import type { AgentSettings } from '@/bindings/AgentSettings.ts';
import type { Project } from '@/bindings/Project.ts';
import type { ProjectRepository } from '@/bindings/ProjectRepository.ts';
import type { JsonValue } from '@/bindings/serde_json/JsonValue.ts';
import { hereRunner } from '@/desktop.ts';
import { Icon } from '@/components/icon.tsx';
import { IssueKey, PRIORITIES } from '@/components/issue-bits.tsx';
import { Markdown } from '@/components/markdown.tsx';
import { ProjectRepositoryPicker } from '@/components/project-repository-picker.tsx';
import { Avatar, Button, Dialog, ErrorNote, Field, Picker, SkeletonRows, SkeletonText, Tag, Working, nameShown, useBusy } from '@/components/ui.tsx';
import { countOf, currentLanguage, formatDateTime, t, timeAgo } from '@/i18n/index.ts';
import { translateServer } from '@/i18n/server.ts';
import { Link } from '@/router.tsx';
import { useRemote, useSession, type Remote } from '@/session.tsx';

import { incomplete, requestFor, VerificationFields, type Verification } from './verification.tsx';
import { activityOfKind, activityProvider } from './activities.ts';
import { EngineFields, PairReasonNote } from './engine-fields.tsx';
import { asksEngine, choiceBody, choiceLine, engineLabel, engineLine, engineProvider, enginesText, needsRepository, pairDefaultModel, pairOptions, pickablePairs, retryBody, samePair, seedChoice, showsEngine, skippedPhrase, worksOn } from './engines.ts';
import { ModelPicker } from './model-picker.tsx';
import { catalogError, catalogSource, providerLabel, readCatalog, refreshPhrase } from './models.ts';
import { SettingsMessage } from './settings-link.tsx';

export const BASE = '/api/m/agents';
const SERVER_KINDS: AgentRunKind[] = ['refine', 'breakdown', 'summarize', 'triage', 'custom'];

export function kindLabel(kind: AgentRunKind): string {
  const labels: Record<AgentRunKind, string> = {
    refine: t('Refine description'),
    breakdown: t('Break down into subtasks'),
    summarize: t('Summarise'),
    triage: t('Triage'),
    implement: t('Implement in code'),
    review: t('Review the pull request'),
    custom: t('Custom task'),
    intake: t('Issues from a description'),
  };

  return labels[kind];
}

/** A short word that means different things in different places: the Polish is looked up under `word|context`. */
function inContext(word: string, context: string): string {
  const key = `${word}|${context}`;
  const found = t(key);

  return found === key ? word : found;
}

function stateLabel(state: AgentRunState): string {
  const labels: Record<AgentRunState, string> = {
    queued: inContext('queued', 'run'),
    claimed: inContext('taken', 'run'),
    running: inContext('working', 'run'),
    waiting: t('needs you'),
    succeeded: inContext('finished', 'run'),
    failed: inContext('failed', 'run'),
    cancelled: inContext('cancelled', 'run'),
  };

  return labels[state];
}

const STATE_TONE: Record<AgentRunState, 'neutral' | 'blue' | 'green' | 'amber' | 'red'> = {
  queued: 'neutral',
  claimed: 'blue',
  running: 'blue',
  waiting: 'amber',
  succeeded: 'green',
  failed: 'red',
  cancelled: 'neutral',
};

export function proposalLabel(kind: AgentProposalKind): string {
  const labels: Record<AgentProposalKind, string> = {
    comment: t('Post a comment'),
    transition: t('Change the status'),
    update_fields: t('Change the issue'),
    create_subtasks: t('Create subtasks'),
    create_issue: t('Create an issue'),
    create_issues: t('Create issues'),
    log_work: t('Log work'),
    push: t('Push the branch'),
    pull_request: t('Open a pull request'),
  };

  return labels[kind];
}

/** Pushing and opening a pull request are decided where the code is, not here. */
function decidedByRunner(kind: AgentProposalKind): boolean {
  return kind === 'push' || kind === 'pull_request';
}

function fieldLabel(field: string): string {
  const labels: Record<string, string> = {
    summary: t('Summary'),
    priority: t('Priority'),
    labels: t('Labels'),
    points: t('Story points'),
    assignee: t('Assignee'),
    dueDate: t('Due date'),
    status: t('Status'),
  };

  return labels[field] ?? field;
}

/** What a field had or gets: for the assignee a person's name, which may be a deleted account's. */
function changeShown(field: string, value: string | null): string {
  if (value === null) {
    return t('none');
  }

  return field === 'assignee' ? nameShown(value) : value;
}

const PROPOSAL_WORDS: Record<string, AgentProposalKind> = {
  'a comment': 'comment',
  'a change of status': 'transition',
  "changes to the issue's fields": 'update_fields',
  subtasks: 'create_subtasks',
  'a new issue': 'create_issue',
  'new issues': 'create_issues',
  'a work log': 'log_work',
  'pushing the branch': 'push',
  'opening a pull request': 'pull_request',
};

/**
 * The server writes its status lines in English. In another language the ones it is known
 * to write are put into that language; anything else (a runner's own words) stays as it is.
 */
function statusText(text: string): string {
  if (currentLanguage() === 'en') {
    return text;
  }

  const what = (words: string) => (PROPOSAL_WORDS[words] ? proposalLabel(PROPOSAL_WORDS[words]) : words);
  const patterns: [RegExp, (found: RegExpMatchArray) => string][] = [
    [/^Taken by (.+)$/, (found) => t('Taken by {name}', { name: found[1] === 'Server' ? t('Server') : found[1] })],
    [/^Reading the issue$/, () => t('Reading the issue')],
    [/^(.+) has no key any more, so the organization's default model is used$/, (found) => t('{provider} has no key any more, so the organization’s default model is used', { provider: found[1] })],
    [/^Asking (.+) again \(step (\d+)\)$/, (found) => t('Asking {model} again (step {step})', { model: found[1], step: found[2] })],
    [/^Asking (.+)$/, (found) => t('Asking {model}', { model: found[1] })],
    [/^Proposed (.+)$/, (found) => t('Proposed: {what}', { what: what(found[1]) })],
    [/^Approved: (.+)$/, (found) => t('Approved: {what}', { what: what(found[1]) })],
    [/^Rejected: (.+)$/, (found) => t('Rejected: {what}', { what: what(found[1]) })],
    [/^Done in the runner's app: (.+)$/, (found) => t('Done in the desktop app: {what}', { what: what(found[1]) })],
    [/^Declined in the runner's app: (.+)$/, (found) => t('Declined in the desktop app: {what}', { what: what(found[1]) })],
    [/^Approved: (.+); the runner carries it out$/, (found) => t('Approved: {what}; the runner carries it out', { what: what(found[1]) })],
    [/^Carried out: (.+)$/, (found) => t('Carried out: {what}', { what: what(found[1]) })],
    [/^Could not carry out (.+?): (.+)$/, (found) => t('Could not carry out ({what}): {why}', { what: what(found[1]), why: translateServer(found[2]) })],
    [/^Could not apply (.+?): (.+)$/, (found) => t('Could not apply ({what}): {why}', { what: what(found[1]), why: translateServer(found[2]) })],
    [/^A proposal was refused: (.+)$/, (found) => t('A proposal was refused: {why}', { why: translateServer(found[1]) })],
    [/^Cancelled$/, () => t('Cancelled')],
    [/^Asked to stop$/, () => t('Asked to stop')],
    [/^Sent to (.+)$/, (found) => t('Sent to {name}', { name: found[1] })],
    [/^The runner stopped answering; the run is queued again$/, () => t('The runner stopped answering; the run is queued again')],
    [/^The server restarted; the run is queued again$/, () => t('The server restarted; the run is queued again')],
    [/^The organization can only be read now; the run is queued again$/, () => t('The organization can only be read now; the run is queued again')],
    [/^The account of whoever asked for this run is suspended; the run is queued again$/, () => t('The account of whoever asked for this run is suspended; the run is queued again')],
  ];

  for (const [pattern, put] of patterns) {
    const found = text.match(pattern);

    if (found) {
      return put(found);
    }
  }

  // Whatever else the server writes on a run (and nothing a runner wrote itself).
  return translateServer(text);
}

/** Days the steps of a finished run are kept (`AGENT_RUN_EVENT_DAYS` in `services::retention`). */
const STEPS_KEPT_DAYS = 90;

/** Whether the run's steps were removed: it ended longer ago than steps are kept, and has none. */
function stepsRemoved(run: AgentRun, events: AgentRunEvent[]): boolean {
  const ended = Date.parse(run.finishedAt ?? run.createdAt);

  return isFinished(run.state) && events.length === 0 && Date.now() - ended > STEPS_KEPT_DAYS * 86_400_000;
}

export function isFinished(state: AgentRunState): boolean {
  return state === 'succeeded' || state === 'failed' || state === 'cancelled';
}

/** A run that waits for a person: a question to answer, or proposals to decide. */
export function needsPerson(run: AgentRun): boolean {
  return run.state !== 'cancelled' && (run.pendingQuestion || run.pendingProposals > 0);
}

export function useAgentSettings(): Remote<AgentSettings> {
  return useRemote(() => api.get<AgentSettings>(`${BASE}/settings`), []);
}

/**
 * The models the pickers offer for a provider: those the settings list, or for a provider with a
 * catalog (OpenRouter) the catalog, read live, and read again when its address (`apiUrl`)
 * changes, or while the server still fetches it (`readCatalog`). `error` says why the catalog
 * could not be read, until a refresh brings it. `refresh`, only for a catalog, has the server
 * fetch it again (TEAM-11; at most once a minute, else it answers with the one it keeps).
 */
export function useProviderModels(
  provider: AgentProvider | undefined,
  apiUrl: string | undefined,
  listed: AgentModel[],
): { models: AgentModel[]; error: string | null; refresh: (() => void) | undefined; refreshing: boolean; note: string | null } {
  const source = catalogSource(provider, apiUrl);
  const live = source !== null;
  const catalog = useRemote(() => (live ? readCatalog(() => api.get<AgentModel[]>(`${BASE}/providers/${provider}/models`)) : Promise.resolve(null)), [source]);
  const [refreshing, run] = useBusy();
  // What the last refresh found, for the source it was asked for (TEAM-12).
  const [note, setNote] = useState<{ source: string | null; phrase: string | null } | null>(null);
  const current = useRef(source);
  current.current = source;

  function refresh(): void {
    const asked = source;

    // What an earlier refresh found does not stand beside this one, nor beside its failure.
    setNote(null);
    void run(async () => {
      const refreshed = await readCatalog(() => api.post<AgentModelsRefresh>(`${BASE}/providers/${provider}/models/refresh`));

      // Another provider or address may have been picked meanwhile: its own list stands.
      if (current.current === asked) {
        catalog.set(refreshed.models);
        setNote({ source: asked, phrase: refreshPhrase(refreshed.outcome) });
      }
    });
  }

  const phrase = note !== null && note.source === source ? note.phrase : null;

  return {
    models: (live && catalog.data) || listed,
    error: live ? catalogError(catalog.data, catalog.error) : null,
    refresh: live ? refresh : undefined,
    refreshing,
    note: phrase === null ? null : t(phrase),
  };
}

function money(amount: number): string {
  return new Intl.NumberFormat(currentLanguage() === 'pl' ? 'pl-PL' : 'en-GB', { style: 'currency', currency: 'USD', currencyDisplay: 'narrowSymbol', maximumFractionDigits: amount < 1 ? 4 : 2 }).format(amount);
}

function count(value: number): string {
  return new Intl.NumberFormat(currentLanguage() === 'pl' ? 'pl-PL' : 'en-GB').format(value);
}

function asRecord(value: JsonValue): Record<string, JsonValue> {
  return typeof value === 'object' && value !== null && !Array.isArray(value) ? value : {};
}

function asText(value: JsonValue | undefined): string {
  return typeof value === 'string' ? value : '';
}

type SubtaskDraft = { summary: string; description: string };

function subtasksOf(payload: JsonValue): SubtaskDraft[] {
  const items = asRecord(payload).items;

  return Array.isArray(items) ? items.map((item) => ({ summary: asText(asRecord(item).summary), description: asText(asRecord(item).description) })) : [];
}

type Fields = Record<string, JsonValue>;

function records(value: JsonValue | undefined): Fields[] {
  return Array.isArray(value) ? value.map(asRecord) : [];
}

function texts(value: JsonValue | undefined): string[] {
  return Array.isArray(value) ? value.map(asText).filter(Boolean) : [];
}

/** The issues an intake run named as already covering the description, from its event. */
function duplicatesOf(event: AgentRunEvent): Fields[] | null {
  const named = event.kind === 'tool' && event.data !== null ? asRecord(event.data).duplicates : undefined;

  return Array.isArray(named) && named.length > 0 ? named.map(asRecord) : null;
}

/** A create_issues payload as it is sent: issues left without a summary are dropped. */
function treeToSend(tree: Fields): Fields {
  return { ...tree, issues: records(tree.issues).filter((item) => asText(item.summary).trim()) };
}

/** Whether there is something to create: an issue, or a new epic, and every epic has a name. */
function treeUsable(tree: Fields): boolean {
  const epic = tree.epic ? asRecord(tree.epic) : null;

  return (epic === null || asText(epic.summary).trim() !== '') && (epic !== null || records(treeToSend(tree).issues).length > 0);
}

function StateTag({ run }: { run: AgentRun }) {
  return (
    <Tag tone={needsPerson(run) ? 'amber' : STATE_TONE[run.state]}>
      {!isFinished(run.state) && run.state !== 'queued' && run.state !== 'waiting' && <span className="agents-pulse" />}
      {needsPerson(run) && isFinished(run.state) ? t('needs you') : stateLabel(run.state)}
    </Tag>
  );
}

/** Why a queued run has not started, as far as the page can tell. */
function QueueNote({ run, settings }: { run: AgentRun; settings: AgentSettings | undefined }) {
  // The server runs no engine: a run that asked for one waits for a runner that announces it.
  const forServer = SERVER_KINDS.includes(run.kind) && !run.repo && !asksEngine(run);

  if (!settings) {
    return null;
  }

  if (run.onRunner) {
    return <SentToNote run={run} />;
  }

  if (run.engineUnserved) {
    return (
      <p className="agents-hold">
        <Icon name="alert" size={14} />
        {t('No runner supports the {engine} engine with {provider} right now; the run waits until one that does connects.', {
          engine: engineLabel(run.engine),
          provider: providerLabel(engineProvider(run)),
        })}
      </p>
    );
  }

  if (!forServer || !settings.serverKinds.includes(run.kind)) {
    return (
      <p className="muted">
        {run.shared ? t('Waiting for a runner: any connected desktop app or coding agent that works on this project can take it.') : t('Waiting for one of your runners: the desktop app, or a coding agent connected with your token.')}
        {!run.repo && ` ${t('It names no repository, so a cloud runner takes it only when the project has exactly one connected.')}`}
      </p>
    );
  }

  // The provider of this kind of run (TEAM-12) decides, not the organization's default.
  const asks = activityProvider(settings, activityOfKind(run.kind) ?? 'custom');

  if (!asks.provider.keyConfigured) {
    return (
      <p className="agents-hold">
        <Icon name="alert" size={14} />
        <SettingsMessage text={t('It stays queued because the server has no model key yet. An administrator sets one in Settings → AI agents.')} />
      </p>
    );
  }

  if (!asks.ready) {
    return (
      <p className="agents-hold">
        <Icon name="alert" size={14} />
        <SettingsMessage text={t('It stays queued because this month’s spending cap for the server’s agent is used up. It goes on next month, or once an administrator raises the cap in Settings → AI agents.')} />
      </p>
    );
  }

  return <p className="muted">{t('The server picks it up in a moment.')}</p>;
}

function DescriptionDiff({ lines }: { lines: { kind: string; text: string }[] }) {
  return (
    <div className="agents-diff" role="group" aria-label={t('Description, before and after')}>
      {lines.map((line, index) => (
        <div key={index} className={`agents-diff-line agents-diff-${line.kind}`}>
          <span className="agents-diff-sign" aria-hidden="true">
            {line.kind === 'added' ? '+' : line.kind === 'removed' ? '−' : ' '}
          </span>
          <span>{line.text || ' '}</span>
        </div>
      ))}
    </div>
  );
}

function SubtaskEditor({ items, onChange }: { items: SubtaskDraft[]; onChange: (items: SubtaskDraft[]) => void }) {
  const change = (index: number, patch: Partial<SubtaskDraft>) => onChange(items.map((item, position) => (position === index ? { ...item, ...patch } : item)));

  return (
    <div className="agents-subtasks">
      {items.map((item, index) => (
        <div key={index} className="agents-subtask">
          <span className="agents-subtask-number">{index + 1}</span>
          <div className="agents-subtask-fields">
            <input className="input" value={item.summary} aria-label={t('Subtask {number}', { number: index + 1 })} onChange={(event) => change(index, { summary: event.target.value })} />
            {item.description && (
              <textarea className="input" rows={2} value={item.description} aria-label={t('Description')} onChange={(event) => change(index, { description: event.target.value })} />
            )}
          </div>
          <Button size="sm" variant="ghost" icon="x" aria-label={t('Leave this one out')} title={t('Leave this one out')} onClick={() => onChange(items.filter((_, position) => position !== index))} />
        </div>
      ))}
      <div>
        <Button size="sm" variant="ghost" icon="plus" onClick={() => onChange([...items, { summary: '', description: '' }])}>
          {t('Add a subtask')}
        </Button>
      </div>
    </div>
  );
}

/** Issues that may cover part of the same work: only shown, never touched. */
function Overlaps({ items }: { items: Fields[] }) {
  if (items.length === 0) {
    return null;
  }

  return (
    <div className="agents-hold agents-overlaps">
      <Icon name="alert" size={14} />
      <div>
        <p>{t('Possibly already covered:')}</p>
        <ul className="agents-list">
          {items.map((item) => (
            <li key={asText(item.key)}>
              <IssueKey issue={{ key: asText(item.key) }} /> {asText(item.why)}
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

/** The issues a description became, as a person changes them before they are made. */
function TreeEditor({ tree, projectKey, onChange }: { tree: Fields; projectKey: string; onChange: (tree: Fields) => void }) {
  const project = useRemote<Project>(() => api.get<Project>(`/api/projects/${projectKey}`), [projectKey]);
  // The epic while it is left out, so that putting it back keeps what it said.
  const [setAside, setSetAside] = useState<Fields | null>(null);
  const epic = tree.epic ? asRecord(tree.epic) : null;
  const parentKey = asText(tree.parentKey);
  const issues = records(tree.issues);
  const related = texts(tree.related);
  const types = (project.data?.types ?? []).filter((type) => type.level === 'standard');
  const typeOptions = [{ value: null as string | null, label: t('Default type') }, ...types.map((type) => ({ value: type.name as string | null, label: type.name }))];
  const priorityOptions = [{ value: null as string | null, label: t('Default priority') }, ...PRIORITIES.map((priority) => ({ value: priority.name as string | null, label: t(priority.name) }))];
  const set = (patch: Fields) => onChange({ ...tree, ...patch });
  const setIssues = (next: Fields[]) => set({ issues: next });
  const change = (index: number, patch: Fields) => setIssues(issues.map((item, position) => (position === index ? { ...item, ...patch } : item)));

  function move(index: number, by: number): void {
    const next = [...issues];
    const [item] = next.splice(index, 1);
    next.splice(index + by, 0, item);
    setIssues(next);
  }

  function toggleEpic(on: boolean): void {
    if (on) {
      set({ epic: setAside ?? { summary: '' } });
    } else {
      setSetAside(epic);
      set({ epic: null });
    }
  }

  return (
    <div className="agents-tree">
      {parentKey ? (
        <p className="agents-tree-parent">
          {t('Under the epic {key}:', { key: parentKey })}
          <Button size="sm" variant="ghost" icon="x" aria-label={t('Not under this epic')} title={t('Not under this epic')} onClick={() => set({ parentKey: null })} />
        </p>
      ) : (
        <label className="check">
          <input type="checkbox" checked={epic !== null} onChange={(event) => toggleEpic(event.target.checked)} />
          <span>{t('Group them under a new epic')}</span>
        </label>
      )}
      {epic && (
        <div className="agents-subtask-fields agents-tree-epic">
          <input className="input" value={asText(epic.summary)} aria-label={t('The epic’s summary')} placeholder={t('The epic’s summary')} onChange={(event) => set({ epic: { ...epic, summary: event.target.value } })} />
          <textarea className="input" rows={3} value={asText(epic.description)} aria-label={t('The epic’s description')} onChange={(event) => set({ epic: { ...epic, description: event.target.value } })} />
        </div>
      )}
      <div className="agents-subtasks">
        {issues.map((item, index) => (
          <div key={index} className="agents-subtask">
            <span className="agents-subtask-number">{index + 1}</span>
            <div className="agents-subtask-fields">
              <input className="input" value={asText(item.summary)} aria-label={t('Issue {number}', { number: index + 1 })} onChange={(event) => change(index, { summary: event.target.value })} />
              <textarea className="input" rows={3} value={asText(item.description)} aria-label={t('Description')} onChange={(event) => change(index, { description: event.target.value })} />
              <div className="agents-tree-pickers">
                <Picker variant="inline" label={t('Type')} value={asText(item.type) || null} options={typeOptions} onChange={(type) => change(index, { type })} />
                <Picker variant="inline" label={t('Priority')} value={asText(item.priority) || null} options={priorityOptions} onChange={(priority) => change(index, { priority })} />
              </div>
            </div>
            <div className="agents-tree-moves">
              <Button size="sm" variant="ghost" icon="chevronUp" aria-label={t('Move up')} title={t('Move up')} disabled={index === 0} onClick={() => move(index, -1)} />
              <Button size="sm" variant="ghost" icon="chevronDown" aria-label={t('Move down')} title={t('Move down')} disabled={index === issues.length - 1} onClick={() => move(index, 1)} />
              <Button size="sm" variant="ghost" icon="x" aria-label={t('Leave this issue out')} title={t('Leave this issue out')} onClick={() => setIssues(issues.filter((_, position) => position !== index))} />
            </div>
          </div>
        ))}
        <div>
          <Button size="sm" variant="ghost" icon="plus" onClick={() => setIssues([...issues, { summary: '' }])}>
            {t('Add an issue')}
          </Button>
        </div>
      </div>
      {related.length > 0 && (
        <p className="agents-keys">
          {t('Related:')}
          {related.map((key) => (
            <span key={key} className="agents-tree-related">
              <IssueKey issue={{ key }} />
              <Button size="sm" variant="ghost" icon="x" aria-label={t('Do not link {key}', { key })} title={t('Do not link {key}', { key })} onClick={() => set({ related: related.filter((other) => other !== key) })} />
            </span>
          ))}
        </p>
      )}
      <Overlaps items={records(tree.possibleDuplicates)} />
    </div>
  );
}

/** What a proposal would do, shown the way its result will look. */
function ProposalPreview({ proposal, drafts, onDrafts }: { proposal: AgentProposal; drafts: SubtaskDraft[] | null; onDrafts: ((items: SubtaskDraft[]) => void) | null }) {
  const payload = asRecord(proposal.payload);
  const preview = proposal.preview;

  if (proposal.kind === 'comment') {
    return <Markdown text={asText(payload.body)} className="agents-quote" />;
  }

  if (proposal.kind === 'log_work') {
    return (
      <p>
        <strong>{asText(payload.spent)}</strong>
        {asText(payload.note) && <span className="muted"> · {asText(payload.note)}</span>}
      </p>
    );
  }

  if (proposal.kind === 'push') {
    return (
      <p>
        <code>{asText(payload.branch)}</code>
        {asText(payload.commit) && (
          <span className="muted">
            {' @ '}
            <code>{asText(payload.commit).slice(0, 12)}</code>
          </span>
        )}
        {asText(payload.note) && <span className="muted"> · {asText(payload.note)}</span>}
      </p>
    );
  }

  if (proposal.kind === 'pull_request') {
    return (
      <>
        <p>
          <strong>{asText(payload.title)}</strong>
          {asText(payload.head) && (
            <span className="muted">
              {' · '}
              <code>{asText(payload.head)}</code>
              {asText(payload.base) && (
                <>
                  {' → '}
                  <code>{asText(payload.base)}</code>
                </>
              )}
            </span>
          )}
        </p>
        {asText(payload.body) && <Markdown text={asText(payload.body)} className="agents-quote" />}
      </>
    );
  }

  if (proposal.kind === 'create_subtasks') {
    return (
      <>
        {preview?.issueType && <p className="muted">{t('New issues of type {type} under this one:', { type: preview.issueType })}</p>}
        {drafts && onDrafts ? (
          <SubtaskEditor items={drafts} onChange={onDrafts} />
        ) : (
          <ol className="agents-list">
            {subtasksOf(proposal.payload).map((item, index) => (
              <li key={index}>
                {item.summary}
                {item.description && <span className="muted"> · {item.description}</span>}
              </li>
            ))}
          </ol>
        )}
      </>
    );
  }

  if (proposal.kind === 'create_issues') {
    const epic = payload.epic ? asRecord(payload.epic) : null;
    const issues = records(payload.issues);
    const related = texts(payload.related);
    const childType = epic ? preview?.childType : preview?.issueType;

    return (
      <>
        {epic && (
          <p>
            <Tag>{asText(epic.type) || preview?.issueType || t('Epic')}</Tag> <strong>{asText(epic.summary)}</strong>
          </p>
        )}
        {epic && asText(epic.description) && <Markdown text={asText(epic.description)} className="agents-quote" />}
        {asText(payload.parentKey) && <p className="muted">{t('Under the epic {key}:', { key: asText(payload.parentKey) })}</p>}
        <ol className="agents-list">
          {issues.map((item, index) => (
            <li key={index}>
              {(asText(item.type) || childType) && <Tag>{asText(item.type) || childType}</Tag>} {asText(item.summary)}
              {asText(item.priority) && <span className="muted"> · {asText(item.priority)}</span>}
              {asText(item.description) && <Markdown text={asText(item.description)} className="agents-quote" />}
            </li>
          ))}
        </ol>
        {related.length > 0 && <p className="muted">{t('Related: {keys}', { keys: related.join(', ') })}</p>}
        <Overlaps items={records(payload.possibleDuplicates)} />
      </>
    );
  }

  if (proposal.kind === 'create_issue') {
    return (
      <>
        <p>
          <Tag>{asText(payload.projectKey)}</Tag> {preview?.issueType && <Tag>{preview.issueType}</Tag>} <strong>{asText(payload.summary)}</strong>
          {asText(payload.parentKey) && <span className="muted"> · {t('under {key}', { key: asText(payload.parentKey) })}</span>}
        </p>
        {asText(payload.description) && <Markdown text={asText(payload.description)} className="agents-quote" />}
      </>
    );
  }

  return (
    <>
      {preview && preview.changes.length > 0 && (
        <table className="table table-plain agents-changes">
          <tbody>
            {preview.changes.map((change) => (
              <tr key={change.field}>
                <th scope="row">{fieldLabel(change.field)}</th>
                <td>
                  <span className="agents-before">{changeShown(change.field, change.before)}</span>
                  <span className="agents-arrow" aria-label={t('becomes')}>
                    →
                  </span>
                  <strong>{changeShown(change.field, change.after)}</strong>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {preview?.allowed === false && (
        <p className="agents-hold">
          <Icon name="alert" size={14} />
          {t('The project’s workflow does not allow this move, so approving it will fail.')}
        </p>
      )}
      {preview?.descriptionDiff && (
        <>
          <p className="muted">{t('Description: removed lines are struck out, new lines are marked +.')}</p>
          <DescriptionDiff lines={preview.descriptionDiff} />
        </>
      )}
      {!preview && <pre className="code-block">{JSON.stringify(proposal.payload, null, 2)}</pre>}
    </>
  );
}

function ProposalResult({ proposal }: { proposal: AgentProposal }) {
  const { userById } = useSession();
  const result = asRecord(proposal.result);
  const keys = [...(Array.isArray(result.keys) ? result.keys : []), result.key].filter((key): key is string => typeof key === 'string');
  const who = userById(proposal.decidedBy)?.name;
  const commit = typeof result.commit === 'string' ? result.commit : null;
  const url = typeof result.url === 'string' && /^https?:\/\//.test(result.url) ? result.url : null;

  return (
    <div className="agents-decision">
      <span className="muted">
        {proposal.state === 'approved' && (who ? t('Approved by {name}', { name: who }) : t('Approved'))}
        {proposal.state === 'rejected' && (who ? t('Rejected by {name}', { name: who }) : t('Rejected'))}
        {proposal.state === 'failed' && t('Could not be applied')}
        {proposal.decidedAt && ` · ${timeAgo(proposal.decidedAt)}`}
      </span>
      {proposal.note && <span className={proposal.state === 'failed' ? 'agents-failure' : undefined}>{translateServer(proposal.note)}</span>}
      {commit && (
        <span>
          {t('Pushed at')} <code>{commit.slice(0, 12)}</code>
        </span>
      )}
      {url && (
        <a href={url} target="_blank" rel="noreferrer noopener">
          {url}
        </a>
      )}
      {keys.length > 0 && (
        <span className="agents-keys">
          {t('Created:')}
          {keys.map((key) => (
            <IssueKey key={key} issue={{ key }} />
          ))}
        </span>
      )}
    </div>
  );
}

type ProposalCardProps = {
  proposal: AgentProposal;
  /** The run's project: what the issues a description became may be. */
  projectKey: string;
  canDecide: boolean;
  /** False when nobody is at the run's runner: its pushes and pull requests are then decided here. */
  runnerInteractive: boolean;
  onDecided: (detail: AgentRunDetail) => void;
};

function ProposalCard({ proposal, projectKey, canDecide, runnerInteractive, onDecided }: ProposalCardProps) {
  const ofRunner = decidedByRunner(proposal.kind);
  const elsewhere = ofRunner && runnerInteractive;
  // Approved here, and the runner has not said yet how it went.
  const underway = ofRunner && !runnerInteractive && proposal.state === 'approved' && proposal.result === null;
  const editable = proposal.state === 'pending' && canDecide && !elsewhere;
  const [drafts, setDrafts] = useState(() => subtasksOf(proposal.payload));
  const [tree, setTree] = useState(() => asRecord(proposal.payload));
  const [note, setNote] = useState('');
  const [busy, run] = useBusy();
  const tone = proposal.state === 'approved' ? 'green' : proposal.state === 'failed' ? 'red' : proposal.state === 'pending' ? 'amber' : 'neutral';
  const stateText = { pending: t('to decide'), approved: inContext('approved', 'proposal'), rejected: inContext('rejected', 'proposal'), failed: inContext('failed', 'proposal') }[proposal.state];
  const usable = drafts.filter((item) => item.summary.trim());
  const blocked = (proposal.kind === 'create_subtasks' && usable.length === 0) || (proposal.kind === 'create_issues' && !treeUsable(tree));

  function decide(approve: boolean): void {
    const edited = !approve
      ? undefined
      : proposal.kind === 'create_subtasks'
        ? { items: usable.map((item) => (item.description.trim() ? item : { summary: item.summary })) }
        : proposal.kind === 'create_issues'
          ? treeToSend(tree)
          : undefined;

    void run(async () => onDecided(await api.post<AgentRunDetail>(`${BASE}/proposals/${proposal.id}/decide`, { approve, note, payload: edited })));
  }

  return (
    <article className={`agents-proposal agents-proposal-${proposal.state}`}>
      <header>
        <strong>{proposalLabel(proposal.kind)}</strong>
        <Tag tone={underway ? 'blue' : tone}>{underway ? t('being carried out') : stateText}</Tag>
      </header>
      {editable && proposal.kind === 'create_issues' ? (
        <TreeEditor tree={tree} projectKey={projectKey} onChange={setTree} />
      ) : (
        <ProposalPreview proposal={proposal} drafts={editable && proposal.kind === 'create_subtasks' ? drafts : null} onDrafts={editable ? setDrafts : null} />
      )}
      {editable ? (
        <div className="agents-decide">
          <input className="input" placeholder={t('A note on your decision (optional)')} value={note} onChange={(event) => setNote(event.target.value)} />
          <Button variant="primary" icon="check" disabled={busy || blocked} onClick={() => decide(true)}>
            {proposal.kind === 'push' ? t('Approve the push') : proposal.kind === 'pull_request' ? t('Approve and open') : t('Approve')}
          </Button>
          <Button disabled={busy} onClick={() => decide(false)}>
            {t('Reject')}
          </Button>
        </div>
      ) : proposal.state === 'pending' && elsewhere ? (
        <p className="muted">{t('Decided in the desktop app, on the computer that has the code, where the changes can be looked at first.')}</p>
      ) : proposal.state === 'pending' ? (
        <p className="muted">{t('Waiting for someone who may edit this project to decide.')}</p>
      ) : (
        <>
          <ProposalResult proposal={proposal} />
          {underway && (
            <Working className="agents-underway" label={t('Approved. The runner does it on its next round and reports back here.')} />
          )}
        </>
      )}
      {editable && proposal.kind === 'push' && <p className="muted">{t('Look at the changes above first: approving sends exactly the commit shown there, and nothing later.')}</p>}
    </article>
  );
}

/** A unified diff, line by line: what was added and removed is said by the sign as well as by colour. */
function Patch({ text }: { text: string }) {
  return (
    <pre className="agents-patch">
      {text.split('\n').map((line, index) => {
        const kind = line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff ') || line.startsWith('index ')
          ? 'file'
          : line.startsWith('@@')
            ? 'hunk'
            : line.startsWith('+')
              ? 'added'
              : line.startsWith('-')
                ? 'removed'
                : 'same';

        return (
          <span key={index} className={`agents-patch-${kind}`}>
            {line}
            {'\n'}
          </span>
        );
      })}
    </pre>
  );
}

/**
 * What the run's thread has committed, as its runner uploaded it: the commits, the files, and
 * the diff. This is what a person reads before approving a push from a runner nobody sits at.
 */
function RunChanges({ runId }: { runId: number }) {
  const changes = useRemote(() => api.get<AgentRunChanges>(`${BASE}/runs/${runId}/changes`), [runId], (event) => event.kind === 'agent.run' && event.payload.runId === runId);
  const data = changes.data;

  if (!data) {
    return changes.error ? <ErrorNote message={changes.error} /> : null;
  }

  const added = data.files.reduce((sum, file) => sum + file.additions, 0);
  const removed = data.files.reduce((sum, file) => sum + file.deletions, 0);
  const statusLabel: Record<string, string> = { added: t('added'), modified: t('modified'), deleted: t('deleted'), renamed: t('renamed') };

  return (
    <details className="agents-changes-block">
      <summary>
        <strong>{t('Changes')}</strong>
        <span className="muted">
          {' · '}
          {countOf(data.commits.length, 'commit', 'commits')}, {countOf(data.files.length, 'file', 'files')}
          {' · '}
          <span className="agents-added">+{added}</span> <span className="agents-removed">−{removed}</span>
          {' · '}
          <code>{data.head.slice(0, 12)}</code>
        </span>
      </summary>
      <ol className="agents-list">
        {data.commits.map((commit) => (
          <li key={commit.sha}>
            <code>{commit.sha.slice(0, 9)}</code> {commit.subject}
            {commit.author && <span className="muted"> · {commit.author}</span>}
          </li>
        ))}
      </ol>
      <table className="table table-plain agents-files">
        <tbody>
          {data.files.map((file) => (
            <tr key={file.path}>
              <td>
                <code>{file.path}</code>
              </td>
              <td className="muted">{statusLabel[file.status] ?? file.status}</td>
              <td className="agents-file-counts">
                <span className="agents-added">+{file.additions}</span> <span className="agents-removed">−{file.deletions}</span>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {data.patch && <Patch text={data.patch} />}
      {data.truncated && <p className="muted">{t('The diff was cut short by the runner; the rest is on the branch once it is pushed.')}</p>}
      <p className="muted">{t('uploaded {when}', { when: timeAgo(data.updatedAt) })}</p>
    </details>
  );
}

/** What the agent said and did, oldest first. Runs of tool lines fold into one. */
function Stream({ events, skip }: { events: AgentRunEvent[]; skip: string | null }) {
  const { userById } = useSession();
  const blocks: ReactNode[] = [];
  let tools: AgentRunEvent[] = [];

  function flush(): void {
    if (tools.length === 0) {
      return;
    }

    const lines = tools;
    tools = [];
    blocks.push(
      <details key={`tools-${lines[0].id}`} className="agents-tools">
        <summary>{lines.length === 1 ? statusText(lines[0].text) : t('{count} steps: {last}', { count: lines.length, last: statusText(lines[lines.length - 1].text) })}</summary>
        {lines.length > 1 && lines.map((line) => <div key={line.id}>{statusText(line.text)}</div>)}
        {lines.map((line) => line.data !== null && typeof line.data === 'object' && !('proposalId' in line.data) && <pre key={`data-${line.id}`}>{JSON.stringify(line.data, null, 2)}</pre>)}
      </details>,
    );
  }

  for (const event of events) {
    const duplicates = duplicatesOf(event);

    if (duplicates) {
      flush();
      blocks.push(<Duplicates key={event.id} items={duplicates} />);
      continue;
    }

    if (event.kind === 'tool') {
      tools.push(event);
      continue;
    }

    flush();

    if (event.kind === 'status') {
      blocks.push(
        <div key={event.id} className="agents-status" title={formatDateTime(event.at)}>
          {statusText(event.text)}
        </div>,
      );
    } else if (event.kind === 'error') {
      blocks.push(<ErrorNote key={event.id} message={translateServer(event.text)} />);
    } else if (event.kind === 'answer') {
      blocks.push(
        <div key={event.id} className="agents-answer">
          <Avatar user={userById(event.actorId)} size={20} />
          <Markdown text={event.text} />
        </div>,
      );
    } else if (event.kind === 'question') {
      blocks.push(
        <div key={event.id} className="agents-question">
          <Icon name="message" size={15} />
          <Markdown text={event.text} />
        </div>,
      );
    } else if (event.text !== skip) {
      blocks.push(<Markdown key={event.id} text={event.text} className="agents-message" />);
    }
  }

  flush();

  return <div className="agents-stream">{blocks}</div>;
}

/** The issues that already cover what a description asked for, as the agent named them. */
function Duplicates({ items }: { items: Fields[] }) {
  return (
    <div className="agents-duplicates">
      <p>
        <strong>{t('Already in the tracker')}</strong> <span className="muted">{t('The agent created nothing: these issues cover it.')}</span>
      </p>
      {items.map((item) => (
        <div key={asText(item.key)} className="agents-duplicate">
          <div>
            <IssueKey issue={{ key: asText(item.key) }} /> <strong>{asText(item.summary)}</strong> {asText(item.status) && <Tag>{asText(item.status)}</Tag>}
          </div>
          {asText(item.why) && <p className="muted">{asText(item.why)}</p>}
        </div>
      ))}
    </div>
  );
}

function AnswerBox({ run, onAnswered }: { run: AgentRun; onAnswered: (detail: AgentRunDetail) => void }) {
  const [text, setText] = useState('');
  const [busy, work] = useBusy();

  return (
    <form
      className="agents-decide"
      onSubmit={(event) => {
        event.preventDefault();
        void work(async () => {
          onAnswered(await api.post<AgentRunDetail>(`${BASE}/runs/${run.id}/answer`, { text }));
          setText('');
        });
      }}
    >
      <input className="input" placeholder={t('Your answer')} value={text} onChange={(event) => setText(event.target.value)} aria-label={t('Your answer')} />
      <Button variant="primary" type="submit" disabled={busy || !text.trim()}>
        {t('Answer')}
      </Button>
    </form>
  );
}

type RunCardProps = {
  run: AgentRun;
  canDecide: boolean;
  settings: AgentSettings | undefined;
  /** Whether the card starts open; a run that needs someone or is not finished does anyway. */
  open?: boolean;
  /** Starts closed for all that, unless the person has opened it (`startsFolded`). */
  folded?: boolean;
  /** Shown before the kind, where runs of several issues are listed together. */
  showIssue?: boolean;
  /** Something was done to the run; `decided` when that was a decision on what it proposes. */
  onChange?: (decided?: boolean) => void;
  /** Where an intake run that made nothing is done again: its text, changed first, goes back to a form. */
  onRedo?: (start: { instructions: string; parentKey: string | null }) => void;
};

/** On a phone only the first run that waits for someone starts open: several open cards are screens of text to scroll by. */
export function startsFolded(run: AgentRun, runs: AgentRun[], phone: boolean): boolean {
  return phone && run.id !== runs.find(needsPerson)?.id;
}

/** Runs whose card the person opened or did something in: a run that moves to another group gets a new card, open as well. */
const opened = new Set<number>();

/** One run: who works on it, what was said, what it asks and proposes, and how it ended. */
export function RunCard({ run: listed, canDecide, settings, open = false, folded = false, showIssue = false, onChange, onRedo }: RunCardProps) {
  const { userById } = useSession();
  const [expanded, setExpanded] = useState(open || (folded ? opened.has(listed.id) : needsPerson(listed) || !isFinished(listed.state)));
  const detail = useRemote(
    () => (expanded ? api.get<AgentRunDetail>(`${BASE}/runs/${listed.id}`) : Promise.resolve(undefined)),
    [listed.id, expanded],
    (event) => event.kind === 'agent.run' && event.payload.runId === listed.id,
  );
  const run = detail.data?.run ?? listed;
  const first = detail.data?.events[0];
  const checked = first && asRecord(first.data).repositoryVerification;
  const snapshot = checked && detail.data?.events.map((event) => asRecord(event.data).snapshot).filter(Boolean).at(-1);
  const evidence = snapshot ? asRecord(snapshot) : null;
  // What can be decided here; a push or a pull request waits in the desktop app.
  const pending = detail.data?.proposals.filter((proposal) => proposal.state === 'pending' && !decidedByRunner(proposal.kind)) ?? [];
  const [busy, work] = useBusy();
  // An intake run that ended without proposing: it found the issues that exist, or could not tell what to make.
  const madeNothing = run.kind === 'intake' && isFinished(run.state) && detail.data !== undefined && detail.data.proposals.length === 0;
  const named = madeNothing ? (detail.data?.events.map(duplicatesOf).find((found) => found !== null) ?? null) : null;

  function toggle(): void {
    if (expanded) {
      opened.delete(listed.id);
    } else {
      opened.add(listed.id);
    }

    setExpanded(!expanded);
  }

  function changed(next: AgentRunDetail): void {
    opened.add(listed.id);
    detail.set(next);
    onChange?.(true);
  }

  async function act(path: string, body: unknown): Promise<void> {
    opened.add(listed.id);
    await api.post(`${BASE}${path}`, body);
    await detail.reload();
    onChange?.();
  }

  // Whole subtask lists go through as proposed here; edit one by approving it on its own.
  async function approveAll(): Promise<void> {
    opened.add(listed.id);

    for (const proposal of pending) {
      await api.post(`${BASE}/proposals/${proposal.id}/decide`, { approve: true });
    }

    await detail.reload();
    onChange?.(true);
  }

  return (
    <section className={needsPerson(run) ? 'agents-run agents-run-waiting' : 'agents-run'}>
      <header className="agents-run-head">
        <button type="button" className="agents-run-toggle" aria-expanded={expanded} onClick={toggle}>
          <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={14} />
          <StateTag run={run} />
          {showIssue && <span className="agents-run-issue">{run.issueKey ?? run.projectKey}</span>}
          <strong>{kindLabel(run.kind)}</strong>
          {showIssue && <span className="agents-run-summary">{run.issueSummary}</span>}
        </button>
        <span className="agents-run-meta muted">
          {run.runnerName && (
            <span className="agents-run-runner" title={run.model ?? undefined}>
              {run.runnerId === 'server' ? t('Server') : run.runnerName}
            </span>
          )}
          <span title={formatDateTime(run.createdAt)}>{timeAgo(run.createdAt)}</span>
          <Avatar user={userById(run.requestedBy)} size={18} label={t('Asked by {name}', { name: userById(run.requestedBy)?.name ?? '?' })} />
        </span>
        {hereRunner() !== null && hereRunner() === run.runnerId && (
          // Inside the desktop app whose runner has this run. A plain link, not the router's:
          // the app notices a page being left, and shows the thread instead of leaving.
          <a className="button button-ghost button-sm" href={`/desktop/thread/${run.id}`}>
            {t('Open the thread in the app')}
          </a>
        )}
        {canDecide && !isFinished(run.state) && (
          <Button size="sm" variant="ghost" disabled={busy || run.cancelRequested} onClick={() => void work(() => act(`/runs/${run.id}/cancel`, {}))}>
            {run.cancelRequested ? t('Stopping…') : t('Cancel')}
          </Button>
        )}
        {canDecide && isFinished(run.state) && (run.kind !== 'refine' && run.kind !== 'intake' || (!!first && !checked)) && (
          <Button
            size="sm"
            variant="ghost"
            icon="refresh"
            disabled={busy}
            onClick={() =>
              void work(() => act(run.issueKey ? `/issues/${run.issueKey}/runs` : `/projects/${run.projectKey}/runs`, retryBody(run)))
            }
          >
            {t('Retry')}
          </Button>
        )}
      </header>
      {expanded && (
        <div className="agents-run-body">
          {/* A run without an issue has only its text, shown just below. */}
          {showIssue && run.issueKey && (
            <p>
              <IssueKey issue={{ key: run.issueKey }} /> {run.issueSummary}
            </p>
          )}
          {evidence && <div className="agents-instructions">
            <strong>{t('Files supplied to the model')}</strong>
            <p>{asText(evidence.repo)} · {asText(evidence.branch)} · <code>{asText(evidence.sha)}</code></p>
            <ul>{texts(evidence.paths).map((path) => <li key={path}><code>{path}</code></li>)}</ul>
          </div>}
          {run.instructions && <p className="agents-instructions">{run.instructions}</p>}
          {run.repo && (
            <p className="muted">
              {t('Repository')}: <code>{run.repo}</code>
            </p>
          )}
          {/* What a runner carries it out with, as picked when the run was ordered (TEAM-39); none
              for a run an MCP client holds (TEAM-104). */}
          {showsEngine(run) && (
            <p className="muted">
              {t('Engine')}: {engineLine(run)}
            </p>
          )}
          {run.state === 'queued' && <QueueNote run={run} settings={settings} />}
          {detail.error && !detail.data && <ErrorNote message={detail.error} />}
          {!detail.data && !detail.error && <SkeletonText lines={4} />}
          {detail.data && (
            <>
              <Stream events={detail.data.events} skip={isFinished(run.state) || run.state === 'waiting' ? run.summary : null} />
              {stepsRemoved(run, detail.data.events) && <p className="muted">{t('The steps of this run were removed: they are kept for 90 days after a run ends.')}</p>}
              {run.pendingQuestion && canDecide && <AnswerBox run={run} onAnswered={changed} />}
              {run.hasChanges && <RunChanges runId={run.id} />}
              {detail.data.proposals.length > 0 && (
                <div className="agents-proposals">
                  <div className="agents-proposals-head">
                    <h3>{t('Proposals')}</h3>
                    {canDecide && pending.length > 1 && (
                      <Button size="sm" icon="check" disabled={busy} onClick={() => void work(approveAll)}>
                        {t('Approve all')}
                      </Button>
                    )}
                  </div>
                  {detail.data.proposals.map((proposal) => (
                    <ProposalCard
                      key={`${proposal.id}-${proposal.state}-${proposal.result === null ? 'open' : 'done'}`}
                      proposal={proposal}
                      projectKey={run.projectKey}
                      canDecide={canDecide}
                      runnerInteractive={run.runnerInteractive}
                      onDecided={changed}
                    />
                  ))}
                </div>
              )}
              {run.summary && (isFinished(run.state) || run.state === 'waiting') && (
                <div className="agents-result">
                  <h3>{t('Result')}</h3>
                  <Markdown text={run.summary} />
                </div>
              )}
              {madeNothing && canDecide && onRedo && (
                <div className="agents-redo">
                  {named ? (
                    <Button
                      icon="plus"
                      onClick={() =>
                        onRedo({
                          instructions: `${run.instructions}\n\n${t('Not a duplicate of {keys}: they do not cover this, so propose new issues.', { keys: named.map((item) => asText(item.key)).join(', ') })}`,
                          parentKey: run.parentKey,
                        })
                      }
                    >
                      {t('Create anyway')}
                    </Button>
                  ) : (
                    <Button icon="edit" onClick={() => onRedo({ instructions: run.instructions, parentKey: run.parentKey })}>
                      {t('Complete and run again')}
                    </Button>
                  )}
                </div>
              )}
              {(run.branch || run.pullRequestUrl || run.inputTokens !== null) && (
                <p className="agents-facts muted">
                  {run.branch && (
                    <span>
                      <Icon name="branch" size={13} /> <code>{run.branch}</code>
                    </span>
                  )}
                  {run.pullRequestUrl && (
                    <a href={run.pullRequestUrl} target="_blank" rel="noreferrer">
                      <Icon name="pullRequest" size={13} /> {t('Pull request')}
                    </a>
                  )}
                  {run.model && <span>{run.model}</span>}
                  {run.inputTokens !== null && (
                    <span>
                      {t('{input} tokens in, {output} out', { input: count(run.inputTokens), output: count(run.outputTokens ?? 0) })}
                      {run.costUsd !== null && ` · ${money(run.costUsd)}`}
                    </span>
                  )}
                </p>
              )}
            </>
          )}
        </div>
      )}
    </section>
  );
}

/** A queued run that was sent to one runner: for whom it waits, and whether that one is connected. */
function SentToNote({ run }: { run: AgentRun }) {
  const runners = useRemote(() => api.get<AgentRunner[]>(`${BASE}/runners`), [run.id], (event) => event.kind === 'agent.run');
  const target = runners.data?.find((runner) => runner.id === run.onRunner);
  const name = target?.name ?? run.onRunnerName ?? run.onRunner ?? '';

  if (runners.data && !target?.online) {
    return (
      <p className="agents-hold">
        <Icon name="alert" size={14} />
        {t('Waiting for {name}, which is not connected right now. The run starts when it is; nobody else takes it.', { name })}
      </p>
    );
  }

  // Connected, but its last heartbeat did not announce the run's engine with its provider.
  if (target && run.engineUnserved) {
    return (
      <p className="agents-hold">
        <Icon name="alert" size={14} />
        {t('{name} does not announce the {engine} engine with {provider} right now; the run waits until it does. Nobody else takes it.', {
          name,
          engine: engineLabel(run.engine),
          provider: providerLabel(engineProvider(run)),
        })}
      </p>
    );
  }

  return <p className="muted">{t('Waiting for {name} to take it.', { name })}</p>;
}

export type StartPreset = { kind: AgentRunKind; title: string; instructions?: string; hint: string };

/** Starting a run: what to tell the agent, and with which model or runner; a run in code also with which engine and provider (TEAM-39). */
export function StartDialog({ issueKey, projectKey, preset, repo, onClose, onStarted }: { issueKey: string; projectKey: string; preset: StartPreset; repo: string; onClose: () => void; onStarted: () => void }) {
  const settings = useAgentSettings();
  const inCode = preset.kind === 'implement' || preset.kind === 'review';
  const runners = useRemote(() => (inCode ? api.get<AgentRunner[]>(`${BASE}/runners`) : Promise.resolve([] as AgentRunner[])), [inCode], (event) => event.kind === 'agent.run');
  const { user, userById } = useSession();
  const [verification, verify] = useState<Verification | null>(null);
  const [instructions, setInstructions] = useState(preset.instructions ?? '');
  const [model, setModel] = useState<string | null>(null);
  // The provider and model of this kind of run (TEAM-12): its own, or the organization's default.
  const activity = activityOfKind(preset.kind);
  const asks = settings.data && activity ? activityProvider(settings.data, activity) : undefined;
  const offered = useProviderModels(inCode ? undefined : asks?.provider.id, asks?.provider.apiUrl, asks?.provider.models ?? []);
  // The server's own agent takes a custom run that names no repository; when it cannot now, a runner
  // may, and a cloud runner needs to know where to work (TEAM-227).
  const byServer = !inCode && !(preset.kind === 'custom' && settings.data && !(settings.data.serverKinds.includes('custom') && asks?.ready));
  const connected = useRemote(
    () => (byServer ? Promise.resolve([] as ProjectRepository[]) : api.get<ProjectRepository[]>(`/api/projects/${encodeURIComponent(projectKey)}/repositories`)),
    [byServer, projectKey],
    (event) => event.kind === 'project.repositories',
  );
  const [repository, setRepository] = useState(inCode ? repo : '');
  const [shared, setShared] = useState(false);
  // A runner's id when the run is sent to that one; null leaves it to the queue. Inside the
  // desktop app the computer it runs on comes first, when it takes this work.
  const [onRunner, setOnRunner] = useState<string | null>(hereRunner);
  const [busy, run] = useBusy();
  const fits = (runners.data ?? []).filter((runner) => worksOn(runner, preset.kind, projectKey));
  const able = fits.filter((runner) => runner.online);
  const usable = able.filter((runner) => !runner.pinnedOnly && (shared || runner.shared || runner.userId === user.id));
  // Who can be named: one's own (connected or not: the run waits), and services that are there.
  const nameable = fits.filter((runner) => runner.userId === user.id || (!runner.interactive && runner.online));
  const chosen = nameable.find((runner) => runner.id === onRunner) ?? null;
  const keys = useRemote(() => (inCode ? api.get<PersonalKeyState[]>('/api/me/keys') : Promise.resolve([] as PersonalKeyState[])), [inCode]);
  // The engine and provider (TEAM-39): what the runners offer and the person's keys allow, filled
  // in from the person's default, else the project's, else Claude Code with Anthropic.
  const defaults = useRemote(
    () => (inCode ? api.get<AgentRunDefaults>(`${BASE}/run-defaults?project=${encodeURIComponent(projectKey)}`) : Promise.resolve(null)),
    [inCode, projectKey],
  );
  const pairs = pickablePairs(defaults.data ?? undefined);
  const options = pairOptions({ pairs, runners: runners.data ?? null, kind: preset.kind, projectKey, userId: user.id, chosen, shared, keys: keys.data });
  const seeded = seedChoice(defaults.data ?? undefined, options);
  // The person's own pick; until then, what the defaults fill in.
  const [picked, setPicked] = useState<AgentRunChoice | null>(null);
  const choice = picked ?? seeded.choice;
  const pickedOption = options.find((option) => samePair(option, choice));
  const homeless = inCode && needsRepository(repository, connected.data?.length, chosen ? [chosen] : usable);
  const blocked = inCode && pickedOption !== undefined && !pickedOption.available;
  const choiceProvider = settings.data?.providers.find((provider) => provider.id === choice.provider);
  const choiceModels = useProviderModels(inCode ? choice.provider : undefined, choiceProvider?.apiUrl, choiceProvider?.models ?? []);
  const needsInstructions = preset.kind === 'custom' && !instructions.trim();

  function start(): void {
    void run(async () => {
      await api.post(`${BASE}/issues/${issueKey}/runs`, {
        kind: preset.kind,
        instructions,
        model: inCode ? null : model,
        verification: requestFor(verification),
        repo: byServer ? null : repository,
        shared: inCode && shared && !chosen,
        onRunner: inCode ? (chosen?.id ?? null) : null,
        ...(inCode ? choiceBody(choice) : {}),
      });
      onStarted();
      onClose();
    }, t('Handed to the agent'));
  }

  return (
    <Dialog
      title={`${preset.title} · ${issueKey}`}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t('Cancel')}</Button>
          <Button variant="primary" icon="play" disabled={busy || incomplete(verification) || needsInstructions || blocked || (homeless && !!chosen)} onClick={start}>
            {t('Start')}
          </Button>
        </>
      }
    >
      <div className="form">
        <p className="muted">{preset.hint}</p>
        <Field label={preset.kind === 'custom' ? t('What should the agent do?') : t('Extra instructions (optional)')}>
          <textarea className="input" rows={4} value={instructions} autoFocus onChange={(event) => setInstructions(event.target.value)} />
        </Field>
        {preset.kind === 'refine' && <VerificationFields projectKey={projectKey} issueKey={issueKey} query={instructions} value={verification} onChange={verify} />}
        {inCode ? (
          <>
            <Field label={t('Repository')} hint={t('The repository to work in. Empty: the runner chooses.')}>
              <ProjectRepositoryPicker projectKey={projectKey} value={repository} onChange={setRepository} emptyLabel={t('The runner chooses')} />
            </Field>
            {homeless && (
              <p className="agents-hold">
                <Icon name="alert" size={14} />
                {chosen
                  ? t('Choose the repository: {name} works only in the one a run names.', { name: chosen.name })
                  : t('Choose the repository, or the run waits for a computer: the runners online now work only in the one a run names.')}
              </p>
            )}
            <div className="agents-runner-pick">
              <strong>{t('Where it is carried out')}</strong>
              {!runners.data && !runners.error && <SkeletonRows rows={2} />}
              {runners.error && !runners.data && <ErrorNote message={runners.error} />}
              <label className="agents-where">
                <input type="radio" name="agents-where" checked={!chosen} onChange={() => setOnRunner(null)} />
                <span>
                  <strong>{t('Any runner that fits')}</strong>
                  <span className="muted">{t('The first connected runner that works on this project takes it.')}</span>
                </span>
              </label>
              {nameable.map((runner) => (
                <label key={runner.id} className="agents-where">
                  <input type="radio" name="agents-where" checked={chosen?.id === runner.id} onChange={() => setOnRunner(runner.id)} />
                  <RunnerLine runner={runner} owner={userById(runner.userId)?.name} />
                </label>
              ))}
            </div>
            {!chosen && (
              <>
                <label className="check">
                  <input type="checkbox" checked={shared} onChange={(event) => setShared(event.target.checked)} />
                  <span>{t('Let anyone’s runner take it, not only mine')}</span>
                </label>
                {runners.data && usable.length === 0 && (
                  <p className="agents-hold">
                    <Icon name="alert" size={14} />
                    {able.some((runner) => !runner.pinnedOnly) ? t('Only other people’s runners are online. Tick the box above to let one of them take it.') : t('None right now. The run waits in the queue until one connects.')}{' '}
                    <Link href="/runners">{t('How to connect a runner')}</Link>
                  </p>
                )}
              </>
            )}
            <div className="agents-engine-pick">
              <strong>{t('Engine and model')}</strong>
              {seeded.skipped
                .filter(() => picked === null)
                .map((skipped) => (
                  <p key={skipped.source} className="muted">
                    {t(skippedPhrase(skipped), { pair: choiceLine(skipped.choice) })}
                  </p>
                ))}
              {!picked && defaults.data && seeded.skipped.length === 0 && defaults.data.source !== 'organization' && (
                <p className="muted">{defaults.data.source === 'personal' ? t('Filled in from your default.') : t('Filled in from this project’s default.')}</p>
              )}
              {defaults.error && <ErrorNote message={defaults.error} />}
              <EngineFields
                name="agents-start"
                pairs={pairs}
                options={options}
                value={choice}
                onChange={setPicked}
                defaultModel={pairDefaultModel(defaults.data ?? undefined, choice)}
                models={choiceModels.models}
                modelsError={choiceModels.error}
                onRefresh={choiceModels.refresh}
                refreshing={choiceModels.refreshing}
                refreshNote={choiceModels.note}
                disabled={busy}
              />
              {blocked && (
                <p className="agents-hold">
                  <Icon name="alert" size={14} />
                  {pickedOption?.reason && <PairReasonNote reason={pickedOption.reason} />}
                </p>
              )}
            </div>
            {chosen && !chosen.online && (
              <p className="agents-hold">
                <Icon name="alert" size={14} />
                {t('{name} is not connected right now. The run waits for it.', { name: chosen.name })}
              </p>
            )}
          </>
        ) : (
          <>
            {!byServer && (
              <Field label={t('Repository')} hint={t('The server cannot take this run now. A runner can, in the repository chosen here.')}>
                <ProjectRepositoryPicker projectKey={projectKey} value={repository} onChange={setRepository} emptyLabel={t('None')} />
              </Field>
            )}
            {asks && (
              <Field label={t('Model')} hint={asks.provider.id === settings.data?.provider ? undefined : t('{provider}, as set for this activity in Settings → AI agents.', { provider: asks.provider.name })}>
                <ModelPicker
                  provider={asks.provider.id}
                  models={offered.models}
                  value={model}
                  orgDefault={asks.model}
                  defaultLabel={asks.own ? t('This activity’s default') : undefined}
                  onChange={setModel}
                  onRefresh={offered.refresh}
                  refreshing={offered.refreshing}
                  refreshNote={offered.note}
                  label={t('Model')}
                />
                {offered.error && <ErrorNote message={offered.error} />}
              </Field>
            )}
            {settings.data && asks && !asks.ready && (
              <p className="agents-hold">
                <Icon name="alert" size={14} />
                <SettingsMessage
                  beside
                  text={
                    !asks.provider.keyConfigured
                      ? t('The server has no model key yet, so the run will wait in the queue. An administrator sets one in Settings → AI agents.')
                      : t('This month’s spending cap is used up, so the run will wait in the queue until next month, or until an administrator raises the cap in Settings → AI agents.')
                  }
                />
              </p>
            )}
          </>
        )}
      </div>
    </Dialog>
  );
}

export function RunnerLine({ runner, owner }: { runner: AgentRunner; owner: string | undefined }) {
  return (
    <div className="agents-runner">
      <span className={runner.online ? 'agents-dot agents-dot-on' : 'agents-dot'} title={runner.online ? t('online') : t('offline')} />
      <strong>{runner.name}</strong>
      <span className="agents-runner-kind">{runner.shared ? t('shared service') : runner.id === hereRunner() ? t('this computer') : runner.interactive ? t('computer') : t('service')}</span>
      <span className="muted">
        {owner && `${owner} · `}
        {runner.kinds.map((kind) => t(kind)).join(', ')} · {runner.projects === null ? t('any project') : runner.projects.join(', ')}
        {runner.engines.length > 0 && ` · ${enginesText(runner.engines)}`}
        {runner.pinnedOnly && ` · ${t('only what is sent to it')}`}
        {!runner.online && ` · ${t('last seen {when}', { when: timeAgo(runner.lastSeenAt) })}`}
      </span>
    </div>
  );
}

/** Runs, kept current as agents work. */
export function useRuns(path: string, deps: unknown[], accepts: (issueId: number | null, projectId: number | null) => boolean): Remote<AgentRun[]> {
  return useRemote(() => api.get<AgentRun[]>(`${BASE}${path}`), deps, (event) => event.kind === 'agent.run' && accepts(event.issueId, event.projectId));
}
