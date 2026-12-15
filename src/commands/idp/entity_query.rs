use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde_json::Value;

use super::entity_kinds::{
    default_fields_from_schema, fetch_kind, include_relation, kind_request_error, validate_fields,
    validate_kind_name, EXPERIMENTAL_QUERY,
};
use super::entity_types::{
    EntitiesResponse, EntityIdentity, EntityRelationship, EntityResource, KindResource,
    NextRequest, NormalizedEntitiesResponse, NormalizedEntity, NormalizedPage, QueryEcho,
    RelatedEntity, RelationshipSummary, ResourceIdentifier, ServerPageWarnings,
};
use crate::config::Config;
use crate::formatter;
use crate::raw_client;

pub(super) const ENTITIES_PATH: &str = "/api/v2/idp/entity_graph/entities";
pub(super) const MAX_PAGE_LIMIT: usize = 100;
const TEAMS_PATH: &str = "/api/v2/team";
const TEAMS_PAGE_SIZE: usize = 100;
/// Stop resolving the caller's teams after this many pages rather than loop forever.
const MAX_TEAM_PAGES: usize = 10;
/// UEG's pseudo-field for ranking fuzzy matches by their match score.
const SIMILARITY_ORDER_FIELD: &str = "_similarity";
const MAX_RELATION_LIMIT: usize = 500;
const MAX_RESULTS: usize = 10_000;

#[derive(Debug, Clone)]
pub struct EntityQueryOptions {
    pub query: String,
    pub fields: Vec<String>,
    pub fields_by_kind: Vec<String>,
    pub generated_fields: Vec<String>,
    pub edge_fields: Vec<String>,
    pub include: Vec<String>,
    pub order_by: Vec<String>,
    pub limit: usize,
    pub max_results: Option<usize>,
    pub cursor: Option<String>,
    pub free_text_match: Option<String>,
    pub include_total_count: bool,
    pub timeseries_interval: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub timestamp_format: Option<String>,
    pub owned_by_my_teams: bool,
    pub scopes: Vec<String>,
    pub relation_limit: usize,
    pub experimental: bool,
    pub raw: bool,
}

#[derive(Debug, Clone)]
struct NormalizedQueryOptions {
    query: String,
    kind: String,
    fields: Vec<String>,
    explicit_fields: bool,
    fields_by_kind: BTreeMap<String, Vec<String>>,
    /// The fields that pup chose for each kind on an earlier page. Pup sends
    /// them without validation, and validates only the fields the caller chose.
    generated_fields: BTreeMap<String, Vec<String>>,
    edge_fields: BTreeMap<String, Vec<String>>,
    include: Vec<String>,
    order_by: Vec<String>,
    limit: usize,
    max_results: Option<usize>,
    cursor: Option<String>,
    free_text_match: Option<String>,
    include_total_count: bool,
    time: QueryTime,
    timestamp_format: Option<String>,
    owned_by_my_teams: bool,
    /// Team handles the query was narrowed to by --owned-by-my-teams.
    owner_teams: Vec<String>,
    scopes: BTreeMap<String, String>,
    relation_limit: usize,
    experimental: bool,
    raw: bool,
}

impl NormalizedQueryOptions {
    /// The fields requested for the result kind: the ones pup chose on an
    /// earlier page, then the caller's.
    fn result_fields(&self) -> Vec<String> {
        merge_fields(self.generated_fields.get(&self.kind), &self.fields)
    }

    /// The fields requested for each related kind, merged the same way.
    fn related_fields(&self) -> BTreeMap<String, Vec<String>> {
        let mut related: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (kind, fields) in self.generated_fields.iter().chain(&self.fields_by_kind) {
            if *kind != self.kind {
                let merged = merge_fields(related.get(kind), fields);
                related.insert(kind.clone(), merged);
            }
        }
        related
    }

    /// The fields of `kind` that the caller chose.
    fn chosen_fields(&self, kind: &str) -> &[String] {
        if kind != self.kind {
            self.fields_by_kind.get(kind).map_or(&[], Vec::as_slice)
        } else if self.explicit_fields {
            &self.fields
        } else {
            &[]
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct QueryTime {
    pub past: Option<String>,
    pub start: Option<i64>,
    pub end: Option<i64>,
}

impl QueryTime {
    /// UEG's `time[...]` parameters for this window.
    pub(super) fn params(&self) -> Vec<(String, String)> {
        let mut params = Vec::new();
        if let Some(past) = &self.past {
            params.push(("time[past]".into(), past.clone()));
        }
        if let Some(start) = self.start {
            params.push(("time[start]".into(), start.to_string()));
        }
        if let Some(end) = self.end {
            params.push(("time[end]".into(), end.to_string()));
        }
        params
    }
}

/// Build a kind-scoped entity query for the list/search convenience commands.
///
/// The explicit kind is validated before interpolation so query operators cannot
/// escape the `kind:<kind>` scope. Search expressions are parenthesized to keep
/// top-level OR alternatives beneath that scope.
pub fn build_scoped_query(kind: &str, filter: Option<&str>) -> Result<String> {
    let kind = kind.trim();
    validate_kind_name(kind).context("invalid --filter-kind")?;

    let Some(filter) = filter else {
        return Ok(format!("kind:{kind}"));
    };
    let filter = filter.trim();
    if filter.is_empty() {
        bail!("--query cannot be blank");
    }
    Ok(format!("kind:{kind} AND ({filter})"))
}

pub async fn query_entities(cfg: &Config, options: EntityQueryOptions) -> Result<()> {
    let mut options = normalize_options(options)?;
    let mut warnings = Vec::new();
    let hops = prepare_query(cfg, &mut options, &mut warnings).await?;
    if options.owned_by_my_teams {
        let teams = current_user_team_handles(cfg).await?;
        options.query = scope_to_owners(&options.query, &teams);
        options.owner_teams = teams;
    }

    let query_pairs = entity_query_params(&options, &hops);
    if options.raw {
        let raw = fetch_entity_page(cfg, &options, &query_pairs).await?;
        for warning in &warnings {
            eprintln!("Warning: {warning}");
        }
        return formatter::format_and_print(&raw, &cfg.output_format, cfg.jq.as_deref());
    }

    let mut normalized = fetch_normalized_pages(cfg, &options, &query_pairs).await?;
    normalized.warnings.extend(warnings);
    if normalized.count == 0 && options.free_text_match.as_deref() == Some("fuzzy") {
        normalized.warnings.push(
            "No fuzzy matches were returned. Verify with --free-text-match partial or an explicit name filter before concluding that the entity is absent; some providers miss fuzzy matches when combined with other filters.".into(),
        );
    }
    if options.free_text_match.as_deref() == Some("semantic") {
        // UEG returns one page of the closest matches, never every match.
        normalized.page.stop_reason = "ranked_results";
        normalized.warnings.push(if normalized.count == 0 {
            "No semantic matches were returned: nothing scored as a close match. Verify with --free-text-match fuzzy or partial, or an explicit name filter, before concluding that the entity is absent.".into()
        } else {
            "Semantic results are the closest matches ranked by relevance, not every entity that matches: UEG returns at most --limit of them and no next page.".into()
        });
    }
    if normalized.page.truncated {
        normalized.warnings.push(
            "The API returned a continuation cursor. Use next_request.args to check for more results.".into(),
        );
    }
    normalized.next_request = normalized
        .page
        .next_cursor
        .as_ref()
        .map(|cursor| next_request(cfg, &options, &query_pairs, &hops, cursor));
    // Carried in metadata so it survives a --jq filter that drops next_request.
    let next_action = normalized.next_request.as_ref().map(|request| {
        format!(
            "Continue with: pup {}",
            request
                .args
                .iter()
                .map(|arg| shell_words::quote(arg))
                .collect::<Vec<_>>()
                .join(" ")
        )
    });
    let meta = formatter::Metadata {
        count: Some(normalized.count),
        next_action,
        ..Default::default()
    };
    formatter::output_with_meta(cfg, &normalized, &meta)
}

async fn fetch_entity_page(
    cfg: &Config,
    options: &NormalizedQueryOptions,
    params: &[(String, String)],
) -> Result<Value> {
    let refs: Vec<(&str, &str)> = params
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    raw_client::raw_get(cfg, ENTITIES_PATH, &refs)
        .await
        .map_err(|error| entity_request_error(error, options))
}

fn entity_request_error(error: anyhow::Error, options: &NormalizedQueryOptions) -> anyhow::Error {
    let include_too_deep = error
        .downcast_ref::<raw_client::HttpError>()
        .is_some_and(|error| error.status == 400 && error.body.contains("relations deep"));
    if include_too_deep {
        return error.context(
            "failed to query Datadog entities: UEG limits how many relation hops one query traverses. Query the kind an earlier hop reaches, then --include the remaining hops from there",
        );
    }
    kind_request_error(
        error,
        "failed to query Datadog entities",
        &options.kind,
        options.experimental,
    )
}

async fn fetch_normalized_pages(
    cfg: &Config,
    options: &NormalizedQueryOptions,
    params: &[(String, String)],
) -> Result<NormalizedEntitiesResponse> {
    let budget = options.max_results.unwrap_or(options.limit);
    let mut combined: Option<NormalizedEntitiesResponse> = None;
    let mut cursor = options.cursor.clone();
    let mut seen_cursors = HashSet::new();
    if let Some(cursor) = &cursor {
        seen_cursors.insert(cursor.clone());
    }
    let mut nested: BTreeMap<String, NestedCoverage> = BTreeMap::new();
    loop {
        let collected = combined.as_ref().map_or(0, |result| result.count);
        let page_limit = options.limit.min(budget - collected);
        let mut page_params = params.to_vec();
        page_params.retain(|(key, _)| key != "page[limit]" && key != "page[cursor]");
        page_params.push(("page[limit]".into(), page_limit.to_string()));
        if let Some(cursor) = &cursor {
            page_params.push(("page[cursor]".into(), cursor.clone()));
        }
        let raw = fetch_entity_page(cfg, options, &page_params).await?;
        let response: EntitiesResponse =
            serde_json::from_value(raw).context("failed to decode Datadog entity response")?;
        cursor = (!response.meta.page.next_cursor.is_empty())
            .then(|| response.meta.page.next_cursor.clone());
        if options.max_results.is_some() {
            if response.data.len() > page_limit {
                bail!("UEG returned more entities than the requested page limit; cannot safely continue the bounded query");
            }
            if let Some(cursor) = &cursor {
                if !seen_cursors.insert(cursor.clone()) {
                    bail!("UEG repeated a pagination cursor; refusing to return an incomplete inventory");
                }
                if response.data.is_empty() {
                    bail!("UEG returned an empty page with a continuation cursor; cannot safely continue the bounded query");
                }
            }
        }
        let (page, page_nested) = normalize_page(options, response);
        for (path, coverage) in page_nested {
            let total = nested.entry(path).or_default();
            total.sources += coverage.sources;
            total.missing += coverage.missing;
            total.truncated += coverage.truncated;
        }
        if let Some(result) = &mut combined {
            result.results.extend(page.results);
            result.count = result.results.len();
            result.page.pages_fetched += 1;
            result.page.next_cursor = page.page.next_cursor;
            result.page.truncated = page.page.truncated;
            result.warnings.extend(page.warnings);
            if let Some(warnings) = page.server_warnings {
                result.additional_page_warnings.push(ServerPageWarnings {
                    page: result.page.pages_fetched,
                    warnings,
                });
            }
            if result.total_count != page.total_count && page.total_count.is_some() {
                result.warnings.push("The API's total count changed between pages; this inventory is not a consistent snapshot.".into());
            }
        } else {
            combined = Some(page);
        }
        let result = combined.as_mut().expect("first page initialized");
        result.page.stop_reason = if cursor.is_none() {
            "end_of_results"
        } else if options.max_results.is_none() {
            "page_limit"
        } else if result.count >= budget {
            "result_limit"
        } else {
            continue;
        };
        let mut combined = combined.expect("first page initialized");
        combined
            .warnings
            .extend(nested_coverage_warnings(&nested, options.relation_limit));
        return Ok(combined);
    }
}

fn normalize_options(options: EntityQueryOptions) -> Result<NormalizedQueryOptions> {
    let query = options.query.trim().to_string();
    if query.is_empty() {
        bail!("query is required");
    }
    let kind = validate_query_scope(&query)?;
    validate_limit("limit", options.limit, MAX_PAGE_LIMIT)?;
    if let Some(max_results) = options.max_results {
        validate_limit("max-results", max_results, MAX_RESULTS)?;
        if options.raw {
            bail!("--max-results cannot be combined with --raw; raw mode returns one API response");
        }
    }
    validate_limit("relation-limit", options.relation_limit, MAX_RELATION_LIMIT)?;

    let time = normalize_time(
        options.timeseries_interval.as_deref(),
        options.from.as_deref(),
        options.to.as_deref(),
    )?;
    let scopes = normalize_scopes(options.scopes, &kind)?;
    let free_text_match = normalize_free_text_match(options.free_text_match)?;
    let order_by = normalize_order_by(options.order_by)?;
    let cursor = options.cursor.filter(|cursor| !cursor.trim().is_empty());
    validate_free_text_mode(
        &query,
        free_text_match.as_deref(),
        &order_by,
        cursor.is_some() || options.max_results.is_some(),
        options.owned_by_my_teams,
    )?;
    let timestamp_format = normalize_timestamp_format(options.timestamp_format)?;

    let mut fields_by_kind = parse_field_selections(options.fields_by_kind, "fields")?;
    let edge_fields = parse_field_selections(options.edge_fields, "edge-fields")?;
    let mut fields = clean_strings(options.fields);
    if let Some(kind_fields) = fields_by_kind.remove(&kind) {
        if !fields.is_empty() {
            bail!("use either --field or --fields {kind}=... for the result kind, not both");
        }
        fields = kind_fields;
    }
    let generated_fields = parse_field_selections(options.generated_fields, "generated-fields")?;
    let explicit_fields = !fields.is_empty();
    let fields = if !fields.is_empty() {
        fields
    } else if let Some(generated) = generated_fields.get(&kind) {
        generated.clone()
    } else {
        default_fields_for_kind(&kind)
            .iter()
            .map(|field| (*field).to_string())
            .collect()
    };

    let include = normalize_include_paths(options.include)?;
    for path in edge_fields.keys() {
        if !expands_path(&include, path) {
            bail!("--edge-fields {path}=... requires --include {path}");
        }
    }
    if !fields_by_kind.is_empty() && include.is_empty() {
        bail!("--fields for related kinds requires --include to expand their relations");
    }
    Ok(NormalizedQueryOptions {
        query,
        kind,
        fields,
        explicit_fields,
        fields_by_kind,
        generated_fields,
        edge_fields,
        include,
        order_by,
        limit: options.limit,
        max_results: options.max_results,
        cursor,
        free_text_match,
        include_total_count: options.include_total_count,
        time,
        timestamp_format,
        owned_by_my_teams: options.owned_by_my_teams,
        owner_teams: Vec::new(),
        scopes,
        relation_limit: options.relation_limit,
        experimental: options.experimental,
        raw: options.raw,
    })
}

/// Parse `--timeseries-interval` or `--from`/`--to` into a UEG time window,
/// defaulting to a one-hour lookback.
pub(super) fn normalize_time(
    timeseries_interval: Option<&str>,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<QueryTime> {
    match (from, to) {
        (Some(from), Some(to)) => {
            if timeseries_interval.is_some() {
                bail!("--from/--to cannot be combined with --timeseries-interval");
            }
            let start = crate::util_ext::parse_time_to_datetime(from)?.timestamp_millis();
            let end = crate::util_ext::parse_time_to_datetime(to)?.timestamp_millis();
            if start >= end {
                bail!("--from must be earlier than --to");
            }
            Ok(QueryTime {
                past: None,
                start: Some(start),
                end: Some(end),
            })
        }
        (None, None) => {
            let interval = timeseries_interval.unwrap_or("1h").trim();
            if interval.starts_with(['+', '-']) {
                bail!("--timeseries-interval must be positive");
            }
            // Accept familiar day/week lookbacks while sending a Go duration even
            // to deployments predating UEG's day/week parser support.
            let interval = if interval.ends_with(['d', 'w']) {
                let millis = crate::util_ext::parse_duration_to_millis(interval)?;
                if millis <= 0 {
                    bail!("--timeseries-interval must be positive");
                }
                format!("{millis}ms")
            } else {
                interval.to_string()
            };
            if !is_valid_go_duration(&interval)
                || !interval.chars().any(|ch| matches!(ch, '1'..='9'))
            {
                bail!("invalid timeseries interval {interval:?}: use a positive duration such as 1h, 24h, or 7d");
            }
            Ok(QueryTime {
                past: Some(interval),
                start: None,
                end: None,
            })
        }
        _ => bail!("--from and --to must be supplied together"),
    }
}

fn normalize_scopes(values: Vec<String>, kind: &str) -> Result<BTreeMap<String, String>> {
    if !values.is_empty() && kind.contains('.') {
        bail!("the UEG HTTP API does not support property scope parameters for dotted kind names");
    }
    let mut scopes = BTreeMap::new();
    for value in values {
        let (name, value) = value
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("invalid --scope: use <name>=<value>"))?;
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty()
            || value.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".:_-".contains(&byte))
        {
            bail!("invalid --scope {name}={value}: use nonempty names and values supported by the UEG scope API");
        }
        if scopes.insert(name.to_string(), value.to_string()).is_some() {
            bail!("duplicate --scope {name:?}");
        }
    }
    Ok(scopes)
}

fn parse_field_selections(
    values: Vec<String>,
    flag: &str,
) -> Result<BTreeMap<String, Vec<String>>> {
    let mut selections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for value in values {
        let (key, fields) = value.split_once('=').ok_or_else(|| {
            anyhow::anyhow!("invalid --{flag} {value:?}: use <kind-or-relation>=<field>,<field>")
        })?;
        let key = key.trim();
        validate_kind_name(key)?;
        let entry = selections.entry(key.to_string()).or_default();
        for field in fields.split(',').map(str::trim) {
            if field.is_empty() || field.contains('=') {
                bail!("invalid --{flag} {value:?}: field names cannot be empty or contain '='");
            }
            if !entry.iter().any(|existing| existing == field) {
                entry.push(field.to_string());
            }
        }
    }
    Ok(selections)
}

pub(super) fn validate_query_scope(query: &str) -> Result<String> {
    let kind = infer_kind(query).ok_or_else(|| {
        anyhow::anyhow!(
            "query must include kind:<kind> or ref:\"ref:<kind>:<id>\"; quoted kind filters like kind:\"service\" are invalid"
        )
    })?;
    if has_semantic_top_level_or(query) {
        bail!(
            "top-level OR is invalid because the entity graph cannot determine one result kind; keep kind:<kind> or ref:\"ref:<kind>:<id>\" in the shared scope, for example kind:service AND (owner:idp OR team:idp)"
        );
    }
    if free_text_pattern().is_match(query) {
        bail!(
            "free_text is not an entity field; use name:*text* for a field filter, or a bare term such as 'kind:service AND catalog' with --free-text-match partial"
        );
    }
    Ok(kind)
}

pub(super) fn validate_limit(name: &str, value: usize, maximum: usize) -> Result<()> {
    if value == 0 || value > maximum {
        bail!("--{name} must be between 1 and {maximum}, got {value}");
    }
    Ok(())
}

fn normalize_free_text_match(value: Option<String>) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let normalized = value.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "partial" | "fuzzy" | "semantic" => Ok(Some(normalized)),
        _ => bail!(
            "invalid free-text match {:?}: use partial, fuzzy, or semantic with a bare search term such as 'kind:service AND catalog'",
            value
        ),
    }
}

