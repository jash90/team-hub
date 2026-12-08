# wiki — Knowledge base

Spaces of Markdown pages in a tree, with history, full-text search and links to issues.
Crate `hub-mod-wiki`, module id `wiki`, enabled by default.

All routes are under `/api/m/wiki` and need a signed-in user. JSON is camelCase; the types
named below are generated into `web/src/bindings/` (`WikiSpace.ts`, …). Errors have the usual
shape `{ "error": { "code", "message" } }`.

## Access

| Space | See | Create, edit, move, delete pages | Delete the space, change its project |
|---|---|---|---|
| bound to a project | whoever sees the project | whoever may edit the project (not viewers) | project administrators |
| not bound | every signed-in user | every signed-in user | instance administrators |

A space (or page) the caller may not see answers 404. `WikiSpace.canEdit` / `canAdmin` say
what the caller may do.

## Routes

### Spaces

| Route | Request | Response |
|---|---|---|
| `GET /spaces` | | `WikiSpace[]`, visible ones, by name |
| `POST /spaces` | `WikiNewSpace` `{ key, name, description?, projectKey? }` | `WikiSpace`. The key has the shape of a project key (2–10 letters/digits, upper-cased). Binding to a project needs edit access to it. 409 when the key is taken |
| `GET /spaces/{key}` | | `WikiSpace` |
| `PATCH /spaces/{key}` | `WikiSpacePatch` `{ name?, description?, projectKey? }` (`projectKey: null` unbinds) | `WikiSpace`. Changing the binding needs admin rights on the space and on the new project; unbinding needs an instance administrator |
| `DELETE /spaces/{key}` | | `null`. Deletes pages, history and links |
| `GET /spaces/{key}/tree` | | `WikiTreeNode[]` `{ id, parentId, title, position, updatedAt, locked, mirrored }` (`mirrored`: the page mirrors its source and cannot be moved), flat, in reading order (each page is followed by its subtree) |

`WikiSpace`: `{ id, key, name, description, projectId, projectKey, source, createdAt, pageCount, canEdit, canAdmin }`;
`source` is `local` or `confluence`.

### Pages

| Route | Request | Response |
|---|---|---|
| `POST /spaces/{key}/pages` | `WikiNewPage` `{ title, body?, parentId?, templateId? }` | `WikiPageDetail`. Appended after its siblings. Without `body`, `templateId` supplies it |
| `GET /pages/{id}` | | `WikiPageDetail`; `canTrashInSource` says that deleting the page can also move it to Confluence's trash (its space is synced both ways, and the page or a page under it mirrors Confluence) |
| `PATCH /pages/{id}` | `WikiPagePatch` `{ title?, body?, baseVersion, message? }` | `WikiPageDetail`. **409** when `baseVersion` is not the current version ("Someone else saved version N…") and when the page is `locked` (its `lockedReason` when it has one, otherwise "…detach it to edit"), and when the title of a mirrored page changes (a page synced both ways keeps the title its source gives it). A save that changes nothing creates no version |
| `POST /pages/{id}/move` | `WikiMove` `{ parentId, position }` (`parentId: null` = top level; `position` = index among the new siblings) | `WikiPageDetail`. 400 for a parent in another space or under the page itself; 409 for a mirrored page, locked or not |
| `DELETE /pages/{id}?recursive=true\|false&trash=true\|false` | | `{ deleted: n }`. 409 when the page has children and `recursive` is not `true`. A locked page can be deleted. In a space synced both ways (a module says so through `Module::writes_back`), every mirrored page that goes is remembered by its source id in `wiki_deleted`, so that a sync leaves it out (with what is under it in the source); with `trash=true` the next sync also moves each of them to Confluence's trash (never purged), and the row goes once it is there. Elsewhere the next import brings a mirrored page back unless it is excluded there, and `trash=true` is refused (409) when a mirrored page would go |
| `POST /pages/{id}/detach` | | `WikiPageDetail`. Clears `locked`, `sourceId`, `sourceVersion`, `sourceUrl`; the importer never touches the page again |

`WikiPageDetail` is the page (`WikiPage`: `{ id, spaceId, spaceKey, parentId, title, body, position, version, authorId, updatedBy, createdAt, updatedAt, sourceId, sourceVersion, sourceUrl, locked, lockedReason }`) plus:

