# automation

Rules of a project that change an issue by themselves: *when* something happens to it, *only if* it
meets a query, *then* change it.

Crate `hub-mod-automation`, `pub struct AutomationModule;`, id `automation`, enabled by default, no
dependencies. A project without rules costs nothing. The screen is Project settings → Automation.

| | |
| --- | --- |
| When | an issue is created; its status changes, to any or to one; one of the chosen fields changes; a comment is added |
| Only if | a query, as in search; empty for every issue. It is asked when the rule runs, of the issue as it is then |
| Then | status, assignee (a person, the reporter, nobody), priority, labels to add, labels to remove, a comment; each at most once |

## What to expect of a rule

- **It acts as whoever saved it last**, with the rights they have in the project's organization at that
  moment. Every save makes the person who saves that one, the switch in the list included. The issue's
  history names "Automation".
- **It never sets off another rule**, and neither does what the Jira module reads in. What a rule changes
  goes to Jira like any other change.
- **It acts once on each event**, also when the server stops half-way: the change of the issue, the entry in
  the log and the mark that the event is dealt with are one transaction.
- **Nothing is caught up.** What happens while the rule, the module, the project (archived) or the
  organization (frozen) is switched off stays as it is.
- **One rule acts on each issue of a bulk change**, so a change of hundreds of issues can bring people
  hundreds of notifications and e-mails. The form says so.
- **It does not see the moves TeamHub makes itself.** A rule that waits for the field Sprint or Fix version
  is not set off when a sprint is closed or deleted, when a version is released with open issues, or when
  subtasks follow their parent into another sprint: those moves are in the issues' history, but no event
  tells of them. The form says so beside the two fields.

## When it fails

A run that fails changes nothing and is in the log with its reason; the rule goes on with the next event.
It is switched off after five failures in a row, and at once when whoever saved it last can no longer
change issues in the project. The list then says why, and the project's administrators get a notification
that leads there. That notification is not sent by e-mail. Switching the rule on checks it whole again and
starts its count of failures anew.

A condition that names a status fails when the status is renamed, and a status with a workflow can refuse
a move the rule asks for.

## Routes

All under `/api/m/automation`. Whoever sees the project reads its rules and their logs; its administrators
change them. A project or a rule the caller may not see answers 404, and so does a project that has
switched the module off. Types are exported to `web/src/bindings/Automation*.ts`.

| Route | |
| --- | --- |
| `GET /projects/{key}/rules` | the rules, `AutomationRule[]` |
| `POST /projects/{key}/rules` | a new rule from `AutomationRuleInput`; a project has at most 50 (409) |
| `PATCH /rules/{id}` | changes what the body names |
| `DELETE /rules/{id}` | the rule goes with its log |
| `GET /rules/{id}/runs` | the 100 newest entries of its log, `AutomationRun[]` |

An issue that does not meet the condition leaves no entry in the log. Entries are kept for 30 days.

A rule that could not work is refused with 400, and the error's `code` names the part that is wrong:
`rule_name`, `rule_trigger`, `rule_condition`, `rule_actions`, or the action: `rule_status`,
`rule_assignee`, `rule_priority`, `rule_add_labels`, `rule_remove_labels`, `rule_comment`.
