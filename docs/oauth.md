# Connecting ChatGPT or Claude.ai: OAuth for the MCP endpoint

ChatGPT's **Add custom MCP server** (chatgpt.com/plugins) and Claude.ai's custom connectors take
no API token: they offer OAuth or no authentication. So team-hub is an OAuth 2.1 authorization
server for its own MCP endpoint, following the MCP authorization spec (2025-11-25). An API token
(`Authorization: Bearer th_…`) still works there as before, for Claude Code, Codex and scripts.

## Connecting

1. In ChatGPT: Plugins → Add → **Add custom MCP server**. Server URL:
   `https://<your team-hub>/api/m/agents/mcp`, Authentication: **OAuth**. Settings → API tokens →
   **Connected apps** shows the address to copy.
2. ChatGPT finds everything else itself and opens team-hub in the browser. Sign in if asked; the
   page shows the app's name, where the answer goes (`chatgpt.com`) and the organization. **Connect**.
3. The app acts as you in that organization: every tool of the MCP server, with your permissions.
   Settings → API tokens → Connected apps lists it; the bin disconnects it at once.

## What happens

1. **Discovery.** An unauthenticated call of the MCP endpoint is answered `401` with
   `WWW-Authenticate: Bearer resource_metadata="<base>/.well-known/oauth-protected-resource/api/m/agents/mcp"`
   (RFC 9728). That document names the resource (the MCP URL) and the authorization server (the
   base URL), whose metadata is at `/.well-known/oauth-authorization-server` (RFC 8414).
2. **Registration.** `POST /oauth/register` (RFC 7591), open to anybody. Redirect URIs must be
   https (http only for localhost) without a fragment. `token_endpoint_auth_method` `none` gives a
   public app; `client_secret_basic` (the default) or `client_secret_post` give a secret, of which
   only the SHA-256 is kept.
3. **Authorization.** `GET /oauth/authorize` with `response_type=code`, PKCE `S256` (required),
   optional `scope` (`mcp offline_access`; others are ignored) and `resource` (must be the MCP URL). An unknown app or a
   redirect URI it did not register is shown as an error page, never redirected to; other mistakes
   go back to the app as `error=…`. The request is stored for 10 minutes and the browser goes to
   `/connect/app?request=…`.
4. **Consent.** The page needs a browser session; an API token or an OAuth token is refused
   (`403`). Approve and decline are POSTs with the session's CSRF token. Approving binds the request
   to the person and the organization the session acts in (not while that organization is to be
   deleted), makes a code valid for 2 minutes, and answers the redirect with `code`, `state` and
   `iss` (RFC 9207).
5. **Tokens.** `POST /oauth/token`, form-encoded:
   - `authorization_code`: the code is deleted by the first exchange whatever its outcome; it must be
     the same app's, the redirect URI (if sent) the one it went to, the verifier the challenge's.
     Answers an access token (`tha_…`, 1 hour) and a refresh token (`thr_…`, 60 days).
   - `refresh_token`: replaces both tokens; the old ones stop working.
6. **Calls.** The MCP endpoint takes the access token only at the address it was given for, only
   while the person is an active member of the organization. The rest of the API refuses it.
7. **Revocation.** `POST /oauth/revoke` (RFC 7009) by the app, or Settings → Connected apps by the
   person. Leaving an organization, or a new password set through a link, removes the grants as it
   removes API tokens. Connecting and disconnecting appear in the organization's audit log as
   `api_token.created` / `api_token.revoked` with the target `oauth_app`.

## Limits

- 20 registrations an hour from one address (100 from callers whose address is not known). Past
  1000 apps registered and never connected, the oldest of them is forgotten to make room; apps
  nobody connected are forgotten after 30 days anyway.
- At most 500 authorization requests waiting at once, 20 of one app.
- A scope other than `mcp` and `offline_access` (Claude.ai sends `claudeai`) is left out, not refused.
- Not supported: Client ID Metadata Documents, OAuth on the REST API, other grant types.
