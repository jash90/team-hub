# Planning across projects

Open **Search**, run a query or open a saved filter, then select **View**.
The board, widgets, queues, deadlines and time totals use the results loaded on
screen. Search starts with 50 issues. Use **Show more** to load up to 500.
When the header shows a partial result, narrow the query before reporting
totals or exporting a timesheet. Project permissions are checked again by the
server. A link contains the search text, so share it only with people allowed
to read that text.

## Daily work

1. **Board** groups issues by the category of their own project's status.
   Choose a destination status on the card. Projects with strict workflows
   offer only allowed transitions. Unmapped cards stay read-only.
2. **Project settings → Workflow → Require fix version** makes a version
   mandatory on entry to a particular status. A single API change can supply
   both fields. A failed bulk operation rolls back the entire change.
   Existing issues are left alone. Avoid enabling this on the initial status
   for creation flows that cannot set a version.
3. **Triage** includes every matching issue without a decision, including
   older ones. Accept or decline records the decision independently of the
   workflow. Marking a duplicate also links the target. Snoozing keeps one
   record, which reappears when due. Include reviewed issues to reopen one.
   Reopening leaves earlier issue links intact.
4. **Dashboard** lets you toggle a count, category chart and issue list.
   **Copy link** captures the query and widget choices. Opening it runs
   the query using the viewer's access and their own page size.

## Confidentiality and integrations

5. **Search → Restricted tasks** creates separate project tasks with a title,
   description, state and reader list. Only the author with edit access can
   change or delete a task. Named readers need continuing project access and
   a browser session. This route has no attachments, regular issue links,
   history feed, agents, public search, automation or organization export.
   There is no conversion of existing issues. Protect database backups as
   they still contain these rows.
6. In **Automation**, enable delivery to the approved project endpoint.
   The operator obtains the environment variable prefix for the intended
   project with this read-only query on the instance database.

   ```sql
   SELECT org_id, key, 'TEAM_HUB_WEBHOOK_' || org_id || '_' || id || '_' || hex(created_at)
   FROM project;
   ```

   Append `_URL` and `_TOKEN` to that prefix. Set both in the server
   environment and restart the worker. Use an approved HTTPS URL and a
   dedicated bearer token. Redirects are disabled and outbound network
   restrictions apply. Neither value is part of the rule. The receiver gets
   `issue` (key), `statusId`, `priority`, `eventId`, `ruleId` and `deliveryId`.
   Deduplicate by the **Idempotency-Key** header, equal to `deliveryId`.
   A worker can reclaim a delivery interrupted for 60 seconds. A completed
   failure stays in the rule log without automatic retries. Local actions
   commit before HTTP delivery and survive a remote failure.

## Planning and support

7. **Portfolio** places due dates on a shared scale. Arrows point from a
   blocker to the issues it blocks within the selection. Project admins set
   capacity in minutes for the planning period represented by the filter.
   The load includes open issues only. Points and missing estimates are shown separately.
   A warning appears when the load exceeds capacity. There is no automatic proration by date.
8. **Initiatives** publishes a health update for the editable projects
   displayed above the form. The author owns the update. A new entry under
   the same author and name supersedes the pending reminder. The scheduler
   sends one notification per due update. Viewers need every referenced
   project in scope. Deleting a project removes updates referencing it.
9. **Timesheet** groups minutes by person and project from Monday to Sunday.
   Select an IANA zone before downloading CSV. Date-only entries keep their
   recorded day. Timestamped entries follow the selected zone.
10. **Customers** records a customer and source per request. Repeating an
    identical pair is harmless. Distinct customer counts ignore case and
    surrounding whitespace. Anyone with issue access can read these fields.
11. **SLA** uses the first comment with a known author other than the
    reporter, including automated comments attributed to another user.
    Configure a response target in minutes, weekday opening and closing
    hours in UTC and holidays in **Portfolio → Capacity and SLA**. Use
    **Wait for customer** and **Resume** to exclude waiting time.
    Calculations use current comments and calendar settings, so removing
    a comment or editing the calendar can change historical results.

## Verification

Run the following from the repository root with dependencies installed.

```sh
npm run build --prefix web
npm test --prefix web
node scripts/architecture.mjs
scripts/test-rust.sh --locked -p hub-server -p hub-mod-automation --all-features \
  --lib --test planning --test boundaries --test org_export --test project_deletion \
  --test org_deletion --test schedule --test engine --test core_api --no-fail-fast
```

The board and planning model tests cover workflow choices, time boundaries,
calendar pauses, repeated customer names and workload. Server integration
tests exercise rollback, visibility, grant and revocation, project deletion,
reminders, webhook snapshots, cancellation, missing configuration and
organization export isolation.
The Chromium suite includes `e2e/tests/planning.e2e.ts`. Run it against a
fresh demo instance with `npm test --prefix e2e`. No live third-party endpoint
is required. Before enabling production delivery, verify a successful run
and duplicate suppression with the intended receiver.

### Local verification on 2027-01-01

The web production build, architecture check and 720 web tests passed.
The targeted Rust suites passed 149 tests. A repeat of the automation
engine suite passed 23 tests including one additional case for queued
deliveries, for 150 distinct Rust tests in these suites. Chromium passed
18 scenarios on a new demo instance. The optional agent example was
skipped because no model was configured. Live HTTPS delivery was not tested.
