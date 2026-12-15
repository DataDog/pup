# UEG DSL and Pup Query Reference

Use this reference to construct, narrow, and paginate `pup idp entities query` calls. Inspect the result kind with `pup idp kinds describe <kind>` first; live fields, relations, and operators override examples here.

## Required result scope

Every query selects exactly one top-level kind or one concrete entity ref:

```bash
pup --read-only idp entities query 'kind:service'
pup --read-only idp entities query 'ref:"ref:service:checkout-api"'
```

Do not quote a kind value:

```text
# wrong
kind:"service"

# right
kind:service
```

## Attribute filters

Filter with fields declared by the live kind schema:

```text
kind:service AND owner:payments
kind:incident AND state:active
kind:api_endpoint AND endpoint_is_public:true
kind:service AND active_incidents_count:>0
kind:service AND name:*catalog*
kind:service AND _missing_:owner
```

Only use comparison, wildcard, missing, or negation syntax when the described field advertises a compatible operator and type.

## Your teams' entities

`--owned-by-my-teams` looks up the teams the authenticated user belongs to and
adds `AND (owner:"<handle>" OR ...)` to the query, so there is no need to guess
team handles:

```bash
pup --read-only idp entities list --filter-kind service --owned-by-my-teams \
  --field name,owner,lifecycle,tier --limit 100 --max-results 500
```

`query.owner_teams` lists the handles used, and `next_request.args` carries the
expanded filter, so every page covers the same teams. It matches the `owner`
field only, not `team` or `additional_owners`. Pup stops with an error instead
of returning an empty result when the user belongs to no teams, the kind has no
`owner` field, or the kind's schema cannot be loaded to check for one. The team
lookup needs the `teams_read` permission.

## Relation filters and traversal

Relation names are schema-defined, not inferred from English. Describe the kind, then use the exact relation name:

```text
kind:service AND owner_teams.name:payments
kind:service AND code_locations.repository_id:"github.com/example/checkout-api"
```

Use `--include <relation>` to return a bounded relationship sample. Each normalized relationship includes `count`, `truncated`, and `sample`. Follow an entity from `sample[].ref` with a concrete-ref query, or query the target kind directly for complete enumeration.

### Multi-hop includes

A dotted include path follows one relation per hop. `--include runtime_downstream_services.owner_teams` expands the services a service calls and then each called service's owner teams. Every segment must be a relation of the kind the previous hop reaches; Pup checks each hop against that kind's live schema before querying. Nested samples appear under `sample[].relationships` and exist only for sampled entities; an entity beyond `--relation-limit` has no nested sample.

UEG traverses at most three hops for most kinds and rejects deeper paths. When a question needs more, query the kind an earlier hop reaches and continue from there. Projections stay per kind across hops: `--fields team=name,handle` applies to every team, at any depth. `--edge-fields <path>=...` selects edge values for the last hop of a path. UEG keys edge selections by the kind and relation they start from, so the same relation at two depths shares one selection.

## Boolean logic

Operators are uppercase. Parenthesize alternatives beneath a shared result scope:

```text
# valid
kind:service AND (owner:payments OR team:payments)

# invalid: ambiguous result scope
kind:service OR owner:payments
```

Use `NOT` or the compact negative form only when the live schema and a positive probe show the filter behaves as intended. Relation absence is not a reliable negative filter.

## Quoting and shell safety

Wrap the whole query in shell single quotes. Quote DSL values that contain spaces, punctuation, or refs with double quotes inside it:

```bash
pup --read-only idp entities query \
  'kind:integration.jira.issue AND key:"PAY-123"'
```

Simple identifiers can remain bare: `owner:payments`.

## Free-text matching

A bare term such as `catalog` in `kind:service AND catalog` matches the kind's
searchable fields. `--free-text-match` sets how:

| Mode | Matches | Results |
| --- | --- | --- |
| `partial` | Substrings | Every match, pageable |
| `fuzzy` | Close spellings, tolerating typos | Every match, pageable; `--order-by _similarity:desc` puts the closest first |
| `semantic` | Meaning, on kinds with a semantic index such as `ai_skill` | Only the closest matches, ranked by relevance |

`_similarity` is a sort key, not a field. It ranks the fuzzy match scores of
bare terms and phrases, so Pup requires `--free-text-match fuzzy` and a bare
term such as `paymnts`. UEG also scores `*paymnts*`, but not field values,
negated terms, or other wildcards, and fails the request when no scored term
remains.

