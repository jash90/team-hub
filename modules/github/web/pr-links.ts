// Where a pull request's links lead: its own page in Teamhub, and the pull request on GitHub.
// Kept free of JSX and aliased imports so that `npm test` can read it.

/** Where a pull request's own page is: under the project of its repository. */
export function pullPath(pr: { projectKey: string; id: number }): string {
  return `/p/${pr.projectKey}/code/pulls/${pr.id}`;
}

/** The projects the viewer can open, as the session lists them. */
type Openable = { key: string; disabledModules: string[] };

/**
 * The pull request's page in Teamhub when the viewer can open it, null otherwise. A pull request
 * can name an issue of another project than its repository's: when the viewer cannot see that
 * project, or the module is off there, the page does not exist for them.
 */
export function pullPage(pr: { projectKey: string; id: number }, projects: Openable[]): string | null {
  const project = projects.find((candidate) => candidate.key === pr.projectKey);

  return project && !project.disabledModules.includes('github') ? pullPath(pr) : null;
}

/** What a pull request's chip on cards and rows links to. */
export type ChipLinks = {
  /** The number opens the pull request's page in Teamhub; on GitHub when the viewer cannot open it. */
  page: string | null;
  /** The GitHub icon beside it opens the pull request on GitHub. */
  github: string;
  /** How the icon names the pull request, since it does not show the number: `acme/web#7`. */
  name: string;
};

export function chipLinks(pr: { id: number; projectKey: string; repo: string; number: number; url: string }, projects: Openable[]): ChipLinks {
  return { page: pullPage(pr, projects), github: pr.url, name: `${pr.repo}#${pr.number}` };
}
