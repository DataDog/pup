use anyhow::Result;
use datadog_api_client::datadogV1::api_azure_integration::AzureIntegrationAPI;
use datadog_api_client::datadogV1::api_gcp_integration::GCPIntegrationAPI;
use datadog_api_client::datadogV2::api_aws_integration::{
    AWSIntegrationAPI, ListAWSAccountsOptionalParams,
};
use datadog_api_client::datadogV2::api_aws_logs_integration::AWSLogsIntegrationAPI;
use datadog_api_client::datadogV2::api_oci_integration::OCIIntegrationAPI;
use datadog_api_client::datadogV2::model::{
    AWSAccountCreateRequest, AWSAccountUpdateRequest, AWSEventBridgeCreateRequest,
    AWSEventBridgeDeleteRequest, CreateTenancyConfigRequest, UpdateTenancyConfigRequest,
};

use crate::config::Config;
use crate::formatter;

// ---------------------------------------------------------------------------
// AWS integration (v2: /api/v2/integration/aws/*)
// ---------------------------------------------------------------------------

fn make_aws_api(cfg: &Config) -> AWSIntegrationAPI {
    crate::make_api!(AWSIntegrationAPI, cfg)
}

pub async fn aws_list(cfg: &Config, aws_account_id: Option<String>) -> Result<()> {
    let api = make_aws_api(cfg);
    let mut params = ListAWSAccountsOptionalParams::default();
    if let Some(id) = aws_account_id {
        params = params.aws_account_id(id);
    }
    let resp = api
        .list_aws_accounts(params)
        .await
        .map_err(|e| anyhow::anyhow!("failed to list AWS accounts: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn aws_get(cfg: &Config, config_id: &str) -> Result<()> {
    let api = make_aws_api(cfg);
    let resp = api
        .get_aws_account(config_id.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to get AWS account: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn aws_create(cfg: &Config, file: &str) -> Result<()> {
    let api = make_aws_api(cfg);
    let body: AWSAccountCreateRequest = crate::util::read_json_file(file)?;
    let resp = api
        .create_aws_account(body)
        .await
        .map_err(|e| anyhow::anyhow!("failed to create AWS account: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn aws_update(cfg: &Config, config_id: &str, file: &str) -> Result<()> {
    let api = make_aws_api(cfg);
    let body: AWSAccountUpdateRequest = crate::util::read_json_file(file)?;
    let resp = api
        .update_aws_account(config_id.to_string(), body)
        .await
        .map_err(|e| anyhow::anyhow!("failed to update AWS account: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn aws_delete(cfg: &Config, config_id: &str) -> Result<()> {
    let api = make_aws_api(cfg);
    api.delete_aws_account(config_id.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to delete AWS account: {e:?}"))?;
    println!("AWS account config '{config_id}' deleted.");
    Ok(())
}

pub async fn aws_namespaces_list(cfg: &Config) -> Result<()> {
    let api = make_aws_api(cfg);
    let resp = api
        .list_aws_namespaces()
        .await
        .map_err(|e| anyhow::anyhow!("failed to list AWS namespaces: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn aws_external_id_create(cfg: &Config) -> Result<()> {
    let api = make_aws_api(cfg);
    let resp = api
        .create_new_aws_external_id()
        .await
        .map_err(|e| anyhow::anyhow!("failed to generate AWS external ID: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn aws_iam_permissions(cfg: &Config, scope: &str) -> Result<()> {
    let api = make_aws_api(cfg);
    let err = |e: &dyn std::fmt::Debug| anyhow::anyhow!("failed to get AWS IAM permissions: {e:?}");
    match scope {
        "all" => {
            let resp = api
                .get_aws_integration_iam_permissions()
                .await
                .map_err(|e| err(&e))?;
            formatter::output(cfg, &resp)
        }
        "standard" => {
            let resp = api
                .get_aws_integration_iam_permissions_standard()
                .await
                .map_err(|e| err(&e))?;
            formatter::output(cfg, &resp)
        }
        "resource-collection" => {
            let resp = api
                .get_aws_integration_iam_permissions_resource_collection()
                .await
                .map_err(|e| err(&e))?;
            formatter::output(cfg, &resp)
        }
        other => anyhow::bail!(
            "invalid --scope '{other}' (expected: all, standard, resource-collection)"
        ),
    }
}

pub async fn aws_event_bridge_list(cfg: &Config) -> Result<()> {
    let api = make_aws_api(cfg);
    let resp = api
        .list_aws_event_bridge_sources()
        .await
        .map_err(|e| anyhow::anyhow!("failed to list AWS EventBridge sources: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn aws_event_bridge_create(cfg: &Config, file: &str) -> Result<()> {
    let api = make_aws_api(cfg);
    let body: AWSEventBridgeCreateRequest = crate::util::read_json_file(file)?;
    let resp = api
        .create_aws_event_bridge_source(body)
        .await
        .map_err(|e| anyhow::anyhow!("failed to create AWS EventBridge source: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn aws_event_bridge_delete(cfg: &Config, file: &str) -> Result<()> {
    let api = make_aws_api(cfg);
    let body: AWSEventBridgeDeleteRequest = crate::util::read_json_file(file)?;
    let resp = api
        .delete_aws_event_bridge_source(body)
        .await
        .map_err(|e| anyhow::anyhow!("failed to delete AWS EventBridge source: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn aws_logs_services_list(cfg: &Config) -> Result<()> {
    let api = crate::make_api!(AWSLogsIntegrationAPI, cfg);
    let resp = api
        .list_aws_logs_services()
        .await
        .map_err(|e| anyhow::anyhow!("failed to list AWS logs services: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn gcp_list(cfg: &Config) -> Result<()> {
    let api = crate::make_api!(GCPIntegrationAPI, cfg);
    let resp = api
        .list_gcp_integration()
        .await
        .map_err(|e| anyhow::anyhow!("failed to list GCP integrations: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn azure_list(cfg: &Config) -> Result<()> {
    let api = crate::make_api!(AzureIntegrationAPI, cfg);
    let resp = api
        .list_azure_integration()
        .await
        .map_err(|e| anyhow::anyhow!("failed to list Azure integrations: {e:?}"))?;
    formatter::output(cfg, &resp)
}

// ---------------------------------------------------------------------------
// OCI tenancy management
// ---------------------------------------------------------------------------

fn make_oci_api(cfg: &Config) -> OCIIntegrationAPI {
    crate::make_api!(OCIIntegrationAPI, cfg)
}

pub async fn oci_tenancies_list(cfg: &Config) -> Result<()> {
    let api = make_oci_api(cfg);
    let resp = api
        .get_tenancy_configs()
        .await
        .map_err(|e| anyhow::anyhow!("failed to list OCI tenancies: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn oci_tenancies_get(cfg: &Config, tenancy_id: &str) -> Result<()> {
    let api = make_oci_api(cfg);
    let resp = api
        .get_tenancy_config(tenancy_id.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to get OCI tenancy: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn oci_tenancies_create(cfg: &Config, file: &str) -> Result<()> {
    let api = make_oci_api(cfg);
    let body: CreateTenancyConfigRequest = crate::util::read_json_file(file)?;
    let resp = api
        .create_tenancy_config(body)
        .await
        .map_err(|e| anyhow::anyhow!("failed to create OCI tenancy: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn oci_tenancies_update(cfg: &Config, tenancy_id: &str, file: &str) -> Result<()> {
    let api = make_oci_api(cfg);
    let body: UpdateTenancyConfigRequest = crate::util::read_json_file(file)?;
    let resp = api
        .update_tenancy_config(tenancy_id.to_string(), body)
        .await
        .map_err(|e| anyhow::anyhow!("failed to update OCI tenancy: {e:?}"))?;
    formatter::output(cfg, &resp)
}

pub async fn oci_tenancies_delete(cfg: &Config, tenancy_id: &str) -> Result<()> {
    let api = make_oci_api(cfg);
    api.delete_tenancy_config(tenancy_id.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to delete OCI tenancy: {e:?}"))?;
    println!("OCI tenancy '{tenancy_id}' deleted.");
    Ok(())
}

pub async fn oci_products_list(cfg: &Config, product_keys: &str) -> Result<()> {
    let api = make_oci_api(cfg);
    let resp = api
        .list_tenancy_products(product_keys.to_string())
        .await
        .map_err(|e| anyhow::anyhow!("failed to list OCI products: {e:?}"))?;
    formatter::output(cfg, &resp)
}

#[cfg(test)]
mod tests {

    use crate::test_support::*;

    #[tokio::test]
    async fn test_cloud_aws_list() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        let m = s
            .mock("GET", "/api/v2/integration/aws/accounts")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": []}"#)
            .create_async()
            .await;
        let r = super::aws_list(&cfg, None).await;
        assert!(r.is_ok(), "aws_list failed: {r:?}");
        m.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_cloud_aws_list_filters_by_account_id() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        let m = s
            .mock("GET", "/api/v2/integration/aws/accounts")
            .match_query(mockito::Matcher::UrlEncoded(
                "aws_account_id".into(),
                "123456789012".into(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": []}"#)
            .create_async()
            .await;
        let r = super::aws_list(&cfg, Some("123456789012".into())).await;
        assert!(r.is_ok(), "aws_list failed: {r:?}");
        m.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_cloud_aws_namespaces_list_uses_v2() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        let m = s
            .mock("GET", "/api/v2/integration/aws/available_namespaces")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"namespaces","type":"namespaces","attributes":{"namespaces":["AWS/EC2"]}}}"#,
            )
            .create_async()
            .await;
        let r = super::aws_namespaces_list(&cfg).await;
        assert!(r.is_ok(), "aws_namespaces_list failed: {r:?}");
        m.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_cloud_aws_logs_services_list_uses_v2() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        let m = s
            .mock("GET", "/api/v2/integration/aws/logs/services")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                r#"{"data":{"id":"logs_services","type":"logs_services","attributes":{"logs_services":["s3"]}}}"#,
            )
            .create_async()
            .await;
        let r = super::aws_logs_services_list(&cfg).await;
        assert!(r.is_ok(), "aws_logs_services_list failed: {r:?}");
        m.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_cloud_aws_get_and_delete() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        mock_all(&mut s, r#"{"data": {}}"#).await;
        let _ = super::aws_get(&cfg, "cfg-id").await;
        let _ = super::aws_delete(&cfg, "cfg-id").await;
        let _ = super::aws_external_id_create(&cfg).await;
        let _ = super::aws_event_bridge_list(&cfg).await;
        let _ = super::aws_iam_permissions(&cfg, "standard").await;
        assert!(super::aws_iam_permissions(&cfg, "bogus").await.is_err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_cloud_gcp_list() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        mock_all(&mut s, r#"{"data": []}"#).await;
        let _ = super::gcp_list(&cfg).await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_cloud_azure_list() {
        let _lock = lock_env().await;
        let mut s = mockito::Server::new_async().await;
        let cfg = test_config(&s.url());
        mock_all(&mut s, r#"{"data": []}"#).await;
        let _ = super::azure_list(&cfg).await;
        cleanup_env();
    }
}
