# confluence — Confluence import

Imports Confluence spaces (Cloud and Server/Data Center) into knowledge base spaces as a
mirror, and brings them up to date on request. A space an owner switches to two-way sync also
sends the edits made in the wiki back to Confluence when it is synced (see "Two-way sync").
Crate `hub-mod-confluence`, module id `confluence`, depends on `wiki`, enabled by default.

All routes are under `/api/m/confluence`. JSON is camelCase; the types named below are
generated into `web/src/bindings/` (`ConfluenceSettings.ts`, …). Everything except
`GET /imports` and `GET /pages/{pageId}/conflict` is for owners (403 otherwise): the import works with one token, or the
organization's Atlassian connection, for the whole organization. A space that belongs to another organization cannot be imported into or
synced (409).

## Routes

| Route | Request | Response |
|---|---|---|
| `GET /settings` | | `ConfluenceSettings` `{ baseUrl, email, tokenHint, configured, source, atlassianState, siteUrl, missingScopes }`. The token is never returned; `tokenHint` is its ending or `null`. `source` says how Confluence is reached (see Settings); `atlassianState` and `siteUrl` describe the organization's Atlassian connection when Confluence goes through it; `missingScopes` lists the Confluence scopes a connection made before they were added lacks (an owner connects again to grant them) |
| `PUT /settings` | `ConfluenceSettingsUpdate` `{ baseUrl, email?, token?, clearToken? }` | `ConfluenceSettings`. A blank or absent `token` keeps the stored one; `clearToken: true` removes it. 400 for an address that is not `https://…` (plain `http://` only for `127.0.0.1` and `localhost`), for one whose host leads to the server's own network (loopback, private, link-local) unless the operator allows it with `TEAM_HUB_ALLOWED_PRIVATE_HOSTS`, and when the address moves to another server (scheme, host or port) without a token for it: a stored token is never sent somewhere new |
| `POST /test` | | `ConfluenceTestResult` `{ ok, message }`. Calls `GET {base}/rest/api/space?limit=1`. A refusal by Confluence is `ok: false` with the reason, not an HTTP error. 409 when nothing is configured, when the Atlassian connection stopped working or waits for its site, and when it lacks scopes and no token is stored ("Reconnect to Atlassian to grant what Confluence needs now: …") |
| `GET /spaces` | | `ConfluenceRemoteSpace[]` `{ key, name }`, all spaces the token can see |
| `POST /import` | `ConfluenceImportRequest` `{ spaceKey, rootPageId?, targetSpaceKey?, exclude?, mode? }` | `ConfluenceImportReport`. With `mode` (`copy` or `sync`, `ConfluenceImportMode`) the import creates a new space and its report says what became of the tie (`tie`, see "Copied once or kept in sync"); a target key that is taken is a 409 before anything is fetched ("The space … already exists; choose another key for the new space") |
| `GET /imports` | | `ConfluenceImport[]` `{ wikiSpaceKey, wikiSpaceName, spaceKey, rootPageId, exclude, baseUrl, lastRunAt, lastReport, twoWay }`, for every signed-in user, limited to the spaces they may see |
| `POST /imports/{wikiSpaceKey}/sync` | | `ConfluenceImportReport`; in a two-way space first moves the pages deleted here with the trash asked for to Confluence's trash, creates the pages made here, and sends the edits made here, then runs the stored import again. 404 when the space is not a Confluence import of the organization |
| `POST /imports/{wikiSpaceKey}/release` | | `ConfluenceImport[]`, the imports left. Lets go of the tie between the space and Confluence (see below). 409 while a page holds edits not sent to Confluence, waits to be created in Confluence or to be moved to its trash, or the space is being imported or synced, or a conflict of one of its pages is being resolved, each with the reason; 404 as for a sync |
| `GET /pages/{pageId}/conflict` | | `ConfluenceConflict` `{ pageId, title, wikiSpaceKey, baseVersion, localVersion, localBody, remoteVersion, remoteBody, lines, editors, since, foundBy, sourceUrl, twoWay, editsRefused, canResolve }`, or `null` when the page is not held as a conflict (see "Conflicts"). For everyone who may see the page; 404 for a page they may not see, of another organization, or of a project that switched the wiki off |
| `POST /pages/{pageId}/conflict` | `ConfluenceResolution` `{ keep: "confluence" \| "team-hub", remoteVersion }` | `ConfluenceResolved` `{ pageId, kept, version, editsVersion, sourceVersion }`. Resolves the conflict (see "Conflicts"), for owners: 404 as for the comparison, 403 for anyone else, 423 while the organization waits to be deleted. 409 while the space is being imported or synced ("The space … is being synced with Confluence; resolve the conflict once that is done") or let go of, when the page holds no conflict, when `remoteVersion` is not the version of Confluence's side recorded now (a sync read it again: look again), when that version could not be read, and for `team-hub` in a space not synced both ways or when `editsRefused` says why the edits cannot go on top of that version (the reason is the message) |
| `PUT /imports/{wikiSpaceKey}/two-way` | `ConfluenceTwoWay` `{ twoWay }` | `ConfluenceImport`. Switches two-way sync on or off (off by default). On: the pages open for editing at the next sync. Off: they are locked again at once; edits not sent yet are kept. A switch that changes something is written to the organization's audit log. 404 as for a sync |

