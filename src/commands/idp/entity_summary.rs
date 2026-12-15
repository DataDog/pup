use std::collections::BTreeSet;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use super::entity_kinds::{
    kind_request_error, kinds_request_error, validate_kind_name, EXPERIMENTAL_QUERY,
};
use super::entity_query::{
    infer_kind, normalize_order_by, normalize_time, raw_response_metadata, validate_limit,
    validate_query_scope, QueryTime, MAX_PAGE_LIMIT,
};
use crate::{config::Config, formatter, raw_client};

const FACETS_PATH: &str = "/api/v2/idp/entity_graph/facets";
const AGGREGATE_PATH: &str = "/api/v2/idp/entity_graph/aggregate";
const KIND_COUNTS_PATH: &str = "/api/v2/idp/entity_graph/kind_counts";
/// UEG counts every requested kind concurrently, so keep one request's fan-out modest.
const MAX_COUNT_KINDS: usize = 25;
/// UEG uses metric and formula names as SQL column aliases and caps their length.
const MAX_METRIC_NAME_LEN: usize = 64;

#[derive(Clone, Copy)]
enum SummaryCommand {
    Facets,
    Aggregate,
}

pub struct EntityAggregateOptions {
    pub query: String,
    pub group_by: Vec<String>,
    pub counts: Vec<String>,
    pub formulas: Vec<String>,
    pub order_by: Vec<String>,
    pub limit: usize,
    pub cursor: Option<String>,
    pub experimental: bool,
    pub raw: bool,
}

pub struct EntityFacetOptions {
    pub query: String,
    pub facets: Vec<String>,
    pub limit: usize,
    pub cursor: Option<String>,
    pub timeseries_interval: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub experimental: bool,
    pub raw: bool,
}

pub async fn facets(cfg: &Config, options: EntityFacetOptions) -> Result<()> {
    let kind = validate_query_scope(options.query.trim())?;
    let (params, echo) = facet_request(&options)?;
    let refs: Vec<_> = params
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let response = raw_client::raw_get(cfg, FACETS_PATH, &refs)
        .await
        .map_err(|error| {
            kind_request_error(
                error,
                "failed to facet Datadog entities",
                &kind,
                options.experimental,
            )
        })?;
    print_summary(
        cfg,
        response,
        echo,
        options.limit,
        options.raw,
        SummaryCommand::Facets,
    )
}

/// UEG facet parameters and the query echo for normalized output.
fn facet_request(options: &EntityFacetOptions) -> Result<(Vec<(String, String)>, Value)> {
    let query = options.query.trim();
    validate_query_scope(query)?;
    validate_limit("limit", options.limit, MAX_PAGE_LIMIT)?;
    let fields = required_names(options.facets.clone(), "facet")?;
    // Facets of timeseries fields need a window; UEG rejects them without one.
    let time = normalize_time(
        options.timeseries_interval.as_deref(),
        options.from.as_deref(),
        options.to.as_deref(),
    )?;
    let mut params = vec![
        ("query".to_string(), query.to_string()),
        ("facets".into(), fields.join(",")),
        ("page[limit]".into(), options.limit.to_string()),
    ];
    params.extend(time.params());
    let cursor = options
        .cursor
        .as_ref()
        .filter(|cursor| !cursor.trim().is_empty());
    if let Some(cursor) = cursor {
        params.push(("page[cursor]".into(), cursor.clone()));
    }
    if options.experimental {
        let (key, value) = EXPERIMENTAL_QUERY;
        params.push((key.into(), value.into()));
    }
    let mut echo = json!({"query": query, "facets": fields, "cursor": cursor});
    if let Some(past) = &time.past {
        echo["timeseries_interval"] = json!(past);
    }
    if let (Some(from), Some(to)) = (time.start, time.end) {
        echo["from"] = json!(from);
        echo["to"] = json!(to);
    }
    Ok((params, echo))
}

pub async fn aggregate(cfg: &Config, options: EntityAggregateOptions) -> Result<()> {
    let kind = validate_query_scope(&options.query)?;
    let attributes = aggregate_attributes(&options)?;
    // UEG reads the experimental opt-in from the query string, even on POST.
    let path = if options.experimental {
        let (key, value) = EXPERIMENTAL_QUERY;
        format!("{AGGREGATE_PATH}?{key}={value}")
    } else {
        AGGREGATE_PATH.to_string()
    };
    // UEG's HTTP aggregate handler uses the JSON:API decoder.
    let response = raw_client::raw_post(cfg, &path, json!({"data": {"attributes": attributes}}))
        .await
        .map_err(|error| {
            kind_request_error(
                error,
                "failed to aggregate Datadog entities",
                &kind,
                options.experimental,
            )
        })?;
    print_summary(
        cfg,
        response,
        attributes,
        options.limit,
        options.raw,
        SummaryCommand::Aggregate,
    )
}

