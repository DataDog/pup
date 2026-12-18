use anyhow::{bail, Result};
use datadog_api_client::datadogV2::api_logs::{ListLogsOptionalParams, LogsAPI};
use datadog_api_client::datadogV2::api_logs_archives::LogsArchivesAPI;
use datadog_api_client::datadogV2::api_logs_custom_destinations::LogsCustomDestinationsAPI;
use datadog_api_client::datadogV2::api_logs_metrics::LogsMetricsAPI;
use datadog_api_client::datadogV2::model::{
    LogsListRequest, LogsListRequestPage, LogsQueryFilter, LogsSort, LogsStorageTier,
};

use crate::config::Config;
use crate::formatter;
use crate::raw_client;
use crate::util;
use crate::util_ext;

const LOG_SEARCH_COLUMNS: &[&str] = &[
    "attributes.timestamp",
    "attributes.service",
    "attributes.status",
    "attributes.host",
    "attributes.message",
];

const SAVED_VIEWS_PATH: &str = "/api/v1/logs/views";
const PATTERNS_PATH: &str = "/api/v1/logs-analytics/cluster?type=logs";

pub struct AggregateArgs {
    pub query: String,
    pub from: String,
    pub to: String,
    pub compute: Vec<String>,
    pub group_by: Vec<String>,
    pub limit: i32,
    pub index: Vec<String>,
    pub storage: Option<String>,
    pub auto_storage: bool,
    pub sort: String,
    pub interval: Option<String>,
}

pub struct SearchArgs {
    pub query: String,
    pub from: String,
    pub to: String,
    pub limit: i32,
    pub cursor: Option<String>,
    pub sort: String,
    pub storage: Option<String>,
    pub index: Vec<String>,
    pub auto_storage: bool,
}

const FLEX_FALLBACK_WARNING: &str = "Flex log storage is unavailable for this account or credentials; retried with indexed logs. Results may be incomplete if the requested time range exceeds indexed-log retention (often 7-15 days). Use --storage indexes to skip this retry or --storage flex to require Flex.";

