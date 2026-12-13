# TEAM-84 follow-ups: small fixes in the step library and scenarios (one PR)

TEAM-84 (Done) left these nits (handoffs .claude/handoffs/backlog-2026-12-10d.md item 3, backlog-2026-12-10e.md item
3). Fix each with a test that fails without the fix, or say why it is not worth it (with evidence) in the PR body:
1. Composer and step editor warn about a `{{NAME}}` secret only in the step title; also check the step's other text
   fields (description / expected outcome / parameters).
2. Scenario name and description are not checked for literal secret values (a project secret's actual value pasted
   in); refuse or warn the same way steps are checked (reuse the library Redactor / secret check).
3. Duplicate detection similarity is inflated by shared boilerplate (60-62% between different steps): ignore common
   boilerplate tokens/phrases (e.g. normalize away words shared by every step of the project, or weight by rarity) so
   genuinely different steps score low; keep real duplicates high. Add fixture-based tests with both cases.
4. Concurrent edits of one library step: last write wins silently → reject a stale edit (version/updated_at check,
   409 with a Polish message) and keep history.
5. Near-duplicates within one save stay separate → flag them in the same dedupe dialog.
6. A project secret named `__proto__` (or other prototype keys) → refuse such names, or make the web code safe.
7. `scenario-run` rows counted in `scenarios::default_folder` → exclude them.
8. The Biblioteka tab cannot be reached on a project with no runs → make it reachable.
9. Export test `a_new_archive_replaces_the_older_one` (crates/hub-app/src/services/exports/mod.rs ~268-291) relies on a
   2-second sleep → make it deterministic.
Base is origin/main AFTER TEAM-89 PR C (#141): re-check locations.
