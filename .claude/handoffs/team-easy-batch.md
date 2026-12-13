# TEAM easy batch (2026-12-06)

Triage of all 69 open TEAM issues into easy / medium / hard; the easy ones done.

## Merged (all deployed to teamhub.pl, Railway auto-deploy on main)
- #31 TEAM-6 epic names clickable (EpicChip)
- #32 TEAM-4 branch list in test settings (SuggestionInput shared with RepositoryInput)
- #33 TEAM-22 PR backfill: cause was PULL_PAGES=3; new gh_repo.pulls_backfilled column
- #34 TEAM-49 product name "TeamHub" in visible places (technical names kept)
- #35 TEAM-46/50/48/51 backlog + sprint selection, bottom selection bar, BulkDialog
- #36 TEAM-15 (part) Merged/Closed tabs, head→base on PR rows

## Closed without code
- TEAM-19 already done (linking rule in ingest.rs upsert_pr), comment on issue
- TEAM-2 analysis comment (settings to auto-detect)

## Open
- TEAM-45 analysis in "In Review": owner must confirm the action list before TEAM-47
- TEAM-15 back in To Do: the in-app PR page link waits for TEAM-16

## Next (medium, dependency order)
TEAM-66→67 (GitHub), TEAM-69→70 (mail), TEAM-21, TEAM-23→TEAM-13 (drift),
TEAM-16→17/18 (PR page; then finish TEAM-15), TEAM-47 (after TEAM-45 confirmed),
TEAM-3/TEAM-5 (from TEAM-2 analysis), TEAM-65 template part, TEAM-54→55 (orgs).
Hard: TEAM-8, 32 (unblocks epic 31), 27, 56-61, 64, 68.

## Gotchas
- One-commit PRs squash under the commit message: merge with --subject "<KEY: PR title> (#N)".
- Merges restart prod ~2 min (502 meanwhile).
- `.content` does not scroll (document does): use fixed, not sticky, for floating bars.
