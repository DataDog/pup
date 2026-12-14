---
description: Work with Datadog notebooks, sections, tasks, and widgets using `pup notebooks`.
---

# Datadog Notebooks

Use `pup notebooks`. Its help is the current command contract.

Choose by intent:

- Find, read, or compare notebooks: `search`, `get`, `diff`
- Open a notebook in the default browser: `open`
- Create notebooks: `create`
- Change notebook metadata: `update`
- Replace notebook or section content: `replace`
- Edit interactively with live saves in `$EDITOR`: `editor`, optionally `--section`
- Replace exact prose with match-count checks: `edit`
- Add Markdown to the end of a notebook or section: `append`, optionally `--section`
- Inspect or change document resources by ID: `sections`, `tasks`, `widgets`
- Upload or download notebook images: `images`
- Manage notebook page annotations: `annotations`
- Clear content or remove a section: `remove`, optionally `--section`
- Delete notebooks: `delete`

Inspect the relevant command or group with `--help`. Consult top-level help when
the command family is unclear.

Use JSON task and widget patches for changes to those resources. `tasks` supports
`--checked`/`--unchecked`; `check`, `uncheck`, and `update --text` build JSON patches.
Use `replace` for intentional structural edits, including insertion,
removal, or reordering of widget fences. Full-notebook Markdown includes a title H1
and its notebook ID in frontmatter. `get --include
sections,tasks,widgets` includes related resources in one JSON read. Select
structured output for metadata updates, resource collections, or filtering.
JSON uses Pup's default envelope; use `get --output markdown` to save a document and `--no-envelope` to save a raw JSON:API resource.
`document_revision` is optional advisory UUID context; writes apply to HEAD.

`editor ID` fetches Markdown and opens `$EDITOR` (default: `vi`, or `notepad` on Windows). File saves sync
while the editor runs, and editor exit flushes pending changes. GUI editors need
a waiting command, for example `EDITOR="code --wait"`. Editor sessions write no
stdout and retain the local Markdown path on failure for recovery.

Match notebook metadata to the user's request. A title, timeframe, and content
are sufficient for creation; add tags, templates, or access restrictions when
the task calls for them. Use `create --private` to restrict access to the current user.

Notebook Markdown adds a few conventions to GFM:

- Callouts use `> [!WARNING] Optional label` followed by quoted body lines.
  Types: `NOTE`, `TIP`, `IMPORTANT`, `WARNING`, `CAUTION`, `TARGET`, `CHECK`, `QUESTION`.
- `[label](URL)` stays a link. Bare URLs and `<URL>` can become chips or cards
  when supported; a card needs its own paragraph.
- Mentions use `[@name](https://app.datadoghq.com/organization-settings/users?user_id=ID)`
  or `[@team](https://app.datadoghq.com/organization-settings/teams?team_id=ID)`.
  Use the notebook's site and real IDs; bare `@name` is text.
- Keep `dd-widget`, `mermaid`, and `logs` fences at document level for widgets,
  diagrams, and saved-log JSON. Keep existing IDs and fields you aren't changing.

Preserve exported metadata and reference definitions needed by dropdowns and
other embedded content.

A 2xx notebook write with `invalid_widget` warnings means the notebook was saved
and the invalid definitions were preserved for repair.
Use `--strict` on content writes to reject invalid definitions introduced by the write.
Warnings appear in Markdown frontmatter and concise standard-error guidance, or in JSON
`meta.warnings`. Continue with the same saved notebook using its returned ID.
For each warning, use `meta.widget_id`, `message`, and `meta.definition.type`
to inspect the corresponding `widgets get` projection.
Correct its preserved `original_definition`, submit that projection with
`widgets update`, and re-read the notebook. Completion means the warnings have
cleared and unrelated content is still present.

`update --file` reads a JSON:API metadata patch. `create`, `replace`, and `append`
read Markdown through `--file` or stdin. With `--file-json`, `create` takes a
notebook resource; content commands take an `operations` array with an `op`,
optional `scope`, and `data` (`remove` omits `data`). `replace --title` combines
a title change with a document write. `edit --file-json` accepts 1–100 ordered
`edit` operations; missing sections or wrong match counts reject the batch.
`tasks update --file` and `widgets update --file` read JSON and update the selected
resource. Legacy cell JSON and old command forms are errors; use the documented
replacement rather than assuming compatibility. Content writes return the full
updated notebook, including section-scoped writes and section deletion.
Section reads return only the requested section.
