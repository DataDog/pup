use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use serde::Serialize;

use super::entity_query::{default_fields_for_kind, has_specific_default_fields};
use super::entity_types::{
    KindAttribute, KindCalculation, KindListResponse, KindRelation, KindResource, KindResponse,
    KindScope,
};
use crate::config::Config;
use crate::formatter;
use crate::raw_client;
use crate::util_ext;

const KINDS_PATH: &str = "/api/v2/idp/entity_graph/kinds";

#[derive(Debug, Clone, Serialize)]
struct CuratedKindsResponse {
    categories: Vec<KindCategory>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    custom_kinds: Vec<KindSummary>,
    hints: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct KindCategory {
    name: String,
    description: String,
    kinds: Vec<KindSummary>,
}

#[derive(Debug, Clone, Serialize)]
struct KindSummary {
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    display_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    release_status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    why_use: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    top_fields: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    top_relations: Vec<String>,
}

#[derive(Debug, Serialize)]
struct AllKindsResponse {
    kinds: Vec<KindSummary>,
    count: usize,
}

#[derive(Debug, Serialize)]
struct DescribeKindResponse {
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    display_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    display_name_property: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    release_status: String,
    kind_exists: bool,
    schema_available: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    default_fields: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attributes: Vec<AttributeSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    relations: Vec<RelationSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    examples: Vec<QueryExample>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    hints: Vec<String>,
    caveats: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
struct AttributeSummary {
    name: String,
    data_type: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    operators: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    calculation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    calculation_details: Option<KindCalculation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    scopes: Vec<KindScope>,
    /// Present only when it differs from the kind's release status, or, with
    /// `--experimental`, when UEG hides the field without the opt-in.
    #[serde(skip_serializing_if = "Option::is_none")]
    release_status: Option<String>,
}

#[derive(Debug, Serialize)]
struct RelationSummary {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    target_kind: String,
    /// Present only when it differs from the kind's release status, or, with
    /// `--experimental`, when UEG hides the relation without the opt-in.
    #[serde(skip_serializing_if = "Option::is_none")]
    release_status: Option<String>,
}

#[derive(Debug, Serialize)]
struct QueryExample {
    question: String,
    query: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fields: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    include: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeseries_interval: Option<String>,
}

/// UEG hides experimental kinds, fields, and relations unless a request opts in
/// with this query parameter. UEG honors it only for dogfooding organizations.
pub(super) const EXPERIMENTAL_QUERY: (&str, &str) = ("experimental", "true");

pub(super) fn experimental_query(experimental: bool) -> &'static [(&'static str, &'static str)] {
    if experimental {
        &[EXPERIMENTAL_QUERY]
    } else {
        &[]
    }
}

pub async fn list_kinds(
    cfg: &Config,
    all: bool,
    include_custom: bool,
    include_low_level: bool,
    exclude_integrations: bool,
    experimental: bool,
) -> Result<()> {
    let include_integrations = !exclude_integrations;
    if all || include_custom {
        cfg.validate_auth()?;
        let live = fetch_kinds(cfg, experimental).await?;
        if all {
            let response = build_all_kinds_response(
                live,
                include_custom,
                include_low_level,
                include_integrations,
            );
            return formatter::output_with_meta(cfg, &response, &kind_metadata(response.count));
        }
        let mut response = curated_kinds(include_low_level, include_integrations);
        response.custom_kinds = custom_kind_summaries(&live);
        let meta = kind_metadata(curated_count(&response));
        return formatter::output_with_meta(cfg, &response, &meta);
    }

    let response = curated_kinds(include_low_level, include_integrations);
    formatter::output_with_meta(cfg, &response, &kind_metadata(curated_count(&response)))
}

fn kind_metadata(count: usize) -> formatter::Metadata {
    formatter::Metadata {
        count: Some(count),
        next_action: Some("Inspect a kind with: pup idp kinds describe <kind>".into()),
        ..Default::default()
    }
}

fn curated_count(response: &CuratedKindsResponse) -> usize {
    response
        .categories
        .iter()
        .map(|category| category.kinds.len())
        .sum::<usize>()
        + response.custom_kinds.len()
}

pub async fn describe_kind(
    cfg: &Config,
    kind: &str,
    no_examples: bool,
    experimental: bool,
) -> Result<()> {
    let kind = kind.trim();
    validate_kind_name(kind)?;
    cfg.validate_auth()?;

    let action = format!("failed to describe entity kind {kind:?}");
    let mut response = match fetch_kind(cfg, kind, experimental).await {
        Ok(schema) => describe_response(schema, !no_examples),
        Err(detail_error) if http_status(&detail_error) == Some(404) => {
            let Some(schema) = fetch_kind_from_list(cfg, kind, experimental).await? else {
                return Err(kind_request_error(
                    detail_error,
                    &action,
                    kind,
                    experimental,
                ));
            };
            let mut response = describe_response(schema, !no_examples);
            response.warnings.push(format!(
                "The kind detail endpoint returned 404 for {kind:?}; schema was loaded from the kind list instead."
            ));
            response
        }
        Err(error) => return Err(kind_request_error(error, &action, kind, experimental)),
    };
    if experimental && response.release_status != "experimental" {
        match fetch_kind(cfg, kind, false).await {
            Ok(released) => mark_hidden_without_opt_in(&mut response, &released),
            Err(_) => response.warnings.push(format!(
                "The schema for {kind:?} without --experimental was unavailable, so only release statuses UEG reports are marked."
            )),
        }
    }

    let experimental_flag = if experimental { " --experimental" } else { "" };
    let meta = formatter::Metadata {
        count: Some(response.attributes.len() + response.relations.len()),
        next_action: Some(format!(
            "Query this kind with: pup idp entities query 'kind:{kind}'{experimental_flag}"
        )),
        ..Default::default()
    };
    formatter::output_with_meta(cfg, &response, &meta)
}

pub(super) async fn fetch_kind(
    cfg: &Config,
    kind: &str,
    experimental: bool,
) -> Result<KindResource> {
    validate_kind_name(kind)?;
    let path = format!("{KINDS_PATH}/{}", util_ext::percent_encode(kind));
    let value = raw_client::raw_get(cfg, &path, experimental_query(experimental)).await?;
    let response: KindResponse =
        serde_json::from_value(value).context("failed to decode entity kind schema")?;
    Ok(response.data)
}

async fn fetch_kinds(cfg: &Config, experimental: bool) -> Result<Vec<KindResource>> {
    let value = raw_client::raw_get(cfg, KINDS_PATH, experimental_query(experimental))
        .await
        .context("failed to list Datadog entity kinds")?;
    let response: KindListResponse =
        serde_json::from_value(value).context("failed to decode entity kind list")?;
    Ok(response.data)
}

async fn fetch_kind_from_list(
    cfg: &Config,
    kind: &str,
    experimental: bool,
) -> Result<Option<KindResource>> {
    Ok(fetch_kinds(cfg, experimental)
        .await?
        .into_iter()
        .find(|candidate| candidate.kind() == kind))
}

/// Adds the action to a kind-scoped request error. UEG answers 404 when the
/// organization cannot see a kind, so those errors also explain the
/// experimental opt-in and how to list the kinds that are available.
pub(super) fn kind_request_error(
    error: anyhow::Error,
    action: &str,
    kind: &str,
    experimental: bool,
) -> anyhow::Error {
    if http_status(&error) != Some(404) {
        return error.context(action.to_string());
    }
    let guidance =
        unknown_kind_suggestion(kind).unwrap_or_else(|| hidden_kind_guidance(experimental));
    anyhow::anyhow!("{action}: {error:#}. Kind {kind:?} is not available. {guidance}")
}

/// Like `kind_request_error`, for a request that names several kinds. UEG
/// fails the whole request when it cannot see one of them.
pub(super) fn kinds_request_error(
    error: anyhow::Error,
    action: &str,
    kinds: &[String],
    experimental: bool,
) -> anyhow::Error {
    if let [kind] = kinds {
        return kind_request_error(error, action, kind, experimental);
    }
    if http_status(&error) != Some(404) {
        return error.context(action.to_string());
    }
    let guidance = kinds
        .iter()
        .find_map(|kind| unknown_kind_suggestion(kind))
        .unwrap_or_else(|| hidden_kind_guidance(experimental));
    anyhow::anyhow!("{action}: {error:#}. One of the kinds {kinds:?} is not available. {guidance}")
}

fn hidden_kind_guidance(experimental: bool) -> &'static str {
    if experimental {
        "Passing --experimental did not make it visible to this organization. List available kinds with: pup idp kinds list --all --experimental"
    } else {
        "UEG hides experimental kinds, fields, and relations unless a request passes --experimental, which UEG honors only for Datadog dogfooding organizations. List available kinds with: pup idp kinds list --all"
    }
}