`ConfluenceImportReport`: `{ wikiSpaceKey, created, updated, unchanged, skipped, failed: { title, reason }[], gone: { pageId, title }[], pushed, conflicts, refused, createdRemote, trashed, tie? }`.
`skipped` counts excluded pages (with their subtrees), pages detached here, and pages deleted
here from a two-way space (with their subtrees); `gone` lists
mirrored pages Confluence no longer has (they are left alone). `pushed` counts pages whose edits
went to Confluence; `conflicts` and `refused` (`ConfluenceHeldPage` `{ pageId, title, reason }`)
list pages whose edits were not sent, `refused` also pages made here that cannot be created in
Confluence as they are, and `failed` also lists pages whose push, creation or move to the trash
failed. `createdRemote` counts pages made here that were created in Confluence, `trashed` pages
deleted here that were moved to Confluence's trash.

Errors from Confluence come back as 502 `upstream` with a message that can be shown as is,
e.g. "Confluence rejected the token" for a 401.

## Settings

How Confluence is reached (`client::reach`, `source` in the settings):

- `server`: an address and a token without an e-mail, Confluence Server or Data Center. It keeps
  its own address and personal access token whatever the organization's Atlassian connection.
- `atlassian`: the organization is connected to Atlassian Cloud (TEAM-56, see the root README) and
  the connection was granted every Confluence scope the app asks for. Calls go to
  `{TEAM_HUB_ATLASSIAN_API_URL}/ex/confluence/{cloud id}/wiki/rest/api/…` with
  `Authorization: Bearer {access token}`; the token is asked for before each request (renewed
  when less than five minutes are left) and renewed once a call when Confluence answers 401.
  Page links and an import's `baseUrl` are the site's own `https://<site>/wiki`. A connection
  that stopped working, or waits for an owner to choose its site, is a 409 with that reason, and
  the address and token are not used instead; a connection moved to another site while an
  import runs stops it ("…now reaches another site; start again"). Another organization's
  connection is never used.
- `token`: Confluence Cloud with the address, e-mail and API token below, until the organization
  is connected, or while its connection lacks Confluence scopes (`missingScopes`).
- `none`: nothing to reach Confluence with.

