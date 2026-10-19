---
description: Build or change Datadog notebook visualizations when widget choice, schema, queries, or validation matter.
---

# Datadog Notebook Widgets

Use `pup notebooks widgets`. Its help and bundled schema catalog are the
runtime contract.

Start with discovery:

- `pup notebooks widgets types` lists notebook-capable types with bundled
  schemas.
- `pup notebooks widgets schema <type>` returns the definition schema and a
  ready-to-edit `template`. Save it with `--no-envelope --jq '.template'`.
- Inspect the relevant command with `--help` immediately before using it.

The dashboard catalog supplies the visualization definition schema. Semantic
widget commands place that definition, including its title, under
`data.attributes.definition`. Notebook presentation state such as `graph_size`,
`time`, and `split_by` sits alongside it in `data.attributes`.

`pup notebooks widgets update --file` accepts a `notebook_widgets` resource,
a canonical flattened `dd-widget` payload, or a bare dashboard-compatible
definition. The projection ID must match the widget being updated. Legacy
notebook cell exports, dashboard layout wrappers, and editor `viz` JSON require
import inside a `dd-widget` Markdown fence with `create`, `replace`, or `append`;
the server owns their migrations and time conversion. Direct widget commands
send JSON patches without reading or rewriting Markdown. For a presentation-only change, send only the
attributes to change:

```json
{"data":{"type":"notebook_widgets","id":"widget_abc","attributes":{"graph_size":"l"}}}
```

A flattened payload can change presentation and definition together. In Markdown,
wrap it in a document-level `dd-widget` fence, preserving the existing widget ID:

```dd-widget
{"id":"widget_abc","graph_size":"l","definition":{"type":"timeseries","title":"CPU by host","requests":[{"q":"avg:system.cpu.user{*}","display_type":"line"}]}}
```

Choose the smallest visualization that answers the question:

- Trend or comparison over time: `timeseries`
- One aggregate or KPI: `query_value`
- Ranked groups: `toplist`; several comparable columns: `query_table`
- Raw matching events: `list_stream`
- Value distribution: `distribution`; density over time: `heatmap`

Examples are starting points; use `schema` for the full shape and replace the
queries with telemetry discovered in the user's environment.

```json
{"type":"timeseries","requests":[{"q":"avg:system.cpu.user{*}","display_type":"line"}]}
```

```json
{"type":"list_stream","requests":[{"query":{"data_source":"logs_stream","query_string":"service:api status:error"},"columns":[{"field":"timestamp","width":"auto"},{"field":"message","width":"full"}],"response_format":"event_list"}]}
```

Follow the selected schema's query style for each request: modern
`queries`/`formulas` or legacy `q`. Let the notebook timeframe apply by default;
set widget `time` for an intentional override. Write template variables directly
as `$service`.

Send the smallest semantic update that expresses the change. Use `notebooks append`
to add widget fences at the end of a notebook, or `notebooks append --section SECTION_ID`
to add them after a section's content and descendants. Use `notebooks replace`,
optionally with `--section SECTION_ID`, for insertion elsewhere, removal, or
reordering within a document or section.

A 2xx notebook write with `invalid_widget` warnings is a saved notebook with
preserved definitions to repair. Warnings appear in Markdown frontmatter and
standard-error guidance, or in JSON `meta.warnings`. Keep its returned notebook
ID and surrounding content. For each warning:

1. Read `meta.widget_id`, `message`, `meta.definition.type`, and `meta.validation_errors`.
2. Fetch that stable ID with `widgets get` and inspect the preserved
   `original_definition` plus validation details.
3. Correct the smallest structural or schema error while preserving the intended
   visualization, query, presentation, and widget ID.
4. Submit the corrected projection with `widgets update`.
5. Re-read the notebook; completion means its warnings are clear and unrelated
   content remains.

With `--output markdown`, Pup keeps saved Markdown on standard output and prints
recovery guidance on standard error. JSON carries diagnostics in `meta.warnings`;
repair guidance in `metadata.warnings` survives `--jq`. A projection
returned by `widgets get` can be edited in place: correct its `original_definition`
and submit it with `widgets update`, preserving the `invalid_widget` wrapper and
validation diagnostics. The server revalidates the definition and restores the
widget when valid.