pub(super) fn validate_kind_name(kind: &str) -> Result<()> {
    if kind.is_empty() {
        bail!("kind is required");
    }
    if !kind
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        bail!("invalid kind {kind:?}: use only letters, numbers, dots, underscores, and hyphens");
    }
    Ok(())
}

fn http_status(error: &anyhow::Error) -> Option<u16> {
    error
        .downcast_ref::<raw_client::HttpError>()
        .map(|error| error.status)
}

/// Resolve one hop of the `--include` path `path`: `relation` must be declared
/// by `kind`, whose schema is `schema`.
pub(super) fn include_relation<'a>(
    path: &str,
    kind: &str,
    relation: &str,
    schema: &'a KindResource,
) -> Result<&'a KindRelation> {
    if let Some(declared) = schema.attributes.relations.get(relation) {
        return Ok(declared);
    }
    let is_attribute = schema.attributes.attribute_types.contains_key(relation);
    if path != relation {
        if is_attribute {
            bail!(
                "invalid --include {path:?}: {relation:?} is an attribute of kind {kind:?}, not a relation. Every hop of an include path must be a relation; return the attribute with --fields {kind}={relation}."
            );
        }
        bail!(
            "invalid --include {path:?}: kind {kind:?} has no relation {relation:?}.{}",
            valid_relation_suggestion(&schema.attributes.relations)
        );
    }
    if is_attribute {
        bail!(
            "invalid --include {path:?} for kind {kind:?}: {path:?} is an attribute, not a relation.{}",
            include_attribute_suggestion(kind, path)
        );
    }
    bail!(
        "invalid --include {path:?} for kind {kind:?}: --include only accepts relation names.{}",
        valid_relation_suggestion(&schema.attributes.relations)
    );
}

fn include_attribute_suggestion(kind: &str, include: &str) -> String {
    if kind == "service" {
        return match include {
            "owner" => " Use --field owner to return the owner attribute, or --include owner_teams to expand owner team entities.".into(),
            "contacts" => " Use --field contacts to return service contacts; contacts is not expandable with --include.".into(),
            "links" => " Use --field links to return service links; links is not expandable with --include.".into(),
            "additional_owners" => " Use --field additional_owners to return additional owners; additional_owners is not expandable with --include.".into(),
            _ => format!(" Use --field {include} to return the attribute."),
        };
    }
    format!(" Use --field {include} to return the attribute.")
}

fn valid_relation_suggestion(relations: &BTreeMap<String, KindRelation>) -> String {
    if relations.is_empty() {
        return " This kind has no described relations. Run pup idp kinds describe <kind> to inspect its fields and relations.".into();
    }
    let names = relations.keys().take(6).cloned().collect::<Vec<_>>();
    format!(
        " Valid relations include: {}. Run pup idp kinds describe <kind> for the full schema.",
        names.join(", ")
    )
}

fn build_all_kinds_response(
    kinds: Vec<KindResource>,
    include_custom: bool,
    include_low_level: bool,
    include_integrations: bool,
) -> AllKindsResponse {
    let mut summaries = kinds
        .iter()
        .filter(|kind| include_custom || !kind.kind().starts_with("idp_custom_entities."))
        .filter(|kind| include_low_level || !is_low_level_kind(kind.kind()))
        .filter(|kind| include_integrations || !is_integration_kind(kind.kind()))
        .map(live_kind_summary)
        .collect::<Vec<_>>();
    summaries.sort_by(|left, right| left.kind.cmp(&right.kind));
    AllKindsResponse {
        count: summaries.len(),
        kinds: summaries,
    }
}

fn custom_kind_summaries(kinds: &[KindResource]) -> Vec<KindSummary> {
    let mut summaries = kinds
        .iter()
        .filter(|kind| kind.kind().starts_with("idp_custom_entities."))
        .map(|kind| live_kind_summary_with_limits(kind, 8, 5))
        .collect::<Vec<_>>();
    summaries.sort_by(|left, right| left.kind.cmp(&right.kind));
    summaries
}

fn live_kind_summary(kind: &KindResource) -> KindSummary {
    live_kind_summary_with_limits(kind, 12, 8)
}

fn live_kind_summary_with_limits(
    kind: &KindResource,
    field_limit: usize,
    relation_limit: usize,
) -> KindSummary {
    KindSummary {
        kind: kind.kind().to_string(),
        display_name: kind.attributes.display_name.clone(),
        release_status: kind.attributes.release_status.clone(),
        why_use: String::new(),
        top_fields: kind
            .attributes
            .attribute_types
            .keys()
            .take(field_limit)
            .cloned()
            .collect(),
        top_relations: kind
            .attributes
            .relations
            .keys()
            .take(relation_limit)
            .cloned()
            .collect(),
    }
}

fn describe_response(schema: KindResource, include_examples: bool) -> DescribeKindResponse {
    let kind = schema.kind().to_string();
    let default_fields = default_fields_from_schema(&schema);
    let kind_status = schema.attributes.release_status.as_str();
    let attributes = summarize_attributes(&schema.attributes.attribute_types, kind_status);
    let relations = summarize_relations(&schema.attributes.relations, kind_status);
    let examples = if include_examples {
        examples_for_kind(
            &kind,
            &schema.attributes.attribute_types,
            &schema.attributes.relations,
        )
    } else {
        Vec::new()
    };
    DescribeKindResponse {
        kind: kind.clone(),
        display_name: schema.attributes.display_name,
        description: schema.attributes.description,
        display_name_property: schema.attributes.display.display_name_property,
        release_status: schema.attributes.release_status,
        // Always true now that describe requires live schema; kept for output compatibility.
        kind_exists: true,
        schema_available: true,
        default_fields,
        attributes,
        relations,
        examples,
        hints: hints_for_kind(&kind),
        caveats: common_caveats(),
        warnings: Vec::new(),
    }
}

