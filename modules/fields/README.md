# fields

Custom fields: a project's administrator defines fields of its issues, whoever edits an issue sets
them, and the query language finds issues by them.

Crate `hub-mod-fields`, `pub struct FieldsModule;`, id `fields`, enabled by default, no dependencies,
no background work. A project without fields shows only the tab Project settings → Custom fields. Its
tests are in `crates/hub-server/tests/fields.rs` and `web/tests/custom-fields.test.ts`.

## Tables

- `fields_field`: a field of a project, with its `key`, name, type (`text`, `number`, `date` or
  `select`), position and whether it is archived. The key and the type never change: saved filters
  contain the key.
- `fields_option`: what a select can be set to, in order.
- `fields_value`: the value of a field on an issue; no row when it has none.

Limits: 50 fields in a project, archived ones among them; 100 options in a field; names of 60
characters; a text of 255.

## Routes

All under `/api/m/fields`. Whoever sees the project reads; its administrators change. Each answers
the project's fields as they are now, archived ones too (`CustomField[]`).

| Route | |
|---|---|
| `GET /projects/{key}/fields` | the fields, their options and how many issues have each |
| `POST /projects/{key}/fields` | `{ name, type, key?, options? }`; the key is made from the name when left out |
| `PATCH /projects/{key}/fields/{id}` | `{ name?, archived?, options? }`; `options` is the whole list, `{ id?, name, archived? }` each |
| `DELETE /projects/{key}/fields/{id}` | deletes an archived field with its values |
| `PUT /projects/{key}/order` | the ids of all the fields, in their new order |

An option that issues have can only be archived: it is no longer offered, and they keep it. A change
goes to the audit log and announces `project.updated`.

## Values

They travel with the issue, in `ext.fields` of `POST /api/issues`, `PATCH /api/issues/{key}` and the
bulk edit, as `{ "<key>": value }`: a text, a number, a day (`YYYY-MM-DD`), the name of an option, or
null to take the value off. A value that does not fit refuses the whole request and names the field. Each
change is an entry `ext:<name>` in the issue's history. The issue shows them in `panels.fields`
(`CustomFieldValue[]`).

People set them on the page of an issue, in the form for a new one, and in the bulk edit when all the
chosen issues are of one project.

## Queries

`cf.<key>`: a text takes `= != in "not in" ~ !~`, a number `= != in "not in" < <= > >=`, a date
`= != < <= > >=`, a select `= != in "not in"`, and all of them `is empty` and `is not empty`. `!=` and
`is empty` find issues only in projects that have the field.

## Tools for agents

`get_fields` lists the fields of a project, `set_fields` sets them on an issue.