fn aggregate_attributes(options: &EntityAggregateOptions) -> Result<Value> {
    validate_query_scope(&options.query)?;
    validate_limit("limit", options.limit, MAX_PAGE_LIMIT)?;
    let group_by = required_names(options.group_by.clone(), "group-by")?;
    let order_by = normalize_order_by(options.order_by.clone())?;
    let mut names = BTreeSet::from(["count".to_string()]);
    let mut metrics = vec![json!({"name": "count", "func": "count", "filter": "*"})];
    for count in &options.counts {
        let (name, filter) = count
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("invalid --count {count:?}: use <name>=<filter>"))?;
        let name = name.trim();
        let filter = filter.trim();
        if !is_metric_name(name) || filter.is_empty() {
            bail!("invalid --count {count:?}: use a nonempty filter and a name of at most {MAX_METRIC_NAME_LEN} letters, digits, or underscores that does not start with a digit");
        }
        if !names.insert(name.to_string()) {
            bail!("duplicate count name {name:?}; 'count' is the built-in total per group");
        }
        metrics.push(json!({"name": name, "func": "count", "filter": filter}));
    }
    let metric_names = names.clone();
    let formula_names: BTreeSet<&str> = options
        .formulas
        .iter()
        .filter_map(|formula| formula.split_once('=').map(|(name, _)| name.trim()))
        .collect();
    let mut formulas = Vec::new();
    for formula in &options.formulas {
        let (name, expression) = formula.split_once('=').ok_or_else(|| {
            anyhow::anyhow!("invalid --formula {formula:?}: use <name>=<expression>")
        })?;
        let name = name.trim();
        let expression = expression.trim();
        if !is_metric_name(name) {
            bail!("invalid --formula {formula:?}: use a name of at most {MAX_METRIC_NAME_LEN} letters, digits, or underscores that does not start with a digit");
        }
        validate_formula_expression(name, expression, &metric_names, &group_by, &formula_names)?;
        if !names.insert(name.to_string()) {
            bail!("duplicate metric name {name:?}; formula names must differ from count names and from each other");
        }
        formulas.push(json!({"name": name, "expression": expression}));
    }
    let mut attributes = json!({
        "query": options.query.trim(), "group_by": group_by, "metrics": metrics,
        "order_by": order_by,
        "pagination": {"limit": options.limit, "cursor": options.cursor.as_deref().unwrap_or("")}
    });
    if !formulas.is_empty() {
        attributes["formulas"] = json!(formulas);
    }
    Ok(attributes)
}