/// Fields and relations default to their kind's release status, so describe
/// output reports only the ones UEG marks differently, such as an experimental
/// field on a prod kind.
fn status_exception(release_status: &str, kind_status: &str) -> Option<String> {
    let kind_status = if kind_status.is_empty() {
        "prod"
    } else {
        kind_status
    };
    (!release_status.is_empty() && release_status != kind_status)
        .then(|| release_status.to_string())
}

/// UEG reports a relation's own release status but also hides relations whose
/// target kind is experimental, so a relation reported as prod can still need
/// the opt-in. Anything missing from the schema returned without the opt-in
/// is marked experimental.
fn mark_hidden_without_opt_in(response: &mut DescribeKindResponse, released: &KindResource) {
    for attribute in &mut response.attributes {
        if !released
            .attributes
            .attribute_types
            .contains_key(&attribute.name)
        {
            attribute
                .release_status
                .get_or_insert_with(|| "experimental".into());
        }
    }
    for relation in &mut response.relations {
        if !released.attributes.relations.contains_key(&relation.name) {
            relation
                .release_status
                .get_or_insert_with(|| "experimental".into());
        }
    }
}

fn summarize_attributes(
    attributes: &BTreeMap<String, KindAttribute>,
    kind_status: &str,
) -> Vec<AttributeSummary> {
    attributes
        .iter()
        .map(|(name, attribute)| AttributeSummary {
            name: name.clone(),
            data_type: attribute.data_type.clone(),
            operators: operators_for_data_type(&attribute.data_type),
            calculation: attribute
                .calculation
                .as_ref()
                .map(|calculation| calculation.calculation_type.clone())
                .filter(|calculation| !calculation.is_empty()),
            calculation_details: attribute.calculation.clone(),
            scopes: attribute.scopes.clone(),
            release_status: status_exception(&attribute.release_status, kind_status),
        })
        .collect()
}

pub(super) fn default_fields_from_schema(schema: &KindResource) -> Vec<String> {
    let candidates = if has_specific_default_fields(schema.kind()) {
        default_fields_for_kind(schema.kind()).to_vec()
    } else {
        vec![
            schema.attributes.display.display_name_property.as_str(),
            "name",
            "display_name",
            "html_url",
            "ref",
        ]
    };
    let mut fields = Vec::new();
    for field in candidates {
        if schema.attributes.attribute_types.contains_key(field)
            && !fields.iter().any(|existing| existing == field)
        {
            fields.push(field.to_string());
        }
    }
    if fields.is_empty() {
        fields.push("ref".into());
    }
    fields
}

pub(super) fn validate_fields(kind: &str, fields: &[String], schema: &KindResource) -> Result<()> {
    for field in fields {
        if !schema.attributes.attribute_types.contains_key(field) && field != "ref" {
            bail!("unknown field {field:?} for kind {kind:?}; inspect `pup idp kinds describe {kind}` for valid attributes");
        }
    }
    Ok(())
}

fn summarize_relations(
    relations: &BTreeMap<String, KindRelation>,
    kind_status: &str,
) -> Vec<RelationSummary> {
    relations
        .iter()
        .map(|(name, relation)| RelationSummary {
            name: name.clone(),
            target_kind: relation.target_kind.clone(),
            release_status: status_exception(&relation.release_status, kind_status),
        })
        .collect()
}

fn operators_for_data_type(data_type: &str) -> Vec<String> {
    let normalized = data_type.to_ascii_lowercase();
    let operators: &[&str] = if normalized == "map" || normalized.starts_with("map<") {
        &[]
    } else if matches!(normalized.as_str(), "string" | "uuid") {
        &["eq", "exists", "missing", "prefix", "wildcard"]
    } else if normalized.starts_with("list<string>") {
        &["eq", "exists", "missing", "wildcard"]
    } else if normalized.starts_with("list") {
        &["eq", "exists", "missing"]
    } else if matches!(normalized.as_str(), "int" | "double" | "float" | "decimal") {
        &["eq", "gt", "gte", "lt", "lte", "range", "exists", "missing"]
    } else if matches!(normalized.as_str(), "bool" | "boolean")
        || normalized.contains("timestamp")
        || matches!(normalized.as_str(), "date" | "time")
    {
        &["eq", "exists", "missing"]
    } else {
        &["exists", "missing"]
    };
    operators
        .iter()
        .map(|operator| (*operator).into())
        .collect()
}

fn common_caveats() -> Vec<String> {
    vec![
        "Use returned field and relation names exactly. Quoted kind filters like kind:\"service\" are invalid; use kind:service."
            .into(),
    ]
}

fn hints_for_kind(kind: &str) -> Vec<String> {
    let hints: &[&str] = match kind {
        "service" => &[
            "Use service for ownership metadata, contacts, links, descriptions, health, incidents, monitors, SLOs, scorecards, and related operational context.",
            "For Slack/contact/channel questions, request service fields such as contacts, links, owner, team, and additional_owners.",
        ],
        "team" => &[
            "Use team for membership, hierarchy, and ownership identity.",
            "Contact metadata for what a team owns usually lives on service entities. Query services owned by the team and request contacts, links, owner, team, and additional_owners.",
        ],
        "ai_skill" => &["Use ai_skill for agent skill inventory and source lookup. Repository/source fields connect skills back to code."],
        "integration.github.pull_request" => &["When filtering by pull request number, also scope by repository.full_name to avoid repository fanout limits."],
        "github.repository" => &[
            "Native repository reads require hostname and owner.login filters; add name to select one repository.",
            "The GitHub provider can require a separate GitHub app login in addition to Pup's Datadog OAuth session.",
        ],
        "source_code_vulnerability" => &["service_name is useful when populated, but many rows may not be service-attributed. Treat repository-scoped monorepo results as broad fan-in, not exact service ownership."],
        "integration.k8s.deployment" => &["Always scope deployment queries by team or service. Unscoped fleet-wide queries can return very large result sets."],
        "recommended_system" => &["Use recommended_system for system-grouping recommendations."],
        _ => &[],
    };
    hints.iter().map(|hint| (*hint).into()).collect()
}