/// Reject options UEG cannot combine with the requested free-text mode.
fn validate_free_text_mode(
    query: &str,
    free_text_match: Option<&str>,
    order_by: &[String],
    pages: bool,
    owned_by_my_teams: bool,
) -> Result<()> {
    if free_text_match == Some("semantic") {
        if !order_by.is_empty() {
            bail!("--free-text-match semantic ranks results by relevance, so it cannot be combined with --order-by");
        }
        if pages {
            bail!("--free-text-match semantic returns one ranked page with no cursor; raise --limit (up to {MAX_PAGE_LIMIT}) instead of using --cursor or --max-results");
        }
        if owned_by_my_teams {
            bail!("--owned-by-my-teams cannot be combined with --free-text-match semantic, which accepts only bare terms and the kind's semantic filter fields such as team:<handle>");
        }
    }
    let ranks_by_similarity = order_by.iter().any(|order| {
        order
            .split_once(':')
            .is_some_and(|(field, _)| field == SIMILARITY_ORDER_FIELD)
    });
    if ranks_by_similarity && free_text_match != Some("fuzzy") {
        bail!("--order-by {SIMILARITY_ORDER_FIELD} ranks fuzzy match scores; add --free-text-match fuzzy and a bare search term such as 'kind:service AND paymnts'");
    }
    // UEG fails the request with a 500 when there is nothing to score.
    if ranks_by_similarity && !has_scored_term(query) {
        bail!("--order-by {SIMILARITY_ORDER_FIELD} needs a bare search term to score, such as 'kind:service AND paymnts'; UEG does not score field values, negated terms, or wildcards other than *term*");
    }
    Ok(())
}

/// Whether UEG finds free text to score in the query. This follows UEG's
/// query grammar and fuzzy SQL builder: bare terms, phrases, and `*term*` are
/// scored; field values (also `field: value` and `field:(a OR b)`), `kind:`
/// filters, and other wildcards are not. A NOT drops the free text of a clause
/// with no other condition, so `-paymnts` is not scored, but
/// `NOT (paymnts AND owner:web)` is.
fn has_scored_term(query: &str) -> bool {
    let tokens = query_tokens(query);
    let mut position = 0;
    let mut scored = false;
    // A stray `)` ends `group_effect` early, so read on to the end.
    while position < tokens.len() {
        scored |= group_effect(&tokens, &mut position, None).scored;
    }
    scored
}

/// A token of UEG's query grammar, as far as scoring needs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum QueryToken<'a> {
    Open,
    Close,
    Colon,
    Not,
    Conjunction,
    Phrase,
    /// A term, a prefix such as `paym*`, or a glob such as `*paym?`.
    Word(&'a str),
    /// A range or a pipeline.
    Other,
}

/// What a clause adds to UEG's SQL: free text to score, and a condition.
#[derive(Clone, Copy)]
struct ClauseEffect {
    scored: bool,
    filtered: bool,
}

impl ClauseEffect {
    const NONE: Self = Self {
        scored: false,
        filtered: false,
    };
    const SCORED: Self = Self {
        scored: true,
        filtered: false,
    };
    const FILTERED: Self = Self {
        scored: false,
        filtered: true,
    };
}

/// Reads clauses up to the `)` that closes the group, or to the end.
fn group_effect<'a>(
    tokens: &[QueryToken<'a>],
    position: &mut usize,
    field: Option<&'a str>,
) -> ClauseEffect {
    let mut effect = ClauseEffect::NONE;
    while let Some(token) = tokens.get(*position) {
        match token {
            QueryToken::Close => {
                *position += 1;
                break;
            }
            // A `:` with no field name before it is a syntax error for UEG.
            QueryToken::Conjunction | QueryToken::Colon => *position += 1,
            _ => {
                let clause = clause_effect(tokens, position, field);
                effect.scored |= clause.scored;
                effect.filtered |= clause.filtered;
            }
        }
    }
    effect
}

/// Reads one clause: an optional NOT, an optional `field:`, then a value or a
/// group. The values in `field:(...)` belong to the field.
fn clause_effect<'a>(
    tokens: &[QueryToken<'a>],
    position: &mut usize,
    field: Option<&'a str>,
) -> ClauseEffect {
    // A `)` ends the group, not the clause.
    let Some(&token) = tokens
        .get(*position)
        .filter(|token| **token != QueryToken::Close)
    else {
        return ClauseEffect::NONE;
    };
    *position += 1;
    match token {
        QueryToken::Not => {
            let inner = clause_effect(tokens, position, field);
            // UEG drops a negated clause with no SQL condition, free text included.
            if inner.filtered {
                inner
            } else {
                ClauseEffect::NONE
            }
        }
        QueryToken::Open => group_effect(tokens, position, field),
        QueryToken::Word(name) if tokens.get(*position) == Some(&QueryToken::Colon) => {
            *position += 1;
            // UEG reads `_default_:` values as free text.
            clause_effect(
                tokens,
                position,
                Some(name).filter(|name| *name != "_default_"),
            )
        }
        value => value_effect(value, field),
    }
}

/// What one value adds: without a field, a term or a phrase is free text.
fn value_effect(value: QueryToken<'_>, field: Option<&str>) -> ClauseEffect {
    let plain = match value {
        QueryToken::Phrase => true,
        QueryToken::Word(word) => !has_wildcard(word),
        QueryToken::Other => false,
        _ => return ClauseEffect::NONE,
    };
    match (field, value) {
        // UEG leaves a `kind:` term or phrase out of SQL.
        (Some("kind"), _) if plain => ClauseEffect::NONE,
        (Some(_), _) => ClauseEffect::FILTERED,
        (None, _) if plain => ClauseEffect::SCORED,
        // `*` alone matches every entity.
        (None, QueryToken::Word("*")) => ClauseEffect::NONE,
        // UEG scores the literal of `*term*`.
        (None, QueryToken::Word(word)) if is_literal_wildcard(word) => ClauseEffect::SCORED,
        (None, _) => ClauseEffect::FILTERED,
    }
}

/// Whether a word has an unescaped `*` or `?`.
fn has_wildcard(word: &str) -> bool {
    let mut bytes = word.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\\' => {
                bytes.next();
            }
            b'*' | b'?' => return true,
            _ => {}
        }
    }
    false
}

/// Whether UEG reads a glob as a literal to score. Like UEG, this splits the
/// glob into parts that each end a literal, and needs exactly two parts that
/// each follow a `*` and no `?`, such as `*paymnts*`.
fn is_literal_wildcard(word: &str) -> bool {
    // Whether a `*`, and whether a `?`, comes before each part's literal.
    let mut parts = Vec::new();
    let (mut star, mut question, mut literal) = (false, false, false);
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        if matches!(c, '*' | '?') && literal {
            parts.push((star, question));
            (star, question, literal) = (false, false, false);
        }
        match c {
            '*' => star = true,
            '?' => question = true,
            '\\' => literal |= chars.next().is_some(),
            _ => literal = true,
        }
    }
    if star || question || literal {
        parts.push((star, question));
    }
    parts.len() == 2 && parts.iter().all(|&(star, question)| star && !question)
}

/// Splits a query into the tokens of UEG's query grammar. As in UEG,
/// whitespace only separates tokens, so `ref: "x"` is still a field value.
fn query_tokens(query: &str) -> Vec<QueryToken<'_>> {
    let bytes = query.as_bytes();
    let mut tokens = Vec::new();
    let mut start = 0;
    while start < bytes.len() {
        let spaced = bytes
            .get(start + 1)
            .is_some_and(|byte| is_query_space(*byte));
        let (token, end) = match bytes[start] {
            byte if is_query_space(byte) => {
                start += 1;
                continue;
            }
            b'(' => (QueryToken::Open, start + 1),
            b')' => (QueryToken::Close, start + 1),
            b':' => (QueryToken::Colon, start + 1),
            b'"' => (QueryToken::Phrase, phrase_end(bytes, start)),
            b'[' | b'{' => (QueryToken::Other, bracket_end(bytes, start)),
            // A `-` or `!` that whitespace does not follow is a NOT.
            b'-' | b'!' if !spaced => (QueryToken::Not, start + 1),
            _ => {
                let end = word_end(bytes, start);
                let token = match &query[start..end] {
                    "AND" | "&&" | "OR" | "||" => QueryToken::Conjunction,
                    "NOT" => QueryToken::Not,
                    word => QueryToken::Word(word),
                };
                (token, end)
            }
        };
        tokens.push(token);
        start = end;
    }
    tokens
}

/// Whitespace as UEG's query lexer reads it.
fn is_query_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// The end of a phrase, after its closing quote.
fn phrase_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start + 1;
    while let Some(&byte) = bytes.get(end) {
        end += if byte == b'\\' { 2 } else { 1 };
        if byte == b'"' {
            return end;
        }
    }
    bytes.len()
}

/// The end of a range or a pipeline: UEG's lexer ends both at the first `]`
/// or `}`.
fn bracket_end(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|byte| matches!(byte, b']' | b'}'))
        .map_or(bytes.len(), |offset| start + offset + 1)
}

/// The end of a term, a prefix, or a glob. An escaped character belongs to it.
fn word_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while let Some(&byte) = bytes.get(end) {
        let delimiter = is_query_space(byte)
            || matches!(
                byte,
                b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'"' | b':' | b'!'
            );
        if delimiter {
            break;
        }
        end += if byte == b'\\' { 2 } else { 1 };
    }
    // A character that cannot start a token, such as `]`, is a word of its own.
    end.clamp(start + 1, bytes.len())
}

fn normalize_timestamp_format(value: Option<String>) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let normalized = value.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "millis" | "iso" => Ok(Some(normalized)),
        _ => bail!("invalid --timestamp-format {value:?}: use millis or iso"),
    }
}

/// Handles of the teams the authenticated user belongs to, sorted.
async fn current_user_team_handles(cfg: &Config) -> Result<Vec<String>> {
    let mut handles = Vec::new();
    for page in 0..MAX_TEAM_PAGES {
        let page_number = page.to_string();
        let page_size = TEAMS_PAGE_SIZE.to_string();
        let response = raw_client::raw_get(
            cfg,
            TEAMS_PATH,
            &[
                ("filter[me]", "true"),
                ("page[size]", page_size.as_str()),
                ("page[number]", page_number.as_str()),
            ],
        )
        .await
        .context("failed to resolve the current user's teams for --owned-by-my-teams")?;
        let teams: TeamsResponse = serde_json::from_value(response)
            .context("failed to decode the current user's teams")?;
        let returned = teams.data.len();
        handles.extend(
            teams
                .data
                .into_iter()
                .map(|team| team.attributes.handle.trim().to_string())
                .filter(|handle| !handle.is_empty()),
        );
        if returned < TEAMS_PAGE_SIZE {
            if handles.is_empty() {
                bail!("--owned-by-my-teams found no teams for the current user; drop the flag or filter by owner:<team-handle>");
            }
            handles.sort();
            handles.dedup();
            return Ok(handles);
        }
    }
    bail!("--owned-by-my-teams found more than {} teams for the current user; filter by owner:<team-handle> instead", MAX_TEAM_PAGES * TEAMS_PAGE_SIZE)
}

#[derive(serde::Deserialize)]
struct TeamsResponse {
    #[serde(default)]
    data: Vec<TeamResource>,
}

#[derive(serde::Deserialize)]
struct TeamResource {
    attributes: TeamAttributes,
}

