use anyhow::Result;
use std::borrow::Cow;
use std::collections::HashMap;

/// Matches a metric name against a glob pattern where `*` is a wildcard.
/// Falls back to substring match when no `*` is present.
fn matches_glob(text: &str, pattern: &str) -> bool {
    if !pattern.contains('*') {
        return text.contains(pattern);
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut remaining = text;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if i == 0 {
            if !remaining.starts_with(part) {
                return false;
            }
            remaining = &remaining[part.len()..];
        } else if i == parts.len() - 1 {
            return remaining.ends_with(part);
        } else {
            match remaining.find(part) {
                Some(pos) => remaining = &remaining[pos + part.len()..],
                None => return false,
            }
        }
    }
    true
}

use datadog_api_client::datadogV1::api_metrics::{
    ListActiveMetricsOptionalParams, MetricsAPI as MetricsV1API,
};
use datadog_api_client::datadogV1::model::{
    MetricMetadata, MetricsQueryMetadata, MetricsQueryResponse,
};
use datadog_api_client::datadogV2::api_metrics::MetricsAPI as MetricsV2API;
use datadog_api_client::datadogV2::model::MetricPayload;

use crate::config::{Config, OutputFormat};
use crate::formatter;
use crate::util;
use crate::util_ext;

pub async fn list(
    cfg: &Config,
    filter: Option<String>,
    from: String,
    tag_filter: Option<String>,
) -> Result<()> {
    let api = crate::make_api!(MetricsV1API, cfg);

    let from_ts = util_ext::parse_time_to_unix(&from)?;
    let mut params = ListActiveMetricsOptionalParams::default();
    if let Some(tf) = tag_filter {
        params = params.tag_filter(tf);
    }

    let resp = api
        .list_active_metrics(from_ts, params)
        .await
        .map_err(|e| anyhow::anyhow!("failed to list metrics: {e:?}"))?;

    // Client-side filter if provided
    if let Some(pattern) = filter {
        let pattern = pattern.to_lowercase();
        let metrics = resp.metrics.as_deref().unwrap_or(&[]);
        let filtered: Vec<&str> = metrics
            .iter()
            .filter(|m| matches_glob(&m.to_lowercase(), &pattern))
            .map(|m| m.as_str())
            .collect();
        let output = serde_json::json!({
            "from": resp.from,
            "metrics": filtered,
        });
        return formatter::output(cfg, &output);
    }

    formatter::output(cfg, &resp)
}

pub async fn search(cfg: &Config, query: String, from: String, to: String) -> Result<()> {
    let api = crate::make_api!(MetricsV1API, cfg);

    let from_ts = util_ext::parse_time_to_unix(&from)?;
    let to_ts = util_ext::parse_time_to_unix(&to)?;

    let resp = api
        .query_metrics(from_ts, to_ts, query)
        .await
        .map_err(|e| anyhow::anyhow!("failed to query metrics: {e:?}"))?;
    output_query(cfg, &resp)
}

