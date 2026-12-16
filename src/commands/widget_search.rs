use anyhow::Result;

use crate::config::Config;
use crate::formatter;
use crate::raw_client;

const SEARCH_PATH: &str = "/api/unstable/widgets/search";

#[allow(clippy::too_many_arguments)]
fn search_params(
    query: &str,
    limit: u32,
    widget_type: Option<&str>,
    data_sources: Option<&str>,
    source_type: Option<&str>,
    parent_type: Option<&str>,
    parent_id: Option<&str>,
) -> Result<Vec<(&'static str, String)>> {
    let mut params = vec![
        ("query", query.to_string()),
        ("page[size]", limit.to_string()),
    ];
    if let Some(v) = widget_type {
        params.push(("filter[widget_type]", v.to_string()));
    }
    if let Some(v) = data_sources {
        params.push(("filter[data_sources]", v.to_string()));
    }
    if let Some(v) = source_type {
        let is_integration = match v {
            "integration" => "true",
            "custom" => "false",
            other => {
                anyhow::bail!("invalid --source-type {other:?}; expected custom or integration")
            }
        };
        params.push(("filter[is_integration]", is_integration.to_string()));
    }
    if let Some(v) = parent_type {
        params.push(("filter[parent_type]", v.to_string()));
    }
    if let Some(v) = parent_id {
        params.push(("filter[parent_id]", v.to_string()));
    }
    Ok(params)
}

#[allow(clippy::too_many_arguments)]
pub async fn search(
    cfg: &Config,
    query: &str,
    limit: u32,
    widget_type: Option<&str>,
    data_sources: Option<&str>,
    source_type: Option<&str>,
    parent_type: Option<&str>,
    parent_id: Option<&str>,
) -> Result<()> {
    let params = search_params(
        query,
        limit,
        widget_type,
        data_sources,
        source_type,
        parent_type,
        parent_id,
    )?;
    let pairs: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let data = raw_client::raw_get(cfg, SEARCH_PATH, &pairs)
        .await
        .map_err(|e| anyhow::anyhow!("failed to search widgets: {e:?}"))?;
    formatter::output(cfg, &data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;

    #[test]
    fn test_search_params_query_and_limit_only() {
        let params = search_params("log ingestion", 5, None, None, None, None, None).unwrap();
        assert_eq!(
            params,
            vec![
                ("query", "log ingestion".to_string()),
                ("page[size]", "5".to_string()),
            ]
        );
    }

    #[test]
    fn test_search_params_all_filters() {
        let params = search_params(
            "redis",
            10,
            Some("timeseries"),
            Some("metrics"),
            Some("integration"),
            Some("dashboard"),
            Some("abc-def-ghi"),
        )
        .unwrap();
        assert!(params.contains(&("filter[widget_type]", "timeseries".to_string())));
        assert!(params.contains(&("filter[data_sources]", "metrics".to_string())));
        assert!(params.contains(&("filter[is_integration]", "true".to_string())));
        assert!(params.contains(&("filter[parent_type]", "dashboard".to_string())));
        assert!(params.contains(&("filter[parent_id]", "abc-def-ghi".to_string())));
    }

    #[test]
    fn test_search_params_custom_source_type() {
        let params = search_params("cpu", 10, None, None, Some("custom"), None, None).unwrap();
        assert!(params.contains(&("filter[is_integration]", "false".to_string())));
    }

    #[test]
    fn test_search_params_rejects_unknown_source_type() {
        let err = search_params("cpu", 10, None, None, Some("both"), None, None).unwrap_err();
        assert!(err.to_string().contains("--source-type"), "got: {err}");
    }

    #[tokio::test]
    async fn test_search_sends_query_params() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());

        let mock = server
            .mock("GET", SEARCH_PATH)
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("query".into(), "checkout error rate".into()),
                mockito::Matcher::UrlEncoded("page[size]".into(), "3".into()),
                mockito::Matcher::UrlEncoded("filter[is_integration]".into(), "false".into()),
            ]))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": [], "meta": {"total": 0}}"#)
            .create_async()
            .await;

        let result = search(
            &cfg,
            "checkout error rate",
            3,
            None,
            None,
            Some("custom"),
            None,
            None,
        )
        .await;
        assert!(result.is_ok(), "search failed: {:?}", result.err());
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_search_returns_error_on_forbidden() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());

        let _mock = server
            .mock("GET", SEARCH_PATH)
            .match_query(mockito::Matcher::Any)
            .with_status(403)
            .with_header("content-type", "application/json")
            .with_body(r#"{"errors": ["Forbidden"]}"#)
            .create_async()
            .await;

        let result = search(&cfg, "cpu", 10, None, None, None, None, None).await;
        let err = result.expect_err("403 should be an error");
        assert!(
            err.to_string().contains("failed to search widgets"),
            "got: {err}"
        );
        cleanup_env();
    }
}