fn examples_for_kind(
    kind: &str,
    attributes: &BTreeMap<String, KindAttribute>,
    relations: &BTreeMap<String, KindRelation>,
) -> Vec<QueryExample> {
    match kind {
        "service" => vec![
            example(
                "Pre-change service brief",
                "kind:service AND name:catalog-http",
                &[
                    "name",
                    "display_name",
                    "owner",
                    "team",
                    "contacts",
                    "links",
                    "service_health_status",
                    "highest_completed_scorecard_level",
                ],
                &["systems", "code_locations", "current_oncalls"],
                Some("1h"),
            ),
            example(
                "Services owned by a team with active incidents",
                "kind:service AND owner:\"team-x\" AND active_incidents_count:>0",
                &["name", "display_name", "owner", "active_incidents_count"],
                &["owner_teams"],
                Some("1h"),
            ),
            example(
                "Services missing an owner",
                "kind:service AND _missing_:owner",
                &["name", "display_name", "owner"],
                &[],
                None,
            ),
        ],
        "team" => vec![example(
            "Team membership and hierarchy",
            "kind:team AND name:idp",
            &["name", "handle", "description", "user_count"],
            &["users", "parent_teams", "child_teams"],
            None,
        )],
        "system" => vec![example(
            "System member services",
            "kind:system AND name:service-catalog",
            &["name", "display_name", "owner"],
            &["services"],
            None,
        )],
        "ai_skill" => vec![example(
            "AI skills from a repository",
            "kind:ai_skill AND source_repo:dd-source",
            &[
                "name",
                "description",
                "owner",
                "team",
                "source_repo",
                "source_path",
                "source_url",
            ],
            &["repository"],
            None,
        )],
        "incident" => vec![example(
            "Active incidents on a service",
            "kind:incident AND service_names:catalog-http AND state:active",
            &[
                "public_id",
                "title",
                "state",
                "severity",
                "service_names",
                "teams",
            ],
            &[],
            Some("24h"),
        )],
        "github.repository" => vec![example(
            "Read a repository with the native provider's required scope",
            "kind:github.repository AND hostname:github.com AND owner.login:example AND name:checkout",
            &["name", "name_with_owner", "url"],
            &[],
            None,
        )],
        "integration.github.pull_request" => vec![example(
            "Open pull requests by author",
            "kind:integration.github.pull_request AND author.login:octocat AND state:open",
            &[
                "title",
                "state",
                "updated_at",
                "mergeable",
                "changed_files",
                "html_url",
            ],
            &["repository", "author"],
            None,
        )],
        "integration.jira.issue" => vec![example(
            "Jira issue by key",
            "kind:integration.jira.issue AND key:\"SER-2180\"",
            &[
                "key",
                "summary",
                "status",
                "status_category",
                "priority",
                "assignee_name",
                "html_url",
            ],
            &[],
            None,
        )],
        "api_endpoint" => vec![example(
            "Public API endpoints owned by a team",
            "kind:api_endpoint AND service.owner:idp AND endpoint_is_public:true",
            &[
                "resource_name",
                "http_method",
                "http_route",
                "endpoint_is_public",
                "endpoint_authenticated",
                "endpoint_is_rate_limited",
                "service_name",
                "team_names",
            ],
            &["service", "teams"],
            None,
        )],
        "secret" | "iac_misconfiguration" => vec![example(
            "Findings by repository",
            &format!("kind:{kind} AND repository_id:\"github.com/datadog/dd-source\""),
            &["severity", "repository_id"],
            &[],
            None,
        )],
        "integration.k8s.deployment" => vec![example(
            "Kubernetes deployments by team",
            "kind:integration.k8s.deployment AND team:idp",
            &[
                "name",
                "team",
                "service",
                "cluster_name",
                "namespace",
                "available_replicas",
                "ready_replicas",
                "replicas_desired",
                "unavailable_replicas",
                "status",
                "html_url",
            ],
            &[],
            None,
        )],
        _ => generic_examples(kind, attributes, relations),
    }
}

fn generic_examples(
    kind: &str,
    attributes: &BTreeMap<String, KindAttribute>,
    relations: &BTreeMap<String, KindRelation>,
) -> Vec<QueryExample> {
    let fields = default_fields_for_kind(kind)
        .iter()
        .filter(|field| attributes.is_empty() || attributes.contains_key(**field))
        .copied()
        .collect::<Vec<_>>();
    let mut examples = vec![example(
        "List this kind",
        &format!("kind:{kind}"),
        &fields,
        &[],
        None,
    )];
    if attributes.contains_key("name") {
        examples.push(example(
            "Find by name substring",
            &format!("kind:{kind} AND name:*example*"),
            &["name"],
            &[],
            None,
        ));
    }
    if let Some(relation) = relations.keys().next() {
        examples.push(example(
            "Filter through a relation",
            &format!("kind:{kind} AND {relation}.name:*example*"),
            &[],
            &[],
            None,
        ));
    }
    examples
}

fn example(
    question: &str,
    query: &str,
    fields: &[&str],
    include: &[&str],
    timeseries_interval: Option<&str>,
) -> QueryExample {
    QueryExample {
        question: question.into(),
        query: query.into(),
        fields: strings(fields),
        include: strings(include),
        timeseries_interval: timeseries_interval.map(str::to_string),
    }
}

fn curated_kinds(include_low_level: bool, include_integrations: bool) -> CuratedKindsResponse {
    let mut categories = base_categories();
    if include_integrations {
        categories.extend(integration_categories());
    }
    if include_low_level {
        categories.push(category(
            "infrastructure_low_level",
            "Runtime infrastructure kinds. Useful for blast radius but noisy for default discovery.",
            vec![
                summary("deployment", "Deployment", "", &["name", "cluster_name", "namespace"], &["namespaces"]),
                summary("host", "Host", "", &["hostname", "service", "team"], &["services"]),
                summary("pod", "Pod", "", &["name", "service", "namespace"], &["services", "namespace"]),
                summary("namespace", "Namespace", "", &["name"], &["services", "pods"]),
                summary("cluster", "Cluster", "", &["cluster_name", "cluster_id", "node_count"], &[]),
                summary("environment", "Environment", "", &["name"], &[]),
            ],
        ));
    }
    CuratedKindsResponse {
        categories,
        custom_kinds: Vec::new(),
        hints: vec![
            "For contact or channel questions about a team, query the team's owned services and request service fields such as contacts, links, owner, team, and additional_owners.".into(),
            "The integration.github.* and github.* families overlap; prefer integration.github.* for repository and work-mirror data. Use native github.* when check/status graph details are specifically needed.".into(),
            "This index lists kinds UEG releases to every organization. UEG hides experimental kinds; Datadog dogfooding organizations can list them with: pup idp kinds list --all --experimental".into(),
        ],
    }
}

