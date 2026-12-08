// Where a pull request's links lead: its own page in Teamhub, and the pull request on GitHub.
// Kept free of JSX and aliased imports so that `npm test` can read it.

/** Where a pull request's own page is: under the project of its repository. */
export function pullPath(pr: { projectKey: string; id: number }): string {
  return `/p/${pr.projectKey}/code/pulls/${pr.id}`;
}

/** What a pull request's chip on cards and rows links to. */
export type ChipLinks = {
  /** The number opens the pull request's page in Teamhub. */
  page: string;
  /** The GitHub icon beside it opens the pull request on GitHub. */
  github: string;
  /** How the icon names the pull request, since it does not show the number: `acme/web#7`. */
  name: string;
};

export function chipLinks(pr: { id: number; projectKey: string; repo: string; number: number; url: string }): ChipLinks {
  return { page: pullPath(pr), github: pr.url, name: `${pr.repo}#${pr.number}` };
}
