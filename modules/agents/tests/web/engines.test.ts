// A run's engine and provider on the web (TEAM-33): how the run page names them, that Retry keeps
// them, and the Polish of why a run waits and of what the server refuses.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import type { AgentRun } from '../../../../web/src/bindings/AgentRun.ts';
import { serverTranslator } from '../../../../web/src/i18n/server-match.ts';
import { exact, patterns } from '../../../../web/src/i18n/server.pl.ts';
import { asksEngine, engineLine, needsRepository, retryBody, showsEngine } from '../../web/engines.ts';
import { polish } from '../../web/pl.ts';

const server = serverTranslator(exact, patterns);

function run(fields: Partial<AgentRun>): AgentRun {
  return {
    id: 7,
    issueKey: 'WEB-1',
    issueSummary: 'Login fails on Safari',
    projectKey: 'WEB',
    parentKey: null,
    kind: 'implement',
    instructions: 'Fix it',
    state: 'queued',
    requestedBy: 1,
    shared: false,
    runnerId: null,
    runnerName: null,
    model: null,
    engine: 'claude-code',
    provider: null,
    engineUnserved: false,
    repo: 'acme/shop',
    branch: null,
    pullRequestUrl: null,
    summary: null,
    inputTokens: null,
    outputTokens: null,
    costUsd: null,
    cancelRequested: false,
    pendingProposals: 0,
    pendingQuestion: false,
    runnerInteractive: true,
    hasChanges: false,
    onRunner: null,
    onRunnerName: null,
    createdAt: '2026-12-10T10:00:00.000Z',
    startedAt: null,
    finishedAt: null,
    ...fields,
  };
}

test('a run names its engine with the provider it asked for, else the engine’s own', () => {
  assert.equal(engineLine(run({})), 'Claude Code · Anthropic');
  assert.equal(engineLine(run({ engine: 'codex', provider: 'openai' })), 'Codex · OpenAI');
  assert.equal(engineLine(run({ provider: 'zai' })), 'Claude Code · Z.AI');
  assert.equal(engineLine(run({ provider: 'openrouter' })), 'Claude Code · OpenRouter');
});

test('the run page names an engine for a run a runner took or waits for, never for one an MCP client holds (TEAM-104)', () => {
  // A runner took it, or it waits for one: what the runner carries it out with.
  assert.equal(showsEngine(run({ runnerId: 'r-mac', runnerName: 'Mac', state: 'running' })), true);
  assert.equal(showsEngine(run({ runnerId: 'r-mac', engine: 'codex', provider: 'openai', state: 'running' })), true);
  assert.equal(showsEngine(run({ repo: 'acme/shop' })), true, 'a queued run in a repository waits for a runner');
  assert.equal(showsEngine(run({ repo: null, engine: 'codex', provider: 'openai' })), true, 'a queued run asking for an engine waits for a runner');
  // The server's run, and a plain one the server will take, name none.
  assert.equal(showsEngine(run({ runnerId: 'server', runnerName: 'Server', repo: null, provider: 'zai' })), false);
  assert.equal(showsEngine(run({ repo: null })), false);
  // An MCP client may be any agent: the page cannot say which engine ran it, repository or not.
  assert.equal(showsEngine(run({ runnerId: 'mcp-3', runnerName: 'MCP · Ala', state: 'running' })), false);
  assert.equal(showsEngine(run({ runnerId: 'mcp-3', runnerName: 'MCP · Ala', repo: null, state: 'succeeded' })), false);
  // Only the id the MCP hold writes counts, `mcp-` and a person's id: a runner's own id may look alike.
  assert.equal(showsEngine(run({ runnerId: 'mcp-laptop', runnerName: 'Laptop', state: 'running' })), true);
  assert.equal(showsEngine(run({ runnerId: 'desktop-mcp-3', runnerName: 'Mac', state: 'running' })), true);

  // The run page asks this, not a condition of its own.
  const source = readFileSync(new URL('../../web/runs.tsx', import.meta.url), 'utf8');
  assert.ok(source.includes("{showsEngine(run) && (\n            <p className=\"muted\">\n              {t('Engine')}: {engineLine(run)}"), 'the engine line is shown by showsEngine');
});

test('only a run that asked for an engine or a provider is one the server leaves to a runner', () => {
  assert.equal(asksEngine(run({})), false);
  assert.equal(asksEngine(run({ engine: 'codex', provider: 'openai' })), true);
  assert.equal(asksEngine(run({ provider: 'zai' })), true);
  // While the server holds a run, its provider is whom the server asked.
  assert.equal(asksEngine(run({ runnerId: 'server', provider: 'openai' })), false);
});

test('Retry starts the run again with its engine and provider, and a plain run as it always did', () => {
  assert.deepEqual(retryBody(run({ engine: 'codex', provider: 'openai', state: 'failed' })), {
    kind: 'implement',
    instructions: 'Fix it',
    model: null,
    repo: 'acme/shop',
    shared: false,
    parentKey: null,
    engine: 'codex',
    provider: 'openai',
  });
  assert.deepEqual(Object.keys(retryBody(run({ state: 'failed' }))), ['kind', 'instructions', 'model', 'repo', 'shared', 'parentKey']);

  const source = readFileSync(new URL('../../web/runs.tsx', import.meta.url), 'utf8');

  assert.ok(source.includes('retryBody(run)'), 'the Retry button posts retryBody');
});

