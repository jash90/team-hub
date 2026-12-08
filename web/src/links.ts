// Links into the application across organizations (TEAM-62). Keys of issues, projects and spaces
// are unique only within an organization, so a link that leaves the page it was made on (a copied
// link, one the desktop app opens) names the organization; `useLinkedOrg` in `app.tsx` reads it.

/** `path` naming the organization `orgId` (`?org=N`, as `orgs::issue_path` on the server); unchanged without one. */
export function withOrg(path: string, orgId: number | null): string {
  return orgId === null ? path : `${path}${path.includes('?') ? '&' : '?'}org=${orgId}`;
}

/**
 * `to` as an address of the site at `origin`, for `location.replace`: absolute, so that a path
 * that starts with `//` or `/\` is never read as another site's address. One that leads to another
 * site anyway gives the site's start page.
 */
export function onSite(to: string, origin: string): string {
  const url = new URL(to, origin);

  return url.origin === origin ? url.href : new URL('/', origin).href;
}
