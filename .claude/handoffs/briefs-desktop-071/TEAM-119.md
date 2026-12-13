# TEAM-119: a repositories folder: projects find their clones there, and new clones go there

User request (2026-12-11, testing 0.7.0 on the Mac): "add the option to add a folder where the repositories will be".
Mapping a project to its clone today means Repositories → *Choose folder…* per project, a native folder dialog each time
(core/src/app.rs ~893 `map_repo`-like function "Ties a project to a local clone. The clone's origin has to be the named
repository", ~922 `clone_repo(project_key, github_repo, parent)`, ~1022 `repos()`; ui/src/views/repos.tsx).

USER DECISIONS (settled):
- ONE repositories folder, set in the app's Settings (e.g. ~/Projects). Optional: unset means today's behaviour.
- Clones directly inside it (top level only, `<folder>/<name>`), whose `origin` is a project's connected GitHub repository,
  are mapped to that project automatically. A mapping the person made by hand always wins and is never replaced.
- *Clone…* clones into the repositories folder by default (`<folder>/<repo name>`), still with the person's own git
  sign-in (TEAM-77 rules unchanged); the folder dialog stays available to pick another place.

Build:
- Setting `repositoriesFolder` in the app settings (config.rs settings + settings.tsx field with a *Choose folder…* button
  using the existing dialog plugin, and a clear button). Persisted like the other settings; ts-rs bindings regenerated.
- Matching: when the repositories list is built (and when the folder setting changes), for each project with a connected
  repository and no mapping, look at the top-level folders of the repositories folder that are git clones; compare their
  `origin` with the project's repository the same way the existing origin check does (https/ssh forms of github.com
  URLs must match the same repo; reuse the existing normalisation, do not write a second one). One match → map it
  (stored like a hand mapping but marked as found automatically, so the UI can say "found in <folder>" and the person can
  change it). Several clones of the same repo → do not guess; list them as candidates for the person to pick.
- A clone the person removed by hand from a project is not re-mapped automatically again (remember the dismissal).
- Repositories view: shows the folder, which mappings were found there, and a *Rescan* action.
- Runner behaviour unchanged except that it now finds clones mapped this way.
- Tests (core): auto-map of a matching clone, no auto-map when a hand mapping exists, no guess with two candidates,
  dismissal respected, clone defaults to the folder, origin forms (https, ssh, with/without .git) match.
- README: the Repositories section describes the folder.

Out of scope: scanning deeper than one level, several folders, release notes, version bump.
