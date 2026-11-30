use anyhow::Result;
use datadog_api_client::datadogV1::api_usage_metering::{
    GetHourlyUsageAttributionOptionalParams, GetUsageSummaryOptionalParams, UsageMeteringAPI,
};
use datadog_api_client::datadogV1::model::HourlyUsageAttributionUsageType;
use datadog_api_client::datadogV2::api_usage_metering::{
    GetUsageMonthlyResourcesOptionalParams, UsageMeteringAPI as UsageMeteringV2API,
};
use datadog_api_client::datadogV2::model::MonthlyResourcesView;

use crate::config::Config;
use crate::formatter;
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

pub async fn hourly(cfg: &Config, start: String, end: Option<String>) -> Result<()> {
    let api = crate::make_api!(UsageMeteringAPI, cfg);

    let start_dt = util_ext::parse_time_to_datetime(&start)?;

    let mut params = GetHourlyUsageAttributionOptionalParams::default();
    if let Some(e) = end {
        let end_dt = util_ext::parse_time_to_datetime(&e)?;
        params = params.end_hr(end_dt);
    }

    let resp = api
        .get_hourly_usage_attribution(start_dt, HourlyUsageAttributionUsageType::API_USAGE, params)
        .await
        .map_err(|e| anyhow::anyhow!("failed to get hourly usage: {e:?}"))?;
    formatter::output(cfg, &resp)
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
        let mut s = mockito::Server::new_async().await;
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
}