#[derive(serde::Deserialize)]
struct TeamAttributes {
    #[serde(default)]
    handle: String,
}

/// AND an owner filter for `teams` onto a query that already selects one kind.
/// `validate_query_scope` rejects top-level OR, so the clause narrows the whole query.
fn scope_to_owners(query: &str, teams: &[String]) -> String {
    let owners = teams
        .iter()
        .map(|team| {
            format!(
                "owner:\"{}\"",
                team.replace('\\', "\\\\").replace('"', "\\\"")
            )
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    format!("{query} AND ({owners})")
}

pub(super) fn normalize_order_by(values: Vec<String>) -> Result<Vec<String>> {
    clean_strings(values)
        .into_iter()
        .map(|value| {
            let mut parts = value.split(':');
            let field = parts.next().unwrap_or_default().trim();
            let direction = parts.next().unwrap_or("asc").trim().to_ascii_lowercase();
            if field.is_empty() || parts.next().is_some() {
                bail!("invalid --order-by {value:?}: use <field> or <field>:<asc|desc>");
            }
            if direction != "asc" && direction != "desc" {
                bail!(
                    "invalid --order-by direction {direction:?} for field {field:?}: use asc or desc"
                );
            }
            Ok(format!("{field}:{direction}"))
        })
        .collect()
}

/// Clean `--include` paths. A path names one relation per hop, separated by
/// dots: `owner_teams.users` expands each owner team and then its users.
fn normalize_include_paths(values: Vec<String>) -> Result<Vec<String>> {
    let paths = clean_strings(values);
    if let Some(path) = paths.iter().find(|path| path.split('.').any(str::is_empty)) {
        bail!("invalid --include {path:?}: name one relation per hop, separated by single dots, as in owner_teams.users");
    }
    Ok(paths)
}

/// Whether `include` expands `path`. A path also expands each of its prefixes.
fn expands_path(include: &[String], path: &str) -> bool {
    include.iter().any(|candidate| {
        candidate
            .strip_prefix(path)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

fn clean_strings(values: Vec<String>) -> Vec<String> {
    values
        .into_iter()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect()
}

/// One relation hop of an include path.
#[derive(Debug, Clone, PartialEq)]
struct IncludeHop {
    /// The include path up to and including this hop, as in `owner_teams.users`.
    path: String,
    source_kind: String,
    relation: String,
    /// Unknown without a live schema, and for relations that target several kinds.
    target_kind: Option<String>,
}

async fn prepare_query(
    cfg: &Config,
    options: &mut NormalizedQueryOptions,
    warnings: &mut Vec<String>,
) -> Result<Vec<IncludeHop>> {
    if options.scopes.is_empty()
        && options.include.is_empty()
        && !options.explicit_fields
        && !options.owned_by_my_teams
        && has_specific_default_fields(&options.kind)
    {
        return Ok(Vec::new());
    }
    let schema = match fetch_kind(cfg, &options.kind, options.experimental).await {
        Ok(schema) => schema,
        // UEG returns no rows, not an error, when a filter names a field the
        // kind lacks, so the team scope needs the schema to confirm `owner`.
        Err(error) if options.owned_by_my_teams => {
            return Err(kind_request_error(
                error,
                "failed to check the owner field for --owned-by-my-teams",
                &options.kind,
                options.experimental,
            ));
        }
        Err(_) => {
            warnings.push(format!(
                "Live schema for {:?} was unavailable; fields, relations, and scopes could not be validated.",
                options.kind
            ));
            let hops = first_hops(options);
            validate_edge_field_paths(options, &hops)?;
            return Ok(hops);
        }
    };
    if options.owned_by_my_teams && !schema.attributes.attribute_types.contains_key("owner") {
        bail!(
            "kind {:?} has no owner field, so --owned-by-my-teams would match nothing; inspect `pup idp kinds describe {}`",
            options.kind,
            options.kind
        );
    }
    let mut schemas = HashMap::from([(options.kind.clone(), Some(schema.clone()))]);
    let hops = resolve_include_paths(
        cfg,
        &options.kind,
        &options.include,
        options.experimental,
        &mut schemas,
        warnings,
    )
    .await?;
    validate_edge_field_paths(options, &hops)?;
    for scope in options.scopes.keys() {
        if !schema.attributes.attribute_types.values().any(|field| {
            field.scopes.iter().any(|declared| {
                &declared.name == scope
                    || (scope == "default_primary_tag" && declared.is_primary_tag)
            })
        }) {
            bail!("scope {scope:?} is not declared for kind {:?}; inspect `pup idp kinds describe {}`", options.kind, options.kind);
        }
    }
    if !options.scopes.is_empty()
        && options
            .include
            .iter()
            .flat_map(|path| path.split('.'))
            .any(|relation| relation.starts_with("runtime_"))
    {
        warnings.push("Property scopes do not establish environment isolation of runtime dependency edges; current runtime edge aggregates are org-wide.".into());
    }
    if options.explicit_fields {
        validate_fields(&options.kind, &options.fields, &schema)?;
    } else if !options.generated_fields.contains_key(&options.kind)
        && !schema.attributes.attribute_types.is_empty()
    {
        options.fields = default_fields_from_schema(&schema);
    }
    let target_kinds: Vec<&str> = hops
        .iter()
        .filter_map(|hop| hop.target_kind.as_deref())
        .collect();
    // A projection can target an unresolved hop, which UEG validates instead.
    let all_targets_known = options.include.iter().all(|path| {
        hops.iter()
            .any(|hop| hop.path == *path && hop.target_kind.is_some())
    });
    for (kind, fields) in &options.fields_by_kind {
        if all_targets_known && !target_kinds.contains(&kind.as_str()) {
            bail!("--fields {kind}=... does not target any expanded relation; inspect `pup idp kinds describe {}`", options.kind);
        }
        match cached_kind(cfg, &mut schemas, kind, options.experimental).await {
            Some(schema) => validate_fields(kind, fields, schema)?,
            None => warnings.push(format!(
                "Live schema for {kind:?} was unavailable; related fields could not be validated."
            )),
        }
    }
    Ok(hops)
}

/// The first hop of each include path, which starts from the result kind. The
/// kinds later hops start from are unknown without the live schema.
fn first_hops(options: &NormalizedQueryOptions) -> Vec<IncludeHop> {
    let mut hops: Vec<IncludeHop> = Vec::new();
    for path in &options.include {
        let relation = path
            .split_once('.')
            .map_or(path.as_str(), |(first, _)| first);
        if hops.iter().all(|hop| hop.path != relation) {
            hops.push(IncludeHop {
                path: relation.into(),
                source_kind: options.kind.clone(),
                relation: relation.into(),
                target_kind: None,
            });
        }
    }
    hops
}

/// Resolve each hop of the include paths against the live schema of the kind
/// it starts from. A hop without an available schema, or after a relation that
/// targets several kinds, ends that path's validation with a warning; UEG still
/// validates the rest.
async fn resolve_include_paths(
    cfg: &Config,
    root_kind: &str,
    include: &[String],
    experimental: bool,
    schemas: &mut HashMap<String, Option<KindResource>>,
    warnings: &mut Vec<String>,
) -> Result<Vec<IncludeHop>> {
    let mut hops: Vec<IncludeHop> = Vec::new();
    for path in include {
        let mut kind = root_kind.to_string();
        let mut prefix = String::new();
        for relation in path.split('.') {
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(relation);
            let resolved = hops
                .iter()
                .find(|hop| hop.path == prefix)
                .map(|hop| hop.target_kind.clone());
            let target_kind = match resolved {
                Some(target_kind) => target_kind,
                None => {
                    let Some(schema) = cached_kind(cfg, schemas, &kind, experimental).await else {
                        warnings.push(format!(
                            "Live schema for {kind:?} was unavailable; --include {path:?} could not be validated from {relation:?} on."
                        ));
                        break;
                    };
                    let target = include_relation(path, &kind, relation, schema)?
                        .target_kind
                        .trim();
                    let target_kind = (!target.is_empty()).then(|| target.to_string());
                    hops.push(IncludeHop {
                        path: prefix.clone(),
                        source_kind: kind.clone(),
                        relation: relation.into(),
                        target_kind: target_kind.clone(),
                    });
                    target_kind
                }
            };
            let Some(target_kind) = target_kind else {
                if prefix != *path {
                    warnings.push(format!(
                        "Relation {prefix:?} has no single target kind; the rest of --include {path:?} could not be validated."
                    ));
                }
                break;
            };
            kind = target_kind;
        }
    }
    Ok(hops)
}

async fn cached_kind<'a>(
    cfg: &Config,
    schemas: &'a mut HashMap<String, Option<KindResource>>,
    kind: &str,
    experimental: bool,
) -> Option<&'a KindResource> {
    if !schemas.contains_key(kind) {
        let schema = fetch_kind(cfg, kind, experimental).await.ok();
        schemas.insert(kind.to_string(), schema);
    }
    schemas.get(kind).and_then(Option::as_ref)
}

/// UEG selects edge fields by the kind a relation starts from, so the last hop
/// of each `--edge-fields` path must be resolved.
fn validate_edge_field_paths(options: &NormalizedQueryOptions, hops: &[IncludeHop]) -> Result<()> {
    for path in options.edge_fields.keys() {
        if !hops.iter().any(|hop| &hop.path == path) {
            bail!("--edge-fields {path}=... cannot be sent: the kind that the last hop of {path:?} starts from could not be resolved from the live schema");
        }
    }
    Ok(())
}

/// Edge field selections keyed as UEG expects them, `<source kind>.<relation>`.
/// UEG applies one to that relation at every depth, so paths that end in the
/// same relation of the same kind share theirs.
fn edge_field_selections(
    options: &NormalizedQueryOptions,
    hops: &[IncludeHop],
) -> BTreeMap<String, Vec<String>> {
    let mut selections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (path, fields) in &options.edge_fields {
        let Some(hop) = hops.iter().find(|hop| &hop.path == path) else {
            continue;
        };
        let selected = selections
            .entry(format!("{}.{}", hop.source_kind, hop.relation))
            .or_default();
        for field in fields {
            if !selected.contains(field) {
                selected.push(field.clone());
            }
        }
    }
    selections
}

fn entity_query_params(
    options: &NormalizedQueryOptions,
    hops: &[IncludeHop],
) -> Vec<(String, String)> {
    let mut params = vec![
        ("query".into(), options.query.clone()),
        ("page[limit]".into(), options.limit.to_string()),
    ];
    params.extend(options.time.params());
    for (name, value) in &options.scopes {
        params.push((
            format!("properties[{}][scope][*][{name}]", options.kind),
            value.clone(),
        ));
    }
    if let Some(cursor) = &options.cursor {
        params.push(("page[cursor]".into(), cursor.clone()));
    }
    if !options.include.is_empty() {
        params.push(("include".into(), options.include.join(",")));
    }
    let fields = options.result_fields();
    if !fields.is_empty() {
        params.push((format!("fields[{}]", options.kind), fields.join(",")));
    }
    for (kind, fields) in options.related_fields() {
        params.push((format!("fields[{kind}]"), fields.join(",")));
    }
    for (key, fields) in edge_field_selections(options, hops) {
        params.push((format!("fields[{key}]"), fields.join(",")));
    }
    add_required_included_fields(&mut params, hops);
    if !options.order_by.is_empty() {
        params.push(("order_by".into(), options.order_by.join(",")));
    }
    if let Some(mode) = &options.free_text_match {
        params.push(("free_text_match".into(), mode.clone()));
    }
    if let Some(format) = &options.timestamp_format {
        params.push(("feature[timestamp_format]".into(), format.clone()));
    }
    if options.include_total_count {
        params.push(("meta[fields]".into(), "total_count".into()));
    }
    if options.experimental {
        let (key, value) = EXPERIMENTAL_QUERY;
        params.push((key.into(), value.into()));
    }
    params
}

/// The fields that an earlier page generated for a kind, then the caller's
/// additions.
fn merge_fields(generated: Option<&Vec<String>>, chosen: &[String]) -> Vec<String> {
    let mut fields = generated.cloned().unwrap_or_default();
    for field in chosen {
        if !fields.contains(field) {
            fields.push(field.clone());
        }
    }
    fields
}

fn next_request(
    cfg: &Config,
    options: &NormalizedQueryOptions,
    params: &[(String, String)],
    hops: &[IncludeHop],
    cursor: &str,
) -> NextRequest {
    let edge_keys: Vec<String> = edge_field_selections(options, hops)
        .into_keys()
        .map(|key| format!("fields[{key}]"))
        .collect();
    let mut args = vec!["--read-only".into()];
    if let Some(org) = &cfg.org {
        args.extend(["--org".into(), org.clone()]);
    }
    args.extend([
        "idp".into(),
        "entities".into(),
        "query".into(),
        options.query.clone(),
    ]);
    let mut add = |flag: &str, value: String| {
        args.push(flag.into());
        args.push(value);
    };
    add("--limit", options.limit.to_string());
    if let Some(max_results) = options.max_results {
        add("--max-results", max_results.to_string());
    }
    add("--cursor", cursor.into());
    add("--relation-limit", options.relation_limit.to_string());
    if !options.include.is_empty() {
        add("--include", options.include.join(","));
    }
    let mut generated = Vec::new();
    for (key, value) in params {
        if edge_keys.contains(key) {
            continue;
        }
        let Some(kind) = key
            .strip_prefix("fields[")
            .and_then(|key| key.strip_suffix(']'))
        else {
            continue;
        };
        // The replay validates the caller's fields, but not the ones pup chose.
        let chosen = options.chosen_fields(kind);
        let (caller, pup): (Vec<&str>, Vec<&str>) = value
            .split(',')
            .partition(|field| chosen.iter().any(|chosen| chosen == field));
        if !caller.is_empty() {
            add("--fields", format!("{kind}={}", caller.join(",")));
        }
        if !pup.is_empty() {
            generated.push(format!("{kind}={}", pup.join(",")));
        }
    }
    for value in generated {
        add("--generated-fields", value);
    }
    for (path, fields) in &options.edge_fields {
        add("--edge-fields", format!("{path}={}", fields.join(",")));
    }
    if let Some(past) = &options.time.past {
        add("--timeseries-interval", past.clone());
    }
    for (flag, timestamp) in [("--from", options.time.start), ("--to", options.time.end)] {
        if let Some(timestamp) = timestamp {
            add(
                flag,
                chrono::DateTime::from_timestamp_millis(timestamp)
                    .expect("validated timestamp")
                    .to_rfc3339(),
            );
        }
    }
    for (name, value) in &options.scopes {
        add("--scope", format!("{name}={value}"));
    }
    for order in &options.order_by {
        add("--order-by", order.clone());
    }
    if let Some(mode) = &options.free_text_match {
        add("--free-text-match", mode.clone());
    }
    if let Some(format) = &options.timestamp_format {
        add("--timestamp-format", format.clone());
    }
    if options.include_total_count {
        args.push("--include-total-count".into());
    }
    if options.experimental {
        args.push("--experimental".into());
    }
    // The query already carries the resolved owner filter, so the continuation
    // replays the same teams instead of resolving them again.
    NextRequest { args }
}

fn add_required_included_fields(params: &mut Vec<(String, String)>, hops: &[IncludeHop]) {
    let mut kinds: Vec<&str> = hops
        .iter()
        .filter_map(|hop| hop.target_kind.as_deref())
        .collect();
    kinds.extend(
        hops.iter()
            .filter_map(|hop| required_included_field_kind(&hop.source_kind, &hop.relation)),
    );
    kinds.sort_unstable();
    kinds.dedup();
    for kind in kinds {
        if !has_specific_default_fields(kind) {
            continue;
        }
        let key = format!("fields[{kind}]");
        if params.iter().any(|(existing, _)| existing == &key) {
            continue;
        }
        params.push((key, default_fields_for_kind(kind).join(",")));
    }
}

fn required_included_field_kind(kind: &str, relation: &str) -> Option<&'static str> {
    match kind {
        "integration.github.user"
            if matches!(
                relation,
                "assigned_pull_requests"
                    | "authored_pull_requests"
                    | "reviewed_pull_requests"
                    | "reviewing_pull_requests"
            ) =>
        {
            Some("integration.github.pull_request")
        }
        "integration.github.team" if relation == "reviewing_pull_requests" => {
            Some("integration.github.pull_request")
        }
        "integration.github.repository" if relation == "pull_requests" => {
            Some("integration.github.pull_request")
        }
        "github.repository" if relation == "pull_requests" => Some("github.pull_request"),
        _ => None,
    }
}

/// One page with all of its warnings, as the tests read a single page.
#[cfg(test)]
fn normalize_entities_response(
    options: &NormalizedQueryOptions,
    response: EntitiesResponse,
) -> NormalizedEntitiesResponse {
    let (mut page, nested) = normalize_page(options, response);
    page.warnings
        .extend(nested_coverage_warnings(&nested, options.relation_limit));
    page
}

/// Normalize one page. Nested coverage is returned separately, so that a query
/// over several pages reports it once.
fn normalize_page(
    options: &NormalizedQueryOptions,
    response: EntitiesResponse,
) -> (NormalizedEntitiesResponse, BTreeMap<String, NestedCoverage>) {
    let mut included: HashMap<String, EntityResource> = response
        .included
        .into_iter()
        .map(|entity| (entity_key(&entity.kind, &entity.id), entity))
        .collect();
    // A compound document holds each resource once, so a related entity that is
    // also a result can appear only in `data`.
    for entity in &response.data {
        included
            .entry(entity_key(&entity.kind, &entity.id))
            .or_insert_with(|| entity.clone());
    }
    let tree = IncludeTree::new(&options.include);
    let mut normalizer = RelationshipNormalizer {
        included: &included,
        relation_limit: options.relation_limit,
        warnings: Vec::new(),
        nested: BTreeMap::new(),
    };
    let results = response
        .data
        .into_iter()
        .map(|entity| normalizer.entity(entity, &tree))
        .collect::<Vec<_>>();
    let (warnings, nested) = normalizer.finish();
    let next_cursor =
        (!response.meta.page.next_cursor.is_empty()).then_some(response.meta.page.next_cursor);

    let normalized = NormalizedEntitiesResponse {
        query: QueryEcho {
            query: options.query.clone(),
            inferred_kind: options.kind.clone(),
            include: options.include.clone(),
            fields: options.result_fields(),
            fields_by_kind: options.related_fields(),
            edge_fields: options.edge_fields.clone(),
            timeseries_interval: options.time.past.clone(),
            from: options.time.start,
            to: options.time.end,
            scopes: options.scopes.clone(),
            order_by: options.order_by.clone(),
            cursor: options.cursor.clone(),
            free_text_match: options.free_text_match.clone(),
            timestamp_format: options.timestamp_format.clone(),
            owner_teams: options.owner_teams.clone(),
            include_total_count: options.include_total_count,
            relation_limit: options.relation_limit,
            experimental: options.experimental,
        },
        count: results.len(),
        results,
        page: NormalizedPage {
            limit: options.limit,
            pages_fetched: 1,
            stop_reason: if next_cursor.is_some() {
                "page_limit"
            } else {
                "end_of_results"
            },
            max_results: options.max_results,
            truncated: next_cursor.is_some(),
            next_cursor,
        },
        total_count: response.meta.total_count,
        warnings,
        server_warnings: response.meta.warnings,
        additional_page_warnings: Vec::new(),
        next_request: None,
    };
    (normalized, nested)
}

/// Include paths merged into a tree of relation names, in request order.
#[derive(Debug, Default)]
struct IncludeTree {
    relations: Vec<(String, IncludeTree)>,
}

impl IncludeTree {
    fn new(paths: &[String]) -> Self {
        let mut tree = Self::default();
        for path in paths {
            let mut level = &mut tree;
            for relation in path.split('.') {
                let index = match level
                    .relations
                    .iter()
                    .position(|(name, _)| name == relation)
                {
                    Some(index) => index,
                    None => {
                        level
                            .relations
                            .push((relation.to_string(), Self::default()));
                        level.relations.len() - 1
                    }
                };
                level = &mut level.relations[index].1;
            }
        }
        tree
    }
}

/// How a nested include path was returned across the sampled entities it
/// starts from, reported once per path rather than once per entity.
#[derive(Debug, Default)]
struct NestedCoverage {
    sources: usize,
    missing: usize,
    truncated: usize,
}

/// Builds relationship samples by following the include tree through the
/// `included` entities of one response page.
struct RelationshipNormalizer<'a> {
    included: &'a HashMap<String, EntityResource>,
    relation_limit: usize,
    warnings: Vec<String>,
    nested: BTreeMap<String, NestedCoverage>,
}

impl RelationshipNormalizer<'_> {
    fn entity(&mut self, entity: EntityResource, tree: &IncludeTree) -> NormalizedEntity {
        let identity = entity_identity(&entity, false);
        // Without --include, keep the relationships that UEG returned.
        let returned = tree.relations.is_empty().then(|| IncludeTree {
            relations: entity
                .relationships
                .keys()
                .map(|name| (name.clone(), IncludeTree::default()))
                .collect(),
        });
        let tree = returned.as_ref().unwrap_or(tree);
        let relationships =
            self.relationships(&identity.entity_ref, &entity.relationships, "", tree);
        NormalizedEntity {
            entity: identity,
            fields: entity.attributes,
            relationships,
        }
    }

    /// Summarize the relations `tree` names on one entity, whose include path
    /// is `parent` (empty for a result entity).
    fn relationships(
        &mut self,
        entity_ref: &str,
        relationships: &BTreeMap<String, EntityRelationship>,
        parent: &str,
        tree: &IncludeTree,
    ) -> BTreeMap<String, RelationshipSummary> {
        let mut summaries = BTreeMap::new();
        for (name, children) in &tree.relations {
            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}.{name}")
            };
            if !parent.is_empty() {
                self.nested.entry(path.clone()).or_default().sources += 1;
            }
            let Some(relation) = relationships.get(name) else {
                if parent.is_empty() {
                    self.warnings.push(format!(
                        "Requested relationship {name:?} on {entity_ref} was not returned; absence does not establish that no related entities exist."
                    ));
                } else {
                    self.nested.entry(path).or_default().missing += 1;
                }
                continue;
            };
            let Ok(identifiers) = try_parse_relationship_data(&relation.data) else {
                self.warnings.push(format!(
                    "Relationship {path:?} on {entity_ref} could not be decoded; its contents are unknown."
                ));
                continue;
            };
            let truncated = identifiers.len() > self.relation_limit;
            if truncated && parent.is_empty() {
                self.warnings.push(format!(
                    "Relationship {name:?} on {entity_ref} has {} entities; sample limited to {}. Re-query that relation more narrowly if needed.",
                    identifiers.len(),
                    self.relation_limit
                ));
            } else if truncated {
                self.nested.entry(path.clone()).or_default().truncated += 1;
            }
            let sample = identifiers
                .iter()
                .take(self.relation_limit)
                .map(|identifier| self.related(identifier, &path, children))
                .collect();
            summaries.insert(
                name.clone(),
                RelationshipSummary {
                    count: identifiers.len(),
                    truncated,
                    sample,
                },
            );
        }
        summaries
    }

    fn related(
        &mut self,
        identifier: &ResourceIdentifier,
        path: &str,
        children: &IncludeTree,
    ) -> RelatedEntity {
        let included = self.included;
        let resource = included.get(&entity_key(&identifier.kind, &identifier.id));
        let entity = resource
            .map(|related| entity_identity(related, true))
            .unwrap_or_else(|| identifier_identity(identifier));
        let relationships = if children.relations.is_empty() {
            BTreeMap::new()
        } else {
            let empty = BTreeMap::new();
            let returned = resource.map_or(&empty, |related| &related.relationships);
            self.relationships(&entity.entity_ref, returned, path, children)
        };
        RelatedEntity {
            entity,
            edge_fields: identifier.meta.clone(),
            relationships,
        }
    }

    /// The warnings about single entities, and the coverage of each nested path.
    fn finish(self) -> (Vec<String>, BTreeMap<String, NestedCoverage>) {
        (self.warnings, self.nested)
    }
}