fn base_categories() -> Vec<KindCategory> {
    vec![
        category(
            "core",
            "Primary entity graph anchors agents should usually start with.",
            vec![
                summary("service", "Service", "Core software/service entity with ownership, contacts, links, health, scorecard, dependency, vulnerability, and operational aggregates.", &["name", "display_name", "owner", "team", "tier", "lifecycle", "contacts", "links", "service_health_status"], &["owner_teams", "current_oncalls", "systems", "incidents", "slos", "monitors"]),
                summary("team", "Team", "Ownership and accountability anchor for services, systems, users, and work.", &["name", "handle", "description", "user_count"], &["owned_services", "users", "parent_teams", "child_teams"]),
                summary("user", "User", "People graph node for ownership, review, assignment, and identity workflows.", &["name", "email", "handle", "title"], &["teams"]),
                summary("system", "System", "Groups services and code locations into a product or system boundary.", &["name", "display_name", "owner"], &["services", "code_locations", "current_oncalls"]),
                summary("repository", "Repository", "Connects source ownership and catalog entities to code.", &["name", "display_name", "owner", "definition_github_url"], &["systems", "current_oncalls"]),
                summary("code_location", "Code Location", "Bridge between services or systems and concrete source locations.", &["name", "repository_id", "path_pattern", "source"], &["repository", "services", "systems"]),
            ],
        ),
        category(
            "operations",
            "Health, incident, SLO, monitor, and on-call context.",
            vec![
                summary("incident", "Incident", "Incident state connected to services and teams.", &["public_id", "title", "state", "severity", "service_names", "teams"], &["services"]),
                summary("monitor", "Monitor", "Alerting state connected to service tags and monitor metadata.", &["name", "status", "monitor_id", "service_tags"], &[]),
                summary("slo", "SLO", "Reliability objectives connected to services and teams.", &["name", "state", "target_threshold", "sli"], &["services", "teams"]),
                summary("current_oncall", "Current On-Call", "Current on-call records keyed by provider service id.", &["current_oncall_id", "oncall_service_id", "provider", "user_name", "user_email"], &[]),
                summary("pagerduty_incident", "PagerDuty Incident", "PagerDuty incident state routed through service ownership.", &["title", "status", "pagerduty_incident_id"], &["services"]),
                summary("opsgenie_incident", "Opsgenie Incident", "Opsgenie incident state routed through service ownership.", &["title", "status"], &["services"]),
            ],
        ),
        category(
            "scorecards_governance",
            "Software Catalog governance layer. Scorecard levels are service fields such as highest_completed_scorecard_level, not separate kinds.",
            vec![
                summary("recommended_system", "Recommended System", "System-grouping recommendations for catalog hygiene and ownership cleanup.", &["name", "display_name", "status", "owners", "components", "html_url"], &[]),
                summary("campaign", "Campaign", "Governance campaigns connected to remediation work.", &["title", "status", "status_name"], &[]),
                summary("work", "Work", "Governance and remediation work items.", &["title", "status", "status_name", "assignee_id"], &[]),
            ],
        ),
        category(
            "security_code_quality",
            "Security and code-quality findings connected to ownership.",
            vec![
                summary("library_vulnerability", "Library Vulnerability", "Dependency vulnerabilities with repository id and affected services fields.", &["severity", "repository_id", "services"], &[]),
                summary("source_code_vulnerability", "Source Code Vulnerability", "Code vulnerabilities with repository id and service name fields.", &["severity", "repository_id", "service_name"], &[]),
                summary("secret", "Secret", "Secret-scanning findings by repository.", &["severity", "repository_id"], &[]),
                summary("iac_misconfiguration", "IaC Misconfiguration", "Infrastructure-as-code findings by repository.", &["severity", "repository_id"], &[]),
            ],
        ),
        category(
            "runtime_api_surface",
            "Runtime, API, and product-surface entities.",
            vec![
                summary("api_endpoint", "API Endpoint", "API exposure, authentication, rate-limit, service, and team ownership questions.", &["resource_name", "http_method", "http_route", "endpoint_is_public", "endpoint_authenticated", "endpoint_is_rate_limited", "service_name", "team_names"], &["service", "teams", "apis"]),
                summary("api", "API", "API inventory connected to source and system metadata.", &["name", "display_name"], &["code_locations", "current_oncalls", "systems"]),
                summary("frontend", "Frontend", "Frontend product surface connected to services and monitors.", &["name", "display_name", "owner"], &["services", "monitors"]),
                summary("datastore", "Datastore", "Dependency and blast-radius entity for persistence.", &["name", "display_name"], &["systems", "incidents", "slos", "monitors"]),
                summary("queue", "Queue", "Dependency and blast-radius entity for asynchronous systems.", &["name", "display_name"], &["systems", "current_oncalls", "code_locations"]),
            ],
        ),
    ]
}

fn integration_categories() -> Vec<KindCategory> {
    vec![
        category(
            "agent_native",
            "Agent-facing skills and automation assets connected back to source.",
            vec![summary("ai_skill", "AI Skill", "Agent skill inventory with owner, team, source repository, path, and source URL.", &["name", "description", "owner", "team", "source_repo", "source_path", "source_url", "updated_at"], &["repository"])],
        ),
        category(
            "work_integrations",
            "Third-party work mirrors for pull request, review, Jira, and repository questions.",
            vec![
                summary("integration.github.pull_request", "GitHub Pull Request", "Rich GitHub pull request mirror for work-in-flight reports.", &["title", "state", "updated_at", "mergeable", "changed_files"], &["repository", "author", "reviewer_users", "reviewer_teams", "reviews", "review_threads"]),
                summary("integration.github.repository", "GitHub Repository", "GitHub integration repository mirror.", &["name", "full_name", "owner"], &["pull_requests"]),
                summary("integration.github.user", "GitHub User", "GitHub user identity for authors and reviewers.", &["login", "name"], &["authored_pull_requests", "reviewed_pull_requests"]),
                summary("integration.github.team", "GitHub Team", "GitHub team identity for review routing.", &["name", "slug"], &["reviewing_pull_requests"]),
                summary("integration.jira.issue", "Jira Issue", "Jira work items for daily and team reports.", &["key", "summary", "status", "status_category", "priority", "assignee_name"], &["project", "assignee", "reporter"]),
                summary("integration.jira.project", "Jira Project", "Jira project grouping for issues.", &["key", "name"], &["issues"]),
                summary("integration.jira.user", "Jira User", "Jira identity for assignment and reporting.", &["display_name", "email_address"], &["assigned_issues", "reported_issues"]),
            ],
        ),
        category(
            "infrastructure_integrations",
            "Integration-backed infrastructure entities. Scope these queries narrowly by team, service, repository, or owner.",
            vec![summary("integration.k8s.deployment", "Kubernetes Deployment", "Kubernetes deployment inventory and replica health by team or service. Avoid unscoped queries.", &["name", "team", "service", "cluster_name", "namespace", "available_replicas", "ready_replicas", "replicas_desired", "unavailable_replicas"], &["services"])],
        ),
        category(
            "github_native_secondary",
            "Overlapping GitHub graph family for status and check details. Prefer integration.github.* for repository and work-mirror data.",
            vec![
                summary("github.repository", "GitHub Repository", "Native GitHub repository graph for check and status details.", &["name", "name_with_owner", "url"], &["pull_requests", "owner", "repository_topics"]),
                summary("github.pull_request", "GitHub Pull Request", "Native GitHub pull request graph for check and status details.", &["title", "state", "updated_at"], &["repository", "author", "reviews", "status_check_rollup"]),
                summary("github.commit", "GitHub Commit", "Native GitHub commit graph for check and status details when available.", &["sha", "ref"], &["check_suites", "status", "status_check_rollup"]),
                summary("github.status_check_rollup", "GitHub Status Check Rollup", "", &["id", "state", "ref"], &[]),
            ],
        ),
    ]
}

