# IDP Query Recipes

Choose the question closest to the user's task. Replace every `<placeholder>` with an organization value; `<service-ref>` is a full returned ref such as `ref:service:checkout`. Describe unfamiliar kinds with `pup --read-only idp kinds describe <kind>` and use the live fields and relations. Each recipe returns evidence for the stated question; follow the suggested next step only when the user needs it.

## Which service handles this endpoint?

For an on-call engineer starting with a route and HTTP method: resolve the serving service and its owner before looking for logs or paging a team.

```bash
pup --read-only idp entities query \
  'kind:api_endpoint AND http_route:"<route>" AND http_method:"<method>"' \
  --field http_route,http_method,service_name \
  --include service --fields service=name,owner,contacts \
  --relation-limit 5 --limit 10
```

Use the returned service ref with the service-context or on-call recipe below. A route can match several services; preserve those matches and narrow with a known service or host from the live schema. This establishes routing/ownership context, not the cause of an incident.

## Where is this service's code and who owns it?

For an engineer investigating unfamiliar code: return the service's description, contacts, owning team, system membership, and source locations together.

```bash
pup --read-only idp entities query 'ref:"<service-ref>"' \
  --field name,description,owner,contacts,links \
  --include owner_teams,systems,code_locations \
  --fields team=name,handle \
  --fields code_location=repository_id,path_pattern \
  --relation-limit 5 --limit 1
```