/// `metadata.warnings` for a logs query. A fallback from Flex to indexed logs
/// is reported in the envelope so programmatic callers can tell the result may
/// not cover the requested time range; without an envelope it goes to stderr.
fn storage_fallback_warnings(fell_back: bool) -> Vec<String> {
    if fell_back {
        vec![FLEX_FALLBACK_WARNING.to_string()]
    } else {
        Vec::new()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StorageSelection {
    Auto,
    Explicit(Option<String>),
}

pub struct PatternArgs {
    pub query: String,
    pub pattern_field: String,
    pub from: String,
    pub to: String,
    pub sample_limit: i32,
    pub event_limit: i32,
    pub index: Vec<String>,
    pub group_by: Vec<String>,
}

fn normalize_storage_tier(storage: Option<String>) -> Result<Option<String>> {
    match storage {
        None => Ok(None),
        Some(s) => match s.to_lowercase().as_str() {
            "indexes" => Ok(Some("indexes".into())),
            "online-archives" | "online_archives" => Ok(Some("online-archives".into())),
            "flex" => Ok(Some("flex".into())),
            other => anyhow::bail!(
                "unknown storage tier {:?}; valid values are: auto, indexes, online-archives, flex",
                other
            ),
        },
    }
}

fn parse_storage_selection(
    storage: Option<String>,
    auto_when_omitted: bool,
) -> Result<StorageSelection> {
    match storage {
        None if auto_when_omitted => Ok(StorageSelection::Auto),
        None => Ok(StorageSelection::Explicit(None)),
        Some(s) if s.trim().eq_ignore_ascii_case("auto") => Ok(StorageSelection::Auto),
        Some(s) => Ok(StorageSelection::Explicit(normalize_storage_tier(Some(s))?)),
    }
}

fn parse_storage_tier(storage: Option<String>) -> Result<Option<LogsStorageTier>> {
    match normalize_storage_tier(storage)? {
        None => Ok(None),
        Some(tier) => match tier.as_str() {
            "indexes" => Ok(Some(LogsStorageTier::INDEXES)),
            "online-archives" => Ok(Some(LogsStorageTier::ONLINE_ARCHIVES)),
            "flex" => Ok(Some(LogsStorageTier::FLEX)),
            _ => unreachable!("storage tier is normalized"),
        },
    }
}

fn auto_should_try_flex(selection: &StorageSelection, index: &[String]) -> bool {
    matches!(selection, StorageSelection::Auto) && index.is_empty()
}

fn search_storage_tier(
    selection: &StorageSelection,
    prefer_flex: bool,
) -> Result<Option<LogsStorageTier>> {
    match selection {
        StorageSelection::Auto if prefer_flex => Ok(Some(LogsStorageTier::FLEX)),
        StorageSelection::Auto => Ok(None),
        StorageSelection::Explicit(storage) => parse_storage_tier(storage.clone()),
    }
}

fn aggregate_storage_tier(selection: &StorageSelection, prefer_flex: bool) -> Option<String> {
    match selection {
        StorageSelection::Auto if prefer_flex => Some("flex".into()),
        StorageSelection::Auto => None,
        StorageSelection::Explicit(storage) => storage.clone(),
    }
}

fn retryable_flex_status(status: u16, body: &str) -> bool {
    if status == 403 {
        return true;
    }

    status == 400 && error_text_mentions_flex(body)
}

fn error_text_mentions_flex(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("flex") || lower.contains("storage_tier") || lower.contains("storage tier")
}

fn retryable_flex_error(err: &anyhow::Error) -> bool {
    if let Some(http_err) = err.downcast_ref::<raw_client::HttpError>() {
        return retryable_flex_status(http_err.status, &http_err.body);
    }

    retryable_flex_error_text(&err.to_string())
}

fn retryable_flex_error_text(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("403")
        || lower.contains("forbidden")
        || lower.contains("permission")
        || lower.contains("not authorized")
        || ((lower.contains("400") || lower.contains("bad request"))
            && error_text_mentions_flex(&lower))
}

/// Split a comma-separated compute string into individual compute expressions,
/// respecting parentheses so that `percentile(@duration, 95)` is not split.
pub fn split_compute_args(input: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut depth = 0u32;
    for ch in input.chars() {
        match ch {
            '(' => {
                depth += 1;
                current.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if depth == 0 => {
                let trimmed = current.trim().to_string();
                if !trimmed.is_empty() {
                    result.push(trimmed);
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    let trimmed = current.trim().to_string();
    if !trimmed.is_empty() {
        result.push(trimmed);
    }
    result
}

const VALID_SORT_AGGREGATIONS: &[&str] = &[
    "count",
    "cardinality",
    "pc75",
    "pc90",
    "pc95",
    "pc98",
    "pc99",
    "sum",
    "min",
    "max",
];

fn parse_aggregate_sort(sort: &str) -> Result<serde_json::Value> {
    let sort = sort.trim().to_lowercase();
    if !VALID_SORT_AGGREGATIONS.contains(&sort.as_str()) {
        bail!(
            "unknown sort aggregation {:?}; valid values are: {}",
            sort,
            VALID_SORT_AGGREGATIONS.join(", ")
        );
    }
    Ok(serde_json::json!({
        "type": "measure",
        "order": "desc",
        "aggregation": sort
    }))
}

#[allow(clippy::too_many_arguments)]
fn build_aggregate_body(
    query: String,
    from_ms: i64,
    to_ms: i64,
    computes: Vec<String>,
    group_bys: Vec<String>,
    limit: i32,
    index: Vec<String>,
    storage: Option<String>,
    sort: &str,
    interval: Option<String>,
) -> Result<serde_json::Value> {
    let storage_tier = normalize_storage_tier(storage)?;
    let interval = match interval {
        Some(iv) => Some(util_ext::parse_duration_to_millis(&iv)?.to_string()),
        None => None,
    };

    let mut filter = serde_json::json!({
        "query": query,
        "from": from_ms.to_string(),
        "to": to_ms.to_string()
    });
    if !index.is_empty() {
        filter["indexes"] = serde_json::json!(index);
    }
    if let Some(tier) = storage_tier {
        filter["storage_tier"] = serde_json::Value::String(tier);
    }

    let compute_arr: Vec<serde_json::Value> = computes
        .iter()
        .map(|c| {
            let (aggregation, metric) = util_ext::parse_compute_raw(c)?;
            let mut obj = serde_json::json!({ "aggregation": aggregation });
            if let Some(m) = metric {
                obj["metric"] = serde_json::Value::String(m);
            }
            if let Some(iv) = &interval {
                obj["type"] = serde_json::Value::String("timeseries".into());
                obj["interval"] = serde_json::Value::String(iv.clone());
            }
            Ok(obj)
        })
        .collect::<Result<Vec<_>>>()?;

    let mut body = serde_json::json!({
        "filter": filter,
        "compute": compute_arr
    });

    if !group_bys.is_empty() {
        let sort_obj = parse_aggregate_sort(sort)?;
        let group_by_arr: Vec<serde_json::Value> = group_bys
            .iter()
            .map(|facet| {
                let mut obj = serde_json::json!({ "facet": facet, "sort": sort_obj });
                if limit > 0 {
                    obj["limit"] = serde_json::json!(limit);
                }
                obj
            })
            .collect();
        body["group_by"] = serde_json::json!(group_by_arr);
    }

    Ok(body)
}

#[allow(clippy::too_many_arguments)]
fn build_search_body(
    query: String,
    from_ms: i64,
    to_ms: i64,
    limit: i32,
    cursor: Option<String>,
    sort: &str,
    index: Vec<String>,
    storage_tier: Option<LogsStorageTier>,
) -> LogsListRequest {
    let mut filter = LogsQueryFilter::new()
        .query(query)
        .from(from_ms.to_string())
        .to(to_ms.to_string());
    if !index.is_empty() {
        filter = filter.indexes(index);
    }
    if let Some(tier) = storage_tier {
        filter = filter.storage_tier(tier);
    }

    let mut page = LogsListRequestPage::new().limit(limit);
    if let Some(cursor) = cursor {
        page = page.cursor(cursor);
    }

    LogsListRequest::new()
        .filter(filter)
        .page(page)
        .sort(parse_logs_sort(sort))
}

fn parse_logs_sort(sort: &str) -> LogsSort {
    match sort {
        "timestamp" | "asc" | "+timestamp" => LogsSort::TIMESTAMP_ASCENDING,
        _ => LogsSort::TIMESTAMP_DESCENDING,
    }
}

pub async fn search(cfg: &Config, args: SearchArgs) -> Result<()> {
    let SearchArgs {
        query,
        from,
        to,
        limit,
        cursor,
        sort,
        storage,
        index,
        auto_storage,
    } = args;
    let api = crate::make_api!(LogsAPI, cfg);

    let from_ms = util_ext::parse_time_to_unix_millis(&from)?;
    let to_ms = util_ext::parse_time_to_unix_millis(&to)?;

    let storage_selection = parse_storage_selection(storage, auto_storage)?;
    let try_auto_flex = auto_should_try_flex(&storage_selection, &index);
    let body = build_search_body(
        query.clone(),
        from_ms,
        to_ms,
        limit,
        cursor.clone(),
        &sort,
        index.clone(),
        search_storage_tier(&storage_selection, try_auto_flex)?,
    );
    let params = ListLogsOptionalParams::default().body(body);

    let (resp, fell_back) = match api.list_logs(params).await {
        Ok(resp) => (resp, false),
        Err(err) if try_auto_flex && retryable_flex_error_text(&format!("{err:?}")) => {
            let fallback_body =
                build_search_body(query, from_ms, to_ms, limit, cursor, &sort, index, None);
            let fallback_params = ListLogsOptionalParams::default().body(fallback_body);
            let resp = api.list_logs(fallback_params).await.map_err(|fallback_err| {
                anyhow::anyhow!(
                    "failed to search logs with flex storage ({err:?}); fallback to indexed logs also failed: {fallback_err:?}"
                )
            })?;
            (resp, true)
        }
        Err(err) => return Err(anyhow::anyhow!("failed to search logs: {:?}", err)),
    };
    let next_cursor = resp
        .meta
        .as_ref()
        .and_then(|m| m.page.as_ref())
        .and_then(|p| p.after.as_deref())
        .filter(|cursor| !cursor.is_empty());
    let meta = formatter::Metadata {
        next_action: next_cursor.map(|c| {
            format!("More results available. Use --cursor=\"{c}\" to fetch the next page in the current --sort order, change the limit with --limit, or narrow the --query")
        }),
        warnings: storage_fallback_warnings(fell_back),
        ..Default::default()
    };
    formatter::format_and_print_with(
        &resp,
        &cfg.output_format,
        cfg.jq.as_deref(),
        Some(&meta),
        Some(formatter::TableOptions::new(LOG_SEARCH_COLUMNS).rows_at("/data")),
    )
}

/// Alias for `search` with the same interface.
pub async fn list(cfg: &Config, args: SearchArgs) -> Result<()> {
    search(cfg, args).await
}

/// Alias for `search` with the same interface.
pub async fn query(cfg: &Config, args: SearchArgs) -> Result<()> {
    search(cfg, args).await
}

#[allow(clippy::too_many_arguments)]
fn build_patterns_body(
    query: String,
    pattern_field: String,
    from_ms: i64,
    to_ms: i64,
    sample_limit: i32,
    event_limit: i32,
    index: Vec<String>,
    group_by: Vec<String>,
) -> Result<serde_json::Value> {
    if pattern_field.trim().is_empty() {
        bail!("--pattern-field must not be empty");
    }
    if sample_limit <= 0 {
        bail!("--sample-limit must be greater than zero");
    }
    if event_limit <= 0 {
        bail!("--event-limit must be greater than zero");
    }
    if from_ms > to_ms {
        bail!("--from must not be after --to");
    }

    Ok(serde_json::json!({
        "cluster": {
            "time": {
                "from": from_ms.to_string(),
                "to": to_ms.to_string(),
            },
            "search": { "query": query },
            "sampleLimit": sample_limit,
            "eventLimit": event_limit,
            "computeGrokParser": true,
            "indexes": if index.is_empty() {
                vec!["*".to_string()]
            } else {
                index
            },
            "clusteringFieldPaths": group_by,
            "clusteringPatternFieldPath": pattern_field,
            "ignoreDocumentsWithEmptyText": true,
            "executionInfo": {},
            "includeWildcardSummaries": false,
        },
        "querySourceId": "logs_explorer",
    }))
}

pub async fn patterns(cfg: &Config, args: PatternArgs) -> Result<()> {
    let PatternArgs {
        query,
        pattern_field,
        from,
        to,
        sample_limit,
        event_limit,
        index,
        group_by,
    } = args;
    let from_ms = util_ext::parse_time_to_unix_millis(&from)?;
    let to_ms = util_ext::parse_time_to_unix_millis(&to)?;
    let body = build_patterns_body(
        query,
        pattern_field,
        from_ms,
        to_ms,
        sample_limit,
        event_limit,
        index,
        group_by,
    )?;
    let data = raw_client::raw_post(cfg, PATTERNS_PATH, body)
        .await
        .map_err(|error| anyhow::anyhow!("failed to cluster log patterns: {error}"))?;
    formatter::output(cfg, &data)
}

pub async fn aggregate(cfg: &Config, args: AggregateArgs) -> Result<()> {
    let AggregateArgs {
        query,
        from,
        to,
        mut compute,
        group_by,
        limit,
        index,
        storage,
        auto_storage,
        sort,
        interval,
    } = args;
    if compute.is_empty() {
        compute.push("count".into());
    }
    let from_ms = util_ext::parse_time_to_unix_millis(&from)?;
    let to_ms = util_ext::parse_time_to_unix_millis(&to)?;
    let storage_selection = parse_storage_selection(storage, auto_storage)?;
    let try_auto_flex = auto_should_try_flex(&storage_selection, &index);
    let body = build_aggregate_body(
        query.clone(),
        from_ms,
        to_ms,
        compute.clone(),
        group_by.clone(),
        limit,
        index.clone(),
        aggregate_storage_tier(&storage_selection, try_auto_flex),
        &sort,
        interval.clone(),
    )?;
    let path = "/api/v2/logs/analytics/aggregate";
    let (data, fell_back) = match raw_client::raw_post(cfg, path, body).await {
        Ok(data) => (data, false),
        Err(err) if try_auto_flex && retryable_flex_error(&err) => {
            let fallback_body = build_aggregate_body(
                query, from_ms, to_ms, compute, group_by, limit, index, None, &sort, interval,
            )?;
            let data = raw_client::raw_post(cfg, path, fallback_body)
                .await
                .map_err(|fallback_err| {
                    anyhow::anyhow!(
                        "failed to aggregate logs with flex storage ({err}); fallback to indexed logs also failed: {fallback_err}"
                    )
                })?;
            (data, true)
        }
        Err(err) => return Err(err),
    };
    let meta = formatter::Metadata {
        warnings: storage_fallback_warnings(fell_back),
        ..Default::default()
    };
    formatter::output_with_meta(cfg, &data, &meta)
}

pub async fn archives_list(cfg: &Config) -> Result<()> {
    let api = crate::make_api!(LogsArchivesAPI, cfg);

    let resp = api
        .list_logs_archives()
        .await
        .map_err(|e| anyhow::anyhow!("failed to list log archives: {:?}", e))?;

    formatter::output(cfg, &resp)?;
    Ok(())
}

pub async fn archives_get(cfg: &Config, archive_id: &str) -> Result<()> {
    let api = crate::make_api!(LogsArchivesAPI, cfg);

    let resp = api
        .get_logs_archive(archive_id.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to get log archive: {:?}", e))?;

    formatter::output(cfg, &resp)?;
    Ok(())
}

pub async fn archives_delete(cfg: &Config, archive_id: &str) -> Result<()> {
    let api = crate::make_api!(LogsArchivesAPI, cfg);

    api.delete_logs_archive(archive_id.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to delete log archive: {:?}", e))?;

    println!("Log archive {archive_id} deleted.");
    Ok(())
}

pub async fn custom_destinations_list(cfg: &Config) -> Result<()> {
    let api = crate::make_api!(LogsCustomDestinationsAPI, cfg);

    let resp = api
        .list_logs_custom_destinations()
        .await
        .map_err(|e| anyhow::anyhow!("failed to list custom destinations: {:?}", e))?;

    formatter::output(cfg, &resp)?;
    Ok(())
}

pub async fn custom_destinations_get(cfg: &Config, destination_id: &str) -> Result<()> {
    let api = crate::make_api!(LogsCustomDestinationsAPI, cfg);

    let resp = api
        .get_logs_custom_destination(destination_id.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to get custom destination: {:?}", e))?;

    formatter::output(cfg, &resp)?;
    Ok(())
}

pub async fn metrics_list(cfg: &Config) -> Result<()> {
    let api = crate::make_api!(LogsMetricsAPI, cfg);

    let resp = api
        .list_logs_metrics()
        .await
        .map_err(|e| anyhow::anyhow!("failed to list log-based metrics: {:?}", e))?;

    formatter::output(cfg, &resp)?;
    Ok(())
}

pub async fn metrics_get(cfg: &Config, metric_id: &str) -> Result<()> {
    let api = crate::make_api!(LogsMetricsAPI, cfg);

    let resp = api
        .get_logs_metric(metric_id.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to get log-based metric: {:?}", e))?;

    formatter::output(cfg, &resp)?;
    Ok(())
}

pub async fn metrics_delete(cfg: &Config, metric_id: &str) -> Result<()> {
    let api = crate::make_api!(LogsMetricsAPI, cfg);

    api.delete_logs_metric(metric_id.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to delete log-based metric: {:?}", e))?;

    println!("Log-based metric {metric_id} deleted.");
    Ok(())
}

// ---------------------------------------------------------------------------
// Restriction Queries (raw HTTP - not available in typed client)
// ---------------------------------------------------------------------------

pub async fn restriction_queries_list(cfg: &Config) -> Result<()> {
    let data = raw_client::raw_get(cfg, "/api/v2/logs/config/restriction_queries", &[]).await?;
    formatter::output(cfg, &data)
}

pub async fn restriction_queries_get(cfg: &Config, query_id: &str) -> Result<()> {
    let path = format!("/api/v2/logs/config/restriction_queries/{query_id}");
    let data = raw_client::raw_get(cfg, &path, &[]).await?;
    formatter::output(cfg, &data)
}

// ---------------------------------------------------------------------------
// Saved Views (raw HTTP - not available in typed client)
// ---------------------------------------------------------------------------

pub async fn saved_views_list(cfg: &Config) -> Result<()> {
    let data = raw_client::raw_get(cfg, SAVED_VIEWS_PATH, &[]).await?;
    formatter::output(cfg, &data)
}

pub async fn saved_views_get(cfg: &Config, view_id: &str) -> Result<()> {
    let path = format!("{SAVED_VIEWS_PATH}/{view_id}");
    let data = raw_client::raw_get(cfg, &path, &[]).await?;
    formatter::output(cfg, &data)
}

pub async fn saved_views_create(cfg: &Config, file: &str) -> Result<()> {
    let body: serde_json::Value = util::read_json_file(file)?;
    let data = raw_client::raw_post(cfg, SAVED_VIEWS_PATH, body).await?;
    formatter::output(cfg, &data)
}

pub async fn saved_views_delete(cfg: &Config, view_id: &str) -> Result<()> {
    let path = format!("{SAVED_VIEWS_PATH}/{view_id}");
    raw_client::raw_delete(cfg, &path).await?;
    println!("Log saved view {view_id} deleted.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::config::{Config, OutputFormat};
    use crate::test_support::*;

    use super::*;

    fn search_args(query: &str, storage: Option<String>, index: Vec<String>) -> SearchArgs {
        SearchArgs {
            query: query.into(),
            from: "1h".into(),
            to: "now".into(),
            limit: 10,
            cursor: None,
            sort: "-timestamp".into(),
            storage,
            index,
            auto_storage: false,
        }
    }

    fn auto_search_args(query: &str, storage: Option<String>, index: Vec<String>) -> SearchArgs {
        SearchArgs {
            auto_storage: true,
            ..search_args(query, storage, index)
        }
    }

    #[test]
    fn test_normalize_storage_tier_alias() {
        let tier = normalize_storage_tier(Some("online_archives".into())).unwrap();
        assert_eq!(tier.unwrap(), "online-archives");
    }

    #[test]
    fn test_parse_storage_selection_auto_when_omitted() {
        let selection = parse_storage_selection(None, true).unwrap();
        assert_eq!(selection, StorageSelection::Auto);
    }

    #[test]
    fn test_parse_storage_selection_explicit_auto() {
        let selection = parse_storage_selection(Some("auto".into()), false).unwrap();
        assert_eq!(selection, StorageSelection::Auto);
    }

    #[test]
    fn test_auto_storage_skips_flex_when_indexes_are_set() {
        let selection = StorageSelection::Auto;
        assert!(auto_should_try_flex(&selection, &[]));
        assert!(!auto_should_try_flex(&selection, &["main".into()]));
        assert_eq!(aggregate_storage_tier(&selection, false), None);
        assert!(search_storage_tier(&selection, false).unwrap().is_none());
    }

    #[test]
    fn test_build_patterns_body_uses_defaults_and_all_indexes() {
        let body = build_patterns_body(
            "status:error".into(),
            "message".into(),
            1,
            2,
            50,
            100,
            vec![],
            vec![],
        )
        .unwrap();

        assert_eq!(
            body,
            serde_json::json!({
                "cluster": {
                    "time": { "from": "1", "to": "2" },
                    "search": { "query": "status:error" },
                    "sampleLimit": 50,
                    "eventLimit": 100,
                    "computeGrokParser": true,
                    "indexes": ["*"],
                    "clusteringFieldPaths": [],
                    "clusteringPatternFieldPath": "message",
                    "ignoreDocumentsWithEmptyText": true,
                    "executionInfo": {},
                    "includeWildcardSummaries": false,
                },
                "querySourceId": "logs_explorer",
            })
        );
    }

    #[test]
    fn test_build_patterns_body_preserves_indexes() {
        let body = build_patterns_body(
            "*".into(),
            "@request.path".into(),
            1,
            2,
            50,
            100,
            vec!["main".into(), "security".into()],
            vec!["service".into(), "status".into()],
        )
        .unwrap();

        assert_eq!(
            body["cluster"]["indexes"],
            serde_json::json!(["main", "security"])
        );
        assert_eq!(
            body["cluster"]["clusteringFieldPaths"],
            serde_json::json!(["service", "status"])
        );
    }

    #[test]
    fn test_build_patterns_body_rejects_invalid_input() {
        let valid =
            || build_patterns_body("*".into(), "message".into(), 1, 2, 50, 100, vec![], vec![]);
        assert!(valid().is_ok());
        assert!(
            build_patterns_body("*".into(), " ".into(), 1, 2, 50, 100, vec![], vec![]).is_err()
        );
        assert!(
            build_patterns_body("*".into(), "message".into(), 1, 2, 0, 100, vec![], vec![])
                .is_err()
        );
        assert!(
            build_patterns_body("*".into(), "message".into(), 1, 2, 50, 0, vec![], vec![]).is_err()
        );
        assert!(
            build_patterns_body("*".into(), "message".into(), 2, 1, 50, 100, vec![], vec![])
                .is_err()
        );
    }

    #[test]
    fn test_build_aggregate_body_includes_compute_group_by_limit_and_storage() {
        let body = build_aggregate_body(
            "service:web".into(),
            1,
            2,
            vec!["avg(@duration)".into()],
            vec!["service".into()],
            3,
            vec![],
            Some("flex".into()),
            "count",
            None,
        )
        .unwrap();

        assert_eq!(
            body,
            serde_json::json!({
                "filter": {
                    "query": "service:web",
                    "from": "1",
                    "to": "2",
                    "storage_tier": "flex"
                },
                "compute": [{
                    "aggregation": "avg",
                    "metric": "@duration"
                }],
                "group_by": [{
                    "facet": "service",
                    "limit": 3,
                    "sort": {
                        "type": "measure",
                        "order": "desc",
                        "aggregation": "count"
                    }
                }]
            })
        );
    }

    #[test]
    fn test_build_aggregate_body_omits_group_by_for_plain_count() {
        let body = build_aggregate_body(
            "*".into(),
            1,
            2,
            vec!["count".into()],
            vec![],
            10,
            vec![],
            None,
            "count",
            None,
        )
        .unwrap();

        assert_eq!(
            body,
            serde_json::json!({
                "filter": {
                    "query": "*",
                    "from": "1",
                    "to": "2"
                },
                "compute": [{
                    "aggregation": "count"
                }]
            })
        );
    }

    #[test]
    fn test_build_aggregate_body_multiple_computes() {
        let body = build_aggregate_body(
            "*".into(),
            1,
            2,
            vec![
                "count".into(),
                "avg(@duration)".into(),
                "percentile(@duration, 95)".into(),
            ],
            vec![],
            10,
            vec![],
            None,
            "count",
            None,
        )
        .unwrap();

        assert_eq!(
            body,
            serde_json::json!({
                "filter": {
                    "query": "*",
                    "from": "1",
                    "to": "2"
                },
                "compute": [
                    { "aggregation": "count" },
                    { "aggregation": "avg", "metric": "@duration" },
                    { "aggregation": "pc95", "metric": "@duration" }
                ]
            })
        );
    }

    #[test]
    fn test_build_aggregate_body_multiple_group_bys() {
        let body = build_aggregate_body(
            "*".into(),
            1,
            2,
            vec!["count".into()],
            vec!["service".into(), "status".into()],
            5,
            vec![],
            None,
            "count",
            None,
        )
        .unwrap();

        assert_eq!(
            body,
            serde_json::json!({
                "filter": {
                    "query": "*",
                    "from": "1",
                    "to": "2"
                },
                "compute": [{ "aggregation": "count" }],
                "group_by": [
                    { "facet": "service", "limit": 5, "sort": { "type": "measure", "order": "desc", "aggregation": "count" } },
                    { "facet": "status", "limit": 5, "sort": { "type": "measure", "order": "desc", "aggregation": "count" } }
                ]
            })
        );
    }

    #[test]
    fn test_parse_aggregate_sort_valid_values() {
        for agg in VALID_SORT_AGGREGATIONS {
            let sort = parse_aggregate_sort(agg).unwrap();
            assert_eq!(sort["aggregation"], *agg);
            assert_eq!(sort["order"], "desc");
            assert_eq!(sort["type"], "measure");
        }
    }

    #[test]
    fn test_parse_aggregate_sort_case_insensitive() {
        let sort = parse_aggregate_sort("PC95").unwrap();
        assert_eq!(sort["aggregation"], "pc95");
    }

    #[test]
    fn test_parse_aggregate_sort_trims_whitespace() {
        let sort = parse_aggregate_sort("  sum  ").unwrap();
        assert_eq!(sort["aggregation"], "sum");
    }

    #[test]
    fn test_parse_aggregate_sort_invalid() {
        let err = parse_aggregate_sort("invalid").unwrap_err();
        assert!(err.to_string().contains("unknown sort aggregation"));
    }

    #[test]
    fn test_build_aggregate_body_sort_pc95() {
        let body = build_aggregate_body(
            "*".into(),
            1,
            2,
            vec!["count".into()],
            vec!["host".into()],
            10,
            vec![],
            None,
            "pc95",
            None,
        )
        .unwrap();

        assert_eq!(
            body["group_by"][0]["sort"],
            serde_json::json!({
                "type": "measure",
                "order": "desc",
                "aggregation": "pc95"
            })
        );
    }

    #[test]
    fn test_build_aggregate_body_sort_not_included_without_group_by() {
        let body = build_aggregate_body(
            "*".into(),
            1,
            2,
            vec!["count".into()],
            vec![],
            10,
            vec![],
            None,
            "pc95",
            None,
        )
        .unwrap();

        assert!(body.get("group_by").is_none());
    }

    #[test]
    fn test_build_aggregate_body_omits_empty_indexes() {
        let body = build_aggregate_body(
            "*".into(),
            1,
            2,
            vec!["count".into()],
            vec![],
            10,
            vec![],
            None,
            "count",
            None,
        )
        .unwrap();

        assert!(body["filter"].get("indexes").is_none());
    }

    #[test]
    fn test_build_aggregate_body_includes_indexes() {
        let body = build_aggregate_body(
            "*".into(),
            1,
            2,
            vec!["count".into()],
            vec![],
            10,
            vec!["main".into(), "web".into()],
            None,
            "count",
            None,
        )
        .unwrap();

        assert_eq!(
            body["filter"]["indexes"],
            serde_json::json!(["main", "web"])
        );
    }

    #[test]
    fn test_build_aggregate_body_timeseries_interval() {
        let body = build_aggregate_body(
            "*".into(),
            1,
            2,
            vec!["count".into(), "avg(@duration)".into()],
            vec![],
            10,
            vec![],
            None,
            "count",
            Some("5m".into()),
        )
        .unwrap();

        assert_eq!(
            body["compute"],
            serde_json::json!([
                { "aggregation": "count", "type": "timeseries", "interval": "300000" },
                { "aggregation": "avg", "metric": "@duration", "type": "timeseries", "interval": "300000" }
            ])
        );
    }

    #[test]
    fn test_build_aggregate_body_invalid_interval() {
        let err = build_aggregate_body(
            "*".into(),
            1,
            2,
            vec!["count".into()],
            vec![],
            10,
            vec![],
            None,
            "count",
            Some("bogus".into()),
        )
        .unwrap_err();
        assert!(err.to_string().contains("unable to parse duration"));
    }

    #[test]
    fn test_split_compute_args_single() {
        assert_eq!(split_compute_args("count"), vec!["count"]);
    }

    #[test]
    fn test_split_compute_args_multiple() {
        assert_eq!(
            split_compute_args("count,avg(@duration),max(@duration)"),
            vec!["count", "avg(@duration)", "max(@duration)"]
        );
    }

    #[test]
    fn test_split_compute_args_preserves_parens_with_comma() {
        assert_eq!(
            split_compute_args("count,percentile(@duration, 95)"),
            vec!["count", "percentile(@duration, 95)"]
        );
    }

    #[test]
    fn test_split_compute_args_trims_whitespace() {
        assert_eq!(
            split_compute_args(" count , avg(@duration) "),
            vec!["count", "avg(@duration)"]
        );
    }

    #[test]
    fn test_split_compute_args_empty() {
        assert!(split_compute_args("").is_empty());
    }

    #[tokio::test]
    async fn test_logs_search() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "POST", r#"{"data": [], "meta": {"page": {}}}"#).await;

        let result = super::search(&cfg, search_args("status:error", None, vec![])).await;
        assert!(result.is_ok(), "logs search failed: {:?}", result.err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_search_with_cursor() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("POST", mockito::Matcher::Any)
            .match_query(mockito::Matcher::Any)
            .match_body(mockito::Matcher::Regex(
                r#""cursor":"cursor-abc""#.to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": [], "meta": {"page": {}}}"#)
            .create_async()
            .await;

        let mut args = search_args("status:error", None, vec![]);
        args.cursor = Some("cursor-abc".into());
        let result = super::search(&cfg, args).await;
        assert!(
            result.is_ok(),
            "logs search with cursor failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_search_with_indexes() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("POST", mockito::Matcher::Any)
            .match_query(mockito::Matcher::Any)
            .match_body(mockito::Matcher::Regex(
                r#""indexes":\["main","web"\]"#.to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": [], "meta": {"page": {}}}"#)
            .create_async()
            .await;

        let result = super::search(
            &cfg,
            search_args("*", None, vec!["main".into(), "web".into()]),
        )
        .await;
        assert!(
            result.is_ok(),
            "logs search with indexes failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_search_auto_storage_tries_flex() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock("POST", mockito::Matcher::Any)
            .match_query(mockito::Matcher::Any)
            .match_body(mockito::Matcher::Regex(
                r#""storage_tier":"flex""#.to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": [], "meta": {"page": {}}}"#)
            .expect(1)
            .create_async()
            .await;

        let result = super::search(&cfg, auto_search_args("*", None, vec![])).await;
        assert!(
            result.is_ok(),
            "logs search with auto storage failed: {:?}",
            result.err()
        );
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_search_auto_storage_falls_back_after_flex_403() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let flex_mock = server
            .mock("POST", mockito::Matcher::Any)
            .match_query(mockito::Matcher::Any)
            .match_body(mockito::Matcher::Regex(
                r#""storage_tier":"flex""#.to_string(),
            ))
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"errors":["Flex storage forbidden"]}"#)
            .expect(1)
            .create_async()
            .await;
        let fallback_mock = server
            .mock("POST", mockito::Matcher::Any)
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": [], "meta": {"page": {}}}"#)
            .expect(1)
            .create_async()
            .await;

        let result = super::search(&cfg, auto_search_args("*", None, vec![])).await;
        assert!(
            result.is_ok(),
            "logs search should fall back after flex 403: {:?}",
            result.err()
        );
        flex_mock.assert_async().await;
        fallback_mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_saved_views_list() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("GET", "/api/v1/logs/views")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"logs_views": []}"#)
            .create_async()
            .await;

        let result = super::saved_views_list(&cfg).await;
        assert!(
            result.is_ok(),
            "saved views list failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_saved_views_get() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("GET", "/api/v1/logs/views/123")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"logs_view": {"id": 123}}"#)
            .create_async()
            .await;

        let result = super::saved_views_get(&cfg, "123").await;
        assert!(result.is_ok(), "saved views get failed: {:?}", result.err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_saved_views_create() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let tmp = TempDir::new("saved_views_create");
        let file = tmp.path().join("view.json");
        std::fs::write(&file, r#"{"name":"Errors","search":"status:error"}"#).unwrap();
        let _mock = server
            .mock("POST", "/api/v1/logs/views")
            .match_body(mockito::Matcher::Regex(r#""name":"Errors""#.to_string()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"id": 123, "name": "Errors"}"#)
            .create_async()
            .await;

        let result = super::saved_views_create(&cfg, file.to_str().unwrap()).await;
        assert!(
            result.is_ok(),
            "saved views create failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_saved_views_create_missing_file_errors() {
        let _lock = lock_env().await;
        let server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());

        let result = super::saved_views_create(&cfg, "/tmp/__pup_missing_saved_view__.json").await;

        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("failed to read"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_saved_views_delete() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("DELETE", "/api/v1/logs/views/123")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"deleted_logs_saved_view_id": 123}"#)
            .create_async()
            .await;

        let result = super::saved_views_delete(&cfg, "123").await;
        assert!(
            result.is_ok(),
            "saved views delete failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_search_with_oauth() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        std::env::set_var("PUP_MOCK_SERVER", server.url());

        let cfg = Config {
            api_key: None,
            app_key: None,
            access_token: Some("token".into()),
            site: "datadoghq.com".into(),
            site_explicit: false,
            org: None,
            output_format: OutputFormat::Json,
            auto_approve: false,
            read_only: false,
            enable_pii_redaction: false,
            jq: None,
        };

        let _mock = mock_any(&mut server, "POST", r#"{"data": []}"#).await;

        let result = super::search(&cfg, search_args("status:error", None, vec![])).await;
        assert!(result.is_ok(), "logs search should work with OAuth");
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_patterns() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("POST", "/api/v1/logs-analytics/cluster")
            .match_query(mockito::Matcher::UrlEncoded("type".into(), "logs".into()))
            .match_header("dd-api-key", "test-api-key")
            .match_header("dd-application-key", "test-app-key")
            .match_body(mockito::Matcher::Regex(
                r#""clusteringPatternFieldPath":"message""#.to_string(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"clusters": []}"#)
            .create_async()
            .await;

        let result = super::patterns(
            &cfg,
            super::PatternArgs {
                query: "status:error".into(),
                pattern_field: "message".into(),
                from: "1h".into(),
                to: "now".into(),
                sample_limit: 50,
                event_limit: 100,
                index: vec![],
                group_by: vec![],
            },
        )
        .await;
        assert!(result.is_ok(), "logs patterns failed: {:?}", result.err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_patterns_with_oauth() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        std::env::set_var("PUP_MOCK_SERVER", server.url());
        let cfg = Config {
            api_key: None,
            app_key: None,
            access_token: Some("token".into()),
            site: "datadoghq.com".into(),
            site_explicit: false,
            org: None,
            output_format: OutputFormat::Json,
            auto_approve: false,
            read_only: false,
            enable_pii_redaction: false,
            jq: None,
        };
        let _mock = server
            .mock("POST", "/api/v1/logs-analytics/cluster")
            .match_query(mockito::Matcher::UrlEncoded("type".into(), "logs".into()))
            .match_header("authorization", "Bearer token")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"clusters": []}"#)
            .create_async()
            .await;

        let result = super::patterns(
            &cfg,
            super::PatternArgs {
                query: "*".into(),
                pattern_field: "message".into(),
                from: "1h".into(),
                to: "now".into(),
                sample_limit: 50,
                event_limit: 100,
                index: vec![],
                group_by: vec![],
            },
        )
        .await;
        assert!(
            result.is_ok(),
            "logs patterns with OAuth failed: {result:?}"
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_patterns_returns_endpoint_error() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("POST", "/api/v1/logs-analytics/cluster")
            .match_query(mockito::Matcher::UrlEncoded("type".into(), "logs".into()))
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"errors": ["forbidden"]}"#)
            .create_async()
            .await;

        let result = super::patterns(
            &cfg,
            super::PatternArgs {
                query: "*".into(),
                pattern_field: "message".into(),
                from: "1h".into(),
                to: "now".into(),
                sample_limit: 50,
                event_limit: 100,
                index: vec![],
                group_by: vec![],
            },
        )
        .await;
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("failed to cluster log patterns"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_patterns_rejects_invalid_time() {
        let _lock = lock_env().await;
        let server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());

        let result = super::patterns(
            &cfg,
            super::PatternArgs {
                query: "*".into(),
                pattern_field: "message".into(),
                from: "not-a-time".into(),
                to: "now".into(),
                sample_limit: 50,
                event_limit: 100,
                index: vec![],
                group_by: vec![],
            },
        )
        .await;
        assert!(result.is_err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_aggregate() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "POST", r#"{"data": {"buckets": []}}"#).await;

        let result = super::aggregate(
            &cfg,
            super::AggregateArgs {
                query: "*".into(),
                from: "1h".into(),
                to: "now".into(),
                compute: vec!["count".into()],
                group_by: vec![],
                limit: 10,
                index: vec![],
                storage: None,
                auto_storage: false,
                sort: "count".into(),
                interval: None,
            },
        )
        .await;
        assert!(result.is_ok(), "logs aggregate failed: {:?}", result.err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_aggregate_multiple_computes() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "POST", r#"{"data": {"buckets": []}}"#).await;

        let result = super::aggregate(
            &cfg,
            super::AggregateArgs {
                query: "*".into(),
                from: "1h".into(),
                to: "now".into(),
                compute: super::split_compute_args(
                    "count,avg(@duration),percentile(@duration, 95)",
                ),
                group_by: vec!["service".into(), "status".into()],
                limit: 10,
                index: vec![],
                storage: None,
                auto_storage: false,
                sort: "count".into(),
                interval: None,
            },
        )
        .await;
        assert!(
            result.is_ok(),
            "logs aggregate with multiple computes failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_search_with_flex_storage() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "POST", r#"{"data": [], "meta": {"page": {}}}"#).await;

        let result = super::search(&cfg, search_args("*", Some("flex".into()), vec![])).await;
        assert!(
            result.is_ok(),
            "logs search with flex failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_search_with_online_archives_storage() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "POST", r#"{"data": [], "meta": {"page": {}}}"#).await;

        let result = super::search(
            &cfg,
            search_args("*", Some("online-archives".into()), vec![]),
        )
        .await;
        assert!(
            result.is_ok(),
            "logs search with online-archives failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_search_with_invalid_storage_tier() {
        let _lock = lock_env().await;
        let server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());

        let result =
            super::search(&cfg, search_args("*", Some("invalid-tier".into()), vec![])).await;
        assert!(
            result.is_err(),
            "logs search with invalid storage tier should fail"
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("unknown storage tier"),
            "error should mention unknown storage tier"
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_aggregate_with_flex_storage() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "POST", r#"{"data": {"buckets": []}}"#).await;

        let result = super::aggregate(
            &cfg,
            super::AggregateArgs {
                query: "*".into(),
                from: "1h".into(),
                to: "now".into(),
                compute: vec!["count".into()],
                group_by: vec![],
                limit: 10,
                index: vec![],
                storage: Some("flex".into()),
                auto_storage: false,
                sort: "count".into(),
                interval: None,
            },
        )
        .await;
        assert!(
            result.is_ok(),
            "logs aggregate with flex failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_aggregate_auto_storage_falls_back_after_flex_403() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let flex_mock = server
            .mock("POST", "/api/v2/logs/analytics/aggregate")
            .match_body(mockito::Matcher::Regex(
                r#""storage_tier":"flex""#.to_string(),
            ))
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"errors":["Flex storage forbidden"]}"#)
            .expect(1)
            .create_async()
            .await;
        let fallback_mock = server
            .mock("POST", "/api/v2/logs/analytics/aggregate")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": {"buckets": []}}"#)
            .expect(1)
            .create_async()
            .await;

        let result = super::aggregate(
            &cfg,
            super::AggregateArgs {
                query: "*".into(),
                from: "1h".into(),
                to: "now".into(),
                compute: vec!["count".into()],
                group_by: vec![],
                limit: 10,
                index: vec![],
                storage: None,
                auto_storage: true,
                sort: "count".into(),
                interval: None,
            },
        )
        .await;
        assert!(
            result.is_ok(),
            "logs aggregate should fall back after flex 403: {:?}",
            result.err()
        );
        flex_mock.assert_async().await;
        fallback_mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_aggregate_explicit_flex_does_not_fallback() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let flex_mock = server
            .mock("POST", "/api/v2/logs/analytics/aggregate")
            .match_body(mockito::Matcher::Regex(
                r#""storage_tier":"flex""#.to_string(),
            ))
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"errors":["Flex storage forbidden"]}"#)
            .expect(1)
            .create_async()
            .await;

        let result = super::aggregate(
            &cfg,
            super::AggregateArgs {
                query: "*".into(),
                from: "1h".into(),
                to: "now".into(),
                compute: vec!["count".into()],
                group_by: vec![],
                limit: 10,
                index: vec![],
                storage: Some("flex".into()),
                auto_storage: true,
                sort: "count".into(),
                interval: None,
            },
        )
        .await;
        assert!(result.is_err(), "explicit flex should not fall back");
        flex_mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_archives_list() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "GET", r#"{"data": []}"#).await;

        let result = super::archives_list(&cfg).await;
        assert!(
            result.is_ok(),
            "logs archives list failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_custom_destinations_list() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "GET", r#"{"data": []}"#).await;

        let result = super::custom_destinations_list(&cfg).await;
        assert!(
            result.is_ok(),
            "logs custom destinations list failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_metrics_list() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "GET", r#"{"data": []}"#).await;

        let result = super::metrics_list(&cfg).await;
        assert!(
            result.is_ok(),
            "logs metrics list failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_logs_restriction_queries_list() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());

        // restriction_queries_list uses raw HTTP (not DD client), so mock specific path
        let _mock = server
            .mock("GET", "/api/v2/logs/config/restriction_queries")
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": []}"#)
            .create_async()
            .await;

        let result = super::restriction_queries_list(&cfg).await;
        assert!(
            result.is_ok(),
            "logs restriction queries list failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[test]
    fn test_flex_fallback_warning_mentions_indexed_log_retention() {
        // Verify the fallback warning explicitly communicates retention risk
        assert!(
            FLEX_FALLBACK_WARNING.contains("Results may be incomplete"),
            "Warning should mention potential incompleteness"
        );
        assert!(
            FLEX_FALLBACK_WARNING.contains("retention"),
            "Warning should mention retention limits"
        );
        assert!(
            FLEX_FALLBACK_WARNING.contains("--storage indexes")
                || FLEX_FALLBACK_WARNING.contains("--storage flex"),
            "Warning should mention explicit storage options"
        );
    }

    #[test]
    fn test_storage_fallback_warning_reaches_envelope_metadata() {
        let meta = formatter::Metadata {
            warnings: storage_fallback_warnings(true),
            ..Default::default()
        };
        let envelope =
            crate::output::build_envelope(serde_json::json!({"data": []}), None, Some(&meta))
                .unwrap();
        assert_eq!(
            envelope["metadata"]["warnings"],
            serde_json::json!([FLEX_FALLBACK_WARNING])
        );
    }

    #[test]
    fn test_no_storage_fallback_adds_no_envelope_warning() {
        assert!(storage_fallback_warnings(false).is_empty());
        let meta = formatter::Metadata {
            warnings: storage_fallback_warnings(false),
            ..Default::default()
        };
        let envelope =
            crate::output::build_envelope(serde_json::json!({"data": []}), None, Some(&meta))
                .unwrap();
        assert!(envelope["metadata"].get("warnings").is_none());
    }
}