pub async fn metadata_get(cfg: &Config, metric_name: &str) -> Result<()> {
    let api = crate::make_api!(MetricsV1API, cfg);
    let resp = api
        .get_metric_metadata(metric_name.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to get metric metadata: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn query(cfg: &Config, query: String, from: String, to: String) -> Result<()> {
    let api = crate::make_api!(MetricsV1API, cfg);

    let from_ts = util_ext::parse_time_to_unix(&from)?;
    let to_ts = util_ext::parse_time_to_unix(&to)?;

    let resp = api
        .query_metrics(from_ts, to_ts, query)
        .await
        .map_err(|e| anyhow::anyhow!("failed to query metrics: {e:?}"))?;
    output_query(cfg, &resp)
}

/// Columns of the per-point rows. The formatter drops `series` when no row
/// has it, so a single-series response prints just `time` and `value`.
const QUERY_POINT_COLUMNS: &[&str] = &["series", "time", "value"];
/// Series labels often differ only in their last tag, so the table must not
/// shorten them.
const QUERY_POINT_FULL_WIDTH: &[&str] = &["series"];

/// One `[timestamp_ms, value]` point of a v1 metrics query series.
#[derive(Debug, PartialEq, serde::Serialize)]
struct QueryPointRow<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    series: Option<Cow<'a, str>>,
    time: i64,
    value: Option<f64>,
}

/// Print a v1 metrics query response. Table, CSV, and TSV print one row per
/// data point; JSON, YAML, `--jq`, and error responses keep the full body.
fn output_query(cfg: &Config, resp: &MetricsQueryResponse) -> Result<()> {
    if !renders_query_points(cfg, resp) {
        return formatter::output(cfg, resp);
    }
    let rows = query_point_rows(resp);
    let table =
        formatter::TableOptions::new(QUERY_POINT_COLUMNS).full_width(QUERY_POINT_FULL_WIDTH);
    formatter::output_with_table(cfg, &rows, table)
}

/// True for row formats without `--jq` (which runs on the full body) and
/// without a query error (whose reason is only in the full body).
fn renders_query_points(cfg: &Config, resp: &MetricsQueryResponse) -> bool {
    let row_format = matches!(
        cfg.output_format,
        OutputFormat::Table | OutputFormat::Csv | OutputFormat::Tsv
    );
    let failed = resp.error.is_some() || resp.status.as_deref() == Some("error");
    row_format && cfg.jq.is_none() && !failed
}

/// Flatten every series' `pointlist` into one row per point. Rows name their
/// series when the query is grouped or returns more than one series.
fn query_point_rows(resp: &MetricsQueryResponse) -> Vec<QueryPointRow<'_>> {
    let series = resp.series.as_deref().unwrap_or_default();
    let grouped = resp.group_by.as_ref().is_some_and(|tags| !tags.is_empty());
    let labels: Vec<Option<Cow<str>>> = if grouped || series.len() > 1 {
        series_labels(series).into_iter().map(Some).collect()
    } else {
        vec![None; series.len()]
    };
    series
        .iter()
        .zip(labels)
        .flat_map(|(s, label)| {
            s.pointlist.iter().flatten().filter_map(move |point| {
                Some(QueryPointRow {
                    series: label.clone(),
                    time: (*point.first()?)? as i64,
                    value: point.get(1).copied().flatten(),
                })
            })
        })
        .collect()
}

/// Label every series. Labels that would still repeat get their 1-based
/// position in `series` (`label #2`), so each row's series stays distinct.
fn series_labels(series: &[MetricsQueryMetadata]) -> Vec<Cow<'_, str>> {
    let labels: Vec<Cow<str>> = series.iter().map(series_label).collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for label in &labels {
        *counts.entry(label.as_ref()).or_default() += 1;
    }
    labels
        .iter()
        .enumerate()
        .map(|(index, label)| match counts[label.as_ref()] {
            1 => label.clone(),
            _ => Cow::Owned(format!("{label} #{}", index + 1)),
        })
        .collect()
}

/// `expression` names the series (it carries the group's tags, as in
/// `avg:cpu{host:a}`). Without it, build the same shape, `aggr:metric{scope}`,
/// so the aggregation and group tags still tell series apart.
fn series_label(series: &MetricsQueryMetadata) -> Cow<'_, str> {
    if let Some(expression) = series.expression.as_deref() {
        return Cow::Borrowed(expression);
    }
    let mut label = String::new();
    let aggr = series.aggr.as_ref().and_then(|aggr| aggr.as_deref());
    if let Some(aggr) = aggr.filter(|aggr| !aggr.is_empty()) {
        label.push_str(aggr);
        label.push(':');
    }
    label.push_str(series.metric.as_deref().unwrap_or_default());
    let scope = match series.scope.as_deref() {
        Some(scope) if !scope.is_empty() => Cow::Borrowed(scope),
        _ => Cow::Owned(series.tag_set.as_deref().unwrap_or_default().join(",")),
    };
    if !scope.is_empty() {
        label.push_str(&format!("{{{scope}}}"));
    }
    Cow::Owned(label)
}