fn category(name: &str, description: &str, kinds: Vec<KindSummary>) -> KindCategory {
    KindCategory {
        name: name.into(),
        description: description.into(),
        kinds,
    }
}

fn summary(
    kind: &str,
    display_name: &str,
    why_use: &str,
    top_fields: &[&str],
    top_relations: &[&str],
) -> KindSummary {
    KindSummary {
        kind: kind.into(),
        display_name: display_name.into(),
        release_status: String::new(),
        why_use: why_use.into(),
        top_fields: strings(top_fields),
        top_relations: strings(top_relations),
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).into()).collect()
}

fn is_low_level_kind(kind: &str) -> bool {
    matches!(
        kind,
        "deployment" | "host" | "pod" | "container" | "namespace" | "cluster" | "environment"
    )
}

/// Integration-backed and agent-native kinds that `--exclude-integrations`
/// hides. UEG releases these kinds; this is not UEG's experimental status.
fn is_integration_kind(kind: &str) -> bool {
    kind == "ai_skill" || kind.starts_with("integration.") || kind.starts_with("github.")
}

fn unknown_kind_suggestion(kind: &str) -> Option<&'static str> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "github_pr"
        | "github_prs"
        | "github.pullrequest"
        | "github_pull_request"
        | "github_pull_requests" => {
            Some(r#"Did you mean "integration.github.pull_request" or "github.pull_request"?"#)
        }
        "scorecard" | "scorecards" | "scorecard_outcome" | "scorecard_rule"
        | "scorecard_entity" => Some(
            "Scorecard levels are service fields such as highest_completed_scorecard_level; query kind:service instead.",
        ),
        "source_code_vulnerability_secfinding" => Some(r#"Did you mean "source_code_vulnerability"?"#),
        "library_vulnerability_secfinding" => Some(r#"Did you mean "library_vulnerability"?"#),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> KindResource {
        serde_json::from_value(serde_json::json!({
            "id": "service",
            "attributes": {
                "display_name": "Service",
                "attribute_types": {
                    "name": {"dataType": "string"},
                    "owner": {"dataType": "string"},
                    "active_incidents_count": {"dataType": "int", "calculation": {"type": "timeseries"}}
                },
                "relations": {"owner_teams": {"target_kind": "team"}}
            }
        }))
        .unwrap()
    }

    fn curated_kind_names(response: &CuratedKindsResponse) -> Vec<&str> {
        response
            .categories
            .iter()
            .flat_map(|category| &category.kinds)
            .map(|summary| summary.kind.as_str())
            .collect()
    }

    #[test]
    fn curated_list_filters_optional_categories() {
        let default = curated_kinds(false, true);
        assert!(curated_kind_names(&default).contains(&"service"));
        assert!(default
            .categories
            .iter()
            .any(|category| category.name == "agent_native"));
        assert!(!default
            .categories
            .iter()
            .any(|category| category.name == "infrastructure_low_level"));

        let filtered = curated_kinds(true, false);
        assert!(filtered
            .categories
            .iter()
            .any(|category| category.name == "infrastructure_low_level"));
        assert!(!filtered
            .categories
            .iter()
            .any(|category| category.name == "agent_native"));
    }

    #[test]
    fn curated_list_offers_only_kinds_every_org_can_query() {
        let everything = curated_kinds(true, true);
        let kinds = curated_kind_names(&everything);
        // UEG removed these kinds or marks them experimental, which hides them.
        for hidden in [
            "scorecard_outcome",
            "scorecard_rule",
            "scorecard_entity",
            "source_code_vulnerability_secfinding",
            "code_violation",
            "container",
        ] {
            assert!(!kinds.contains(&hidden), "{hidden} should not be curated");
        }
        let ai_skill = everything
            .categories
            .iter()
            .flat_map(|category| &category.kinds)
            .find(|summary| summary.kind == "ai_skill")
            .unwrap();
        assert!(!ai_skill
            .top_fields
            .iter()
            .any(|field| field == "scope" || field == "tags"));
        assert!(everything
            .hints
            .iter()
            .any(|hint| hint.contains("--all --experimental")));
    }

    #[test]
    fn describe_summarizes_schema_and_operators() {
        let response = describe_response(schema(), true);
        assert!(response.schema_available);
        assert!(response.release_status.is_empty());
        assert_eq!(response.relations[0].name, "owner_teams");
        let numeric = response
            .attributes
            .iter()
            .find(|attribute| attribute.name == "active_incidents_count")
            .unwrap();
        assert!(numeric.operators.contains(&"gte".into()));
        assert_eq!(numeric.calculation.as_deref(), Some("timeseries"));
        assert!(!response.examples.is_empty());
    }

    #[test]
    fn discovery_preserves_meaning_and_unfamiliar_kind_identity() {
        let schema: KindResource = serde_json::from_value(serde_json::json!({
            "id": "custom_widget", "attributes": {
                "description": "A deployed widget", "display": {"display_name_property": "label"},
                "attribute_types": {
                    "label": {"dataType": "string"},
                    "requests": {"dataType": "int", "scopes": [{"name": "env"}],
                        "calculation": {"type": "aggregation", "relation": "services", "query": "state:active", "by": "count"}}
                }
            }
        })).unwrap();
        assert_eq!(default_fields_from_schema(&schema), vec!["label"]);
        assert!(validate_fields("custom_widget", &["requests".into()], &schema).is_ok());
        assert!(validate_fields("custom_widget", &["requestz".into()], &schema).is_err());
        let described = describe_response(schema, false);
        assert_eq!(described.description, "A deployed widget");
        assert_eq!(described.display_name_property, "label");
        let field = described
            .attributes
            .iter()
            .find(|field| field.name == "requests")
            .unwrap();
        assert_eq!(field.scopes[0].name, "env");
        assert_eq!(
            field
                .calculation_details
                .as_ref()
                .unwrap()
                .relation
                .as_deref(),
            Some("services")
        );
    }

    #[test]
    fn include_validation_distinguishes_attributes_and_relations() {
        let schema = schema();
        let relation = include_relation("owner_teams", "service", "owner_teams", &schema).unwrap();
        assert_eq!(relation.target_kind, "team");
        let error = include_relation("owner", "service", "owner", &schema).unwrap_err();
        assert!(error.to_string().contains("attribute, not a relation"));
        let error = include_relation("unknown", "service", "unknown", &schema).unwrap_err();
        assert!(error
            .to_string()
            .contains("Valid relations include: owner_teams"));
    }

    #[test]
    fn include_validation_names_the_hop_of_a_dotted_path() {
        let schema = schema();
        let error = include_relation("owner_teams.owner", "team", "owner", &schema)
            .unwrap_err()
            .to_string();
        assert!(error.contains(r#"invalid --include "owner_teams.owner""#));
        assert!(error.contains(r#""owner" is an attribute of kind "team""#));
        assert!(error.contains("--fields team=owner"));
        let error = include_relation("owner_teams.unknown", "team", "unknown", &schema)
            .unwrap_err()
            .to_string();
        assert!(error.contains(r#"kind "team" has no relation "unknown""#));
        assert!(error.contains("Valid relations include: owner_teams"));
    }

    #[test]
    fn validates_kind_names() {
        assert!(validate_kind_name("integration.github.pull_request").is_ok());
        assert!(validate_kind_name("").is_err());
        assert!(validate_kind_name("service/../../secret").is_err());
    }

    #[test]
    fn describe_reports_kind_status_and_only_differing_field_statuses() {
        let prod: KindResource = serde_json::from_value(serde_json::json!({
            "id": "host",
            "attributes": {
                "release_status": "prod",
                "attribute_types": {
                    "name": {"dataType": "string", "release_status": "prod"},
                    "preview_field": {"dataType": "string", "release_status": "experimental"}
                },
                "relations": {
                    "services": {"target_kind": "service"},
                    "aws_ec2_instance": {
                        "target_kind": "aws.ec2_instance",
                        "release_status": "experimental"
                    }
                }
            }
        }))
        .unwrap();
        let described = describe_response(prod, false);
        assert_eq!(described.release_status, "prod");
        let status = |name: &str| {
            described
                .attributes
                .iter()
                .find(|field| field.name == name)
                .unwrap()
                .release_status
                .clone()
        };
        assert_eq!(status("name"), None);
        assert_eq!(status("preview_field").as_deref(), Some("experimental"));
        let relation_status = |name: &str| {
            described
                .relations
                .iter()
                .find(|relation| relation.name == name)
                .unwrap()
                .release_status
                .clone()
        };
        assert_eq!(relation_status("services"), None);
        assert_eq!(
            relation_status("aws_ec2_instance").as_deref(),
            Some("experimental")
        );

        // Fields inherit an experimental kind's status, so they are not repeated.
        let experimental: KindResource = serde_json::from_value(serde_json::json!({
            "id": "code_violation",
            "attributes": {
                "release_status": "experimental",
                "attribute_types": {"status": {"dataType": "string", "release_status": "experimental"}}
            }
        }))
        .unwrap();
        let described = describe_response(experimental, false);
        assert_eq!(described.release_status, "experimental");
        assert_eq!(described.attributes[0].release_status, None);
        let json = serde_json::to_value(&described).unwrap();
        assert!(json["attributes"][0].get("release_status").is_none());
    }

    #[test]
    fn describe_marks_what_only_the_opt_in_reveals() {
        // Shaped like staging's host schema: UEG reports `containers` as prod
        // but hides it without the opt-in, because the container kind is experimental.
        let opted_in: KindResource = serde_json::from_value(serde_json::json!({
            "id": "host",
            "attributes": {
                "release_status": "prod",
                "attribute_types": {
                    "name": {"dataType": "string", "release_status": "prod"},
                    "preview_field": {"dataType": "string", "release_status": "prod"}
                },
                "relations": {
                    "aws_ec2_instance": {"target_kind": "aws.ec2_instance", "release_status": "experimental"},
                    "containers": {"target_kind": "container", "release_status": "prod"},
                    "services": {"target_kind": "service", "release_status": "prod"}
                }
            }
        }))
        .unwrap();
        let released: KindResource = serde_json::from_value(serde_json::json!({
            "id": "host",
            "attributes": {
                "release_status": "prod",
                "attribute_types": {"name": {"dataType": "string", "release_status": "prod"}},
                "relations": {"services": {"target_kind": "service", "release_status": "prod"}}
            }
        }))
        .unwrap();

        let mut described = describe_response(opted_in, false);
        mark_hidden_without_opt_in(&mut described, &released);

        let relations: Vec<_> = described
            .relations
            .iter()
            .map(|relation| (relation.name.as_str(), relation.release_status.as_deref()))
            .collect();
        assert_eq!(
            relations,
            [
                ("aws_ec2_instance", Some("experimental")),
                ("containers", Some("experimental")),
                ("services", None)
            ]
        );
        let fields: Vec<_> = described
            .attributes
            .iter()
            .map(|field| (field.name.as_str(), field.release_status.as_deref()))
            .collect();
        assert_eq!(
            fields,
            [("name", None), ("preview_field", Some("experimental"))]
        );
    }

    #[test]
    fn all_kinds_filters_custom_low_level_and_integrations() {
        let kinds: KindListResponse = serde_json::from_value(serde_json::json!({
            "data": [
                {"id": "service", "attributes": {"release_status": "prod"}},
                {"id": "code_violation", "attributes": {"release_status": "experimental"}},
                {"id": "pod", "attributes": {}},
                {"id": "integration.github.pull_request", "attributes": {}},
                {"id": "idp_custom_entities.widget", "attributes": {}}
            ]
        }))
        .unwrap();
        let response = build_all_kinds_response(kinds.data.clone(), false, false, false);
        let names: Vec<_> = response
            .kinds
            .iter()
            .map(|kind| kind.kind.as_str())
            .collect();
        assert_eq!(names, ["code_violation", "service"]);
        assert_eq!(response.kinds[0].release_status, "experimental");
        assert_eq!(response.kinds[1].release_status, "prod");

        let response = build_all_kinds_response(kinds.data, true, true, true);
        assert_eq!(response.count, 5);
    }

    #[test]
    fn unavailable_kind_errors_explain_the_experimental_opt_in() {
        let not_found = || -> anyhow::Error {
            raw_client::HttpError {
                status: 404,
                method: "GET".into(),
                url: "https://api.datadoghq.com/api/v2/idp/entity_graph/kinds/code_violation"
                    .into(),
                body: r#"{"errors":[{"status":"404","title":"Not Found"}]}"#.into(),
                rate_limit: None,
            }
            .into()
        };
        let message =
            kind_request_error(not_found(), "failed", "code_violation", false).to_string();
        assert!(message.contains("HTTP 404"), "{message}");
        assert!(
            message.contains("Kind \"code_violation\" is not available"),
            "{message}"
        );
        assert!(message.contains("passes --experimental"), "{message}");
        assert!(message.contains("pup idp kinds list --all"), "{message}");

        let message = kind_request_error(not_found(), "failed", "code_violation", true).to_string();
        assert!(
            message.contains("Passing --experimental did not make it visible"),
            "{message}"
        );
        assert!(message.contains("--all --experimental"), "{message}");

        // Known stale kind names point to their replacement instead.
        let message =
            kind_request_error(not_found(), "failed", "scorecard_outcome", false).to_string();
        assert!(
            message.contains("highest_completed_scorecard_level"),
            "{message}"
        );
        assert!(!message.contains("--experimental"), "{message}");
        let message = kind_request_error(
            not_found(),
            "failed",
            "source_code_vulnerability_secfinding",
            false,
        )
        .to_string();
        assert!(
            message.contains("Did you mean \"source_code_vulnerability\"?"),
            "{message}"
        );

        // Other failures keep their typed error and gain only the action.
        let server_error: anyhow::Error = raw_client::HttpError {
            status: 500,
            method: "GET".into(),
            url: "https://api.datadoghq.com/api/v2/idp/entity_graph/entities".into(),
            body: "unavailable".into(),
            rate_limit: None,
        }
        .into();
        let error = kind_request_error(server_error, "failed to query", "service", false);
        assert_eq!(http_status(&error), Some(500));
        assert!(!format!("{error:#}").contains("--experimental"));
    }

    #[test]
    fn unavailable_kind_errors_cover_requests_for_several_kinds() {
        let error = |status: u16| -> anyhow::Error {
            raw_client::HttpError {
                status,
                method: "GET".into(),
                url: "https://api.datadoghq.com/api/v2/idp/entity_graph/kind_counts".into(),
                body:
                    r#"{"errors":[{"status":"404","title":"kind not supported: code_violation"}]}"#
                        .into(),
                rate_limit: None,
            }
            .into()
        };
        let kinds =
            |names: &[&str]| -> Vec<String> { names.iter().map(|name| name.to_string()).collect() };

        let message = kinds_request_error(
            error(404),
            "failed",
            &kinds(&["service", "code_violation"]),
            false,
        )
        .to_string();
        assert!(message.contains("kind not supported"), "{message}");
        assert!(
            message.contains(r#"One of the kinds ["service", "code_violation"] is not available"#),
            "{message}"
        );
        assert!(message.contains("passes --experimental"), "{message}");

        let message = kinds_request_error(
            error(404),
            "failed",
            &kinds(&["service", "code_violation"]),
            true,
        )
        .to_string();
        assert!(
            message.contains("Passing --experimental did not make it visible"),
            "{message}"
        );

        // A known stale name among the kinds points to its replacement.
        let message = kinds_request_error(
            error(404),
            "failed",
            &kinds(&["service", "scorecard"]),
            false,
        )
        .to_string();
        assert!(
            message.contains("highest_completed_scorecard_level"),
            "{message}"
        );
        assert!(!message.contains("--experimental"), "{message}");

        // One kind gets the kind-specific message.
        let message = kinds_request_error(error(404), "failed", &kinds(&["code_violation"]), false)
            .to_string();
        assert!(
            message.contains("Kind \"code_violation\" is not available"),
            "{message}"
        );

        // Other failures keep their typed error and gain only the action.
        let error = kinds_request_error(
            error(500),
            "failed to count",
            &kinds(&["service", "team"]),
            false,
        );
        assert_eq!(http_status(&error), Some(500));
        assert!(!format!("{error:#}").contains("--experimental"));
    }

    #[tokio::test]
    async fn fetch_kind_uses_detail_endpoint() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/service")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"service","attributes":{"display_name":"Service","attribute_types":{},"relations":{}}}}"#,
            )
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let kind = fetch_kind(&cfg, "service", false).await.unwrap();

        assert_eq!(kind.kind(), "service");
        assert_eq!(kind.attributes.display_name, "Service");
        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn fetch_kind_sends_experimental_opt_in() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/code_violation")
            .match_query(mockito::Matcher::UrlEncoded(
                "experimental".into(),
                "true".into(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"code_violation","attributes":{"release_status":"experimental","attribute_types":{"status":{"dataType":"string","release_status":"experimental"}}}}}"#,
            )
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let kind = fetch_kind(&cfg, "code_violation", true).await.unwrap();

        assert_eq!(kind.attributes.release_status, "experimental");
        assert_eq!(
            kind.attributes.attribute_types["status"].release_status,
            "experimental"
        );
        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn fetch_kind_rejects_malformed_responses() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/service")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"unexpected":true}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let error = fetch_kind(&cfg, "service", false).await.unwrap_err();

        assert!(error
            .to_string()
            .contains("failed to decode entity kind schema"));
        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn list_kinds_fetches_live_inventory_for_all() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", KINDS_PATH)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":[{"id":"service","attributes":{"display_name":"Service","attribute_types":{"name":{"dataType":"string"}},"relations":{}}}]}"#,
            )
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        list_kinds(&cfg, true, false, false, false, false)
            .await
            .unwrap();

        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn list_kinds_sends_experimental_opt_in_for_all() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", KINDS_PATH)
            .match_query(mockito::Matcher::UrlEncoded(
                "experimental".into(),
                "true".into(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":[{"id":"code_violation","attributes":{"release_status":"experimental"}}]}"#,
            )
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        list_kinds(&cfg, true, false, false, false, true)
            .await
            .unwrap();

        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn describe_kind_falls_back_to_live_kind_list_after_404() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let detail = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/service")
            .with_status(404)
            .with_body("not found")
            .create_async()
            .await;
        let list = server
            .mock("GET", KINDS_PATH)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":[{"id":"service","attributes":{"display_name":"Service","attribute_types":{"name":{"dataType":"string"}},"relations":{}}}]}"#,
            )
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        describe_kind(&cfg, "service", false, false).await.unwrap();

        detail.assert_async().await;
        list.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn describe_kind_explains_hidden_experimental_kinds() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        // UEG answers 404 and leaves the kind out of the list unless the request opts in.
        let detail = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/code_violation")
            .match_query(mockito::Matcher::Missing)
            .with_status(404)
            .with_body(r#"{"errors":[{"status":"404","title":"Not Found"}]}"#)
            .create_async()
            .await;
        let list = server
            .mock("GET", KINDS_PATH)
            .match_query(mockito::Matcher::Missing)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[{"id":"service","attributes":{}}]}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let error = describe_kind(&cfg, "code_violation", false, false)
            .await
            .unwrap_err()
            .to_string();

        assert!(
            error.starts_with("failed to describe entity kind \"code_violation\""),
            "{error}"
        );
        assert!(error.contains("passes --experimental"), "{error}");
        assert!(
            !error.contains("does not mean the kind is invalid"),
            "{error}"
        );
        detail.assert_async().await;
        list.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn describe_kind_reports_list_failures_instead_of_curated_guesses() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let detail = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/service")
            .with_status(404)
            .with_body("not found")
            .create_async()
            .await;
        let list = server
            .mock("GET", KINDS_PATH)
            .with_status(503)
            .with_body("kind list unavailable")
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let error = describe_kind(&cfg, "service", false, false)
            .await
            .unwrap_err();

        assert!(format!("{error:#}").contains("failed to list Datadog entity kinds"));
        assert!(format!("{error:#}").contains("HTTP 503"));
        detail.assert_async().await;
        list.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn describe_kind_errors_for_unknown_kind_even_with_opt_in() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let opted_in = || mockito::Matcher::UrlEncoded("experimental".into(), "true".into());
        let detail = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/unknown")
            .match_query(opted_in())
            .with_status(404)
            .with_body("not found")
            .create_async()
            .await;
        let list = server
            .mock("GET", KINDS_PATH)
            .match_query(opted_in())
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[]}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let error = describe_kind(&cfg, "unknown", false, true)
            .await
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("failed to describe entity kind \"unknown\""),
            "{error}"
        );
        assert!(
            error.contains("Passing --experimental did not make it visible"),
            "{error}"
        );
        detail.assert_async().await;
        list.assert_async().await;
        crate::test_support::cleanup_env();
    }
}
