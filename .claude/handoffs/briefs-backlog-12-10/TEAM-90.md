# TEAM-90: integration addresses must not point at the server's internal network (one PR)

Read TEAM-90 (get_issue). Risk 13 of the TEAM-52 plan. Owners can set the Jira/Confluence base URL, the AI provider
address and the GitHub API address to localhost / 127.0.0.1 / private / link-local hosts (incl. cloud metadata
169.254.169.254), and the server then sends requests with credentials there. Code: modules/jira/src/client.rs ~319
(`clean_base_url`), modules/confluence/src/client.rs ~177, modules/agents/src/settings.rs ~30-38 (and z.ai from TEAM-10),
modules/github/src/client.rs ~215. Also check: Atlassian OAuth site URLs, webhooks/any other outbound URL a person or
org can set (grep reqwest clients built from settings).

## USER DECISION (settled)
- Default: refuse loopback, private (RFC 1918, 100.64/10, ULA fc00::/7), link-local (169.254/16, fe80::/10),
  unspecified, multicast, and IPv4-mapped forms of these — when the setting is saved (clear Polish error) AND before
  every request, checking the RESOLVED IPs (DNS rebinding): use a custom resolver / connect-time check in the shared
  HTTP client so redirects are covered too (or disable redirects to other hosts).
- The instance operator can allow specific hosts or CIDR ranges with a server environment variable (e.g.
  TEAM_HUB_ALLOWED_PRIVATE_HOSTS="jira.corp.local,10.20.0.0/16"); never from an organization's UI. Document it in the
  deployment docs.
- Tests keep using local fake servers: allow loopback only in test builds / via the env var in test setup — make sure
  production code paths cannot enable it from org input.
- One shared helper (e.g. in hub-app) used by every module; no copy per module.

## Tests (first)
- Saving each setting with http://localhost, 127.0.0.1, [::1], 10.x, 169.254.169.254, a hostname resolving to a
  private IP → refused; a public host → accepted; with the env var allowing a host/range → accepted.
- A request whose host resolves to a private IP at request time (rebinding) is refused; a redirect to a private
  address is refused.
