// How a person gets a runner they can use (TEAM-172, `docs/runners.md` → "Who can run what"): which
// guide of the Runners page is theirs, what its container is started with, and which shared runner
// works on agent runs. The page itself is `views/runner-guide.tsx`.
import type { Runner } from './bindings/Runner.ts';
import type { User } from './bindings/User.ts';

export type GuideKind = 'operator' | 'owner' | 'member';

/** The newest release of the desktop app, with its installers. */
export const DESKTOP_APP = 'https://github.com/jash90/team-hub/releases/latest';

/** Every setting of the container, and what it is kept from. */
export const RUNNER_README = 'https://github.com/jash90/team-hub/blob/main/apps/runner/README.md';

/** No image is published, so Docker builds it from the public repository, which it fetches itself. */
export const BUILD_COMMAND = 'docker build -f apps/runner/Dockerfile -t team-hub-runner https://github.com/jash90/team-hub.git';

/** The volume keeps the clones and the runner's id; the settings come from a file, so no key is in the shell's history. */
export const RUN_COMMAND = 'docker run -d --name team-hub-runner --restart unless-stopped --env-file runner.env -v team-hub-runner:/data team-hub-runner';

/** The instance's administrator may run the shared runner; an owner's container reaches every project of their organization, a member's only theirs. */
export function guideFor(user: Pick<User, 'role' | 'orgRole'>): GuideKind {
  if (user.role === 'admin') {
    return 'operator';
  }

  return user.orgRole === 'owner' ? 'owner' : 'member';
}

/**
 * The file `docker run --env-file` reads, for a server at `origin`. Docker takes a value as it is
 * written, so there are no quotes and no comments. Only the administrator's runner is shared: with
 * anybody else's token the server refuses to hand a shared runner agent runs.
 */
export function containerSettings(kind: GuideKind, origin: string): string {
  const agentRuns = kind === 'operator' ? ['RUNNER_SHARED=1'] : ['RUNNER_SHARED=0', 'ANTHROPIC_API_KEY=sk-ant-…'];

  return [`TEAM_HUB_URL=${origin}`, 'TEAM_HUB_TOKEN=th_…', ...agentRuns].join('\n');
}

/**
 * Whether this is a shared runner that takes agent runs, each with its requester's own model key. One
 * an owner of the organization runs takes test jobs alone; the agent runs it took before it was shared
 * may still be listed, but it is no longer heard from about them.
 */
export function sharesAgentRuns(runner: Runner): boolean {
  return runner.shared && runner.work.some((work) => work.module === 'agents' && work.online === runner.online);
}
