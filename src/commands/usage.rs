use anyhow::Result;
use datadog_api_client::datadogV1::api_usage_metering::{
    GetUsageSummaryOptionalParams, UsageMeteringAPI,
};
use datadog_api_client::datadogV2::api_usage_metering::{
    GetUsageMonthlyResourcesOptionalParams, UsageMeteringAPI as UsageMeteringV2API,
};
use datadog_api_client::datadogV2::model::MonthlyResourcesView;

use crate::config::Config;
use crate::formatter;
use crate::raw_client;
use crate::util_ext;

pub async fn summary(cfg: &Config, start: String, end: Option<String>) -> Result<()> {
    let api = crate::make_api!(UsageMeteringAPI, cfg);

    let start_dt = util_ext::parse_time_to_datetime(&start)?;

    let mut params = GetUsageSummaryOptionalParams::default();
    if let Some(e) = end {
        let end_dt = util_ext::parse_time_to_datetime(&e)?;
        params = params.end_month(end_dt);
    }

    let resp = api
        .get_usage_summary(start_dt, params)
        .await
        .map_err(|e| anyhow::anyhow!("failed to get usage summary: {e:?}"))?;
    formatter::output(cfg, &resp)
}

/// Uses `raw_client` rather than the typed client: its `usage_type` enum is a snapshot of the
/// valid billing dimensions, so newly launched ones (e.g. `ai_credits`) would be rejected until
/// the client is regenerated and the pinned revision is bumped. The billing dimension is sent to
/// the API exactly as given, and the API decides whether it is valid.
pub async fn hourly(
    cfg: &Config,
    start: String,
    end: Option<String>,
    billing_dimension: String,
) -> Result<()> {
    let mut query = vec![
        ("start_hr", hour_param(&start)?),
        ("usage_type", billing_dimension),
    ];
    if let Some(e) = end {
        query.push(("end_hr", hour_param(&e)?));
    }
    let q_refs: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();

    let data = raw_client::raw_get(cfg, "/api/v1/usage/hourly-attribution", &q_refs).await?;
    formatter::output(cfg, &data)
}

fn hour_param(input: &str) -> Result<String> {
    let dt = util_ext::parse_time_to_datetime(input)?;
    Ok(dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

fn parse_view(view: &str) -> Result<MonthlyResourcesView> {
    match view {
        "billable" => Ok(MonthlyResourcesView::BILLABLE),
        "all" => Ok(MonthlyResourcesView::ALL),
        other => anyhow::bail!("invalid view {other:?}: expected \"billable\" or \"all\""),
    }
}

pub const MONTHLY_RESOURCES_PAGING: crate::pagination::CursorSpec = crate::pagination::CursorSpec {
    size: crate::pagination::PageSizeSpec {
        default: None,
        max: Some(100_000),
    },
};

pub async fn monthly_resources(
    cfg: &Config,
    billing_dimension: String,
    month: String,
    view: String,
    include_descendants: bool,
    cursor: Option<String>,
    page_size: Option<i64>,
) -> Result<()> {
    let view = parse_view(&view)?;
    let api = crate::make_api!(UsageMeteringV2API, cfg);

    let mut params = GetUsageMonthlyResourcesOptionalParams::default();
    if include_descendants {
        params = params.filter_include_descendants(true);
    }
    if let Some(l) = page_size {
        params = params.page_limit(l);
    }
    if let Some(c) = cursor {
        params = params.page_next_record_id(c);
    }

    let resp = api
        .get_usage_monthly_resources(billing_dimension, month, view, params)
        .await
        .map_err(|e| anyhow::anyhow!("failed to get monthly resources usage: {e:?}"))?;
    formatter::output(cfg, &resp)
}

#[cfg(test)]
mod tests {

    use crate::test_support::*;

    #[tokio::test]
    async fn test_usage_summary() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        mock_all(&mut s, r#"{"usage": []}"#).await;
        let _ = super::summary(&cfg, "2024-01".into(), None).await;
        cleanup_env();
    }

    #[test]
    fn test_parse_view_valid() {
        assert!(super::parse_view("billable").is_ok());
        assert!(super::parse_view("all").is_ok());
    }

    #[test]
    fn test_parse_view_invalid() {
        assert!(super::parse_view("bogus").is_err());
    }

    #[tokio::test]
    async fn test_usage_monthly_resources() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        mock_all(&mut s, r#"{"data": []}"#).await;
        let result = super::monthly_resources(
            &cfg,
            "infra_host".into(),
            "2024-01".into(),
            "billable".into(),
            true,
            None,
            Some(10),
        )
        .await;
        assert!(result.is_ok(), "{result:?}");
        cleanup_env();
    }

    #[tokio::test]
    async fn test_usage_monthly_resources_invalid_view() {
        let _lock = lock_env().await;
        let s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        let result = super::monthly_resources(
            &cfg,
            "infra_host".into(),
            "2024-01".into(),
            "bogus".into(),
            false,
            None,
            None,
        )
        .await;
        assert!(result.is_err());
        cleanup_env();
    }

    #[test]
    fn test_monthly_resources_page_size_zero_rejected() {
        let args = crate::pagination::CursorArgs {
            cursor: None,
            page_size: Some(0),
        };
        assert!(args.resolve(&super::MONTHLY_RESOURCES_PAGING).is_err());
    }

    #[test]
    fn test_monthly_resources_page_size_over_max_rejected() {
        let args = crate::pagination::CursorArgs {
            cursor: None,
            page_size: Some(100_001),
        };
        assert!(args.resolve(&super::MONTHLY_RESOURCES_PAGING).is_err());
    }

    async fn hourly_sends_usage_type(dimension: &str) {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        let m = s
            .mock("GET", "/api/v1/usage/hourly-attribution")
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("usage_type".into(), dimension.into()),
                mockito::Matcher::Regex("start_hr=".into()),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"usage": []}"#)
            .create_async()
            .await;
        let result = super::hourly(&cfg, "1d".into(), None, dimension.into()).await;
        assert!(result.is_ok(), "{result:?}");
        m.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_usage_hourly_sends_default_dimension() {
        hourly_sends_usage_type("api_usage").await;
    }

    #[tokio::test]
    async fn test_usage_hourly_sends_new_dimension_as_given() {
        hourly_sends_usage_type("ai_credits").await;
    }

    #[tokio::test]
    async fn test_usage_hourly_sends_suffixed_dimension_as_given() {
        hourly_sends_usage_type("container_usage").await;
    }

    #[tokio::test]
    async fn test_usage_hourly_sends_end_hr_when_given() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        let m = s
            .mock("GET", "/api/v1/usage/hourly-attribution")
            .match_query(mockito::Matcher::Regex("end_hr=".into()))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"usage": []}"#)
            .create_async()
            .await;
        let result = super::hourly(&cfg, "2d".into(), Some("1d".into()), "api_usage".into()).await;
        assert!(result.is_ok(), "{result:?}");
        m.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_usage_hourly_invalid_start_sends_no_request() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        let m = s
            .mock("GET", mockito::Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let result = super::hourly(&cfg, "not-a-time".into(), None, "api_usage".into()).await;
        assert!(result.is_err());
        m.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_usage_hourly_surfaces_api_error() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        s.mock("GET", mockito::Matcher::Any)
            .match_query(mockito::Matcher::Any)
            .with_status(400)
            .with_body(r#"{"errors": ["invalid usage_type"]}"#)
            .create_async()
            .await;
        let result = super::hourly(&cfg, "1d".into(), None, "bogus".into()).await;
        assert!(result.is_err());
        cleanup_env();
    }
}