Semantic matching returns one page: `--limit` (up to 100) sets how many of the
closest matches come back, and no cursor follows, so Pup rejects `--cursor`,
`--max-results`, and `--order-by` with it. Do not count or inventory with it.
Combine its bare terms only with `AND` and the fields the kind allows for
semantic filtering, such as `team` for `ai_skill`; `OR`, `NOT`, `ref:`, and
other fields fail. UEG enables semantic matching per organization. When it is
off, or the kind has no semantic index, the query fails with a 400 that says
so; use `fuzzy` or `partial` instead.

## Query controls

| Flag | Meaning |
| --- | --- |
| `--field name,owner` | Returned attributes; repeatable or comma-delimited |
| `--fields team=name,handle` | Override fields for an included kind; repeatable; applies to every entity of that kind |
| `--edge-fields runtime_downstream_services=requests_count,error_rate` | Select attributes of an included relationship, returned in `sample[].edge_fields`; the key is an include path |
| `--include owner_teams` | Expanded declared relations; repeatable or comma-delimited; dotted paths such as `owner_teams.users` follow further hops |
| `--order-by field:asc` | Sort; repeatable or comma-delimited |
| `--limit 25` | Result page size, 1–100; default 25 |
| `--max-results 500` | Opt in to successive pages up to 1–10000 entities; conflicts with `--raw` |
| `--cursor <cursor>` | Continue the same query from `page.next_cursor` |
| `--relation-limit 25` | Client-side output sample cap per relationship and depth, 1–500; default 25; does not limit backend expansion |
| `--timeseries-interval 24h` | Lookback for calculated time-window fields; default 1h |
| `--from <time> --to <time>` | Explicit measurement window; conflicts with relative lookback; accepts RFC3339, Unix timestamps, or Pup relative times |
| `--timestamp-format iso` | Return timestamp fields as RFC 3339 UTC strings instead of Unix milliseconds (`millis`, the default) |
| `--owned-by-my-teams` | Keep entities whose `owner` is one of the user's teams; see [your teams' entities](#your-teams-entities) |
| `--scope env=prod` | Scope supported properties of the result kind; repeatable; discover names in field scopes |
| `--include-total-count` | Request a total when the backend can provide one |
| `--free-text-match partial` | Mode for bare terms such as `kind:service AND catalog`; does not change field filters |
| `--experimental` | Include kinds, fields, and relations UEG marks experimental; honored only in Datadog dogfooding organizations; also on `kinds describe`, `facets`, `aggregate`, and `count` |
| `--raw` | Original JSON:API response; prefer normalized output for reasoning |

Request only the fields and relations needed to answer the question. Start with `--limit 25`; widen only after the query is proven useful.

`--fields service=...` can also select the result kind; use it or `--field`, not
both for that kind. Projections are per kind, so a service-to-service include
shares the service field selection. Edge selections require an `--include` that
expands their path. The current HTTP kind schema does not list edge fields; use verified
fields for the deployed API and check that the requested values were returned.

Pup validates explicit entity fields when live schema is available; typos fail
before running the entity query. Schema lookup failures remain recoverable and
produce a warning. `kinds describe` includes descriptions, display properties,
field scopes, and calculation details when supplied by UEG. It reports the
kind's `release_status` and marks only fields and relations whose status differs.
With `--experimental`, it also marks as experimental anything UEG hides without
the opt-in, such as a relation to an experimental kind; those need
`--experimental` in queries too.

## Pagination and completeness

Normalized output contains:

```text
page.limit
page.truncated
page.next_cursor
next_request.args
relationships.<name>.count
relationships.<name>.truncated
relationships.<name>.sample
warnings
server_warnings
```

When `page.truncated` is true and the user needs complete coverage, repeat the identical query and flags with the returned cursor. Do not claim completeness until no next cursor remains. A complete result page does not make a truncated relationship sample complete; query that related kind directly when necessary.

For entity queries, `next_request.args` is a complete argument array after the
`pup` executable. Run it as argv without shell interpolation. It preserves the
effective projections, ordering, matching mode, timestamp format, measurement
window, scopes, org profile, and cursor. With `--owned-by-my-teams`, it carries
the expanded owner filter instead of the flag. Keep the same authentication, `DD_SITE`, and config environment;
credentials are never embedded in the arguments. The query echo records absolute
times as Unix milliseconds.

Entity query output also reports `page.pages_fetched` and `page.stop_reason`:
`end_of_results`, `page_limit` (manual mode), `result_limit` (automatic mode),
or `ranked_results` (semantic matching: the closest matches only, never a
complete inventory).
`--max-results` bounds entities across requests; `--limit` remains the maximum
size of each request. Pup reduces the last page size to fit the remaining budget
without discarding rows. A final empty page is valid. Repeated cursors, empty
nonterminal pages, and later request failures exit unsuccessfully without
presenting a successful partial inventory. Subsequent pages' server warnings
appear in `additional_page_warnings` with their page numbers; `server_warnings`
retains the first page's warnings. Neither paging mode provides snapshot isolation.

`count` on a relationship counts references returned by the server; `truncated`
reports whether Pup shortened that returned sample. It does not prove upstream
completeness. Explicit empty relations retain a zero count. A requested relation
that was omitted or could not be decoded produces a warning; do not interpret it
as no relationships. Preserve any `server_warnings` when explaining limitations.

Returned attributes remain in `fields`, including distinct `name` and
`display_name` values. Relationship samples retain per-edge measurements in
`edge_fields` when supplied by UEG; those belong to the connection, not the entity.

## Time windows and nulls

Some fields are calculated over `--timeseries-interval`. Use durations such as
`1h`, `24h`, `168h`, or `7d`; Pup converts day/week lookbacks to a compatible API
duration. State the window when it affects meaning. `--from`/`--to` affect
supported measurements, not every entity attribute or historical entity state.

Use `--scope` only for schema-declared scopes on the result kind's properties.
See [measurement limitations](footguns.md#time-windows-change-meaning) before
combining scopes, time windows, and runtime edges.

Timestamp fields such as `deployment_deployed_at`, including those of related
entities, return Unix milliseconds by default. Add `--timestamp-format iso` for RFC 3339
UTC strings; `next_request.args` keeps the choice.

Treat `null` or a missing field as unknown/not returned. Only report zero, false, healthy, or no findings when the API explicitly returned evidence for that claim.

## Output modes

Normalized JSON is the reasoning contract. In JSON output it is the envelope's `data`; `metadata.truncated` and `metadata.next_action` say whether and how to continue, even after `--jq`. Global `--jq` expressions target the normalized payload. Use `--raw` only to debug the server contract or access fields the normalized representation intentionally omits.

## Portfolio summaries

`entities facets QUERY --facet field` and `entities aggregate QUERY --group-by
field` reuse the same result-kind DSL. Both accept `--limit`, `--cursor`, and
`--raw`. Aggregate also accepts `--count 'name=filter'`, `--formula
'name=expression'`, and `--order-by name:desc`. Its built-in `count` is the
total within each group; additional counts use the main query plus their
filter. These commands are read-only, including the aggregate endpoint's POST.
Their normalized `results` retain the API's facet or group/metric attributes.

A formula combines count names, numbers, and numeric `--group-by` fields with
`+ - * /` and parentheses, for example `--formula 'unowned_pct=unowned * 100 /
count'`. Its value is returned as another entry in each group's `metrics`, and
`--order-by` can sort by it. A formula cannot reference another formula. A
division by zero returns 0, so check the denominator before reporting a 0
ratio. Count and formula names use letters, digits, and underscores, do not
start with a digit, and have at most 64 characters.

`entities count [FILTER] --kind a,b` counts several kinds in one request. The
filter applies to every kind, so it has no `kind:` or `ref:`; omit it to count
all entities of each kind. With `--distinct field`, each count is the number of
distinct value combinations of those fields, not the number of entities, and a
missing value counts as one combination. UEG
counts 0 instead of failing when the filter or `--distinct` names a field or
relation that a kind lacks, so `warnings` flags each zero from a filtered or
distinct count; confirm the field with `kinds describe` before reporting it.
`count` accepts `--timeseries-interval` (default 1h) or `--from/--to`.

Facet providers may ignore server pagination. Normalized facets cap displayed
values using `--limit` and report `values_returned` and `values_truncated` per
facet. `page.truncated` includes this local sampling. A cursor cannot recover
locally omitted values: use `--raw` to inspect all values returned by the API,
or `aggregate --group-by <field>` for pageable value/count groups. Neither shape
proves that a provider returned its entire possible value vocabulary.

Facets measure window-dependent fields such as `service_health_status` or
`requests_per_second` over `--timeseries-interval` (default 1h) or `--from/--to`;
UEG rejects those fields without a window. Aggregate does not expose time or
scope controls; use fields whose default semantics answer the question.