/// One warning for each nested path that was missing or truncated.
fn nested_coverage_warnings(
    nested: &BTreeMap<String, NestedCoverage>,
    relation_limit: usize,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for (path, coverage) in nested {
        if coverage.missing > 0 {
            warnings.push(format!(
                "Relationship {path:?} was not returned for {} of {} sampled related entities; absence does not establish that no related entities exist.",
                coverage.missing, coverage.sources
            ));
        }
        if coverage.truncated > 0 {
            warnings.push(format!(
                "Relationship {path:?} has more than {relation_limit} entities on {} of {} sampled related entities; each sample is limited to {relation_limit}. Re-query that relation more narrowly if needed.",
                coverage.truncated, coverage.sources
            ));
        }
    }
    warnings
}

fn entity_identity(entity: &EntityResource, include_fields: bool) -> EntityIdentity {
    let entity_ref = string_attribute(&entity.attributes, "ref")
        .map(str::to_string)
        .unwrap_or_else(|| {
            if entity.id.starts_with("ref:") {
                entity.id.clone()
            } else {
                format!("ref:{}:{}", entity.kind, entity.id)
            }
        });
    let display_name = ["display_name", "name", "title", "summary"]
        .iter()
        .find_map(|key| string_attribute(&entity.attributes, key).map(str::to_string));
    EntityIdentity {
        entity_ref,
        kind: entity.kind.clone(),
        id: entity.id.clone(),
        display_name,
        fields: if include_fields {
            entity.attributes.clone()
        } else {
            BTreeMap::new()
        },
    }
}

fn identifier_identity(identifier: &ResourceIdentifier) -> EntityIdentity {
    EntityIdentity {
        entity_ref: if identifier.id.starts_with("ref:") {
            identifier.id.clone()
        } else {
            format!("ref:{}:{}", identifier.kind, identifier.id)
        },
        kind: identifier.kind.clone(),
        id: identifier.id.clone(),
        display_name: None,
        fields: BTreeMap::new(),
    }
}

fn string_attribute<'a>(attributes: &'a BTreeMap<String, Value>, key: &str) -> Option<&'a str> {
    attributes.get(key).and_then(Value::as_str)
}

pub(super) fn parse_relationship_data(value: &Value) -> Vec<ResourceIdentifier> {
    try_parse_relationship_data(value).unwrap_or_default()
}

fn try_parse_relationship_data(value: &Value) -> serde_json::Result<Vec<ResourceIdentifier>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value::<Vec<ResourceIdentifier>>(value.clone()).or_else(|_| {
        serde_json::from_value::<ResourceIdentifier>(value.clone()).map(|item| vec![item])
    })
}

pub(super) fn raw_response_metadata(raw: &Value) -> (Option<usize>, bool) {
    let count = raw.get("data").and_then(Value::as_array).map(Vec::len);
    let truncated = raw
        .pointer("/meta/page/next_cursor")
        .and_then(Value::as_str)
        .is_some_and(|cursor| !cursor.is_empty());
    (count, truncated)
}

fn entity_key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

/// Finds the kind that `kind:` or `ref:` selects. Text in a quoted value, such
/// as `title:"see kind:team"`, does not select a kind.
pub(super) fn infer_kind(query: &str) -> Option<String> {
    let quoted = quoted_bytes(query);
    [kind_pattern(), ref_kind_pattern()]
        .into_iter()
        .find_map(|pattern| {
            pattern.captures_iter(query).find_map(|captures| {
                let selector = captures.get(0)?;
                // A match can start with the space or '(' before the key.
                let key = selector
                    .as_str()
                    .trim_start_matches(|c: char| c.is_whitespace() || c == '(');
                let outside = !quoted[selector.end() - key.len()];
                outside.then(|| captures.get(1)).flatten()
            })
        })
        .map(|kind| kind.as_str().to_string())
}

/// Marks each byte of the query that is in a double-quoted value.
fn quoted_bytes(query: &str) -> Vec<bool> {
    let mut quoted = Vec::with_capacity(query.len());
    let mut in_quote = false;
    let mut escaped = false;
    for byte in query.bytes() {
        quoted.push(in_quote);
        if in_quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_quote = false;
            }
        } else if byte == b'"' {
            in_quote = true;
        }
    }
    quoted
}

fn kind_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?:^|[\s(])kind:([A-Za-z0-9_.-]+)").unwrap())
}

fn ref_kind_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r#"(?:^|[\s(])ref\s*:\s*"ref:([^:"]+):"#).unwrap())
}

fn free_text_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?:^|[\s(])free_text\s*:").unwrap())
}

fn has_semantic_top_level_or(query: &str) -> bool {
    let bytes = query.as_bytes();
    let mut minimum_depth = usize::MAX;
    let mut or_depths = Vec::new();
    let mut depth = 0usize;
    let mut in_quote = false;
    let mut escaped = false;

    for (index, byte) in bytes.iter().copied().enumerate() {
        if in_quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_quote = false;
            }
            continue;
        }
        match byte {
            b'"' => in_quote = true,
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b' ' | b'\t' | b'\r' | b'\n' => {}
            _ => {
                minimum_depth = minimum_depth.min(depth);
                if byte == b'O'
                    && bytes.get(index + 1) == Some(&b'R')
                    && boolean_boundary(bytes, index.checked_sub(1))
                    && boolean_boundary(bytes, Some(index + 2))
                {
                    or_depths.push(depth);
                }
            }
        }
    }
    or_depths.contains(&minimum_depth)
}

fn boolean_boundary(bytes: &[u8], index: Option<usize>) -> bool {
    let Some(byte) = index.and_then(|index| bytes.get(index)) else {
        return true;
    };
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | b'(' | b')')
}

fn is_valid_go_duration(value: &str) -> bool {
    if value.is_empty() || value.starts_with(['+', '-']) {
        return false;
    }
    let mut rest = value;
    while !rest.is_empty() {
        let number_len = duration_number_len(rest);
        if number_len == 0 {
            return false;
        }
        rest = &rest[number_len..];
        let Some(unit) = ["ns", "us", "µs", "ms", "s", "m", "h"]
            .iter()
            .find(|unit| rest.starts_with(**unit))
        else {
            return false;
        };
        rest = &rest[unit.len()..];
    }
    true
}