Use service `contacts` for contact channels and returned code locations for repository paths. Follow a system or code-location ref when more detail is needed; do not infer a source-code connection from a similar service name. For responders, use [on-call](#who-is-on-call-for-this-service).

## Which callers could be affected by a change?

For an SRE or service owner investigating a failure or planning a change: find the services that call a shared dependency and their owners. Start with a returned ref for a `service`, `datastore`, `queue`, `external_provider`, or `inferred_service`.

```bash
pup --read-only idp entities query 'ref:"<entity-ref>"' \
  --fields service=name,owner \
  --include runtime_upstream_services \
  --edge-fields runtime_upstream_services=requests_count,error_rate \
  --timeseries-interval 1h --relation-limit 5 --limit 1
```

`runtime_upstream_services` are services observed calling the selected entity. Follow returned caller refs for deeper investigation. Report the window and sampled coverage; this is observed dependency context, not a complete blast radius or proof of causality. See [measurement limitations](footguns.md#time-windows-change-meaning) before interpreting edge values, queue direction, or environment scope.

## Who owns the services this service calls?

For an incident responder whose service depends on a failing call: find the called services and each one's owner teams in one query, then contact the teams whose dependency shows errors.

```bash
pup --read-only idp entities query 'ref:"<service-ref>"' \
  --field name,owner \
  --include runtime_downstream_services.owner_teams \
  --fields team=name,handle \
  --edge-fields runtime_downstream_services=requests_count,error_rate \
  --timeseries-interval 1h --relation-limit 10 --limit 1
```

Each sampled service in `relationships.runtime_downstream_services.sample[]` carries its own `relationships.owner_teams` sample. Nested samples cover only the sampled callees; see [multi-hop includes](ueg-dsl.md#multi-hop-includes). The `--field` selection applies to the called services too, because they share the service kind.

## Which services does our team own?

For an engineering lead: list primary-owned services with lifecycle, tier, and contact information. This query filters `owner`; selecting `additional_owners` does not include services where the team is only an additional owner.

```bash
pup --read-only idp entities query 'kind:service AND owner:"<team-handle>"' \
  --field name,owner,additional_owners,lifecycle,tier,contacts \
  --order-by name:asc --include-total-count \
  --limit 100 --max-results 500
```

Check `page.stop_reason` before calling this a complete inventory. If the result budget is reached, use the returned `next_request.args`; see [pagination](ueg-dsl.md#pagination-and-completeness).

When the user asks about their own teams, let Pup resolve the handles instead of guessing them:

```bash
pup --read-only idp entities list --filter-kind service --owned-by-my-teams \
  --field name,owner,lifecycle,tier,contacts \
  --order-by name:asc --limit 100 --max-results 500
```

`query.owner_teams` lists the teams covered; name them in the answer.

## Which services increased in cost?

For an engineering lead or FinOps partner: review cost changes and estimated savings for a team's primary-owned services.

```bash
pup --read-only idp entities query 'kind:service AND owner:"<team-handle>"' \
  --field name,owner,current_week_cost,previous_week_cost,cost_dollar_weekly_change,potential_monthly_savings \
  --order-by cost_dollar_weekly_change:desc,name:asc \
  --limit 25 --max-results 100
```

Inspect positive changes in the sorted results; see [float filters](footguns.md#float-comparisons). Check [pagination](ueg-dsl.md#pagination-and-completeness) before summarizing the whole team.

The cost fields compare two seven-day periods adjusted for billing-data stability, not calendar weeks. `--timeseries-interval` does not change those periods. Savings are monthly estimates from Cloud Cost Management recommendations; inspect those recommendations before deciding what to change.

## Which services are missing a primary owner?

For a platform engineer cleaning up ownership: find services without the primary `owner` attribute. This does not prove that other ownership metadata or contacts are absent.

```bash
pup --read-only idp entities query 'kind:service AND _missing_:owner' \
  --field name,display_name,owner \
  --limit 25
```

For a count of ownership gaps by lifecycle, use the server-side summary instead of downloading every service:

```bash
pup --read-only idp entities aggregate 'kind:service' \
  --group-by lifecycle --count 'unowned=_missing_:owner' \
  --formula 'unowned_pct=unowned * 100 / count' \
  --order-by unowned_pct:desc --limit 25
```

To size the catalog across kinds in one call:

```bash
pup --read-only idp entities count --kind service,datastore,queue
```

Discover observed values without fetching every service:

```bash
pup --read-only idp entities facets 'kind:service' --facet owner,lifecycle
```

See [portfolio summaries](ueg-dsl.md#portfolio-summaries) for result fields and pagination limits.

## Which services need reliability attention?

For an engineering lead reviewing a team's portfolio: find services with active incidents or breached SLOs and return the counts that explain why they matched.

```bash
pup --read-only idp entities query \
  'kind:service AND owner:"<team-handle>" AND (active_incidents_count:>0 OR breached_slos_count:>0)' \
  --field name,owner,active_incidents_count,breached_slos_count \
  --limit 25
```

Use the returned service names with `pup incidents` or `pup slos` for operational detail. Report null/unknown counts separately; a time flag does not turn these health summaries into historical state.

## Which services are below our scorecard target?

For a platform engineer prioritizing standards work: inspect primary-owned services below a chosen scorecard level. This example uses level 2; choose the threshold meaningful to the organization's scorecards.

```bash
pup --read-only idp entities query \
  'kind:service AND owner:"<team-handle>" AND highest_completed_scorecard_level:<2' \
  --field name,owner,highest_completed_scorecard_level \
  --order-by highest_completed_scorecard_level:asc,name:asc --limit 25
```

Keep the name tie-breaker when paging services with equal levels. Inspect the matching services' scorecard rules before deciding what to remediate. Missing levels are unknown, not level zero; the numeric filter does not include them. Use this service field rather than the deprecated `scorecard_outcome` kind.

## Systems and code locations

```bash
pup --read-only idp entities query 'kind:system AND name:"<system-name>"' \
  --field name,display_name,owner \
  --include services \
  --limit 10
```

```bash
pup --read-only idp entities query \
  'kind:code_location AND repository_id:"github.com/<org>/<repository>"' \
  --field name,repository_id,path_pattern,source \
  --include services,systems,repository \
  --limit 25
```

Use returned refs to walk from a service to a system or code location. Do not infer a code-to-service edge from similar names.

## Incidents, monitors, and SLOs

```bash
pup --read-only idp entities query \
  'kind:incident AND service_names:"<service-name>" AND state:active' \
  --field public_id,title,state,severity,service_names,teams \
  --timeseries-interval 24h \
  --limit 25
```

```bash
pup --read-only idp entities query \
  'kind:monitor AND service_tags:"<service-name>" AND status:"Alert"' \
  --field name,status,monitor_id,service_tags \
  --limit 25
```

```bash
pup --read-only idp entities query \
  'kind:slo AND service_names:"<service-name>" AND state:breached' \
  --field name,state,target_threshold,sli \
  --limit 25
```

After graph discovery, use `pup incidents`, `pup monitors`, or `pup slos` for authoritative product detail.

## Who is on call for this service?

For an incident lead: resolve the owning team and current responders together.

```bash
pup --read-only idp owner "<service-name>"
```

## GitHub pull requests

Scope every pull-request search by repository. Numeric lookups can collide across repositories, and broad author/reviewer searches can exceed backend project-fanout limits:

```bash
pup --read-only idp entities query \
  'kind:integration.github.pull_request AND repository.full_name:"<org>/<repository>" AND number:<number>' \
  --field title,state,number,updated_at,mergeable,changed_files,html_url \
  --include repository,author \
  --limit 10
```

Open work by reviewer:

```bash
pup --read-only idp entities query \
  'kind:integration.github.pull_request AND repository.full_name:"<org>/<repository>" AND reviewer_users.login:"<login>" AND state:open AND draft:false' \
  --field title,state,updated_at,mergeable,changed_files,html_url \
  --include repository,author \
  --limit 25
```

Do not assign PRs to services unless a declared relation in the live schema supports that join.

## Jira work

```bash
pup --read-only idp entities query \
  'kind:integration.jira.issue AND key:"<jira-key>"' \
  --field key,summary,status,status_category,priority,assignee_name,html_url \
  --limit 10
```

Prefer direct fields first; relation includes may fail. Do not infer a service link from project names or text.

## Which public endpoints need security attention?

For a security engineer: list a team's public endpoints with authentication, rate-limit, service, and ownership evidence. Inspect the returned protection values to identify the follow-up work.

```bash
pup --read-only idp entities query \
  'kind:api_endpoint AND service.owner:"<team-handle>" AND endpoint_is_public:true' \
  --field resource_name,http_method,http_route,endpoint_is_public,endpoint_authenticated,endpoint_is_rate_limited,service_name,team_names \
  --include service,teams \
  --limit 25
```

Do not trust the query predicate alone: verify `endpoint_is_public` on every returned row. Live schema-declared booleans may arrive as JSON booleans or as strings (`"true"` / `"false"`). Normalize only those explicit forms; treat null or absent authentication/rate-limit values as unknown, and report only explicit false values as missing controls.

## Security findings

### Which services and owners are affected by this advisory?

For a security engineer routing remediation: find services linked to a library vulnerability advisory and return their owners. Use the advisory identifier recorded by UEG, which may be a GHSA or CVE identifier.

```bash
pup --read-only idp entities query \
  'kind:service AND library_vulnerability.advisory_id:"<advisory-id>"' \
  --field name,owner --order-by name:asc --limit 25
```

For the package, version, and repository evidence behind the advisory:

```bash
pup --read-only idp entities query \
  'kind:library_vulnerability AND advisory_id:"<advisory-id>"' \
  --field severity,advisory_id,package_normalized_name,package_version,services,repository_id,package_decl_filename \
  --limit 25
```

These are reported vulnerability associations, not proof of exploitability. Use the returned finding details with `pup security` for remediation context.

### Repository-scoped security findings

Discover exact deployed kinds first. Representative shapes include:

```bash
pup --read-only idp entities query \
  'kind:secret AND repository_id:"github.com/<org>/<repository>"' \
  --field severity,repository_id \
  --limit 25
```

```bash
pup --read-only idp entities query \
  'kind:source_code_vulnerability AND repository_id:"github.com/<org>/<repository>"' \
  --field severity,finding_type,repository_id,service_name,code_location_filename,package_decl_filename \
  --limit 25
```

Repository association is authoritative for the repository, not necessarily for each service in a monorepo. Route to `pup security` or `pup static-analysis` when the user needs product-specific detail.

## Which Terraform workspaces use a repository?

For a platform engineer with the Terraform integration connected: find the workspaces whose configuration comes from a repository, the directory each runs from, and whether HCP Terraform health assessments are enabled.

```bash
pup --read-only idp entities query \
  'kind:integration.terraform.workspace AND vcs_repo_identifier:"<org>/<repository>"' \
  --field name,vcs_repo_identifier,working_directory,assessments_enabled,last_assessment_result_at \
  --limit 25
```

Do not report drift from this query. Drift lives on assessment results, an experimental kind that UEG does not join to workspaces (it rejects the relationship as not supported), so check drift in HCP Terraform.

## Bounded Kubernetes inventory

Never query all deployments unscoped:

```bash
pup --read-only idp entities query \
  'kind:integration.k8s.deployment AND team:"<team-handle>" AND unavailable_replicas:>0' \
  --field name,team,service,cluster_name,namespace,ready_replicas,replicas_desired,unavailable_replicas,status,html_url \
  --limit 25
```

## Change and deployment context

Start from the service so UEG can return declared change/deployment edges alongside ownership and dependencies:

```bash
pup --read-only idp entities query 'kind:service AND name:"<service-name>"' \
  --field name,display_name,owner,service_health_status \
  --include owner_teams,upstream_services,downstream_services,service_deployments \
  --relation-limit 3 \
  --timeseries-interval 24h \
  --limit 1
```

Use the returned refs to inspect a deployment kind directly. If `kinds describe service` does not declare `service_deployments` in the current tenant, omit it and use the deployment or Kubernetes kind named by the live schema. UEG establishes the declared graph context; product deployment and telemetry commands establish detailed rollout state.

## Experimental kinds

UEG hides kinds, fields, and relations it marks experimental unless the command passes `--experimental`, which UEG honors only in Datadog's dogfooding organizations. Elsewhere these recipes fail because the kind or relation is not available; do not substitute a similarly named kind. Experimental schemas can change, so describe the kind with the same flag first and check its `release_status`:

```bash
pup --read-only idp kinds list --all --experimental --jq '.kinds | map(select(.release_status == "experimental")) | map(.kind)'
pup --read-only idp kinds describe '<kind>' --experimental
```

### Code quality violations for a service

```bash
pup --read-only idp entities query \
  'kind:code_violation AND associated_service:*<service-name>*' \
  --field status,k9_severity,associated_service,repository_id \
  --limit 25 --experimental
```

Label free-text service matching as inferred; repository association is authoritative only for the repository.