Whichever way Confluence is reached, an import, sync or push into an existing two-way space whose
`baseUrl` has another origin (scheme, host and port) than the site reached now (`Client::site`,
never the API's address) is a 409 before anything is fetched or sent ("The space … was imported
from …, so it cannot be synced both ways"): its pages are matched by their Confluence ids, which
another site gives to other pages, and a push would overwrite them. A space synced one way follows
the site reached now, its stored versions forgotten (`import::require_same_site`).

- `baseUrl`: for Cloud include `/wiki` (`https://example.atlassian.net/wiki`); for Server and
  Data Center the address with its context path.
- `email` set → `Authorization: Basic base64(email:token)` (Cloud API token);
  empty → `Authorization: Bearer token` (personal access token).
- Stored per organization (`org_setting` `confluence:base_url`, `confluence:email`; encrypted `org_secret` `confluence.token`).

## What an import does

1. Fetches `GET {base}/rest/api/content?spaceKey=K&type=page&limit=50&start=N&expand=body.storage,version,ancestors`
   page by page (following `_links.next`, or counting `start` up by `size` where the server
   gives no link) on a blocking thread. 429 and 5xx answers are tried three times with a
   pause in between (honouring `Retry-After`); a 401 is final at once.
2. Chooses the pages: with `rootPageId` only that page and what is under it; a page named in
   `exclude` by title (any case) or id is left out **with everything under it**.
3. Converts the storage format of new and changed pages to Markdown, in parallel, keeping the
   storage of their locked elements (see below).
4. Writes into the knowledge base space `targetSpaceKey` (default: the Confluence key) in
   one transaction, parents before children:
   - a new page is created `locked`, with `sourceId`, `sourceVersion`, `sourceUrl`;
   - a page whose Confluence version number changed gets a new revision (author "Confluence");
   - a page with the same version is not touched (only moved if Confluence moved it);
   - a detached page is never touched again; its children still hang under it;
   - a page that cannot be stored (no body sent) is listed in `failed`, the rest goes on.
5. Stores the configuration on the space (`wiki_space.source = 'confluence'`, `source_ref`)
   and the report in `confluence_import`, and emits `confluence.imported`.

The target space is created unbound (visible to every signed-in user) and named after the
Confluence space; bind it to a project with `PATCH /api/m/wiki/spaces/{key}`. An existing
space that is not a Confluence import is never written into (409).

## Conversion (`convert::convert_storage`)

A pure function with its own small, forgiving parser. Headings, paragraphs, line breaks,
bold/italic/strikethrough/inline code, `pre`, links, nested lists, blockquotes, tables (GFM),
rules, images on the web (`![alt](url)`), the `code` and `noformat` macros (fenced, with the
language), the `info`/`note`/`warning`/`tip` macros (blockquote with a bold label, and the
title after `Label:`), `ac:link` to a page (`[[Title]]`, `[[SPACE:Title]]`,
`[[Title|shown text]]`), `ac:task-list` (`- [ ]` / `- [x]`), entities. Unknown tags are dropped
and their text is kept. Text that would read as Markdown (`*`, `_`, `[`, `<`, a leading `#` …)
is escaped.

**Locked elements.** What the Markdown has no exact form for is locked, so that it can be
written back to Confluence as it was: every other macro (`toc`, `expand`, `excerpt`, `panel`,
…, and a code macro or panel with parameters the Markdown does not carry), the Jira macro, a
status, a mention, a link to an attachment or an anchor, a link to a page in a personal space,
a link to a page in no space whose title would read back as `SPACE:Title` (such as `FAQ:Billing`),
an attachment image, an emoticon, a date, a layout, a new-editor extension, and a quote that
would read back as a panel. The storage of a locked element is kept byte for byte in
`confluence_locked` (`page_id`, `hash`, `storage`; replaced whenever the import stores a new
version of the page, deleted with the page), and the Markdown names it by the first 16 hex
digits of its SHA-256 only. Pages mirrored before this was kept have flattened Markdown and no
locked elements: migration 3 sets their `source_version` to -1, so the next sync of their space
converts each of them again (one extra revision per page). Until then such a page must not be
written back:

- inline, and in a table cell: `[readable text](confluence-locked:name:hash)` (the Jira macro
  keeps its key as the text, so issue mentions still work);
- as a block: a fenced block with the info string `confluence-locked:name:hash`, holding a
  readable rendering of the element (what it says, for reading and search; never written back).

Broken markup (an element that never closed) is not locked; what it says becomes Markdown.
The web shows locked elements read-only (`web/src/locked.ts`, `components/markdown.tsx`).
`convert_storage` also returns `losses`: formatting the Markdown drops (underline, colour,
alignment …), merged table cells, blocks in table cells, and inline comments (their markers;
the text they mark is kept).

## Writing back (`to_storage::markdown_to_storage`)

The inverse of the conversion, with pulldown-cmark; two-way sync writes pages back with it. It takes the page's Markdown and its locked elements (`locked::of_page`) and
writes storage format; a page imported and written back unchanged reads the same when imported
again. A locked element is written back byte for byte, and only from the page's own
`confluence_locked` rows: a marker whose hash the page does not have (typed, or copied from
another page) is written as the text it shows and reported in `rejected`; a locked element the
Markdown no longer names is reported in `missing`. HTML in the Markdown is text, every text and
attribute is escaped, code goes into CDATA (split at `]]>`), links to `javascript:`, `vbscript:`
and `data:` are their text (checked after the tabs, line breaks and controls a browser drops from
a URL are removed), and characters XML does not allow are dropped. Issue keys stay text
(not the Jira macro), and `@name` stays text (not a mention). Tasks are numbered on each write,
from above the largest `ac:task-id` among the page's locked elements, so that a new task never
shares its id with one kept inside a layout or a macro. `to_storage::write_back_losses(storage)` lists what writing a page back would
lose: the `losses` above, and `Inexact` when the page, imported and written back, does not read
the same.

## Two-way sync (`push.rs`)

Off for every space until an owner switches it on (`confluence_import.two_way`). Then:

- **Which pages can be edited here.** Each sync checks every page against what Confluence has:
  a page is open for editing unless writing it back would lose something
  (`to_storage::write_back_losses` on the storage Confluence sent: formatting, merged cells,
  blocks in cells, inline comments, or a page that does not come back exactly) or it has
  attachments (`ri:attachment`, not handled yet). Such a page stays locked, with the reason as
  `lockedReason`. Pages are not moved or renamed here (409); the tree and the titles follow
  Confluence.
- **Sending.** Only "Sync with Confluence" sends; nothing is sent on save or on a schedule. The
  sync first sends every page edited here since it was last imported or sent (the wiki's
  `synced_version`), one page at a time on a blocking thread and outside any transaction, and
  only then fetches the space. For each page it reads the page from Confluence
  (`GET {base}/rest/api/content/{id}?expand=body.storage,version,ancestors`) and:
  - when Confluence's version is not the one the edits started from (`source_version`), records
    a **conflict** and writes nothing on either side;
  - **refuses** the page, with the reason, when the page as Confluence has it now would lose
    something (as above), has attachments, has locked elements the copy here does not keep
    (a copy made before they were kept), or when locked elements were removed in the wiki
    (`missing`): a macro is never dropped without a word;
  - otherwise writes `markdown_to_storage(body, locked elements)` with
    `PUT {base}/rest/api/content/{id}` `{ id, type: "page", status: "current", title, version:
    { number: source_version + 1, message: "Edited in team-hub by <names>" }, body: { storage } }`.
    The title is Confluence's; the message names who edited the page here (no e-mail).
    Confluence takes a version only on top of the one before it: a 409 (changed between the
    read and the write) is a conflict, so retrying after a 429 or 5xx can never store a change
    twice. 403 says the token's account may not edit the page.
  A page sent gets Confluence's new version as `source_version`. The token connection of the
  settings is used, for Cloud and Data Center alike.
- **Pages made here.** A page made in a two-way space, whichever way (the wiki's routes, an
  agent's tool), is queued in `confluence_create` as it is made (trigger
  `confluence_create_queued`); a page made while the space was synced one way, and a detached
  page, never are. The sync creates the queued pages before it sends edits, parents first, so
  that a page made under a page made here goes in the sync its parent goes; one whose parent is
  not in Confluence yet waits for it, saying nothing of its own. For each it first looks the
  title up (`GET {base}/rest/api/content?spaceKey=K&title=T&type=page&expand=body.storage,version,ancestors`):
  Confluence keeps titles unique within a space, so a page found under the same parent that reads
  as one of the versions of the page here is this page, created by a sync whose answer was lost,
  and is taken as created, from that version (later versions here are edits still to send),
  unless the space leaves it out (excluded from the import, itself or a page above it, or detached or
  deleted here): taking such a page over would bring it in, open to edits and to the trash.
  Another page with the title refuses the page ("rename this page"). Otherwise it sends
  `POST {base}/rest/api/content` `{ type: "page", status: "current", title, space: { key },
  ancestors: [{ id: <the parent's Confluence id> }] (none at the top of the space), version:
  { number: 1, message: "Edited in team-hub by <names>" }, body: { storage } }` with
  `markdown_to_storage`, and after a failure looks the title up again, since a create taken
  but unanswered is refused as a duplicate when retried. A create refused as a conflict (409) is
  looked up the same way: the page here when it reads as one of its versions, otherwise refused
  ("rename this page"); never taken for a rejected token, and it renews nothing. When that look-up fails too, the fetch
  of the sync leaves out the page Confluence made, as the next sync takes it for the page here
  (`push::awaited`, `push::made_as`). On success the page gets Confluence's
  id, version and address (`store::mark_created`) and mirrors it from then on, open for editing,
  where it is here: the parent is the one it has when it is created; moves made later are not
  sent. A page deleted here while Confluence was creating it is remembered in `wiki_deleted` as
  deleted here only, so the fetch does not bring the page Confluence made back; Confluence keeps
  it. Refused, with the reason: a page at the top of a space imported from one page down
  (it would land outside the imported pages), and a page under a page that will never be in
  Confluence (detached, or made while the space was synced one way). Pages created here are not
  audited, as edits to pages are not: they are content, not settings. Whether Confluence keeps
  the version message of a new page is not verified against a live server.
- **Pages deleted here.** Deleting a mirrored page of a two-way space asks whether to also move
  it to the Confluence trash (`DELETE /api/m/wiki/pages/{id}?trash=true`). Either way every
  mirrored page that goes (the page and those under it) is remembered in the wiki's
  `wiki_deleted`, and the fetch leaves it out, with what Confluence has under it. With the trash
  asked for, the next sync sends `DELETE {base}/rest/api/content/{id}` once for each, first of
  all, and never with `status=trashed`, so a page is moved to the trash and never purged; a page
  in the trash is not found, so a retry after a lost answer cannot purge it either. Moved there
  (204), or not found and not readable any more, it is forgotten here, so that a page restored
  in Confluence comes back with a later sync. Refused (403, 409, or 404 for a page still readable,
  as Data Center answers an account that may not delete it), it is reported in `failed`, stays
  out of the fetch, and is tried again at the next sync. Without the trash asked for, the page
  is deleted here only and Confluence keeps it. Switching two-way sync off turns the waiting
  trash requests into deletes made here only, so switching it on again never sends them. Who
  may delete a page may ask for the trash; an owner's sync carries it out.
- **What the fetch does with edits not sent.** It never overwrites them, whether two-way sync is
  on or off: a page Confluence changed meanwhile is recorded as a conflict.
- `confluence_push` (`page_id`, `state` `conflict`/`refused`, `reason`, `base_version`,
  `remote_version`, `local_body`, `remote_body` as Markdown, `since`, `by_user`) holds what
  was not sent and why; it goes once the page is sent or Confluence's version is stored, and
  when the page is detached (trigger `confluence_push_detached`).
- `confluence_create` (`page_id`, `since`, `by_user`) queues the pages made here that wait to be
  created in Confluence; a row goes once the page mirrors the page Confluence made, or with the page.
- **A held page says so on the page.** Its `lockedReason` is "These edits were not sent to
  Confluence. <reason>. Until they are, changes made in Confluence do not arrive here; …", and
  the page is locked, so that more edits do not pile up unsent on top; only a page refused for
  locked elements removed here (`missing`) stays open, since putting them back here is how it
  gets out. The page's banner offers "Detach to edit", which keeps the edits here as an
  ordinary page. A push Confluence takes opens the page again; switching two-way sync off
  locks it with the reason kept.
- **Conflicts** (`conflicts.rs`). The page of a conflict shows both versions, the edits made here
  and Confluence's version as the sync that found the conflict read it (`remote_body`), side by
  side or as the lines that differ, with who edited the page here and whose sync found it. When
  Confluence's version could not be read, `lines` is empty and only the side-by-side view is
  shown, Confluence's side saying it was not read. Everyone
  who may see the page sees the comparison; an owner of the organization chooses which side stays
  (`POST /pages/{pageId}/conflict`, with the version of Confluence's side that was shown):
  - **Confluence's version**: the page is read from Confluence again (as a sync reads it, through
    the same connection, refused when the organization now reaches another site) and what
    Confluence has at that moment is stored as the page's newest version, with its locked
    elements, signed "Confluence" with the message "Version N from Confluence, kept by <owner> in
    place of the edits made here". The edits made here are not lost: they stay in the page's
    history as the versions before it (`editsVersion`). The page then holds no edits to send
    (`synced_version` is the new version), and is open or locked as a sync leaves a page it stores.
    Nothing is written to Confluence.
  - **team-hub's version**: nothing is sent at once. The edits stay unsent, now on top of the
    version of Confluence's side that was shown (`source_version`), and the page opens again; the
    next sync sends them with `version.number` = that version + 1. If Confluence changed the page
    again since, that sync writes nothing and holds the page again, against the version it has
    now. Only in a space synced both ways, and only when the sync would not refuse the edits on
    top of that version anyway (`editsRefused`: Confluence's version has elements the copy here
    does not keep, attachments, formatting the wiki cannot keep, ...), as found when the conflict
    was recorded; otherwise the conflict stays, for Confluence's version to be kept.
  Either is refused when the comparison shown is no longer the one recorded, or when Confluence's
  side of it could not be read (a newer version read without its body is shown without the older
  body), and either is written
  to the organization's audit log as `settings.changed` on `confluence` (`{ space, page,
  conflictKept: "Confluence" | "team-hub", confluenceVersion }`), under the owner's name. Pages
  refused for another reason have no choice to make: they are put right here, or detached.
  A sync sends and holds the pages it read when it began, so one under way would hold the page
  again over a resolution: resolving is refused while the space is being imported or synced, and
  an import, sync or letting go of the space is refused while a conflict of one of its pages is
  being resolved ("Someone is resolving a conflict of a page in the space … with Confluence; try
  again once that is done"), until the resolution is written, also when its request was dropped
  (`running.rs`). Two resolutions do not wait for each other: the comparison shown decides. An
  organization that is to be deleted resolves nothing: 423 from the request's extractor, and
  checked again where the resolution is written (after Confluence was read, for its version). The
  edits kept go to Confluence only with a sync, which checks the organization before each page it
  sends. Letting go of the space is refused while a page of it is held, and a space let go of (or
  copied once) has no conflict left to resolve.

## Copied once or kept in sync (`link.rs`, TEAM-65)

An owner starts a knowledge base space from Confluence in the New space dialog of the wiki, and
chooses what happens afterwards (`POST /import` with `mode`, into a new space only):

- **Copy once** (`copy`): once the pages are stored, the tie is let go of in the same transaction
  (`tie: "released"`). A copy that left pages out (`failed`) keeps the tie (`tie: "kept"`), since
  only a sync can bring them; the owner syncs and then lets go by hand.
- **Keep in sync** (`sync`): two-way sync is on from the start (`tie: "two_way"`), so the pages open
  for editing as soon as they are stored, switched on in the name of whoever asked, with the same
  audit log entry as the switch by hand (`settings.changed`, target `confluence`,
  `{ space, changes: { twoWay: false → true } }`).

Both end in the transaction that stores the pages, which first checks that whoever asked still
owns the organization and that the space is still new. An import without a mode (the Confluence
settings) leaves the space a mirror as before, and spaces imported earlier stay mirrors.

**Letting go** (`POST /imports/{key}/release`, "Let go of Confluence" in the settings, and the end
of a copy) turns the space and its pages into ordinary ones, open for editing: `wiki_space.source`
back to `local` and `source_ref` cleared (`hub_mod_wiki::store::release_space`), the pages' source,
versions and locks cleared, the space's `wiki_detached`, `wiki_deleted` (pages deleted here only),
`confluence_import` and `confluence_locked` rows deleted; with `confluence_import` gone, a page made
in the space afterwards is not queued for Confluence (trigger `confluence_create_queued`). Before that storage goes, each page that names locked elements gets a new version
in which they read as ordinary text (`convert::unlock`): a locked block as the readable rendering
it holds, a locked link as the readable rendering of its storage on one line (its text when that
is empty), so nothing on the page says "edit it there" any more. The version before stays in the
history. It is refused while a page holds edits Confluence did not take (`confluence_push`)
or edits not sent yet, naming a page and the way out (sync, or detach those pages), while a page
made here waits to be created in Confluence (`confluence_create`; sync, moving or renaming a page
the sync does not create, or delete those pages here),
and, with two-way sync on, while a page deleted here waits to be moved to Confluence's trash
(`wiki_deleted` with `trash`; sync, or switch two-way sync off to keep them deleted here only), and while the
space is being imported or synced: an import or sync claims its space (`running.rs`, a count kept
in this process) until its work is done, also when the request that started it was dropped; and
while a conflict of one of its pages is being resolved. The
audit log gets `settings.changed`, target `confluence`, `{ space, changes: { confluenceSpace: KEY →
null, twoWay: true → false (when it was on) } }` in the name of whoever let go; nothing is written
when it is refused. The live stream gets `confluence.released`.

**An organization that is to be deleted** (TEAM-63) can only be read: imports (with a mode or
without), syncs, two-way switches and letting go are refused with 423 `org_frozen` by the request's
extractor, and letting go checks again where it writes. An import or sync that was under way when
the deletion was asked for stores nothing (the transaction that stores the pages checks first, so a
copy neither creates its space nor lets go of anything) and sends no more pages to Confluence:
the sync checks before each page it moves to the trash, creates or sends, and records what
Confluence took already. The
claims of `running.rs` live in this process only, so they never hold up the deletion.

## Web (`web/`)

The default export of `index.tsx` is `confluenceModule`: the tab "Confluence" in the instance settings
(`/settings/confluence`, administrators only) with the connection (and "Test connection"; when
Confluence goes through the organization's Atlassian connection, its state and site instead of the
address and token, and a "Reconnect to Atlassian" note when the connection lacks scopes, from
`connection.ts`),
the import form, and the imported spaces with their last report, "Sync now", "Let go of
Confluence" and the two-way sync switch. `newSpace` adds "From Confluence" to the wiki's New
space dialog, for owners: a Confluence space, the key of the new space, and Copy once or Keep in
sync (`request.ts` builds the request). The comparison of a conflict is on the page itself, in the
knowledge base's screens (`modules/wiki/web/conflict.tsx`), which call `GET` and
`POST /pages/{pageId}/conflict`. An import or
sync runs inside one request; the screen says so and keeps its buttons disabled meanwhile.
Polish is in `pl.ts`, styles in `styles.css` (classes prefixed `confluence-`).
