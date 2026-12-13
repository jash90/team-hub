## PR A (wave 1): TEAM-89: Test accounts have their own login and password, separate from project secrets
Base origin/main 40beb0d. Read 00-shared.md first. Slug `team89-accounts`, branch `feature/TEAM-89-accounts`.
Runs in parallel with PR B (test files), which touches the same files (`settings.tsx`, `types.rs`, `library_test.rs`,
`claim_job`, `pl.ts`, `server.pl.ts`, `docs/e2e-jobs.md`): keep your changes local to accounts, do not refactor shared code.
A merges first; B rebases on it. One small SQL migration (see "former account secrets"). No runner change.

## Shape
- `E2eAccount { name, login, hasPassword: bool }` (read). Input `E2eAccountInput { name, login, password: Option<String>,
  previousName: Option<String> }` (`password` None/empty = keep the stored one; `previousName` for a rename). TS bindings.
- Login: trimmed, 1..=256 chars, no control characters, required. Name rules unchanged (`checked_account_name`, the
  `E2E_USER_<NAME>_*` clash rule `account_variable`), max 20 accounts.
- Password: sealed in core `secret` as `e2e-account:<project_id>:<account name>` via `hub_app::secrets::set_secret`. This
  prefix is outside `secret_prefix`, so it never shows in the project secrets list or `secret_values`. ≥ 6 characters
  (`MIN_PASSWORD_CHARS`). A new account without a password is refused ("Podaj hasło konta {name}" style message with a Polish
  entry). Rename moves the sealed value; removing an account clears it; `forget_secrets` (project deletion) also clears
  `e2e-account:<pid>:`. Org deletion: check whether e2e `org_deleting` or core purge already removes the project's secrets;
  make sure account passwords go too (test it).
- Audit: the plain settings diff shows accounts as `{name, login}` only; password changes are audited like secrets
  (SecretSet/SecretRotated/SecretRemoved) with the name `account <name>` (never the value, never sealed bytes).
- Stored JSON in `e2e_settings.accounts`: `[{name, login}]`. Never put a password or sealed bytes into it or into
  `e2e_job.scaffold_accounts` (export guard test `org_export.rs:303-316`).

## Migration of existing accounts (no SQL; settled: never delete old secrets)
- Reading is tolerant: `settings::load` deserialises each entry as either the new `{name, login}` or the legacy
  `{name, usernameSecret, passwordSecret}` (serde untagged or an explicit legacy struct). It NEVER writes. Replace the
  `unwrap_or_default()` for accounts so a parse problem is not silently an empty list (log + keep what parses, test it).
- `migrate_accounts(conn, key, project_id)` (idempotent): for each legacy entry, login = unsealed value of
  `usernameSecret`, account password = unsealed value of `passwordSecret` (copied into `e2e-account:<pid>:<name>`), entry
  rewritten as `{name, login}`. The old project secrets are NOT deleted. If a legacy secret is missing, keep the account
  with an empty login / no password and let the UI ask for it (the account is then unusable for sign-in, with a clear
  refusal); never fail startup. Audit one SettingsChanged entry per project as actor system ("accounts migrated").
- Run it: in e2e `Module::start` for every project with legacy entries (pattern `ingest::refresh_explored_tests`,
  `lib.rs:385`), and on settings save and at claim time (in the claim transaction) when a legacy entry is seen, so a module
  enabled later or a project missed at start still works.
- `handed_scaffold` (`scenarios.rs:815-826`) and any other reader of `scaffold_accounts` accept both shapes (old job rows).
- Secrets list: `E2eSettings` gets `formerAccountSecrets: Vec<String>` = project secret names still present that some
  account used before migration. The migration records those names in a new table
  `e2e_former_account_secret(project_id FK project CASCADE, name, PK(project_id,name))` (added to `org_tables`, org-deletion
  batches and the export fill). The "Sekrety" list shows "nie używany przez konta" next to them; removing the secret removes
  the row. This table is this PR's only SQL migration (append at the end of MIGRATIONS); B also appends one, so whoever
  merges second renumbers by rebasing (append order only).