- `space`: `WikiSpace`
- `breadcrumbs`: `{ id, title }[]`, outermost ancestor first
- `children`: `WikiTreeNode[]`
- `issues`: `{ relation: "mentions" | "documents", issue: IssueRow }[]`, only issues the caller may see; an issue linked both ways is listed once, as `documents`
- `backlinks`: `{ pageId, spaceKey, title }[]`, pages linking here with `[[…]]`

### History

| Route | Request | Response |
|---|---|---|
| `GET /pages/{id}/revisions` | | `WikiRevisionInfo[]` `{ version, title, authorId, authorLabel, message, createdAt }`, newest first |
| `GET /pages/{id}/revisions/{version}` | | `WikiRevision` (the info plus `body`) |
| `GET /pages/{id}/diff?from=&to=` | defaults: `to` = current version, `from` = `to − 1` | `WikiDiff` `{ from, to, fromTitle, toTitle, lines: DiffLine[] }` |
| `POST /pages/{id}/restore` | `WikiRestore` `{ version }` | `WikiPageDetail`; the old content becomes a new version (a mirrored page keeps its title). 409 for a locked page |

### Issues

| Route | Request | Response |
|---|---|---|
| `POST /pages/{id}/issues` | `WikiTasksRequest` `{ projectKey, typeId?, lines, baseVersion? }` | `WikiTasksResult` `{ keys, page }` |
| `PUT /pages/{id}/issues/{issueKey}` | | `WikiPageDetail`; adds the explicit `documents` link |
| `DELETE /pages/{id}/issues/{issueKey}` | | `WikiPageDetail`; removes it |

`lines` are 0-based indexes into the body split on `\n`. Each must be an open task
(`- [ ] text`; `*`, `+` and `1.` bullets and indentation are fine) that does not already start
with an issue key. Every line becomes an issue (summary = the text, reporter = the caller, the
description links back to the page) and is rewritten to `- [ ] KEY text`; the page gets one new
version. All or nothing: one bad line and no issue is created. Needs edit access to the space
and to the project; 409 for a locked page or a stale `baseVersion`.

### Search and templates

| Route | Response |
|---|---|
| `GET /search?q=&space=` | `WikiSearchHit[]` `{ pageId, spaceKey, title, snippet }`, best first, at most 30. Every word must match, as a prefix; case and diacritics do not matter. `snippet` is an excerpt of the body as plain text in which each matched word stands between `<mark>` and `</mark>` (split on those; do not insert as HTML) |
| `GET /templates` | `WikiTemplate[]` `{ id, name, description, body }`: `decision-record`, `meeting-notes`, `runbook`, `technical-spec`, `retrospective` |

## Links

On every save the body is read for

- issue keys of existing projects (`WEB-12`, exact case) → `link` rows page → issue, relation `mentions`;
- `[[Title]]`, `[[SPACE:Title]]`, `[[Title|shown text]]` → `link` rows page → page, relation `links`.
  Titles match without regard to case and diacritics; a link to a page that does not exist
  yet starts working when the page is created or renamed to that title.

Explicit page → issue links use relation `documents`. In the `link` table a page is
`kind = 'page'`, `id` = the page id as text.

## What the module adds elsewhere

