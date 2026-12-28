// Where a pull request's links lead: its own page in Teamhub, and the pull request on its host; and
// what it is called there.
// Kept free of JSX and aliased imports so that `npm test` can read it.

type Host = 'github' | 'gitlab';

/** A pull request by its repository and number, the way its host writes it: `acme/web#7`, `acme/tools/web!7`. */
export function pullName(pr: { host: Host; repo: string; number: number }): string {
  return `${pr.repo}${pr.host === 'gitlab' ? '!' : '#'}${pr.number}`;
}

/**
 * A translated text about pull requests in the words of the hosts it is about. GitLab's are merge
 * requests, and Polish takes both names over with the same endings; a text about both hosts names
 * both, joined with `or`.
 */
export function inHostWords(text: string, hosts: Host[], or: string): string {
  if (!hosts.includes('gitlab')) {
    return text;
  }

  // Up to where the Polish endings differ: "request", "requeście".
  return text.replace(/(p)ull reque/gi, (_, first: string) => {
    const merge = first === 'P' ? 'Merge' : 'merge';

    return hosts.includes('github') ? `${first}ull ${or} merge reque` : `${merge} reque`;
  });
}

/** Where a pull request's own page is: under the project of its repository. */
export function pullPath(pr: { projectKey: string; id: number }): string {
  return `/p/${pr.projectKey}/code/pulls/${pr.id}`;
}

/** The projects the viewer can open, as the session lists them. */
type Openable = { key: string; disabledModules: string[] };

/**
 * The pull request's page in Teamhub when the viewer can open it, null otherwise. A pull request
 * can name an issue of another project than its repository's: when the viewer cannot see that
 * project, or the module is off there, the page does not exist for them. A merge request has no
 * page here; it opens on GitLab.
 */
export function pullPage(pr: { host: Host; projectKey: string; id: number }, projects: Openable[]): string | null {
  const project = projects.find((candidate) => candidate.key === pr.projectKey);

  return pr.host !== 'gitlab' && project && !project.disabledModules.includes('github') ? pullPath(pr) : null;
}

/** What a pull request's chip on cards and rows links to. */
export type ChipLinks = {
  /** The number opens the pull request's page in Teamhub; on its host when there is none for the viewer. */
  page: string | null;
  /** The host's icon beside it opens the pull request there. */
  external: string;
  /** How the icon names the pull request, since it does not show the number: `acme/web#7`. */
  name: string;
};

export function chipLinks(pr: { id: number; host: Host; projectKey: string; repo: string; number: number; url: string }, projects: Openable[]): ChipLinks {
  return { page: pullPage(pr, projects), external: pr.url, name: pullName(pr) };
}