pub async fn metadata_update(cfg: &Config, metric_name: &str, file: &str) -> Result<()> {
    let api = crate::make_api!(MetricsV1API, cfg);
    let body: MetricMetadata = util::read_json_file(file)?;
    let resp = api
        .update_metric_metadata(metric_name.to_string(), body)
        .await
        .map_err(|e| anyhow::anyhow!("failed to update metric metadata: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn submit(cfg: &Config, file: &str) -> Result<()> {
    let api = crate::make_api!(MetricsV2API, cfg);
    let body: MetricPayload = util::read_json_file(file)?;
    let resp = api
        .submit_metrics(
            body,
            datadog_api_client::datadogV2::api_metrics::SubmitMetricsOptionalParams::default(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("failed to submit metrics: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn tags_list(cfg: &Config, metric_name: &str, window_seconds: Option<i64>) -> Result<()> {
    use datadog_api_client::datadogV2::api_metrics::ListTagsByMetricNameOptionalParams;

    let api = crate::make_api!(MetricsV2API, cfg);
    let mut params = ListTagsByMetricNameOptionalParams::default();
    if let Some(w) = window_seconds {
        params = params.window_seconds(w);
    }
    let resp = api
        .list_tags_by_metric_name(metric_name.to_string(), params)
        .await
        .map_err(|e| anyhow::anyhow!("failed to list tags for metric {metric_name}: {e:?}"))?;
    formatter::output(cfg, &resp)
}

/// Query timeseries data using the v2 metrics API.
///
/// The request body is provided as a JSON file matching the
/// `TimeseriesFormulaQueryRequest` schema. Use `cross_org_uuids` inside the
/// individual query objects in that file to enable cross-organisation queries
/// (SDK PR #1564).
pub async fn query_timeseries(cfg: &Config, file: &str) -> Result<()> {
    use datadog_api_client::datadogV2::model::TimeseriesFormulaQueryRequest;

    let api = crate::make_api!(MetricsV2API, cfg);
    let body: TimeseriesFormulaQueryRequest = util::read_json_file(file)?;
    let resp = api
        .query_timeseries_data(body)
        .await
        .map_err(|e| anyhow::anyhow!("failed to query timeseries data: {e:?}"))?;
    formatter::output(cfg, &resp)
}

#[cfg(test)]
mod tests {
    use crate::test_support::*;

    use super::{
        matches_glob, query_point_rows, renders_query_points, series_label, series_labels,
        QueryPointRow,
    };
    use crate::config::OutputFormat;
    use datadog_api_client::datadogV1::model::{MetricsQueryMetadata, MetricsQueryResponse};
    use std::borrow::Cow;

    fn query_response(body: serde_json::Value) -> MetricsQueryResponse {
        serde_json::from_value(body).expect("valid metrics query response")
    }

    fn point(series: Option<&str>, time: i64, value: Option<f64>) -> QueryPointRow<'_> {
        QueryPointRow {
            series: series.map(Cow::Borrowed),
            time,
            value,
        }
    }

    fn series_meta(body: serde_json::Value) -> MetricsQueryMetadata {
        serde_json::from_value(body).expect("valid metrics query series")
    }

    #[test]
    fn test_query_point_rows_single_series_has_no_series_label() {
        let resp = query_response(serde_json::json!({
            "status": "ok", "group_by": [],
            "series": [{"expression": "avg:system.cpu.user{*}",
                "pointlist": [[1797015547000.0, 10.0], [1797015548000.0, 30.0]]}]
        }));
        assert_eq!(
            query_point_rows(&resp),
            [
                point(None, 1797015547000, Some(10.0)),
                point(None, 1797015548000, Some(30.0)),
            ]
        );
    }

    #[test]
    fn test_query_point_rows_label_each_series_of_a_multi_series_response() {
        let resp = query_response(serde_json::json!({
            "status": "ok",
            "series": [
                {"expression": "avg:cpu{host:a}", "pointlist": [[1000.0, 1.5]]},
                {"metric": "cpu", "pointlist": [[1000.0, 2.5]]}
            ]
        }));
        assert_eq!(
            query_point_rows(&resp),
            [
                point(Some("avg:cpu{host:a}"), 1000, Some(1.5)),
                point(Some("cpu"), 1000, Some(2.5)),
            ]
        );
    }

    #[test]
    fn test_query_point_rows_keep_scopes_of_grouped_series_without_expression() {
        // The agent schema's grouped example: metric and scope, no expression.
        let resp = query_response(serde_json::json!({
            "status": "ok", "group_by": ["host"],
            "series": [
                {"metric": "system.cpu.user", "scope": "env:prod,host:web-1", "pointlist": [[1000.0, 1.0]]},
                {"metric": "system.cpu.user", "scope": "env:prod,host:web-2", "pointlist": [[1000.0, 2.0]]}
            ]
        }));
        assert_eq!(
            query_point_rows(&resp),
            [
                point(
                    Some("system.cpu.user{env:prod,host:web-1}"),
                    1000,
                    Some(1.0)
                ),
                point(
                    Some("system.cpu.user{env:prod,host:web-2}"),
                    1000,
                    Some(2.0)
                ),
            ]
        );
    }

    #[test]
    fn test_series_label_prefers_expression() {
        let series = series_meta(serde_json::json!({
            "expression": "avg:cpu{host:a}", "metric": "cpu", "scope": "host:a"
        }));
        assert_eq!(series_label(&series), "avg:cpu{host:a}");
    }

    #[test]
    fn test_series_label_without_expression_includes_the_aggregation() {
        let series = series_meta(serde_json::json!({
            "aggr": "max", "metric": "system.cpu.idle", "scope": "*"
        }));
        assert_eq!(series_label(&series), "max:system.cpu.idle{*}");
        for aggr in [serde_json::Value::Null, serde_json::json!("")] {
            let series = series_meta(serde_json::json!({
                "aggr": aggr, "metric": "system.cpu.idle", "scope": "*"
            }));
            assert_eq!(series_label(&series), "system.cpu.idle{*}");
        }
    }

    #[test]
    fn test_series_labels_keep_two_aggregations_of_one_metric_apart() {
        // Only one series has an expression; the other must not copy it.
        let series = [
            series_meta(serde_json::json!({
                "expression": "system.cpu.idle{*}", "aggr": "avg",
                "metric": "system.cpu.idle", "scope": "*"
            })),
            series_meta(serde_json::json!({
                "aggr": "max", "metric": "system.cpu.idle", "scope": "*"
            })),
        ];
        assert_eq!(
            series_labels(&series),
            ["system.cpu.idle{*}", "max:system.cpu.idle{*}"]
        );
    }

    #[test]
    fn test_series_labels_number_labels_that_still_collide() {
        let series = [
            series_meta(serde_json::json!({"expression": "system.cpu.idle{*}"})),
            series_meta(serde_json::json!({"metric": "system.cpu.idle", "scope": "*"})),
            series_meta(serde_json::json!({"expression": "avg:cpu{host:a}"})),
            series_meta(serde_json::json!({"expression": "system.cpu.idle{*}"})),
        ];
        assert_eq!(
            series_labels(&series),
            [
                "system.cpu.idle{*} #1",
                "system.cpu.idle{*} #2",
                "avg:cpu{host:a}",
                "system.cpu.idle{*} #4",
            ]
        );
    }

    #[test]
    fn test_series_labels_leave_unique_labels_unchanged() {
        let series = [
            series_meta(serde_json::json!({"expression": "avg:cpu{host:a}"})),
            series_meta(serde_json::json!({"expression": "avg:cpu{host:b}"})),
        ];
        assert_eq!(
            series_labels(&series),
            ["avg:cpu{host:a}", "avg:cpu{host:b}"]
        );
        assert!(series_labels(&[]).is_empty());
    }

    #[test]
    fn test_series_label_falls_back_to_tag_set_when_scope_is_missing_or_empty() {
        for scope in [serde_json::Value::Null, serde_json::json!("")] {
            let series = series_meta(serde_json::json!({
                "metric": "cpu", "scope": scope, "tag_set": ["env:prod", "host:a"]
            }));
            assert_eq!(series_label(&series), "cpu{env:prod,host:a}");
        }
    }

    #[test]
    fn test_series_label_without_tags_is_the_metric_or_empty() {
        let untagged = series_meta(serde_json::json!({"metric": "cpu", "tag_set": []}));
        assert_eq!(series_label(&untagged), "cpu");
        let bare = series_meta(serde_json::json!({}));
        assert_eq!(series_label(&bare), "");
    }

    #[test]
    fn test_query_point_rows_label_a_grouped_query_with_one_series() {
        let resp = query_response(serde_json::json!({
            "status": "ok", "group_by": ["host"],
            "series": [{"expression": "avg:cpu{host:a}", "pointlist": [[1000.0, 1.0]]}]
        }));
        assert_eq!(
            query_point_rows(&resp),
            [point(Some("avg:cpu{host:a}"), 1000, Some(1.0))]
        );
    }

    #[test]
    fn test_query_point_rows_keep_null_values_and_skip_points_without_time() {
        let resp = query_response(serde_json::json!({
            "status": "ok",
            "series": [{"pointlist": [[1000.0, null], [null, 5.0], [], [2000.0]]}]
        }));
        assert_eq!(
            query_point_rows(&resp),
            [point(None, 1000, None), point(None, 2000, None)]
        );
    }

    #[test]
    fn test_query_point_rows_empty_without_series() {
        let no_series = query_response(serde_json::json!({"status": "ok"}));
        assert!(query_point_rows(&no_series).is_empty());
        let empty = query_response(serde_json::json!({"status": "ok", "series": []}));
        assert!(query_point_rows(&empty).is_empty());
    }

    #[test]
    fn test_query_point_row_serializes_time_as_integer_and_omits_missing_series() {
        let row = serde_json::to_value(point(None, 1797015547000, None)).unwrap();
        assert_eq!(
            row,
            serde_json::json!({"time": 1797015547000_i64, "value": null})
        );
    }

    #[test]
    fn test_renders_query_points_only_for_row_formats() {
        let ok = query_response(serde_json::json!({"status": "ok", "series": []}));
        let mut cfg = default_test_config();
        for format in [OutputFormat::Table, OutputFormat::Csv, OutputFormat::Tsv] {
            cfg.output_format = format;
            assert!(renders_query_points(&cfg, &ok));
        }
        for format in [OutputFormat::Json, OutputFormat::Yaml] {
            cfg.output_format = format;
            assert!(!renders_query_points(&cfg, &ok));
        }
    }

    #[test]
    fn test_renders_query_points_keeps_full_body_for_jq_and_errors() {
        let mut cfg = default_test_config();
        cfg.output_format = OutputFormat::Csv;
        let ok = query_response(serde_json::json!({"status": "ok", "series": []}));
        cfg.jq = Some(".series[]".into());
        assert!(!renders_query_points(&cfg, &ok));

        cfg.jq = None;
        let error = query_response(serde_json::json!({"status": "error", "error": "bad query"}));
        assert!(!renders_query_points(&cfg, &error));
        let status_only = query_response(serde_json::json!({"status": "error"}));
        assert!(!renders_query_points(&cfg, &status_only));
    }

    #[test]
    fn test_glob_suffix_wildcard() {
        assert!(matches_glob("system.cpu.user", "system.*"));
        assert!(matches_glob("system.mem.used", "system.*"));
        assert!(!matches_glob("datadog.agent.cpu", "system.*"));
    }

    #[test]
    fn test_glob_prefix_wildcard() {
        assert!(matches_glob("avg.system.cpu", "*.cpu"));
        assert!(!matches_glob("system.cpu.user", "*.cpu"));
    }

    #[test]
    fn test_glob_both_wildcards() {
        assert!(matches_glob("system.cpu.user", "*.cpu.*"));
        assert!(matches_glob("datadog.system.cpu.idle", "*.cpu.*"));
        assert!(!matches_glob("system.mem.used", "*.cpu.*"));
    }

    #[test]
    fn test_glob_no_wildcard_substring() {
        assert!(matches_glob("datadog.estimated_usage.platform", "platform"));
        assert!(matches_glob("system.cpu.user", "cpu"));
        assert!(!matches_glob("system.mem.used", "cpu"));
    }

    #[test]
    fn test_glob_wildcard_only() {
        assert!(matches_glob("anything", "*"));
        assert!(matches_glob("", "*"));
    }

    #[test]
    fn test_glob_exact_with_dot() {
        assert!(matches_glob("system.cpu.user", "system.cpu.user"));
        assert!(!matches_glob("system.cpu.idle", "system.cpu.user"));
    }

    #[tokio::test]
    async fn test_metrics_list() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(
            &mut server,
            "GET",
            r#"{"metrics": [], "from": "2024-01-01T00:00:00Z"}"#,
        )
        .await;

        let result = super::list(&cfg, None, "1h".into(), None).await;
        assert!(result.is_ok(), "metrics list failed: {:?}", result.err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_metrics_query() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(
            &mut server,
            "GET",
            r#"{"status": "ok", "res_type": "time_series", "series": [], "from_date": 0, "to_date": 0, "query": "avg:system.cpu.user{*}"}"#,
        )
        .await;

        let result = super::query(
            &cfg,
            "avg:system.cpu.user{*}".into(),
            "1h".into(),
            "now".into(),
        )
        .await;
        assert!(result.is_ok(), "metrics query failed: {:?}", result.err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_metrics_metadata_get() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(
            &mut server,
            "GET",
            r#"{"type": "gauge", "description": "CPU usage", "unit": "percent"}"#,
        )
        .await;

        let result = super::metadata_get(&cfg, "system.cpu.user").await;
        assert!(
            result.is_ok(),
            "metrics metadata get failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_metrics_tags_list_no_window() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "GET", r#"{"data": null}"#).await;

        let result = super::tags_list(&cfg, "system.cpu.user", None).await;
        assert!(
            result.is_ok(),
            "metrics tags list failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_metrics_tags_list_with_window() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(&mut server, "GET", r#"{"data": null}"#).await;

        let result = super::tags_list(&cfg, "system.cpu.user", Some(3600)).await;
        assert!(
            result.is_ok(),
            "metrics tags list with window_seconds failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_metrics_query_timeseries() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = mock_any(
            &mut server,
            "POST",
            r#"{"data": {"type": "timeseries_response", "attributes": {"times": [], "values": [], "series": []}}}"#,
        )
        .await;

        let body = r#"{
            "data": {
                "attributes": {
                    "formulas": [{"formula": "a"}],
                    "from": 0,
                    "interval": 5000,
                    "queries": [{"data_source": "metrics", "query": "avg:system.cpu.user{*}", "name": "a"}],
                    "to": 3600000
                },
                "type": "timeseries_request"
            }
        }"#;
        let tmp = write_temp_json("timeseries_test.json", body);
        let result = super::query_timeseries(&cfg, tmp.to_str().unwrap()).await;
        assert!(
            result.is_ok(),
            "metrics query timeseries failed: {:?}",
            result.err()
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_metrics_query_timeseries_bad_file() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _ = mock_any(&mut server, "POST", r#"{}"#).await;

        let result = super::query_timeseries(&cfg, "/nonexistent/path/request.json").await;
        assert!(result.is_err(), "expected error for missing file, got ok");
        cleanup_env();
    }
}