- **Issue page**: `issue.panels.wiki` = `WikiIssuePanel` `{ pages: { pageId, spaceKey, title, relation, updatedAt }[] }`, pages the viewer may see, newest first.
- **Quick search**: `QuickHit { kind: "page", id, title, subtitle: space name, url: "/wiki/<spaceKey>/<pageId>" }`.
- **Events** (project = the space's project, may be none): `page.created` and `page.deleted` with `{ pageId, spaceKey, title }` (`page.deleted` also `pages`, the number removed), `page.updated` with an extra `change`: `edited`, `restored`, `moved` or `detached`.
- **Agent tools**: `search_pages { query, space? }`, `get_page { id }`, `create_page { spaceKey, title, body, parentId? }`, `update_page { id, body, baseVersion }`; they run with the access of the calling user and return the same shapes as the routes.
- **Demo data**: space `WEB` ("Sklep — baza wiedzy", bound to project WEB) with eleven pages, and the unbound space `TEAM` ("Zespół") with two.

## For other modules

`hub_mod_wiki::store` is the API for modules that mirror another system into the knowledge
base (see `modules/confluence`): `upsert_space`, `imported_versions`, `detached_sources`,
`upsert_imported_page`, `refresh_links`, `imported_pages`, `spaces_by_source`, `space_access`.
Imported pages are stored `locked`; `ImportOutcome` says whether a page was created, updated,
unchanged, had been detached, or holds edits that were not sent (`Unsent`, see below).

Two-way sync: `set_lock` opens a mirrored page for editing or locks it with a reason
(`lockedReason`; on a page left open, why its edits did not go back), `lock_all` locks a
space's mirrored pages again. `release_space` lets go of the source of a mirrored space (TEAM-65): the space
(`source` back to `local`) and its pages become ordinary ones, open for editing, and its
`wiki_detached` and `wiki_deleted` rows go (the importing module first refuses while a deleted page waits for the source's trash); the importing module deletes its own records in the same transaction. `wiki_page.synced_version`
is the version here that matches `source_version`; the importer sets it whenever it stores a
version. A mirrored page whose `version` is newer holds edits that were not sent:
`upsert_imported_page` never overwrites it (`Unsent { changed }`, `changed` when the source has
another version than the one the edits started from), `unsent_pages` lists such pages with the
names of their editors, and `mark_sent` records the version the source took (a version saved
meanwhile stays unsent, against the new one). `mark_created` makes a page made here the mirror of
the page the source created from it (refused when the page has a source by now, or another page
of the space mirrors that id), and `created_for_deleted` remembers the source's page made for a
page deleted here before the source answered, as deleted here only. `deleted_sources` lists the source ids of mirrored pages deleted
here, `trash_requests` those to move to the source's trash, `trashed` forgets one the source has
moved there, and `keep_deleted_here` turns the requests of a space into deletes made here only.
`take_source_version` stores the source's version of a page changed on both sides as its newest
version, in place of the edits made here, which stay in its history (`synced_version` becomes the
new version, so nothing is left to send); `page_access` gives a module the page a person may see.

## Tables

`wiki_space`, `wiki_page`, `wiki_revision`, `wiki_detached` (source ids of detached pages),
`wiki_deleted` (`space_id`, `source_id`, `title`, `trash`, `deleted_at`, `by_user`: mirrored pages
deleted here from a space synced both ways),
and the FTS5 table `wiki_fts(title, body)` with rowid = page id, holding text folded with
`hub_core::text::fold`.

## Web (`web/`)

The default export of `index.tsx` is `wikiModule`; texts are English in place with Polish in `pl.ts`, styles in
`styles.css` (classes prefixed `wiki-`).

| Address | Screen |
|---|---|
| `/wiki` | The spaces as cards, "New space", and search over all pages (`?q=`, `&space=KEY` limits it). `?project=KEY` opens the space bound to that project, or offers to create one |
| `/wiki/:space` | The space: page tree on the left (folding remembered per space, "+" adds a child), its first page on the right |
| `/wiki/:space/:page` | A page: breadcrumbs, text, table of contents (three headings or more), children, linked issues with their live status, backlinks, the banner of a Confluence mirror that is locked or whose edits were not sent, with its reason and "Detach to edit" (also "Detach from Confluence" in the page's menu), for a page changed both here and in Confluence both versions side by side or as the lines that differ, with "Keep Confluence's version" and "Keep the edits made here" for an owner (`conflict.tsx`, through the Confluence module's `/pages/{id}/conflict`), and a delete dialog that, in a space synced both ways, asks whether to also move the page to the Confluence trash |
| `/wiki/:space/:page/edit` | The editor, with a live preview beside it on wide screens. When somebody else saves meanwhile, the draft stays and the person compares, then saves theirs as the next version or takes the other one |
| `/wiki/:space/:page/history` | The versions; `?v=N` shows one, `?from=A&to=B` the changes between two; restore |
| `/wiki-go?title=&space=` | Where `[[Title]]` links land: opens the page of that title, or offers to create it |

Also: the entry "Knowledge base" in the main navigation and "Knowledge" in a project's; the
panel on an issue (linked pages, "Link a page", "Create a page"); dialogs for a new page
(with templates, in the language of the interface), moving a page, turning task lines into
issues, linking an issue, space settings.