## Hand-over to the runner (no runner change)
- At claim, for every account with a login and a password, add to `RunnerSettings.secrets`:
  `E2E_USER_<NAME>_USERNAME = login`, `E2E_USER_<NAME>_PASSWORD = password` (`<NAME>` exactly as `account_variable` derives
  it). The runner already exports `settings.secrets` as env and masks their values in logs (the login is masked in the
  runner's own log too — acceptable; note it in the PR body).
- `scaffold.rs` config: accounts read `process.env.E2E_USER_<NAME>_USERNAME/_PASSWORD` instead of the secret names; declare
  an account only when both env values exist and the password has ≥ 6 chars (as today). Update README text and the
  byte-exact expected outputs. The `e2e.config.ts` committed by TEAM-30 scenario PRs stays env-only (no login literal).
- Project secrets named `E2E_USER_*` are refused on save (reserved), with a Polish message.
- e2e `secrets` registration for scenario runs is unchanged (only `{{NAME}}` names referenced by steps).

## Rules that change (TEAM-84)
- Remove the "username secret" rules: `checked_secrets` refusal for a username secret (`library_test.rs:183-185`),
  `SecretFact.username_of`, the `usernames` exclusion in `library.rs` `Secrets` (:277,:292), notice kind `UsernameSecret`
  (types + TS binding + web copy :622 + server.pl.ts). Sign-in refusals now say "account <name> has no login / no password"
  instead of naming secrets (`library_test.rs:257-263`).
- Keep the protection that a typed account password in saved step text becomes a login suggestion: feed account passwords
  (unsealed, server-side only) into `Secrets` when normalising a step, and keep `password_accounts`/`looks_like_sign_in`.
  An account LOGIN is plain text and must NOT be turned into `{{NAME}}`.

## Web
- `settings.tsx` `Accounts`: rows with name, login (text input), password (password input; placeholder "ustawione" when
  `hasPassword`, empty means keep), remove button; no secret pickers, button no longer waits for secrets. Help text: login is
  visible to people and the model, the password is never shown back.
- `Secrets`: badge "nie używany przez konta" for `formerAccountSecrets`.
- `explore-dialog.tsx`: replace the free-text session input + datalist with a `<select>`: "bez logowania" (no session) +
  one option per account (sends `session = account.name`). Hint under it for projects with a repo suite: "Sesja musi być
  zapisana w suicie repozytorium pod nazwą konta." Keep server `checked_session` as is.
- Polish copy in `modules/e2e/web/pl.ts`; remove keys no longer used.

## Docs
`docs/e2e-jobs.md` (:26-30 settings shape, :709 login step, :745-758 secrets on save, :775-806 scaffold/accounts, :832,
:864-930 refusals/claim), `docs/runners.md:154`, doc comments `scaffold.rs:8-11,151-153`.

## Tests (each fails without the change)
- Legacy migration: project with `{name, usernameSecret, passwordSecret}` → after start: login = old value, password moved
  (sign-in works), old secrets still listed and flagged former; idempotent on a second start; missing legacy secret → account
  kept, unusable, clear refusal; tolerant load never writes.
- Settings API: create/rename/remove account (sealed value moves/clears), password < 6 refused, new account without password
  refused, empty password keeps, `E2E_USER_*` secret name refused, audit has no password value, export has no password.
- Claim: `E2E_USER_<NAME>_USERNAME/_PASSWORD` present in handed secrets; scaffold config reads them; old
  `scaffold_accounts` rows still parse.
- Library: saving a step containing an account password suggests the login step; a login in step text stays plain.
- Runner fake-hub test (`apps/desktop/core/tests/jobs.rs:1352-1453`) updated to the new env names (behaviour unchanged).
- Web node tests: accounts form payload; explore dialog sends the chosen account / no session.