fn duration_number_len(value: &str) -> usize {
    let bytes = value.as_bytes();
    let integer_digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if integer_digits == 0 {
        return 0;
    }
    if bytes.get(integer_digits) != Some(&b'.') {
        return integer_digits;
    }
    let fraction_digits = bytes[integer_digits + 1..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if fraction_digits == 0 {
        integer_digits
    } else {
        integer_digits + 1 + fraction_digits
    }
}

pub(super) fn default_fields_for_kind(kind: &str) -> &'static [&'static str] {
    match kind {
        "service" => &[
            "name",
            "display_name",
            "owner",
            "team",
            "tier",
            "lifecycle",
            "service_health_status",
            "description",
            "contacts",
            "links",
            "additional_owners",
            "html_url",
            "ref",
        ],
        "team" => &[
            "name",
            "handle",
            "description",
            "user_count",
            "html_url",
            "ref",
        ],
        "user" => &["name", "email", "handle", "title", "status", "ref"],
        "system" => &[
            "name",
            "display_name",
            "owner",
            "description",
            "html_url",
            "ref",
        ],
        "repository" => &[
            "name",
            "display_name",
            "owner",
            "default_branch",
            "definition_github_url",
            "ref",
        ],
        "github.repository" => &[
            "name",
            "name_with_owner",
            "url",
            "visibility",
            "open_pull_requests_count",
            "ref",
        ],
        "integration.github.repository" => &[
            "name",
            "display_name",
            "full_name",
            "owner",
            "html_url",
            "ref",
        ],
        "code_location" => &[
            "name",
            "repository_id",
            "path_pattern",
            "source",
            "entity_ref",
            "ref",
        ],
        "ai_skill" => &[
            "name",
            "description",
            "owner",
            "team",
            "source_repo",
            "source_path",
            "source_url",
            "updated_at",
            "ref",
        ],
        "incident" => &[
            "public_id",
            "title",
            "state",
            "severity",
            "service_names",
            "teams",
            "visibility",
        ],
        "monitor" => &[
            "name",
            "status",
            "monitor_id",
            "service_tags",
            "host_tags",
            "env",
            "timestamp",
            "muted",
        ],
        "slo" => &[
            "name",
            "state",
            "target_threshold",
            "sli",
            "service_names",
            "team_names",
            "error_budget_remaining",
        ],
        "current_oncall" => &[
            "current_oncall_id",
            "oncall_service_id",
            "provider",
            "user_name",
            "user_email",
            "escalation_level",
        ],
        "integration.github.pull_request" => &[
            "title",
            "state",
            "updated_at",
            "mergeable",
            "changed_files",
            "html_url",
            "ref",
        ],
        "github.pull_request" => &[
            "title",
            "state",
            "updated_at",
            "mergeable",
            "review_decision",
            "url",
            "ref",
        ],
        "integration.jira.issue" => &[
            "key",
            "summary",
            "status",
            "status_category",
            "priority",
            "assignee_name",
            "due_date",
            "html_url",
            "ref",
        ],
        "api_endpoint" => &[
            "resource_name",
            "http_method",
            "http_route",
            "http_hosts",
            "endpoint_is_public",
            "endpoint_authenticated",
            "endpoint_is_rate_limited",
            "service_name",
            "team_names",
            "last_seen_traffic_at",
            "ref",
        ],
        "library_vulnerability" => &[
            "severity",
            "repository_id",
            "services",
            "package_normalized_name",
            "package_version",
            "advisory_id",
        ],
        "source_code_vulnerability" => &[
            "severity",
            "repository_id",
            "service_name",
            "package_decl_filename",
            "code_location_filename",
            "finding_type",
        ],
        "secret" | "iac_misconfiguration" => &["severity", "repository_id"],
        "integration.k8s.deployment" => &[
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
        "recommended_system" => &[
            "name",
            "display_name",
            "status",
            "owners",
            "components",
            "description",
            "html_url",
            "created_at",
        ],
        "code_violation" => &[
            "status",
            "k9_severity",
            "associated_service",
            "repository_id",
            "category",
            "message",
        ],
        _ => &[
            "name",
            "display_name",
            "title",
            "owner",
            "team",
            "status",
            "state",
            "html_url",
            "ref",
        ],
    }
}

pub(super) fn has_specific_default_fields(kind: &str) -> bool {
    matches!(
        kind,
        "service"
            | "team"
            | "user"
            | "system"
            | "repository"
            | "github.repository"
            | "integration.github.repository"
            | "code_location"
            | "ai_skill"
            | "incident"
            | "monitor"
            | "slo"
            | "current_oncall"
            | "integration.github.pull_request"
            | "github.pull_request"
            | "integration.jira.issue"
            | "api_endpoint"
            | "library_vulnerability"
            | "source_code_vulnerability"
            | "secret"
            | "iac_misconfiguration"
            | "integration.k8s.deployment"
            | "recommended_system"
            | "code_violation"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use mockito::Matcher;

    fn options(query: &str) -> EntityQueryOptions {
        EntityQueryOptions {
            query: query.into(),
            fields: Vec::new(),
            fields_by_kind: Vec::new(),
            generated_fields: Vec::new(),
            edge_fields: Vec::new(),
            include: Vec::new(),
            order_by: Vec::new(),
            limit: 25,
            max_results: None,
            cursor: None,
            free_text_match: None,
            include_total_count: false,
            timestamp_format: None,
            owned_by_my_teams: false,
            timeseries_interval: None,
            from: None,
            to: None,
            scopes: Vec::new(),
            relation_limit: 25,
            experimental: false,
            raw: false,
        }
    }

    fn hop(path: &str, source_kind: &str, target_kind: Option<&str>) -> IncludeHop {
        IncludeHop {
            path: path.into(),
            source_kind: source_kind.into(),
            relation: path.rsplit('.').next().unwrap().into(),
            target_kind: target_kind.map(str::to_string),
        }
    }

    #[test]
    fn builds_kind_scoped_convenience_queries() {
        assert_eq!(
            build_scoped_query(" service ", None).unwrap(),
            "kind:service"
        );
        assert_eq!(
            build_scoped_query(
                "integration.k8s.deployment",
                Some("name:api OR name:worker")
            )
            .unwrap(),
            "kind:integration.k8s.deployment AND (name:api OR name:worker)"
        );
    }

    #[test]
    fn rejects_invalid_scoped_convenience_queries() {
        assert!(build_scoped_query(" ", None).is_err());
        assert!(build_scoped_query("service", Some("  ")).is_err());
        assert!(build_scoped_query("service) OR (kind:repository", None).is_err());
        assert!(build_scoped_query("service", Some("")).is_err());
    }

    #[test]
    fn normalizes_valid_query_and_defaults() {
        let normalized =
            normalize_options(options("kind:service AND (owner:idp OR team:idp)")).unwrap();
        assert_eq!(normalized.kind, "service");
        assert!(normalized.fields.contains(&"owner".into()));
        assert_eq!(normalized.limit, 25);
        assert_eq!(normalized.relation_limit, 25);
    }

    #[test]
    fn rejects_query_without_concrete_kind() {
        let error = normalize_options(options("name:*catalog*")).unwrap_err();
        assert!(error.to_string().contains("must include kind:<kind>"));
        let error = normalize_options(options(r#"kind:"service""#)).unwrap_err();
        assert!(error.to_string().contains("quoted kind filters"));
        let normalized = normalize_options(options(r#"ref:"ref:team:idp""#)).unwrap();
        assert_eq!(normalized.kind, "team");

        // A kind named in a quoted value is text, not the query's scope.
        let error = normalize_options(options(r#"title:"see kind:team""#)).unwrap_err();
        assert!(error.to_string().contains("must include kind:<kind>"));
        // An escaped quote does not end the value.
        let normalized =
            normalize_options(options(r#"title:"say \"hi (kind:team" AND kind:service"#)).unwrap();
        assert_eq!(normalized.kind, "service");
    }

    #[test]
    fn rejects_semantic_top_level_or_but_allows_grouped_filters() {
        let error = normalize_options(options("kind:service OR kind:team")).unwrap_err();
        assert!(error.to_string().contains("top-level OR"));
        let error = normalize_options(options("(kind:service OR kind:team)")).unwrap_err();
        assert!(error.to_string().contains("top-level OR"));
        assert!(normalize_options(options("kind:service AND (owner:idp OR team:idp)")).is_ok());
    }

    #[test]
    fn validates_modes_limits_ordering_and_duration() {
        let mut invalid = options("kind:service");
        invalid.free_text_match = Some("contains".into());
        assert!(normalize_options(invalid).is_err());

        let mut invalid = options("kind:service");
        invalid.limit = 101;
        assert!(normalize_options(invalid).is_err());

        let mut invalid = options("kind:service");
        invalid.relation_limit = 0;
        assert!(normalize_options(invalid).is_err());

        let mut invalid = options("kind:service");
        invalid.order_by = vec!["name:sideways".into()];
        assert!(normalize_options(invalid).is_err());

        let mut invalid = options("kind:service");
        invalid.timeseries_interval = Some("0h".into());
        assert!(normalize_options(invalid).is_err());

        let error = normalize_options(options("kind:service AND free_text:catalog")).unwrap_err();
        assert!(error
            .to_string()
            .contains("free_text is not an entity field"));

        assert!(is_valid_go_duration("1h30m"));
        assert!(is_valid_go_duration("1.5h"));
    }

    #[test]
    fn absolute_windows_and_day_lookbacks_map_to_api_parameters() {
        let mut input = options("kind:service");
        input.from = Some("2026-09-17T10:00:00Z".into());
        input.to = Some("2026-09-17T11:00:00Z".into());
        input.scopes = vec!["env=prod".into()];
        let normalized = normalize_options(input).unwrap();
        let params: BTreeMap<_, _> = entity_query_params(&normalized, &[]).into_iter().collect();
        assert!(!params.contains_key("time[past]"));
        assert_eq!(params["time[start]"], "1789639200000");
        assert_eq!(params["time[end]"], "1789642800000");
        assert_eq!(params["properties[service][scope][*][env]"], "prod");
        let mut input = options("kind:service");
        input.timeseries_interval = Some("7d".into());
        assert_eq!(
            normalize_options(input).unwrap().time.past.as_deref(),
            Some("604800000ms")
        );
    }

    #[test]
    fn rejects_incomplete_reversed_conflicting_windows_and_bad_scopes() {
        let mut input = options("kind:service");
        input.from = Some("2026-09-17T11:00:00Z".into());
        assert!(normalize_options(input.clone()).is_err());
        input.to = Some("2026-09-17T10:00:00Z".into());
        assert!(normalize_options(input.clone()).is_err());
        input.to = Some("2026-09-17T12:00:00Z".into());
        input.timeseries_interval = Some("1h".into());
        assert!(normalize_options(input).is_err());
        let mut input = options("kind:service");
        input.timeseries_interval = Some("-7d".into());
        assert!(normalize_options(input).is_err());
        for bad in ["env", "env=", "env=prod*", "env=prod OR test"] {
            assert!(normalize_scopes(vec![bad.into()], "service").is_err());
        }
        assert!(normalize_scopes(vec!["env=prod".into(), "env=dev".into()], "service").is_err());
        assert!(normalize_scopes(vec!["env=prod".into()], "integration.test").is_err());
    }

    #[test]
    fn builds_entity_query_parameters() {
        let mut input = options("kind:integration.github.repository AND name:api");
        input.include = vec!["pull_requests".into()];
        input.order_by = vec![" updated_at:DESC ".into(), "name".into()];
        input.cursor = Some("cursor value".into());
        input.include_total_count = true;
        let normalized = normalize_options(input).unwrap();
        let params: BTreeMap<_, _> = entity_query_params(&normalized, &first_hops(&normalized))
            .into_iter()
            .collect();
        assert_eq!(params["page[cursor]"], "cursor value");
        assert_eq!(params["order_by"], "updated_at:desc,name:asc");
        assert_eq!(params["meta[fields]"], "total_count");
        assert!(params.contains_key("fields[integration.github.pull_request]"));
    }

    #[tokio::test]
    async fn experimental_opt_in_is_sent_echoed_and_continued_only_when_requested() {
        // test_config sets process-wide env, so hold the shared lock.
        let _guard = crate::test_support::lock_env().await;
        let cfg = crate::test_support::test_config("http://localhost");
        let default = normalize_options(options("kind:service")).unwrap();
        let params = entity_query_params(&default, &[]);
        assert!(!params.iter().any(|(key, _)| key == "experimental"));
        assert!(!next_request(&cfg, &default, &params, &[], "next")
            .args
            .contains(&"--experimental".to_string()));

        let mut input = options("kind:code_violation");
        input.experimental = true;
        let opted_in = normalize_options(input).unwrap();
        let params = entity_query_params(&opted_in, &[]);
        assert!(params.contains(&("experimental".into(), "true".into())));
        let args = next_request(&cfg, &opted_in, &params, &[], "next").args;
        assert!(args.contains(&"--experimental".to_string()), "{args:?}");
        let echo = serde_json::to_value(
            normalize_entities_response(
                &opted_in,
                serde_json::from_value(serde_json::json!({"data": []})).unwrap(),
            )
            .query,
        )
        .unwrap();
        assert_eq!(echo["experimental"], true);
        let echo = serde_json::to_value(
            normalize_entities_response(
                &default,
                serde_json::from_value(serde_json::json!({"data": []})).unwrap(),
            )
            .query,
        )
        .unwrap();
        assert!(echo.get("experimental").is_none());
        crate::test_support::cleanup_env();
    }

    #[test]
    fn projects_related_kinds_and_edges_without_overwriting_root_fields() {
        let mut input = options("kind:service");
        input.fields = vec!["name".into()];
        input.include = vec!["owner_teams".into(), "runtime_downstream_services".into()];
        input.fields_by_kind = vec!["team=name,handle".into(), "team=handle,user_count".into()];
        input.edge_fields = vec!["runtime_downstream_services=requests_count,error_rate".into()];
        let normalized = normalize_options(input).unwrap();
        let hops = [
            hop("owner_teams", "service", Some("team")),
            hop("runtime_downstream_services", "service", Some("service")),
        ];
        let params: BTreeMap<_, _> = entity_query_params(&normalized, &hops)
            .into_iter()
            .collect();
        assert_eq!(params["fields[service]"], "name");
        assert_eq!(params["fields[team]"], "name,handle,user_count");
        assert_eq!(
            params["fields[service.runtime_downstream_services]"],
            "requests_count,error_rate"
        );
    }

    #[test]
    fn rejects_ambiguous_or_unused_field_selections() {
        for bad in ["team", "=name", "team=", "team=name,", "team=name=owner"] {
            assert!(
                parse_field_selections(vec![bad.into()], "fields").is_err(),
                "{bad}"
            );
        }
        let mut input = options("kind:service");
        input.fields = vec!["name".into()];
        input.fields_by_kind = vec!["service=owner".into()];
        assert!(normalize_options(input)
            .unwrap_err()
            .to_string()
            .contains("either --field"));
        let mut input = options("kind:service");
        input.edge_fields = vec!["runtime_downstream_services=error_rate".into()];
        assert!(normalize_options(input)
            .unwrap_err()
            .to_string()
            .contains("requires --include"));
        let mut input = options("kind:service");
        input.fields_by_kind = vec!["team=name".into()];
        assert!(normalize_options(input).is_err());
    }

    #[test]
    fn normalizes_relationships_and_pagination() {
        let mut input = options("kind:service");
        input.include = vec!["owner_teams".into()];
        let normalized_options = normalize_options(input).unwrap();
        let response: EntitiesResponse = serde_json::from_value(serde_json::json!({
            "data": [{
                "type": "service",
                "id": "checkout",
                "attributes": {"name": "checkout", "owner": "payments", "ref": "ref:service:checkout"},
                "relationships": {"owner_teams": {"data": [{"type": "team", "id": "payments"}]}}
            }],
            "included": [{
                "type": "team",
                "id": "payments",
                "attributes": {"name": "Payments", "handle": "payments"}
            }],
            "meta": {"total_count": 3, "page": {"next_cursor": "next"}}
        }))
        .unwrap();
        let normalized = normalize_entities_response(&normalized_options, response);
        assert_eq!(normalized.count, 1);
        assert_eq!(normalized.total_count, Some(3));
        assert!(normalized.page.truncated);
        assert_eq!(
            normalized.results[0].relationships["owner_teams"].sample[0]
                .entity
                .display_name
                .as_deref(),
            Some("Payments")
        );
    }

    #[test]
    fn normalizes_single_null_malformed_and_truncated_relations() {
        let mut input = options("kind:service");
        input.relation_limit = 1;
        let normalized_options = normalize_options(input).unwrap();
        let response: EntitiesResponse = serde_json::from_value(serde_json::json!({
            "data": [{
                "type": "service",
                "id": "checkout",
                "attributes": {},
                "relationships": {
                    "single": {"data": {"type": "team", "id": "payments"}},
                    "many": {"data": [
                        {"type": "system", "id": "store"},
                        {"type": "system", "id": "billing"}
                    ]},
                    "empty": {"data": null},
                    "malformed": {"data": "not-an-identifier"}
                }
            }],
            "meta": {"page": {"next_cursor": ""}}
        }))
        .unwrap();

        let normalized = normalize_entities_response(&normalized_options, response);

        let entity = &normalized.results[0];
        assert_eq!(entity.entity.entity_ref, "ref:service:checkout");
        assert_eq!(entity.relationships["single"].count, 1);
        assert_eq!(entity.relationships["many"].count, 2);
        assert!(entity.relationships["many"].truncated);
        assert_eq!(entity.relationships["empty"].count, 0);
        assert!(!entity.relationships.contains_key("malformed"));
        assert!(normalized
            .warnings
            .iter()
            .any(|warning| warning.contains("could not be decoded")));
        assert!(normalized
            .warnings
            .iter()
            .any(|warning| warning.contains("sample limited to 1")));
    }

    #[test]
    fn preserves_selected_attributes_edge_values_and_server_warnings() {
        let mut input = options("kind:service");
        input.include = vec!["runtime_downstream_services".into(), "owner_teams".into()];
        let opts = normalize_options(input).unwrap();
        let response = serde_json::from_value(serde_json::json!({
            "data": [{"type": "service", "id": "ref:service:checkout", "attributes": {
                "name": "checkout", "display_name": "Checkout API", "active_incidents_count": null
            }, "relationships": {"runtime_downstream_services": {"data": [{
                "type": "service", "id": "ref:service:payments",
                "meta": {"requests_count": 42, "error_rate": null}
            }]}}}],
            "meta": {"warnings": {"omitted_relations": [{"relation": "owner_teams", "reason": "access denied"}]}}
        })).unwrap();
        let result = normalize_entities_response(&opts, response);
        assert_eq!(result.results[0].fields["name"], "checkout");
        assert_eq!(result.results[0].fields["display_name"], "Checkout API");
        assert!(result.results[0].fields["active_incidents_count"].is_null());
        let edge = &result.results[0].relationships["runtime_downstream_services"].sample[0];
        assert_eq!(edge.entity.entity_ref, "ref:service:payments");
        assert_eq!(edge.edge_fields["requests_count"], 42);
        assert!(edge.edge_fields["error_rate"].is_null());
        assert!(result.server_warnings.is_some());
        assert!(result
            .warnings
            .iter()
            .any(|warning| warning.contains("owner_teams")));
    }

    #[test]
    fn rejects_missing_entity_list_instead_of_reporting_empty_results() {
        assert!(serde_json::from_value::<EntitiesResponse>(
            serde_json::json!({"unexpected": true})
        )
        .is_err());
        // A relationship without linkage data is unknown, not an empty relation.
        assert!(
            serde_json::from_value::<EntitiesResponse>(serde_json::json!({
                "data": [{"type": "service", "id": "checkout", "relationships": {
                    "owner_teams": {"links": {"related": "/teams"}}
                }}]
            }))
            .is_err()
        );
    }

    #[tokio::test]
    async fn query_entities_sends_encoded_parameters() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let query = "kind:service AND owner:payments";
        let mock = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded("query".into(), query.into()),
                Matcher::UrlEncoded("page[limit]".into(), "25".into()),
                Matcher::UrlEncoded("time[past]".into(), "1h".into()),
                Matcher::UrlEncoded(
                    "fields[service]".into(),
                    default_fields_for_kind("service").join(","),
                ),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[],"meta":{"page":{"next_cursor":""}}}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        query_entities(&cfg, options(query)).await.unwrap();

        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_reports_api_errors() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::Any)
            .with_status(500)
            .with_body("entity graph unavailable")
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let error = query_entities(&cfg, options("kind:service"))
            .await
            .unwrap_err();

        assert!(error
            .to_string()
            .contains("failed to query Datadog entities"));
        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_rejects_attribute_includes_from_live_schema() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let schema = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/service")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"service","attributes":{"attribute_types":{"owner":{"dataType":"string"}},"relations":{"owner_teams":{"target_kind":"team"}}}}}"#,
            )
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:service");
        input.include = vec!["owner".into()];

        let error = query_entities(&cfg, input).await.unwrap_err();

        assert!(error.to_string().contains("attribute, not a relation"));
        schema.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_projects_known_relation_target_kinds() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let schema = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/service")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"service","attributes":{"relations":{"owner_teams":{"target_kind":"team"},"systems":{"target_kind":"system"}}}}}"#,
            )
            .create_async()
            .await;
        let entities = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded(
                    "fields[team]".into(),
                    default_fields_for_kind("team").join(","),
                ),
                Matcher::UrlEncoded(
                    "fields[system]".into(),
                    default_fields_for_kind("system").join(","),
                ),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[],"meta":{"page":{"next_cursor":""}}}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:service");
        input.include = vec!["owner_teams".into(), "systems".into()];

        query_entities(&cfg, input).await.unwrap();

        schema.assert_async().await;
        entities.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_continues_when_kind_schema_is_unavailable() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let schema = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/service")
            .with_status(500)
            .with_body("schema unavailable")
            .create_async()
            .await;
        let entities = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[],"meta":{"page":{"next_cursor":""}}}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:service");
        input.include = vec!["owner_teams".into()];

        query_entities(&cfg, input).await.unwrap();

        schema.assert_async().await;
        entities.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_sends_experimental_opt_in_to_schema_and_entities() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let opted_in = || Matcher::UrlEncoded("experimental".into(), "true".into());
        let schema = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/integration.terraform.workspace")
            .match_query(opted_in())
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"integration.terraform.workspace","attributes":{"release_status":"prod","attribute_types":{"name":{"dataType":"string"}},"relations":{"terraform_assessment_result":{"target_kind":"integration.terraform.assessment_result","release_status":"experimental"}}}}}"#,
            )
            .create_async()
            .await;
        let related_schema = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/integration.terraform.assessment_result")
            .match_query(opted_in())
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"integration.terraform.assessment_result","attributes":{"release_status":"experimental","attribute_types":{"drifted":{"dataType":"bool","release_status":"experimental"}}}}}"#,
            )
            .create_async()
            .await;
        let entities = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::AllOf(vec![
                opted_in(),
                Matcher::UrlEncoded("include".into(), "terraform_assessment_result".into()),
                Matcher::UrlEncoded(
                    "fields[integration.terraform.assessment_result]".into(),
                    "drifted".into(),
                ),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[],"meta":{"page":{"next_cursor":""}}}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:integration.terraform.workspace");
        input.include = vec!["terraform_assessment_result".into()];
        input.fields_by_kind = vec!["integration.terraform.assessment_result=drifted".into()];
        input.experimental = true;

        query_entities(&cfg, input).await.unwrap();

        schema.assert_async().await;
        related_schema.assert_async().await;
        entities.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_explains_kinds_hidden_from_the_org() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::UrlEncoded(
                "query".into(),
                "kind:code_violation".into(),
            ))
            .with_status(404)
            .with_body(r#"{"errors":[{"title":"Generic Error","detail":"unsupported kind: code_violation"}]}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let error = query_entities(&cfg, options("kind:code_violation"))
            .await
            .unwrap_err()
            .to_string();

        assert!(
            error.starts_with("failed to query Datadog entities"),
            "{error}"
        );
        assert!(
            error.contains("Kind \"code_violation\" is not available"),
            "{error}"
        );
        assert!(error.contains("passes --experimental"), "{error}");
        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_rejects_malformed_json() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("not json")
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let error = query_entities(&cfg, options("kind:service"))
            .await
            .unwrap_err();

        assert!(format!("{error:#}").contains("expected ident"));
        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[test]
    fn accepts_dotted_include_paths_and_rejects_empty_hops() {
        let mut input = options("kind:service");
        input.include = vec![" owner_teams.users ".into(), "systems".into()];
        input.edge_fields = vec![
            "runtime_downstream_services=requests_count".into(),
            "runtime_downstream_services.runtime_downstream_services=error_rate".into(),
        ];
        input
            .include
            .push("runtime_downstream_services.runtime_downstream_services".into());
        let normalized = normalize_options(input).unwrap();
        assert_eq!(
            normalized.include,
            vec![
                "owner_teams.users",
                "systems",
                "runtime_downstream_services.runtime_downstream_services"
            ]
        );
        for bad in ["owner_teams..users", ".users", "owner_teams."] {
            let mut input = options("kind:service");
            input.include = vec![bad.into()];
            let error = normalize_options(input).unwrap_err().to_string();
            assert!(error.contains("one relation per hop"), "{bad}: {error}");
        }
    }

    #[test]
    fn edge_fields_require_an_include_that_expands_their_path() {
        let mut input = options("kind:service");
        input.include = vec!["owner_teams.users".into()];
        input.edge_fields = vec!["owner_teams=role".into()];
        assert!(normalize_options(input).is_ok());
        for path in ["owner_teams.users.teams", "owner", "owner_teams.user"] {
            let mut input = options("kind:service");
            input.include = vec!["owner_teams.users".into()];
            input.edge_fields = vec![format!("{path}=role")];
            let error = normalize_options(input).unwrap_err().to_string();
            assert!(
                error.contains(&format!("requires --include {path}")),
                "{error}"
            );
        }
    }

    #[test]
    fn relation_samples_can_reach_five_hundred_entities() {
        let mut input = options("kind:service");
        input.relation_limit = 500;
        assert_eq!(normalize_options(input).unwrap().relation_limit, 500);
        let mut input = options("kind:service");
        input.relation_limit = 501;
        assert!(normalize_options(input)
            .unwrap_err()
            .to_string()
            .contains("--relation-limit must be between 1 and 500"));
    }

    #[test]
    fn include_tree_merges_shared_prefixes_in_request_order() {
        let tree = IncludeTree::new(&[
            "owner_teams.users".into(),
            "systems".into(),
            "owner_teams.parent_teams.users".into(),
        ]);
        let names = |tree: &IncludeTree| {
            tree.relations
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&tree), ["owner_teams", "systems"]);
        let owner_teams = &tree.relations[0].1;
        assert_eq!(names(owner_teams), ["users", "parent_teams"]);
        assert_eq!(names(&owner_teams.relations[1].1), ["users"]);
        assert!(tree.relations[1].1.relations.is_empty());
    }

    #[tokio::test]
    async fn edge_fields_are_keyed_by_the_kind_their_last_hop_starts_from() {
        let _guard = crate::test_support::lock_env().await;
        let mut input = options("kind:service");
        input.include = vec![
            "runtime_downstream_services.runtime_downstream_services".into(),
            "owner_teams.users".into(),
        ];
        input.edge_fields = vec![
            "runtime_downstream_services=requests_count".into(),
            "runtime_downstream_services.runtime_downstream_services=requests_count,error_rate"
                .into(),
            "owner_teams.users=role".into(),
        ];
        let normalized = normalize_options(input).unwrap();
        let hops = [
            hop("runtime_downstream_services", "service", Some("service")),
            hop(
                "runtime_downstream_services.runtime_downstream_services",
                "service",
                Some("service"),
            ),
            hop("owner_teams", "service", Some("team")),
            hop("owner_teams.users", "team", Some("user")),
        ];
        let params: BTreeMap<_, _> = entity_query_params(&normalized, &hops)
            .into_iter()
            .collect();
        assert_eq!(
            params["include"],
            "runtime_downstream_services.runtime_downstream_services,owner_teams.users"
        );
        // One UEG selection covers the relation at both depths.
        assert_eq!(
            params["fields[service.runtime_downstream_services]"],
            "requests_count,error_rate"
        );
        assert_eq!(params["fields[team.users]"], "role");
        assert!(!params.contains_key("fields[service.owner_teams.users]"));

        let cfg = crate::test_support::test_config("http://127.0.0.1:1");
        let params = entity_query_params(&normalized, &hops);
        let args = next_request(&cfg, &normalized, &params, &hops, "next").args;
        crate::test_support::cleanup_env();
        let has_pair = |flag: &str, value: &str| {
            args.windows(2)
                .any(|pair| pair[0] == flag && pair[1] == value)
        };
        assert!(has_pair(
            "--include",
            "runtime_downstream_services.runtime_downstream_services,owner_teams.users"
        ));
        assert!(has_pair("--edge-fields", "owner_teams.users=role"));
        assert!(has_pair(
            "--edge-fields",
            "runtime_downstream_services=requests_count"
        ));
        assert!(has_pair(
            "--edge-fields",
            "runtime_downstream_services.runtime_downstream_services=requests_count,error_rate"
        ));
        assert!(!args.iter().any(|arg| {
            arg.starts_with("service.runtime_downstream_services=")
                || arg.starts_with("team.users=")
        }));
    }

    #[test]
    fn required_fields_follow_nested_hops() {
        let mut input = options("kind:service");
        input.include = vec!["code_locations.repository.pull_requests".into()];
        let normalized = normalize_options(input).unwrap();
        let hops = [
            hop("code_locations", "service", Some("code_location")),
            hop(
                "code_locations.repository",
                "code_location",
                Some("github.repository"),
            ),
            hop(
                "code_locations.repository.pull_requests",
                "github.repository",
                None,
            ),
        ];
        let params: BTreeMap<_, _> = entity_query_params(&normalized, &hops)
            .into_iter()
            .collect();
        assert_eq!(
            params["fields[github.pull_request]"],
            default_fields_for_kind("github.pull_request").join(",")
        );
    }

    fn nested_response() -> EntitiesResponse {
        serde_json::from_value(serde_json::json!({
            "data": [{
                "type": "service", "id": "ref:service:checkout",
                "attributes": {"name": "checkout"},
                "relationships": {
                    "owner_teams": {"data": [
                        {"type": "team", "id": "ref:team:payments"},
                        {"type": "team", "id": "ref:team:platform"},
                        {"type": "team", "id": "ref:team:unknown"}
                    ]},
                    "users": {"data": [{"type": "user", "id": "ref:user:stray"}]}
                }
            }],
            "included": [
                {"type": "team", "id": "ref:team:payments", "attributes": {"name": "Payments"},
                 "relationships": {"users": {"data": [
                    {"type": "user", "id": "ref:user:ana", "meta": {"role": "admin"}},
                    {"type": "user", "id": "ref:user:bo"},
                    {"type": "user", "id": "ref:user:cy"}
                 ]}}},
                {"type": "team", "id": "ref:team:platform", "attributes": {"name": "Platform"}},
                {"type": "user", "id": "ref:user:ana", "attributes": {"name": "Ana"}},
                {"type": "user", "id": "ref:user:bo", "attributes": {"name": "Bo"}}
            ],
            "meta": {"page": {"next_cursor": ""}}
        }))
        .unwrap()
    }

    #[test]
    fn normalizes_nested_relationships_from_included_entities() {
        let mut input = options("kind:service");
        input.include = vec!["owner_teams.users".into()];
        input.relation_limit = 2;
        let normalized =
            normalize_entities_response(&normalize_options(input).unwrap(), nested_response());
        let result = &normalized.results[0];
        // Only requested relations are rendered at the root.
        assert_eq!(
            result.relationships.keys().collect::<Vec<_>>(),
            ["owner_teams"]
        );
        let teams = &result.relationships["owner_teams"];
        assert_eq!(teams.count, 3);
        assert!(teams.truncated);
        assert_eq!(teams.sample.len(), 2);
        let payments = &teams.sample[0];
        assert_eq!(payments.entity.display_name.as_deref(), Some("Payments"));
        let users = &payments.relationships["users"];
        assert_eq!(users.count, 3);
        assert!(users.truncated);
        assert_eq!(users.sample[0].entity.display_name.as_deref(), Some("Ana"));
        assert_eq!(users.sample[0].edge_fields["role"], "admin");
        assert!(users.sample[0].relationships.is_empty());
        assert_eq!(users.sample[1].entity.entity_ref, "ref:user:bo");
        // Platform was returned without users.
        assert!(teams.sample[1].relationships.is_empty());
        let warnings = normalized.warnings.join("\n");
        assert!(warnings.contains(r#"Relationship "owner_teams" on ref:service:checkout has 3 entities; sample limited to 2."#), "{warnings}");
        assert!(warnings.contains(r#"Relationship "owner_teams.users" was not returned for 1 of 2 sampled related entities"#), "{warnings}");
        assert!(warnings.contains(r#"Relationship "owner_teams.users" has more than 2 entities on 1 of 2 sampled related entities"#), "{warnings}");
        let json = serde_json::to_value(&normalized).unwrap();
        assert_eq!(
            json["results"][0]["relationships"]["owner_teams"]["sample"][0]["relationships"]
                ["users"]["sample"][0]["ref"],
            "ref:user:ana"
        );
        assert!(
            json["results"][0]["relationships"]["owner_teams"]["sample"][1]
                .get("relationships")
                .is_none()
        );
    }

    #[test]
    fn nested_relationships_of_entities_missing_from_included_are_unknown() {
        let mut input = options("kind:service");
        input.include = vec!["owner_teams.users".into()];
        let normalized =
            normalize_entities_response(&normalize_options(input).unwrap(), nested_response());
        let teams = &normalized.results[0].relationships["owner_teams"];
        let unknown = &teams.sample[2];
        assert_eq!(unknown.entity.entity_ref, "ref:team:unknown");
        assert!(unknown.relationships.is_empty());
        assert!(normalized.warnings.iter().any(|warning| warning.contains(
            r#"Relationship "owner_teams.users" was not returned for 2 of 3 sampled related entities"#
        )));
    }

    #[test]
    fn nested_relationships_that_cannot_be_decoded_are_reported() {
        let mut input = options("kind:service");
        input.include = vec!["owner_teams.users".into()];
        let response = serde_json::from_value(serde_json::json!({
            "data": [{"type": "service", "id": "ref:service:checkout", "relationships": {
                "owner_teams": {"data": [{"type": "team", "id": "ref:team:payments"}]}
            }}],
            "included": [{"type": "team", "id": "ref:team:payments", "relationships": {
                "users": {"data": "not-an-identifier"}
            }}]
        }))
        .unwrap();
        let normalized = normalize_entities_response(&normalize_options(input).unwrap(), response);
        let payments = &normalized.results[0].relationships["owner_teams"].sample[0];
        assert!(payments.relationships.is_empty());
        assert!(normalized.warnings.iter().any(|warning| warning
            == r#"Relationship "owner_teams.users" on ref:team:payments could not be decoded; its contents are unknown."#));
    }

    #[test]
    fn explains_include_depth_errors() {
        let normalized = normalize_options(options("kind:service")).unwrap();
        let too_deep = entity_request_error(anyhow::Error::new(raw_client::HttpError {
            status: 400,
            method: "GET".into(),
            url: "https://api.datadoghq.com/api/v2/idp/entity_graph/entities".into(),
            body: r#"{"errors":[{"title":"Generic Error","detail":"includes are 4 relations deep; at most 3 are supported for this kind"}]}"#.into(),
            rate_limit: None,
        }), &normalized);
        let message = format!("{too_deep:#}");
        assert!(
            message.contains("Query the kind an earlier hop reaches"),
            "{message}"
        );
        assert!(
            message.contains("includes are 4 relations deep"),
            "{message}"
        );
        assert_eq!(
            too_deep
                .downcast_ref::<raw_client::HttpError>()
                .unwrap()
                .status,
            400
        );
        let other = entity_request_error(
            anyhow::Error::new(raw_client::HttpError {
                status: 400,
                method: "GET".into(),
                url: "https://api.datadoghq.com/api/v2/idp/entity_graph/entities".into(),
                body: "service relation 'owners' not found".into(),
                rate_limit: None,
            }),
            &normalized,
        );
        let message = format!("{other:#}");
        assert!(
            message.starts_with("failed to query Datadog entities: GET"),
            "{message}"
        );
        assert!(!message.contains("earlier hop"), "{message}");
    }

    #[test]
    fn nested_hops_find_related_entities_that_are_also_results() {
        let mut input = options("kind:service");
        input.include = vec!["runtime_downstream_services.owner_teams".into()];
        let normalized = normalize_options(input).unwrap();
        // The callee is also a result, so the response holds it only in `data`.
        let response: EntitiesResponse = serde_json::from_value(serde_json::json!({
            "data": [
                {"type": "service", "id": "ref:service:checkout",
                 "relationships": {"runtime_downstream_services": {"data": [
                    {"type": "service", "id": "ref:service:payments"}
                 ]}}},
                {"type": "service", "id": "ref:service:payments",
                 "relationships": {
                    "runtime_downstream_services": {"data": []},
                    "owner_teams": {"data": [{"type": "team", "id": "ref:team:payments"}]}
                 }}
            ],
            "included": [{"type": "team", "id": "ref:team:payments"}],
            "meta": {"page": {"next_cursor": ""}}
        }))
        .unwrap();

        let normalized = normalize_entities_response(&normalized, response);

        let callee = &normalized.results[0].relationships["runtime_downstream_services"].sample[0];
        let teams = &callee.relationships["owner_teams"];
        assert_eq!(teams.count, 1);
        assert_eq!(teams.sample[0].entity.entity_ref, "ref:team:payments");
        assert!(normalized.warnings.is_empty(), "{:?}", normalized.warnings);
    }

    #[tokio::test]
    async fn related_projections_wait_for_hops_without_a_schema() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let service = mock_kind(
            &mut server,
            "service",
            serde_json::json!({"name": {"dataType": "string"}}),
            serde_json::json!({"owner_teams": {"target_kind": "team"}}),
        )
        .await;
        let team = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/team")
            .with_status(500)
            .with_body("schema unavailable")
            .create_async()
            .await;
        let user = mock_kind(
            &mut server,
            "user",
            serde_json::json!({"email": {"dataType": "string"}}),
            serde_json::json!({}),
        )
        .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:service");
        input.include = vec!["owner_teams.users".into()];
        input.fields_by_kind = vec!["user=email".into()];
        let mut options = normalize_options(input).unwrap();
        let mut warnings = Vec::new();

        let hops = prepare_query(&cfg, &mut options, &mut warnings)
            .await
            .unwrap();

        assert_eq!(hops, [hop("owner_teams", "service", Some("team"))]);
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains(r#"Live schema for "team" was unavailable"#)),
            "{warnings:?}"
        );
        let params: BTreeMap<_, _> = entity_query_params(&options, &hops).into_iter().collect();
        assert_eq!(params["fields[user]"], "email");
        service.assert_async().await;
        team.assert_async().await;
        user.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn related_projections_must_match_a_resolved_include() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let service = mock_kind(
            &mut server,
            "service",
            serde_json::json!({"name": {"dataType": "string"}}),
            serde_json::json!({"owner_teams": {"target_kind": "team"}}),
        )
        .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:service");
        input.include = vec!["owner_teams".into()];
        input.fields_by_kind = vec!["user=email".into()];
        let mut options = normalize_options(input).unwrap();

        let error = prepare_query(&cfg, &mut options, &mut Vec::new())
            .await
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("--fields user=... does not target any expanded relation"),
            "{error}"
        );
        service.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn continuations_replay_the_first_page_projection() {
        let _guard = crate::test_support::lock_env().await;
        let cfg = crate::test_support::test_config("http://127.0.0.1:1");
        let mut input = options("kind:service");
        input.include = vec!["owner_teams.users".into()];
        input.fields_by_kind = vec!["team=handle".into()];
        let normalized = normalize_options(input).unwrap();
        let hops = [
            hop("owner_teams", "service", Some("team")),
            hop("owner_teams.users", "team", Some("user")),
        ];
        let params = entity_query_params(&normalized, &hops);

        let args = next_request(&cfg, &normalized, &params, &hops, "next").args;

        let has_pair = |flag: &str, value: String| {
            args.windows(2)
                .any(|pair| pair[0] == flag && pair[1] == value)
        };
        // The caller chose the team fields; pup chose the others.
        let defaults = |kind: &str| format!("{kind}={}", default_fields_for_kind(kind).join(","));
        assert!(has_pair("--fields", "team=handle".into()), "{args:?}");
        assert!(
            has_pair("--generated-fields", defaults("service")),
            "{args:?}"
        );
        assert!(has_pair("--generated-fields", defaults("user")), "{args:?}");
        assert_eq!(args.iter().filter(|arg| *arg == "--fields").count(), 1);
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn only_generated_fields_skip_validation() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let name_only = serde_json::json!({"name": {"dataType": "string"}});
        let _service = mock_kind(
            &mut server,
            "service",
            name_only.clone(),
            serde_json::json!({"owner_teams": {"target_kind": "team"}}),
        )
        .await;
        let _team = mock_kind(
            &mut server,
            "team",
            serde_json::json!({"name": {"dataType": "string"}, "slack": {"dataType": "string"}}),
            serde_json::json!({}),
        )
        .await;
        let cfg = crate::test_support::test_config(&server.url());
        let joined = |kind: &str| default_fields_for_kind(kind).join(",");
        let defaults = |kind: &str| format!("{kind}={}", joined(kind));
        let request = |fields_by_kind: Vec<String>, generated_fields: Vec<String>| {
            let mut input = options("kind:service");
            input.include = vec!["owner_teams".into()];
            input.fields_by_kind = fields_by_kind;
            input.generated_fields = generated_fields;
            normalize_options(input).unwrap()
        };
        // The defaults name fields that these schemas do not declare.
        for (fields_by_kind, generated_fields, error) in [
            (
                vec![defaults("service"), defaults("team")],
                vec![],
                r#"unknown field "display_name" for kind "service""#,
            ),
            (
                vec!["team=handel".into()],
                vec![defaults("team")],
                r#"unknown field "handel" for kind "team""#,
            ),
            (
                vec![defaults("user")],
                vec![],
                "--fields user=... does not target any expanded relation",
            ),
        ] {
            let mut options = request(fields_by_kind, generated_fields);
            let message = prepare_query(&cfg, &mut options, &mut Vec::new())
                .await
                .unwrap_err()
                .to_string();
            assert!(message.contains(error), "{message}");
        }

        let mut options = request(
            vec!["team=slack".into()],
            vec![defaults("service"), defaults("team")],
        );
        let hops = prepare_query(&cfg, &mut options, &mut Vec::new())
            .await
            .unwrap();

        // The schema does not replace the fields that pup chose for page 1.
        assert_eq!(options.fields, default_fields_for_kind("service"));
        let params = entity_query_params(&options, &hops);
        let sent: BTreeMap<_, _> = params.iter().cloned().collect();
        assert_eq!(sent["fields[service]"], joined("service"));
        assert_eq!(sent["fields[team]"], format!("{},slack", joined("team")));
        let args = next_request(&cfg, &options, &params, &hops, "next").args;
        let has_pair = |flag: &str, value: String| {
            args.windows(2)
                .any(|pair| pair[0] == flag && pair[1] == value)
        };
        assert!(has_pair("--fields", "team=slack".into()), "{args:?}");
        assert!(has_pair("--generated-fields", defaults("team")), "{args:?}");
        assert!(
            has_pair("--generated-fields", defaults("service")),
            "{args:?}"
        );
        crate::test_support::cleanup_env();
    }

    fn kind_schema(
        kind: &str,
        attributes: serde_json::Value,
        relations: serde_json::Value,
    ) -> String {
        serde_json::json!({"data": {"id": kind, "attributes": {
            "attribute_types": attributes, "relations": relations
        }}})
        .to_string()
    }

    async fn mock_kind(
        server: &mut mockito::ServerGuard,
        kind: &str,
        attributes: serde_json::Value,
        relations: serde_json::Value,
    ) -> mockito::Mock {
        server
            .mock(
                "GET",
                format!("/api/v2/idp/entity_graph/kinds/{kind}").as_str(),
            )
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(kind_schema(kind, attributes, relations))
            .expect(1)
            .create_async()
            .await
    }

    #[tokio::test]
    async fn query_entities_validates_every_hop_against_its_kind() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let service = mock_kind(
            &mut server,
            "service",
            serde_json::json!({"name": {"dataType": "string"}}),
            serde_json::json!({
                "owner_teams": {"target_kind": "team"},
                "runtime_downstream_services": {"target_kind": "service"}
            }),
        )
        .await;
        let team = mock_kind(
            &mut server,
            "team",
            serde_json::json!({"handle": {"dataType": "string"}}),
            serde_json::json!({"users": {"target_kind": "user"}}),
        )
        .await;
        let user = mock_kind(
            &mut server,
            "user",
            serde_json::json!({"email": {"dataType": "string"}}),
            serde_json::json!({}),
        )
        .await;
        let entities = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded(
                    "include".into(),
                    "runtime_downstream_services.runtime_downstream_services.owner_teams,owner_teams.users".into(),
                ),
                Matcher::UrlEncoded("fields[user]".into(), "email".into()),
                Matcher::UrlEncoded("fields[team.users]".into(), "role".into()),
                Matcher::UrlEncoded(
                    "fields[team]".into(),
                    default_fields_for_kind("team").join(","),
                ),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[],"meta":{"page":{"next_cursor":""}}}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:service");
        input.include = vec![
            "runtime_downstream_services.runtime_downstream_services.owner_teams".into(),
            "owner_teams.users".into(),
        ];
        input.fields_by_kind = vec!["user=email".into()];
        input.edge_fields = vec!["owner_teams.users=role".into()];

        query_entities(&cfg, input).await.unwrap();

        // Each kind's schema is fetched once, however many hops start from it.
        service.assert_async().await;
        team.assert_async().await;
        user.assert_async().await;
        entities.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_rejects_an_invalid_nested_hop_before_querying() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let _service = mock_kind(
            &mut server,
            "service",
            serde_json::json!({}),
            serde_json::json!({"owner_teams": {"target_kind": "team"}}),
        )
        .await;
        let _team = mock_kind(
            &mut server,
            "team",
            serde_json::json!({"handle": {"dataType": "string"}}),
            serde_json::json!({"users": {"target_kind": "user"}, "child_teams": {"target_kind": "team"}}),
        )
        .await;
        let entities = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        for (path, expected) in [
            (
                "owner_teams.members",
                r#"kind "team" has no relation "members". Valid relations include: child_teams, users"#,
            ),
            (
                "owner_teams.handle",
                r#""handle" is an attribute of kind "team", not a relation"#,
            ),
        ] {
            let mut input = options("kind:service");
            input.include = vec![path.into()];
            let error = query_entities(&cfg, input).await.unwrap_err().to_string();
            assert!(
                error.contains(&format!("invalid --include {path:?}")),
                "{error}"
            );
            assert!(error.contains(expected), "{error}");
        }

        entities.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_continues_when_a_nested_schema_is_unavailable() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let _service = mock_kind(
            &mut server,
            "service",
            serde_json::json!({}),
            serde_json::json!({
                "owner_teams": {"target_kind": "team"},
                "dependencies": {"target_kind": ""}
            }),
        )
        .await;
        let team = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/team")
            .with_status(500)
            .with_body("schema unavailable")
            .create_async()
            .await;
        let entities = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::UrlEncoded(
                "include".into(),
                "owner_teams.users,dependencies.owner_teams".into(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[],"meta":{"page":{"next_cursor":""}}}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:service");
        input.include = vec![
            "owner_teams.users".into(),
            "dependencies.owner_teams".into(),
        ];
        let mut options = normalize_options(input).unwrap();
        let mut warnings = Vec::new();

        let hops = prepare_query(&cfg, &mut options, &mut warnings)
            .await
            .unwrap();
        let params = entity_query_params(&options, &hops);
        fetch_entity_page(&cfg, &options, &params).await.unwrap();

        assert_eq!(
            hops,
            [
                hop("owner_teams", "service", Some("team")),
                hop("dependencies", "service", None)
            ]
        );
        assert!(warnings.iter().any(|warning| warning
            == r#"Live schema for "team" was unavailable; --include "owner_teams.users" could not be validated from "users" on."#));
        assert!(warnings.iter().any(|warning| warning
            == r#"Relation "dependencies" has no single target kind; the rest of --include "dependencies.owner_teams" could not be validated."#));
        team.assert_async().await;
        entities.assert_async().await;

        // Edge fields of an unresolved hop cannot be keyed for UEG.
        let mut input = self::options("kind:service");
        input.include = vec!["dependencies.owner_teams".into()];
        input.edge_fields = vec!["dependencies.owner_teams=role".into()];
        let mut options = normalize_options(input).unwrap();
        let error = prepare_query(&cfg, &mut options, &mut Vec::new())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("--edge-fields dependencies.owner_teams=... cannot be sent"),
            "{error}"
        );
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn query_entities_resolves_single_hop_edges_without_a_root_schema() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let _service = server
            .mock("GET", "/api/v2/idp/entity_graph/kinds/service")
            .with_status(500)
            .with_body("schema unavailable")
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:service");
        input.include = vec!["runtime_downstream_services.owner_teams".into()];
        input.edge_fields = vec!["runtime_downstream_services=requests_count".into()];
        let mut options = normalize_options(input).unwrap();

        let hops = prepare_query(&cfg, &mut options, &mut Vec::new())
            .await
            .unwrap();

        assert_eq!(hops, [hop("runtime_downstream_services", "service", None)]);
        let params: BTreeMap<_, _> = entity_query_params(&options, &hops).into_iter().collect();
        assert_eq!(
            params["fields[service.runtime_downstream_services]"],
            "requests_count"
        );
        let mut input = self::options("kind:service");
        input.include = vec!["runtime_downstream_services.owner_teams".into()];
        input.edge_fields = vec!["runtime_downstream_services.owner_teams=role".into()];
        let mut options = normalize_options(input).unwrap();
        assert!(prepare_query(&cfg, &mut options, &mut Vec::new())
            .await
            .is_err());
        crate::test_support::cleanup_env();
    }

    #[test]
    fn semantic_matching_returns_one_ranked_page() {
        let mut input = options("kind:ai_skill AND triage flaky tests");
        input.free_text_match = Some("Semantic".into());
        let normalized = normalize_options(input).unwrap();
        assert_eq!(normalized.free_text_match.as_deref(), Some("semantic"));
        assert!(entity_query_params(&normalized, &[])
            .contains(&("free_text_match".into(), "semantic".into())));

        type Configure = fn(&mut EntityQueryOptions);
        let cases: [(Configure, &str); 4] = [
            (
                |input| input.order_by = vec!["name".into()],
                "cannot be combined with --order-by",
            ),
            (
                |input| input.cursor = Some("next".into()),
                "instead of using --cursor or --max-results",
            ),
            (
                |input| input.max_results = Some(50),
                "instead of using --cursor or --max-results",
            ),
            (
                |input| input.owned_by_my_teams = true,
                "--owned-by-my-teams cannot be combined",
            ),
        ];
        for (configure, message) in cases {
            let mut input = options("kind:ai_skill AND triage");
            input.free_text_match = Some("semantic".into());
            configure(&mut input);
            let error = normalize_options(input).unwrap_err().to_string();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn similarity_ordering_requires_fuzzy_matching() {
        let mut input = options("kind:service AND paymnts");
        input.order_by = vec!["_similarity:desc".into()];
        for mode in [None, Some("partial")] {
            let mut input = input.clone();
            input.free_text_match = mode.map(str::to_string);
            let error = normalize_options(input).unwrap_err().to_string();
            assert!(error.contains("add --free-text-match fuzzy"), "{error}");
        }
        input.free_text_match = Some("fuzzy".into());
        for query in [
            "kind:service AND owner:payments",
            "kind:service AND -paymnts",
            "kind:service AND paym*",
        ] {
            let mut input = input.clone();
            input.query = query.into();
            let error = normalize_options(input).unwrap_err().to_string();
            assert!(
                error.contains("needs a bare search term"),
                "{query}: {error}"
            );
        }
        let params = entity_query_params(&normalize_options(input).unwrap(), &[]);
        assert!(params.contains(&("order_by".into(), "_similarity:desc".into())));
        assert!(params.contains(&("free_text_match".into(), "fuzzy".into())));
    }

    #[test]
    fn scored_terms_exclude_fields_negations_and_wildcards() {
        for query in [
            "kind:service AND paymnts",
            r#"kind:service AND "payments api""#,
            r"kind:service AND foo\:bar",
            "kind:service AND (owner:web OR paymnts)",
            r#"kind:service AND name:"a b" AND paymnts"#,
            "kind:service AND NOT (paymnts AND owner:web)",
            "kind:service AND NOT(paymnts AND owner:web)",
            "kind:service AND -(paymnts AND owner:web)",
            "kind:service AND NOT owner:web paymnts",
            "kind:service AND !(paymnts AND owner:web)",
            "kind:service AND NOT (paymnts AND paym*)",
            "kind:service AND owner: web paymnts",
            "kind:service AND (paymnts",
            "kind:service AND ) paymnts",
            "kind:service AND *paymnts*",
            r"kind:service AND *pay\*mnts*",
            "kind:service AND _default_:paymnts",
            "kind:service AND - paymnts",
            r"kind:service AND pay\*mnts",
            "kind:service AND NOT (paymnts) api",
            "kind:service AND NOT (paymnts AND kind:serv*)",
            "kind:service AND NOT (owner:) paymnts",
        ] {
            assert!(has_scored_term(query), "{query}");
        }
        for query in [
            "kind:service",
            "kind:service AND owner:payments",
            r#"kind:service AND name:"payments api""#,
            "kind:service AND (owner:web OR owner:api)",
            "kind:service AND (NOT owner:web)",
            "kind:service AND NOT paymnts",
            r#"kind:service AND NOT  "payments api""#,
            "kind:service AND -paymnts",
            r#"kind:service AND -"payments api""#,
            "kind:service AND paym*",
            r#"kind:service AND ref: "ref:service:checkout""#,
            "kind:service AND owner : web",
            "kind:service AND owner:\n(web OR api)",
            "kind:service AND !paymnts",
            "kind:service AND NOT (paymnts OR api)",
            "kind:service AND NOT (paymnts AND kind:service)",
            "kind:service AND NOT *paymnts*",
            "kind:service AND *paym",
            "kind:service AND *pay*mnts*",
            "kind:service AND *?aymnts*",
            "kind:service AND pay?mnts",
            "kind:service AND *",
            "kind:service AND created:[2024 TO 2025]",
            "kind:service AND created:{2024 TO 2025}",
            "kind:service AND (owner:web) NOT",
            "kind:service && owner:web || owner:api",
            "kind:service AND NOT (paymnts OR *)",
            r#"kind:service AND name:"a \" paymnts""#,
            "kind:service AND [a TO b]",
            "kind:service AND *:paymnts",
        ] {
            assert!(!has_scored_term(query), "{query}");
        }
    }

    #[test]
    fn query_tokens_follow_the_ueg_lexer() {
        use QueryToken::*;
        assert_eq!(
            query_tokens(r#"ref: "a\"b" a\ b -x !y - NOT(c||d)&&e [1 TO 2]f g!h ]"#),
            [
                Word("ref"),
                Colon,
                Phrase,
                Word(r"a\ b"),
                Not,
                Word("x"),
                Not,
                Word("y"),
                Word("-"),
                Not,
                Open,
                Word("c||d"),
                Close,
                Word("&&e"),
                Other,
                Word("f"),
                Word("g"),
                Not,
                Word("h"),
                Word("]"),
            ]
        );
        assert_eq!(
            query_tokens("a AND b && c OR d || e"),
            [
                Word("a"),
                Conjunction,
                Word("b"),
                Conjunction,
                Word("c"),
                Conjunction,
                Word("d"),
                Conjunction,
                Word("e"),
            ]
        );
    }

    #[test]
    fn timestamp_format_is_validated_and_sent() {
        let mut input = options("kind:integration.github.pull_request");
        input.timestamp_format = Some("ISO".into());
        let normalized = normalize_options(input).unwrap();
        assert_eq!(normalized.timestamp_format.as_deref(), Some("iso"));
        assert!(entity_query_params(&normalized, &[])
            .contains(&("feature[timestamp_format]".into(), "iso".into())));

        let mut input = options("kind:service");
        input.timestamp_format = Some("rfc3339".into());
        let error = normalize_options(input).unwrap_err().to_string();
        assert!(error.contains("use millis or iso"), "{error}");
        let default = normalize_options(options("kind:service")).unwrap();
        assert!(!entity_query_params(&default, &[])
            .iter()
            .any(|(key, _)| key == "feature[timestamp_format]"));
    }

    #[test]
    fn owner_scope_quotes_each_team_handle() {
        assert_eq!(
            scope_to_owners(
                "kind:service AND lifecycle:production",
                &["payments".into(), r#"odd"team\x"#.into()]
            ),
            r#"kind:service AND lifecycle:production AND (owner:"payments" OR owner:"odd\"team\\x")"#
        );
    }

    fn team_page(number: &str) -> Matcher {
        Matcher::AllOf(vec![
            Matcher::UrlEncoded("filter[me]".into(), "true".into()),
            Matcher::UrlEncoded("page[size]".into(), TEAMS_PAGE_SIZE.to_string()),
            Matcher::UrlEncoded("page[number]".into(), number.into()),
        ])
    }

    fn team(handle: &str) -> serde_json::Value {
        serde_json::json!({"type": "team", "id": handle, "attributes": {"handle": handle}})
    }

    #[tokio::test]
    async fn current_user_teams_are_paged_sorted_and_deduplicated() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let full_page: Vec<_> = (0..TEAMS_PAGE_SIZE)
            .map(|index| team(&format!("team-{index:03}")))
            .collect();
        let first = server
            .mock("GET", TEAMS_PATH)
            .match_query(team_page("0"))
            .with_header("content-type", "application/json")
            .with_body(serde_json::json!({"data": full_page}).to_string())
            .create_async()
            .await;
        let last = server
            .mock("GET", TEAMS_PATH)
            .match_query(team_page("1"))
            .with_header("content-type", "application/json")
            .with_body(
                serde_json::json!({"data": [team("aaa"), team("team-000"), team(" ")]}).to_string(),
            )
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());

        let handles = current_user_team_handles(&cfg).await.unwrap();

        assert_eq!(handles.len(), TEAMS_PAGE_SIZE + 1);
        assert_eq!(handles[0], "aaa");
        assert_eq!(handles[1], "team-000");
        first.assert_async().await;
        last.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn current_user_teams_must_exist_and_load() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let empty = server
            .mock("GET", TEAMS_PATH)
            .match_query(team_page("0"))
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[]}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let error = current_user_team_handles(&cfg).await.unwrap_err();
        assert!(error.to_string().contains("found no teams"), "{error:#}");
        empty.assert_async().await;

        let denied = server
            .mock("GET", TEAMS_PATH)
            .match_query(Matcher::Any)
            .with_status(403)
            .with_body(r#"{"errors":["Forbidden"]}"#)
            .create_async()
            .await;
        let error = current_user_team_handles(&cfg).await.unwrap_err();
        assert!(
            format!("{error:#}").contains("failed to resolve the current user's teams"),
            "{error:#}"
        );
        denied.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn owned_by_my_teams_requires_a_schema_with_an_owner_field() {
        let _guard = crate::test_support::lock_env().await;
        let none = serde_json::json!({});
        let named =
            serde_json::json!({"name": {"dataType": "string"}, "handle": {"dataType": "string"}});
        let cases = [
            (
                200,
                kind_schema("team", named, none.clone()),
                "has no owner field",
            ),
            (
                200,
                kind_schema("team", none.clone(), none),
                "has no owner field",
            ),
            (
                500,
                r#"{"errors":["Internal Server Error"]}"#.to_string(),
                "failed to check the owner field",
            ),
            (
                404,
                r#"{"errors":[{"detail":"kind not supported: team"}]}"#.to_string(),
                "is not available",
            ),
        ];
        for (status, body, message) in cases {
            let mut server = mockito::Server::new_async().await;
            let schema = server
                .mock("GET", "/api/v2/idp/entity_graph/kinds/team")
                .with_status(status)
                .with_header("content-type", "application/json")
                .with_body(body)
                .create_async()
                .await;
            let teams = server
                .mock("GET", TEAMS_PATH)
                .match_query(Matcher::Any)
                .expect(0)
                .create_async()
                .await;
            let entities = server
                .mock("GET", ENTITIES_PATH)
                .match_query(Matcher::Any)
                .expect(0)
                .create_async()
                .await;
            let cfg = crate::test_support::test_config(&server.url());
            let mut input = options("kind:team");
            input.owned_by_my_teams = true;

            let error = query_entities(&cfg, input).await.unwrap_err();

            assert!(
                format!("{error:#}").contains(message),
                "{status}: {error:#}"
            );
            schema.assert_async().await;
            teams.assert_async().await;
            entities.assert_async().await;
        }
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn owned_by_my_teams_scopes_the_entity_query() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let schema = mock_kind(
            &mut server,
            "service",
            serde_json::json!({"name": {"dataType": "string"}, "owner": {"dataType": "string"}}),
            serde_json::json!({}),
        )
        .await;
        let teams = server
            .mock("GET", TEAMS_PATH)
            .match_query(team_page("0"))
            .with_header("content-type", "application/json")
            .with_body(serde_json::json!({"data": [team("web"), team("payments")]}).to_string())
            .create_async()
            .await;
        let entities = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::UrlEncoded(
                "query".into(),
                r#"kind:service AND lifecycle:production AND (owner:"payments" OR owner:"web")"#
                    .into(),
            ))
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[],"meta":{"page":{"next_cursor":""}}}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options("kind:service AND lifecycle:production");
        input.owned_by_my_teams = true;

        query_entities(&cfg, input).await.unwrap();

        schema.assert_async().await;
        teams.assert_async().await;
        entities.assert_async().await;
        crate::test_support::cleanup_env();
    }
}
