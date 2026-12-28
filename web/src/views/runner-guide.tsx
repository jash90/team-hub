import type { ReactNode } from 'react';

import { Button, copyText } from '../components/ui.tsx';
import { t } from '../i18n/index.ts';
import { Link } from '../router.tsx';
import { DESKTOP_APP, RUNNER_README, RUN_COMMAND, containerSettings, type GuideKind } from '../runner-guide.ts';

type Props = {
  kind: GuideKind;
  /** This server's address, as the runner is given it. */
  origin: string;
  open: boolean;
  /** Whether a shared runner takes the organization's agent runs already. */
  shared: boolean;
};

/** How to connect a runner, for what the reader may run: the desktop app, then a container. */
export function RunnerGuide({ kind, origin, open, shared }: Props) {
  return (
    <details className="panel runner-guide" open={open}>
      <summary>{t('Connect a runner')}</summary>
      {kind !== 'operator' && !shared && (
        <p>{t('TeamHub does not run runners for organizations: this work happens on people’s own computers or in their own container.')}</p>
      )}
      <p className="muted">
        {t('Issues and boards need no runner, and neither does an assistant you connect over MCP. Refining a description, breaking an issue down, summarising and triage need none either: the server asks the model itself, with the organization’s key.')}{' '}
        <Link href="/settings/agents">{t('Settings → AI agents')}</Link>
      </p>

      <h2>{t('1. The desktop app, on your computer')}</h2>
      <p>
        {t('It works on your own sign-in to Claude or Codex, and needs Node.js 22.18 or newer with npm.')}{' '}
        <a href={DESKTOP_APP} target="_blank" rel="noreferrer">
          {t('Download the newest version')}
        </a>
      </p>
      <p>{t('In the app, enter this server’s address and sign in to your account:')}</p>
      <Copyable text={origin} />
      <p>
        {t('Then map or clone each project’s repository under Repositories. In those projects the app takes your agent runs, and other people’s that let anyone’s runner take them. It takes the test jobs you send to it by name; its settings let it take the queue’s too.')}
      </p>

      <h2>{CONTAINER_TITLE[kind]()}</h2>
      <Container kind={kind} />
      <ol>
        <li>
          {t('Save this as runner.env, replacing each value that ends in dots with your own, and keep it readable to you alone (chmod 600 runner.env):')}
          <Copyable text={containerSettings(kind, origin)} />
        </li>
        <li>
          {t('Start it in the folder with that file. Docker fetches the image, and the runner then fetches Claude Code, which takes a few minutes:')}
          <Copyable text={RUN_COMMAND} />
        </li>
      </ol>
      <p>
        {t('It shows up here as “Cloud runner” within a minute. If it does not, “docker logs team-hub-runner” says why. Pick the repository when you start a run: a container cannot choose one. Agents in a container started this way have no shell: they edit files and commit, but cannot run the project’s tests.')}{' '}
        <a href={RUNNER_README} target="_blank" rel="noreferrer">
          {t('All settings, and how the container is kept safe')}
        </a>
      </p>
    </details>
  );
}

const CONTAINER_TITLE: Record<GuideKind, () => string> = {
  operator: () => t('2. A shared runner for the organization, in a container'),
  owner: () => t('2. Your organization’s own container'),
  member: () => t('2. A container of your own'),
};

/** What the container takes, on whose key, and what has to be in place first. */
function Container({ kind }: { kind: GuideKind }) {
  if (kind === 'operator') {
    return (
      <ul>
        <li>{t('It takes everybody’s agent runs and test jobs, in every project of this organization, and works in nobody’s name.')}</li>
        <li>
          {t('An agent run uses the model key of the person who started it. Without that key it waits.')} <Link href="/settings/keys">{t('Settings → My keys')}</Link>
        </li>
        <li>
          {t('It signs in with a credential of its own. An owner of the organization makes it under “Runner credentials” on this page, and you, as the administrator of this instance, let it take agent runs; until then it takes test jobs alone.')}
        </li>
        <li>{t('TEAM_HUB_URL has to be an address the container can reach: next to the server that is its private address, never localhost.')}</li>
        <li>
          {t('The GitHub App has to be installed on the repositories, and each repository connected to its project.')} <GitHubLink />
        </li>
      </ul>
    );
  }

  return (
    <ul>
      {kind === 'owner' ? (
        <li>{t('It takes the test jobs of every project in the organization, except those sent to another runner or started on somebody’s own Claude or Codex sign-in.')}</li>
      ) : (
        <li>
          {t('It takes the test jobs of every project you can edit, other people’s included, except those sent to another runner or started on somebody’s own Claude or Codex sign-in. RUNNER_TEST_JOBS=0 in the file leaves test jobs out.')}
        </li>
      )}
      <li>{t('It takes your agent runs, and other people’s when they send one to it by name or let anyone’s runner take it.')}</li>
      <li>
        {t('Agent runs there are Claude Code with Anthropic, on the key in the container, whoever started them. TeamHub neither sees that key nor counts its cost toward the monthly cap: set a limit in the Claude Console.')}
      </li>
      <li>
        {t('Make an API token for this runner alone. It works as you, in this organization.')} <Link href="/settings/tokens">{t('Settings → API tokens')}</Link>
      </li>
      {kind === 'owner' && (
        <li>
          {t('For test jobs alone, a shared runner is better, as it works in nobody’s name: make a credential under “Runner credentials” on this page, give it as TEAM_HUB_TOKEN, and leave RUNNER_SHARED and ANTHROPIC_API_KEY out of the file.')}
        </li>
      )}
      <li>
        {t('Your own runs and test jobs use your GitHub account, so link it first.')} <Link href="/settings/profile">{t('Settings → Profile')}</Link>
      </li>
      {kind === 'owner' ? (
        <li>
          {t('Other people’s use the GitHub App: it has to be installed on your repositories, and each repository connected to its project.')} <GitHubLink />
        </li>
      ) : (
        <li>{t('Other people’s use the GitHub App, which an owner of the organization connects. For a container that serves every project, ask an owner too: theirs reaches all of them.')}</li>
      )}
    </ul>
  );
}

function GitHubLink() {
  return <Link href="/settings/github">{t('Settings → GitHub')}</Link>;
}

function Copyable({ text }: { text: string }): ReactNode {
  return (
    <div className="inline-form">
      <code className="code-block">{text}</code>
      <Button icon="copy" onClick={() => void copyText(text)}>
        {t('Copy')}
      </Button>
    </div>
  );
}