/// UEG's rule for metric and formula names, which become SQL column aliases.
fn is_metric_name(name: &str) -> bool {
    name.len() <= MAX_METRIC_NAME_LEN
        && name
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Check a formula before UEG compiles it to SQL: arithmetic (`+ - * /` and
/// parentheses) over numbers, metric names, and group-by fields. UEG answers
/// syntax errors and properties outside the group-by with SQL failures (5xx)
/// rather than 400s, and cannot resolve one formula from another.
fn validate_formula_expression(
    name: &str,
    expression: &str,
    metric_names: &BTreeSet<String>,
    group_by: &[String],
    formula_names: &BTreeSet<&str>,
) -> Result<()> {
    if expression.is_empty() {
        bail!("--formula {name}= needs an expression, such as unowned * 100 / count");
    }
    let mut depth = 0usize;
    // UEG's formula grammar alternates operands and binary operators.
    let mut expect_operand = true;
    let mut chars = expression.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            _ if ch.is_whitespace() => {}
            '(' if expect_operand => depth += 1,
            ')' if !expect_operand => {
                depth = depth.checked_sub(1).ok_or_else(|| {
                    anyhow::anyhow!("--formula {name}: unbalanced ')' in {expression:?}")
                })?;
            }
            // A sign before an operand.
            '+' | '-' if expect_operand => {}
            '+' | '-' | '*' | '/' if !expect_operand => expect_operand = true,
            _ if expect_operand && ch.is_ascii_digit() => {
                // UEG reads a number as digits with an optional fraction, such as 0.5.
                while chars.next_if(char::is_ascii_digit).is_some() {}
                if chars.next_if_eq(&'.').is_some() && chars.next_if(char::is_ascii_digit).is_none()
                {
                    bail!("--formula {name}: a number needs digits after '.' in {expression:?}");
                }
                while chars.next_if(char::is_ascii_digit).is_some() {}
                expect_operand = false;
            }
            _ if expect_operand && (ch.is_ascii_alphabetic() || ch == '_') => {
                let mut reference = ch.to_string();
                while let Some(next) =
                    chars.next_if(|next| next.is_ascii_alphanumeric() || *next == '_')
                {
                    reference.push(next);
                }
                if !metric_names.contains(&reference) && !group_by.contains(&reference) {
                    if formula_names.contains(reference.as_str()) {
                        bail!("--formula {name}: {reference:?} is another formula, and UEG formulas cannot reference formulas; repeat its expression instead");
                    }
                    let known = metric_names.iter().cloned().collect::<Vec<_>>().join(", ");
                    bail!("--formula {name}: {reference:?} is not a metric ({known}) or --group-by field");
                }
                expect_operand = false;
            }
            _ if !(ch.is_ascii_alphanumeric() || "_.()+-*/".contains(ch)) => {
                bail!("--formula {name}: unsupported character {ch:?} in {expression:?}; use + - * / and parentheses");
            }
            _ => {
                let rest: String = std::iter::once(ch).chain(chars.clone()).collect();
                if expect_operand {
                    bail!("--formula {name}: expected a number, a metric, or '(' at {rest:?} in {expression:?}");
                }
                bail!("--formula {name}: expected an operator at {rest:?} in {expression:?}");
            }
        }
    }
    if expect_operand {
        bail!("--formula {name}: {expression:?} ends with an operator or '('; add the missing operand");
    }
    if depth != 0 {
        bail!("--formula {name}: unbalanced '(' in {expression:?}");
    }
    Ok(())
}

fn required_names(names: Vec<String>, flag: &str) -> Result<Vec<String>> {
    let result = unique_names(names, flag)?;
    if result.is_empty() {
        bail!("at least one --{flag} is required");
    }
    Ok(result)
}

fn unique_names(names: Vec<String>, flag: &str) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            bail!("--{flag} cannot contain an empty field name");
        }
        if !result.iter().any(|existing| existing == name) {
            result.push(name.to_string());
        }
    }
    Ok(result)
}

pub struct EntityCountOptions {
    pub filter: Option<String>,
    pub kinds: Vec<String>,
    pub distinct: Vec<String>,
    pub timeseries_interval: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub experimental: bool,
    pub raw: bool,
}