test('why a run waits for an engine, and the engine line, are in Polish', () => {
  const reason = polish['No runner supports the {engine} engine with {provider} right now; the run waits until one that does connects.'];

  assert.equal(
    reason.replace('{engine}', 'Codex').replace('{provider}', 'OpenAI'),
    'Żaden runner nie obsługuje teraz silnika Codex z dostawcą OpenAI; run czeka, aż połączy się taki, który go obsługuje.',
  );
  assert.equal(polish.Engine, 'Silnik');
});

test('the run page shows the engine read-only and says why a run waits for one', () => {
  const source = readFileSync(new URL('../../web/runs.tsx', import.meta.url), 'utf8');
  const queueNote = source.slice(source.indexOf('function QueueNote'), source.indexOf('function DescriptionDiff'));

  // The reason comes before "the server picks it up", which a run asking for an engine never is.
  assert.ok(queueNote.includes('if (run.engineUnserved)'), 'QueueNote names the reason');
  assert.ok(queueNote.indexOf('if (run.engineUnserved)') < queueNote.indexOf("t('The server picks it up in a moment.')"));
  assert.ok(queueNote.includes('&& !asksEngine(run)'), 'a run asking for an engine is not the server’s');
  assert.ok(queueNote.includes("t('No runner supports the {engine} engine with {provider} right now; the run waits until one that does connects.'"));
  assert.ok(source.includes("{t('Engine')}: {engineLine(run)}"), 'the run body shows its engine and provider');
});

test('a run sent by name to a connected runner that does not announce its engine says so, in Polish', () => {
  const source = readFileSync(new URL('../../web/runs.tsx', import.meta.url), 'utf8');
  const sentTo = source.slice(source.indexOf('function SentToNote'), source.indexOf('export type StartPreset'));
  const reason = '{name} does not announce the {engine} engine with {provider} right now; the run waits until it does. Nobody else takes it.';

  // QueueNote hands a run sent by name to SentToNote before it looks at engineUnserved.
  assert.ok(sentTo.includes('if (target && run.engineUnserved)'), 'SentToNote names the reason');
  assert.ok(sentTo.indexOf('!target?.online') < sentTo.indexOf('run.engineUnserved'), 'a runner that is not connected says that first');
  assert.ok(sentTo.indexOf('run.engineUnserved') < sentTo.indexOf("t('Waiting for {name} to take it.'"));
  assert.ok(sentTo.includes(`t('${reason}'`));
  assert.equal(
    polish[reason].replace('{name}', 'Mac').replace('{engine}', 'Codex').replace('{provider}', 'OpenAI'),
    'Runner „Mac” nie ogłasza teraz silnika Codex z dostawcą OpenAI; run czeka, aż zacznie go ogłaszać. Nikt inny go nie weźmie.',
  );
});

test('what the server refuses about engines comes out in Polish', () => {
  assert.equal(server.translate('The Codex engine does not work with Anthropic'), 'Silnik Codex nie działa z dostawcą Anthropic');
  assert.equal(server.translate('That runner does not announce the Codex engine with OpenAI'), 'Ten runner nie ogłasza silnika Codex z dostawcą OpenAI');
  assert.equal(
    server.translate('This run is for the Codex engine with OpenAI; an MCP client takes only runs for Claude Code with Anthropic'),
    'Ten run jest dla silnika Codex z dostawcą OpenAI; klient MCP bierze tylko runy dla Claude Code z Anthropic',
  );
  assert.equal(
    server.translate("The server carries out a project's run; it takes no engine and no provider"),
    'Run projektu wykonuje serwer; nie przyjmuje silnika ani dostawcy',
  );
});

test('a run without a repository needs one where only services would take it and the project has not exactly one', () => {
  const service = { interactive: false };
  const computer = { interactive: true };

  assert.equal(needsRepository('', 2, [service]), true);
  assert.equal(needsRepository(' ', 0, [service, service]), true);
  // The server fills in the only one; a computer has its own clone; a named one is named.
  assert.equal(needsRepository('', 1, [service]), false);
  assert.equal(needsRepository('', 2, [service, computer]), false);
  assert.equal(needsRepository('acme/shop', 2, [service]), false);
  // Nobody to take it, or the list still loading: nothing to say yet.
  assert.equal(needsRepository('', 2, []), false);
  assert.equal(needsRepository('', undefined, [service]), false);
});

test('what the server says about a run without a repository has its Polish', () => {
  assert.equal(server.translate("Works in acme/shop, the project's only repository"), 'Pracuje w acme/shop, jedynym repozytorium projektu');
  assert.match(server.translate('That runner works only in a repository the run names, and this project does not have exactly one connected: choose the repository'), /wybierz repozytorium$/);
});