pub async fn count(cfg: &Config, options: EntityCountOptions) -> Result<()> {
    let request = KindCountRequest::new(&options)?;
    let params = request.params();
    let refs: Vec<_> = params
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let response = raw_client::raw_get(cfg, KIND_COUNTS_PATH, &refs)
        .await
        .map_err(|error| {
            kinds_request_error(
                error,
                "failed to count Datadog entities",
                &request.kinds,
                request.experimental,
            )
        })?;
    let mut meta = formatter::Metadata {
        count: raw_response_metadata(&response).0,
        ..Default::default()
    };
    if options.raw {
        return formatter::output_with_meta(cfg, &response, &meta);
    }
    let output = request.normalize(response)?;
    // The envelope keeps the warnings when --jq selects other fields. Pup does
    // not redact envelope metadata, so redact the copies here.
    meta.warnings = output["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|warning| Ok(crate::output::redact_text_if_enabled(warning)?.into_owned()))
        .collect::<Result<_>>()?;
    formatter::format_and_print_with(
        &output,
        &cfg.output_format,
        cfg.jq.as_deref(),
        Some(&meta),
        Some(formatter::TableOptions::default().rows_at("/results")),
    )
}

/// One kind_counts request: the same filter counted for each kind.
#[derive(Debug)]
struct KindCountRequest {
    filter: String,
    kinds: Vec<String>,
    distinct: Vec<String>,
    time: QueryTime,
    experimental: bool,
}

impl KindCountRequest {
    fn new(options: &EntityCountOptions) -> Result<Self> {
        let filter = options
            .filter
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string();
        if let Some(kind) = infer_kind(&filter) {
            bail!("the filter applies to every --kind, so it cannot select kind {kind:?}; remove kind: and ref: from the filter and pass --kind {kind}");
        }
        let kinds = required_names(options.kinds.clone(), "kind")?;
        for kind in &kinds {
            validate_kind_name(kind)?;
        }
        if kinds.len() > MAX_COUNT_KINDS {
            bail!(
                "--kind accepts at most {MAX_COUNT_KINDS} kinds per request, got {}; split the count into several requests",
                kinds.len()
            );
        }
        Ok(Self {
            filter,
            kinds,
            distinct: unique_names(options.distinct.clone(), "distinct")?,
            time: normalize_time(
                options.timeseries_interval.as_deref(),
                options.from.as_deref(),
                options.to.as_deref(),
            )?,
            experimental: options.experimental,
        })
    }

    fn params(&self) -> Vec<(String, String)> {
        let mut params = Vec::new();
        if !self.filter.is_empty() {
            params.push(("query".into(), self.filter.clone()));
        }
        params.push(("kinds".into(), self.kinds.join(",")));
        // UEG's group_by counts distinct value combinations, not groups.
        if !self.distinct.is_empty() {
            params.push(("group_by".into(), self.distinct.join(",")));
        }
        params.extend(self.time.params());
        if self.experimental {
            let (key, value) = EXPERIMENTAL_QUERY;
            params.push((key.into(), value.into()));
        }
        params
    }

    fn normalize(&self, response: Value) -> Result<Value> {
        let parsed: KindCountsResponse =
            serde_json::from_value(response).context("failed to decode entity kind counts")?;
        let narrowed = !self.filter.is_empty() || !self.distinct.is_empty();
        let mut warnings = Vec::new();
        let results: Vec<Value> = parsed
            .data
            .into_iter()
            .map(|resource| {
                let kind = resource.id;
                if narrowed && resource.attributes.count == 0 {
                    warnings.push(format!(
                        "{kind:?} counted 0. UEG also counts 0 when the filter or --distinct names a field or relation that the kind lacks, instead of rejecting it; check `pup idp kinds describe {kind}`."
                    ));
                }
                let mut result = json!({"kind": kind, "count": resource.attributes.count});
                if !self.distinct.is_empty() {
                    result["distinct"] = json!(self.distinct);
                }
                result
            })
            .collect();
        let mut query = json!({"filter": self.filter, "kinds": self.kinds});
        if !self.distinct.is_empty() {
            query["distinct"] = json!(self.distinct);
        }
        if let Some(past) = &self.time.past {
            query["timeseries_interval"] = json!(past);
        }
        if let (Some(from), Some(to)) = (self.time.start, self.time.end) {
            query["from"] = json!(from);
            query["to"] = json!(to);
        }
        Ok(json!({
            "query": query,
            "count": results.len(),
            "results": results,
            "warnings": warnings,
        }))
    }
}

#[derive(Deserialize)]
struct KindCountsResponse {
    data: Vec<KindCountResource>,
}

#[derive(Deserialize)]
struct KindCountResource {
    id: String,
    attributes: KindCountAttributes,
}

#[derive(Deserialize)]
struct KindCountAttributes {
    count: u64,
}

#[derive(Deserialize)]
struct SummaryResponse {
    data: Vec<SummaryResource>,
}

#[derive(Deserialize)]
struct SummaryResource {
    attributes: serde_json::Map<String, Value>,
}

fn print_summary(
    cfg: &Config,
    response: Value,
    query: Value,
    limit: usize,
    raw: bool,
    command: SummaryCommand,
) -> Result<()> {
    let (count, truncated) = raw_response_metadata(&response);
    let mut meta = formatter::Metadata {
        count,
        ..Default::default()
    };
    let output = if raw {
        response
    } else {
        let parsed: SummaryResponse = serde_json::from_value(response.clone())
            .context("failed to decode entity summary response")?;
        let mut results: Vec<_> = parsed
            .data
            .into_iter()
            .map(|resource| resource.attributes)
            .collect();
        let sampled = if matches!(command, SummaryCommand::Facets) {
            limit_facet_values(&mut results, limit)?
        } else {
            false
        };
        let mut warnings = Vec::new();
        if sampled {
            let hint = "Facet values were sampled locally because the API returned more than --limit. Use --raw for all returned values, or aggregate --group-by <field> for pageable counts; a cursor does not recover locally omitted values.";
            warnings.push(hint);
            meta.next_action = Some(hint.into());
        }
        json!({
            "query": query,
            "results": results,
            "count": count,
            "page": {"limit": limit, "truncated": truncated || sampled, "next_cursor": response.pointer("/meta/page/next_cursor").filter(|value| value.as_str().is_some_and(|cursor| !cursor.is_empty()))},
            "warnings": warnings,
            "server_warnings": response.pointer("/meta/warnings")
        })
    };
    formatter::output_with_meta(cfg, &output, &meta)
}

fn limit_facet_values(
    results: &mut [serde_json::Map<String, Value>],
    limit: usize,
) -> Result<bool> {
    let mut sampled = false;
    for facet in results {
        let values = facet
            .get_mut("values")
            .and_then(Value::as_array_mut)
            .context("failed to decode entity facet response: expected a values array")?;
        let returned = values.len();
        let truncated = returned > limit;
        values.truncate(limit);
        facet.insert("values_returned".into(), json!(returned));
        facet.insert("values_truncated".into(), json!(truncated));
        sampled |= truncated;
    }
    Ok(sampled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> EntityAggregateOptions {
        EntityAggregateOptions {
            query: "kind:service".into(),
            group_by: vec!["owner".into()],
            counts: vec![],
            formulas: vec![],
            order_by: vec![],
            limit: 25,
            cursor: None,
            experimental: false,
            raw: false,
        }
    }

    fn facet_options() -> EntityFacetOptions {
        EntityFacetOptions {
            query: " kind:service ".into(),
            facets: vec!["owner".into(), "owner".into()],
            limit: 25,
            cursor: Some(" ".into()),
            timeseries_interval: None,
            from: None,
            to: None,
            experimental: false,
            raw: false,
        }
    }

    #[test]
    fn facets_send_the_default_or_requested_window() {
        let (params, echo) = facet_request(&facet_options()).unwrap();
        assert_eq!(
            params,
            vec![
                ("query".to_string(), "kind:service".to_string()),
                ("facets".into(), "owner".into()),
                ("page[limit]".into(), "25".into()),
                ("time[past]".into(), "1h".into()),
            ]
        );
        assert_eq!(
            echo,
            json!({"query": "kind:service", "facets": ["owner"], "cursor": null, "timeseries_interval": "1h"})
        );

        let mut input = facet_options();
        input.from = Some("2026-12-01T00:00:00Z".into());
        input.to = Some("2026-12-02T00:00:00Z".into());
        input.cursor = Some("next".into());
        let (params, echo) = facet_request(&input).unwrap();
        assert!(params.contains(&("time[start]".into(), "1796083200000".into())));
        assert!(params.contains(&("time[end]".into(), "1796169600000".into())));
        assert!(params.contains(&("page[cursor]".into(), "next".into())));
        assert!(!params.iter().any(|(key, _)| key == "time[past]"));
        assert_eq!(echo["from"], 1796083200000_i64);

        let mut input = facet_options();
        input.timeseries_interval = Some("-1h".into());
        assert!(facet_request(&input).is_err());
        let mut input = facet_options();
        input.facets.clear();
        assert!(facet_request(&input).is_err());
    }

    #[test]
    fn aggregate_supports_filtered_counts_and_ordered_pages() {
        let mut input = options();
        input.counts = vec!["unowned=_missing_:owner".into()];
        input.order_by = vec!["unowned:desc".into()];
        input.cursor = Some("opaque".into());
        let body = aggregate_attributes(&input).unwrap();
        assert_eq!(body["metrics"][0]["filter"], "*");
        assert_eq!(body["metrics"][1]["filter"], "_missing_:owner");
        assert_eq!(body["pagination"]["cursor"], "opaque");
        assert_eq!(body["order_by"], json!(["unowned:desc"]));
    }

    #[test]
    fn aggregate_rejects_missing_groups_bad_metrics_and_limits() {
        let mut input = options();
        input.group_by.clear();
        assert!(aggregate_attributes(&input).is_err());
        let long_name = format!("{}=*", "c".repeat(MAX_METRIC_NAME_LEN + 1));
        for count in [
            "broken",
            "=state:active",
            "count=*",
            "bad-name=*",
            "1st=*",
            long_name.as_str(),
            "empty=",
        ] {
            let mut input = options();
            input.counts = vec![count.into()];
            assert!(aggregate_attributes(&input).is_err(), "{count}");
        }
        let mut input = options();
        input.limit = 0;
        assert!(aggregate_attributes(&input).is_err());
        assert!(required_names(vec!["".into()], "facet").is_err());
    }

    #[tokio::test]
    async fn facets_send_experimental_opt_in_only_when_requested() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let body = r#"{"data":[{"attributes":{"name":"status","values":[]}}]}"#;
        let opted_in = server
            .mock("GET", FACETS_PATH)
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("query".into(), "kind:code_violation".into()),
                mockito::Matcher::UrlEncoded("experimental".into(), "true".into()),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(body)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let code_violation_facets = |experimental| EntityFacetOptions {
            query: "kind:code_violation".into(),
            facets: vec!["status".into()],
            cursor: None,
            experimental,
            ..facet_options()
        };

        facets(&cfg, code_violation_facets(true)).await.unwrap();
        opted_in.assert_async().await;

        let unsupported =
            r#"{"errors":[{"title":"Generic Error","detail":"unsupported kind: code_violation"}]}"#;
        let hidden = server
            .mock("GET", FACETS_PATH)
            .match_query(mockito::Matcher::Regex(
                "^query=kind%3Acode_violation&facets=status&page%5Blimit%5D=25&time%5Bpast%5D=1h$"
                    .into(),
            ))
            .with_status(404)
            .with_body(unsupported)
            .create_async()
            .await;
        let error = facets(&cfg, code_violation_facets(false))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("failed to facet Datadog entities"),
            "{error}"
        );
        assert!(error.contains("passes --experimental"), "{error}");
        hidden.assert_async().await;

        // With the opt-in, a 404 means the org cannot see the kind at all.
        opted_in.remove_async().await;
        let still_hidden = server
            .mock("GET", FACETS_PATH)
            .match_query(mockito::Matcher::UrlEncoded(
                "experimental".into(),
                "true".into(),
            ))
            .with_status(404)
            .with_body(unsupported)
            .create_async()
            .await;
        let error = facets(&cfg, code_violation_facets(true))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("did not make it visible"), "{error}");
        still_hidden.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn aggregate_sends_experimental_opt_in_in_the_query_string() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", AGGREGATE_PATH)
            .match_query(mockito::Matcher::UrlEncoded(
                "experimental".into(),
                "true".into(),
            ))
            .match_body(mockito::Matcher::PartialJson(
                json!({"data": {"attributes": {"query": "kind:code_violation"}}}),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":[]}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options();
        input.query = "kind:code_violation".into();
        input.experimental = true;

        aggregate(&cfg, input).await.unwrap();

        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[tokio::test]
    async fn aggregate_explains_kinds_hidden_from_the_org() {
        let _guard = crate::test_support::lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mock = server
            .mock("POST", AGGREGATE_PATH)
            .match_query(mockito::Matcher::Missing)
            .with_status(404)
            .with_body(r#"{"errors":[{"title":"Generic Error","detail":"unsupported kind: code_violation"}]}"#)
            .create_async()
            .await;
        let cfg = crate::test_support::test_config(&server.url());
        let mut input = options();
        input.query = "kind:code_violation".into();

        let error = aggregate(&cfg, input).await.unwrap_err().to_string();

        assert!(
            error.starts_with("failed to aggregate Datadog entities"),
            "{error}"
        );
        assert!(error.contains("passes --experimental"), "{error}");
        mock.assert_async().await;
        crate::test_support::cleanup_env();
    }

    #[test]
    fn aggregate_sends_formulas_over_counts_and_group_fields() {
        let mut input = options();
        input.group_by = vec!["owner".into(), "tier".into()];
        input.counts = vec!["unowned=_missing_:owner".into()];
        input.formulas = vec![
            " unowned_pct = (unowned * 100) / count ".into(),
            "weighted=-tier * count + 0.5".into(),
        ];
        input.order_by = vec!["unowned_pct:desc".into()];
        let body = aggregate_attributes(&input).unwrap();
        assert_eq!(
            body["formulas"],
            json!([
                {"name": "unowned_pct", "expression": "(unowned * 100) / count"},
                {"name": "weighted", "expression": "-tier * count + 0.5"},
            ])
        );
        assert_eq!(body["metrics"].as_array().unwrap().len(), 2);
        assert_eq!(body["order_by"], json!(["unowned_pct:desc"]));
        assert!(aggregate_attributes(&options())
            .unwrap()
            .get("formulas")
            .is_none());
    }

    #[test]
    fn aggregate_rejects_formulas_ueg_cannot_compile() {
        let long_name = format!("{}=count", "f".repeat(MAX_METRIC_NAME_LEN + 1));
        for (formula, message) in [
            ("broken", "use <name>=<expression>"),
            ("=count", "at most 64 letters"),
            ("1st=count", "at most 64 letters"),
            ("bad-name=count", "at most 64 letters"),
            (long_name.as_str(), "at most 64 letters"),
            ("empty= ", "needs an expression"),
            (
                "ratio=missing / count",
                r#""missing" is not a metric (count, unowned) or --group-by field"#,
            ),
            ("ratio=count % 2", "unsupported character '%'"),
            ("ratio=(count / 2", "unbalanced '('"),
            ("ratio=count) / (2", "unbalanced ')'"),
            ("count=count * 2", r#"duplicate metric name "count""#),
            ("unowned=count", r#"duplicate metric name "unowned""#),
            ("ratio=count +", "ends with an operator or '('"),
            ("ratio=(", "ends with an operator or '('"),
            (
                "ratio=* count",
                r#"expected a number, a metric, or '(' at "* count""#,
            ),
            ("ratio=()", r#"expected a number, a metric, or '(' at ")""#),
            (
                "ratio=.5 * count",
                r#"expected a number, a metric, or '(' at ".5 * count""#,
            ),
            ("ratio=count count", r#"expected an operator at "count""#),
            ("ratio=2(count)", r#"expected an operator at "(count)""#),
            (
                "ratio=1.2.3 * count",
                r#"expected an operator at ".3 * count""#,
            ),
            ("ratio=count * 5.", "a number needs digits after '.'"),
        ] {
            let mut input = options();
            input.counts = vec!["unowned=_missing_:owner".into()];
            input.formulas = vec![formula.into()];
            let error = aggregate_attributes(&input).unwrap_err().to_string();
            assert!(error.contains(message), "{formula}: {error}");
        }
        for (formulas, message) in [
            (
                ["twice=count * 2", "twice=count + count"],
                "duplicate metric name",
            ),
            // UEG resolves formula operands against metrics and properties, not other formulas.
            (
                ["twice=count * 2", "quad=twice * 2"],
                r#""twice" is another formula"#,
            ),
            (
                ["quad=twice * 2", "twice=count * 2"],
                "repeat its expression instead",
            ),
        ] {
            let mut input = options();
            input.formulas = formulas.iter().map(|formula| formula.to_string()).collect();
            let error = aggregate_attributes(&input).unwrap_err().to_string();
            assert!(error.contains(message), "{formulas:?}: {error}");
        }
        // UEG's grammar allows signs before operands and nested parentheses.
        for formula in [
            "signed=-(unowned + 1) / +count",
            "nested=((count)) * -2",
            "tight=unowned*100/count",
        ] {
            let mut input = options();
            input.counts = vec!["unowned=_missing_:owner".into()];
            input.formulas = vec![formula.into()];
            assert!(aggregate_attributes(&input).is_ok(), "{formula}");
        }
    }

    fn count_options(kinds: &[&str]) -> EntityCountOptions {
        EntityCountOptions {
            filter: None,
            kinds: kinds.iter().map(|kind| kind.to_string()).collect(),
            distinct: vec![],
            timeseries_interval: None,
            from: None,
            to: None,
            experimental: false,
            raw: false,
        }
    }

    fn pairs(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn count_builds_kindless_requests_with_distinct_and_time_windows() {
        let mut input = count_options(&["service", " datastore ", "service", "team"]);
        input.filter = Some(" lifecycle:production ".into());
        input.distinct = vec!["owner".into(), "tier".into(), "owner".into()];
        input.timeseries_interval = Some("24h".into());
        assert_eq!(
            KindCountRequest::new(&input).unwrap().params(),
            pairs(&[
                ("query", "lifecycle:production"),
                ("kinds", "service,datastore,team"),
                ("group_by", "owner,tier"),
                ("time[past]", "24h"),
            ])
        );

        let request = KindCountRequest::new(&count_options(&["service"])).unwrap();
        assert_eq!(
            request.params(),
            pairs(&[("kinds", "service"), ("time[past]", "1h")])
        );

        let mut input = count_options(&["integration.github.pull_request"]);
        input.from = Some("2026-12-01T00:00:00Z".into());
        input.to = Some("2026-12-02T00:00:00Z".into());
        assert_eq!(
            KindCountRequest::new(&input).unwrap().params(),
            pairs(&[
                ("kinds", "integration.github.pull_request"),
                ("time[start]", "1796083200000"),
                ("time[end]", "1796169600000"),
            ])
        );

        let mut input = count_options(&["code_violation"]);
        input.experimental = true;
        assert_eq!(
            KindCountRequest::new(&input).unwrap().params(),
            pairs(&[
                ("kinds", "code_violation"),
                ("time[past]", "1h"),
                ("experimental", "true"),
            ])
        );
    }

    #[test]
    fn count_rejects_kind_filters_bad_kinds_and_windows() {
        for (filter, kind) in [
            ("kind:service AND lifecycle:production", "service"),
            (r#"ref:"ref:team:payments""#, "team"),
        ] {
            let mut input = count_options(&["service"]);
            input.filter = Some(filter.into());
            let error = KindCountRequest::new(&input).unwrap_err().to_string();
            assert!(error.contains(&format!("pass --kind {kind}")), "{error}");
        }
        // A kind named in a quoted value is text, not a scope.
        let mut input = count_options(&["incident"]);
        input.filter = Some(r#"title:"Investigate kind:service""#.into());
        assert!(KindCountRequest::new(&input).is_ok());
        for kinds in [&[][..], &[" "][..], &["service) OR (kind:team"][..]] {
            assert!(
                KindCountRequest::new(&count_options(kinds)).is_err(),
                "{kinds:?}"
            );
        }
        let many: Vec<String> = (0..=MAX_COUNT_KINDS)
            .map(|index| format!("kind_{index}"))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let error = KindCountRequest::new(&count_options(&many))
            .unwrap_err()
            .to_string();
        assert!(error.contains("at most 25 kinds"), "{error}");

        let mut input = count_options(&["service"]);
        input.distinct = vec!["".into()];
        assert!(KindCountRequest::new(&input).is_err());
        let mut input = count_options(&["service"]);
        input.timeseries_interval = Some("-1h".into());
        assert!(KindCountRequest::new(&input).is_err());
        let mut input = count_options(&["service"]);
        input.from = Some("2026-12-02T00:00:00Z".into());
        input.to = Some("2026-12-01T00:00:00Z".into());
        assert!(KindCountRequest::new(&input).is_err());
    }

    #[test]
    fn count_normalizes_results_and_flags_zero_counts_from_narrowed_requests() {
        let mut input = count_options(&["service", "datastore"]);
        input.distinct = vec!["owner".into()];
        let output = KindCountRequest::new(&input)
            .unwrap()
            .normalize(json!({"data": [
                {"id": "service", "type": "kind_count", "attributes": {"count": 12, "group_by": ["owner"]}},
                {"id": "datastore", "type": "kind_count", "attributes": {"count": 0, "group_by": ["owner"]}},
            ], "links": {"self": "/api/v2/idp/entity_graph/kind_counts"}}))
            .unwrap();
        assert_eq!(
            output["query"],
            json!({"filter": "", "kinds": ["service", "datastore"], "distinct": ["owner"], "timeseries_interval": "1h"})
        );
        assert_eq!(
            output["results"],
            json!([
                {"kind": "service", "count": 12, "distinct": ["owner"]},
                {"kind": "datastore", "count": 0, "distinct": ["owner"]},
            ])
        );
        assert_eq!(output["count"], 2);
        let warnings = output["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0]
            .as_str()
            .unwrap()
            .contains(r#""datastore" counted 0"#));

        // Without a filter or --distinct, zero just means the kind has no entities.
        let request = KindCountRequest::new(&count_options(&["service"])).unwrap();
        let output = request
            .normalize(json!({"data": [{"id": "service", "attributes": {"count": 0}}]}))
            .unwrap();
        assert_eq!(output["warnings"], json!([]));
        assert!(output["results"][0].get("distinct").is_none());

        let error = request
            .normalize(json!({"data": [{"id": "service", "attributes": {}}]}))
            .unwrap_err();
        assert!(format!("{error:#}").contains("failed to decode entity kind counts"));
    }
}
