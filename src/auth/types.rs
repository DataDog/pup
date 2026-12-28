use chrono::Utc;
use serde::{Deserialize, Serialize};

/// OAuth2 token set (JSON cross-compatible with Go/TypeScript versions).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: String,
    #[serde(default = "default_token_type")]
    pub token_type: String,
    pub expires_in: i64,
    pub issued_at: i64,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub client_id: String,
}

fn default_token_type() -> String {
    "Bearer".to_string()
}

impl TokenSet {
    /// Returns true if the token is expired or will expire within 5 minutes.
    pub fn is_expired(&self) -> bool {
        let now = Utc::now().timestamp();
        let expires_at = self.issued_at + self.expires_in;
        now >= (expires_at - 300) // 5-minute safety buffer
    }

    /// Client credentials to refresh this token with. A refresh token only works
    /// with the client that issued it, which may no longer be the site's client
    /// (ex: `pup auth login` for another org re-registered it).
    pub fn refresh_credentials(&self, site_creds: &ClientCredentials) -> ClientCredentials {
        let mut creds = site_creds.clone();
        if !self.client_id.is_empty() {
            creds.client_id = self.client_id.clone();
        }
        creds
    }

    /// Returns a hint to log in again when this token was issued by a legacy
    /// OAuth client rather than the site's current `DCR_CLIENT_NAME` client.
    pub fn legacy_client_warning(
        &self,
        site_creds: &ClientCredentials,
        org: Option<&str>,
    ) -> Option<String> {
        let label = if !self.client_id.is_empty() && self.client_id != site_creds.client_id {
            &self.client_id
        } else if site_creds.client_name != super::dcr::DCR_CLIENT_NAME {
            &site_creds.client_name
        } else {
            return None;
        };
        let org_flag = org.map(|o| format!(" --org {o}")).unwrap_or_default();
        Some(format!(
            "⚠️  This session uses a legacy OAuth client ('{label}') with fewer permissions. \
             Run 'pup auth login{org_flag}' to switch."
        ))
    }
}

/// DCR client credentials (cross-compatible with Go/TypeScript versions).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientCredentials {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub registered_at: i64,
    pub site: String,
}

/// Read-only OAuth scopes for use with --read-only flag.
/// Excludes write, manage, and org-level administrative scopes.
/// apps_run and data_scanner_read are opt-in via --extra-scopes in this profile.
pub fn read_only_scopes() -> Vec<&'static str> {
    vec![
        "apm_read",
        "continuous_profiler_read",
        "apm_remote_configuration_read",
        "apm_retention_filter_read",
        "apm_service_catalog_read",
        "apm_service_ingest_read",
        "appsec_protect_read",
        "appsec_vm_read",
        "apps_datastore_read",
        "audit_logs_read",
        "aws_configuration_read",
        "azure_configuration_read",
        "bits_investigations_read",
        "cases_read",
        "ci_visibility_read",
        "cloud_cost_management_read",
        "code_analysis_read",
        "code_coverage_read",
        "connections_read",
        "dora_metrics_read",
        "test_optimization_read",
        "dashboards_read",
        "built_in_features",
        "dbm_read",
        "ddsql_editor_read",
        "error_tracking_read",
        "events_read",
        "execution_groups_read",
        "feature_flag_config_read",
        "feature_flag_environment_config_read",
        "gcp_configuration_read",
        "disaster_recovery_status_read",
        "hosts_read",
        "incident_read",
        "incident_notification_settings_read",
        "incident_settings_read",
        "integrations_read",
        "llm_observability_read",
        "logs_read_archives",
        "logs_read_config",
        "logs_read_data",
        "logs_read_index_data",
        "metrics_read",
        "monitors_read",
        "notebooks_read",
        "observability_pipelines_read",
        "oci_configuration_read",
        "on_call_read",
        "product_analytics_experiments_read",
        "product_analytics_metrics_read",
        "product_analytics_settings_read",
        "reference_tables_read",
        "repo_info_read",
        "rum_apps_read",
        "rum_rehydration_filter_read",
        "rum_retention_filters_read",
        "rum_session_replay_read",
        "security_monitoring_cws_agent_rules_read",
        "security_monitoring_filters_read",
        "security_monitoring_findings_read",
        "security_monitoring_rules_read",
        "security_monitoring_signals_read",
        "security_pipelines_read",
        "slos_read",
        "status_pages_settings_read",
        "synthetics_read",
        "synthetics_private_location_read",
        "teams_read",
        "telemetry_rules_read",
        "timeseries_query",
        "usage_read",
        "user_access_read",
        "workflows_read",
    ]
}

/// Default OAuth scopes requested during login.
pub fn default_scopes() -> Vec<&'static str> {
    vec![
        "execution_groups_read",
        "execution_groups_write",
        // AI Guard
        "ai_guard_evaluate",
        // APM
        "apm_generate_metrics",
        "apm_read",
        "apm_remote_configuration_read",
        "apm_remote_configuration_write",
        "apm_retention_filter_read",
        "apm_retention_filter_write",
        "apm_service_catalog_read",
        "apm_service_catalog_write",
        "apm_service_ingest_read",
        "apm_service_ingest_write",
        "apm_service_renaming_write",
        // Continuous Profiler
        "continuous_profiler_read",
        // AppSec
        "appsec_protect_read",
        "appsec_protect_write",
        // Entity graph security context
        "appsec_vm_read",
        // App Builder
        "apps_datastore_manage",
        "apps_datastore_read",
        "apps_datastore_write",
        "apps_run",
        "apps_write",
        // Connections (required by App Builder GetApp)
        "connections_read",
        // Audit
        "audit_logs_read",
        // AWS
        "aws_configuration_read",
        // Azure
        "azure_configuration_read",
        // BITS
        "bits_investigations_read",
        "bits_investigations_write",
        "bits_security_analyst_config_write",
        // Bits CLI
        "assistant_access",
        // Cases
        "cases_read",
        "cases_write",
        // CI Visibility
        "ci_visibility_read",
        "code_analysis_read",
        "code_coverage_read",
        // Cloud Cost Management
        "ccm_budget_write",
        "ccm_forecast_write",
        "cloud_cost_management_read",
        "cloud_cost_management_write",
        "dora_metrics_read",
        "dora_metrics_write",
        "test_optimization_read",
        "test_optimization_write",
        // Live Debugger
        "debugger_read",
        "debugger_write",
        // Dashboards
        "dashboards_read",
        "dashboards_write",
        // Data Scanner
        "data_scanner_read",
        // Data Streams
        "data_streams_monitoring_capture_messages",
        // DDSQL Editor
        "ddsql_editor_read",
        // Database Monitoring
        // built_in_features is required on US1/EU1 while the DBM team migrates to dbm_read.
        // Both are requested so the command works on all sites during the transition.
        // Once the migration is complete, built_in_features can be removed from both scope lists.
        "built_in_features",
        "dbm_read",
        // Error Tracking
        "error_tracking_read",
        "error_tracking_write",
        // Events
        "events_read",
        "events_write_pipelines",
        // Feature Flags
        "feature_flag_config_read",
        "feature_flag_config_write",
        "feature_flag_environment_config_read",
        "feature_flag_environment_config_write",
        // GCP
        "gcp_configuration_read",
        // HAMR (disaster recovery)
        "disaster_recovery_status_read",
        "disaster_recovery_status_write",
        // Hosts
        "hosts_read",
        "host_tags_write",
        // Incidents
        "incident_read",
        "incident_write",
        "incident_notification_settings_read",
        "incident_settings_read",
        "incident_settings_write",
        // Integrations (Jira, ServiceNow, Slack, Webhooks)
        "integrations_read",
        "manage_integrations",
        // LLM Observability
        "llm_observability_read",
        "llm_observability_write",
        // Logs
        "logs_generate_metrics",
        "logs_modify_indexes",
        "logs_read_archives",
        "logs_read_config",
        "logs_read_data",
        "logs_read_index_data",
        "logs_write_archives",
        "logs_write_pipelines",
        "saved_views_write",
        // MCP Gateway
        "mcp_gateway_usage",
        // Metrics
        "metrics_metadata_write",
        "metrics_read",
        // Monitors
        "monitors_read",
        "monitors_write",
        "monitors_draft_write",
        "monitors_downtime",
        // Notebooks
        "notebooks_read",
        "notebooks_write",
        // Observability Pipelines
        "observability_pipelines_read",
        "observability_pipelines_deploy",
        "observability_pipelines_delete",
        // OCI
        "oci_configuration_edit",
        "oci_configuration_read",
        "oci_configurations_manage",
        // On-Call
        "on_call_read",
        "on_call_write",
        // Organizations
        "org_management",
        // Product Analytics Experiments
        "product_analytics_experiments_read",
        "product_analytics_experiments_write",
        "product_analytics_metrics_read",
        "product_analytics_metrics_write",
        "product_analytics_settings_read",
        "product_analytics_settings_write",
        // Reference Tables
        "reference_tables_read",
        "reference_tables_write",
        // Entity graph repository context
        "repo_info_read",
        // RUM
        // RUM
        "rum_apps_read",
        "rum_apps_write",
        "rum_delete_data",
        "rum_generate_metrics",
        "rum_playlist_write",
        "rum_rehydration_filter_read",
        "rum_rehydration_filter_write",
        "rum_rehydration_index",
        "rum_retention_filters_read",
        "rum_retention_filters_write",
        "rum_session_replay_read",
        // Security
        "security_monitoring_cws_agent_rules_read",
        "security_monitoring_cws_agent_rules_write",
        "security_monitoring_filters_read",
        "security_monitoring_filters_write",
        "security_monitoring_findings_read",
        "security_monitoring_findings_write",
        "security_monitoring_rules_read",
        "security_monitoring_rules_write",
        "security_monitoring_signals_read",
        "security_pipelines_read",
        "security_pipelines_write",
        // SLOs
        "slos_read",
        "slos_write",
        // Status Pages
        "status_pages_incident_write",
        "status_pages_settings_read",
        "status_pages_settings_write",
        // Synthetics
        "synthetics_default_settings_write",
        "synthetics_read",
        "synthetics_write",
        "synthetics_private_location_read",
        // Tag Rules
        "telemetry_rules_create",
        "telemetry_rules_read",
        // Teams
        "teams_manage",
        "teams_read",
        // Timeseries
        "timeseries_query",
        // Usage
        "usage_read",
        // Users
        "user_access_read",
        // Workflows
        "workflows_read",
        "workflows_run",
        "workflows_write",
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_token(issued_ago_secs: i64, expires_in: i64) -> TokenSet {
        TokenSet {
            access_token: "test".into(),
            refresh_token: "refresh".into(),
            token_type: "Bearer".into(),
            expires_in,
            issued_at: chrono::Utc::now().timestamp() - issued_ago_secs,
            scope: String::new(),
            client_id: String::new(),
        }
    }

    fn site_creds(client_name: &str) -> ClientCredentials {
        ClientCredentials {
            client_id: "site-client".into(),
            client_name: client_name.into(),
            redirect_uris: vec![],
            registered_at: 0,
            site: "datadoghq.com".into(),
        }
    }

    fn token_from(client_id: &str) -> TokenSet {
        TokenSet {
            client_id: client_id.into(),
            ..make_token(0, 3600)
        }
    }

    const CURRENT: &str = crate::auth::dcr::DCR_CLIENT_NAME;
    const LEGACY: &str = "datadog-api-claude-plugin";

    #[test]
    fn test_refresh_credentials_uses_token_client_id() {
        let creds = token_from("issuing-client").refresh_credentials(&site_creds(CURRENT));
        assert_eq!(creds.client_id, "issuing-client");
        assert_eq!(creds.site, "datadoghq.com");
    }

    #[test]
    fn test_refresh_credentials_falls_back_to_site_client_when_token_has_none() {
        let creds = token_from("").refresh_credentials(&site_creds(CURRENT));
        assert_eq!(creds.client_id, "site-client");
    }

    #[test]
    fn test_legacy_client_warning_none_for_current_client() {
        let creds = site_creds(CURRENT);
        assert_eq!(
            token_from("site-client").legacy_client_warning(&creds, None),
            None
        );
        assert_eq!(token_from("").legacy_client_warning(&creds, None), None);
    }

    #[test]
    fn test_legacy_client_warning_token_from_other_client_shows_its_id() {
        let msg = token_from("old-client")
            .legacy_client_warning(&site_creds(CURRENT), Some("prod-child"))
            .unwrap();
        assert_eq!(
            msg,
            "⚠️  This session uses a legacy OAuth client ('old-client') with fewer permissions. \
             Run 'pup auth login --org prod-child' to switch."
        );
    }

    #[test]
    fn test_legacy_client_warning_site_client_with_legacy_name() {
        let creds = site_creds(LEGACY);
        for token in [token_from(""), token_from("site-client")] {
            let msg = token.legacy_client_warning(&creds, None).unwrap();
            assert!(msg.contains("('datadog-api-claude-plugin')"), "{msg}");
            assert!(msg.ends_with("Run 'pup auth login' to switch."), "{msg}");
        }
    }

    #[test]
    fn test_token_not_expired() {
        let token = make_token(0, 3600); // issued now, expires in 1h
        assert!(!token.is_expired());
    }

    #[test]
    fn test_token_expired() {
        let token = make_token(7200, 3600); // issued 2h ago, expires in 1h = expired 1h ago
        assert!(token.is_expired());
    }

    #[test]
    fn test_token_expires_within_buffer() {
        let token = make_token(3400, 3600); // issued 3400s ago, expires at 3600s = 200s left < 300s buffer
        assert!(token.is_expired());
    }

    #[test]
    fn test_token_just_outside_buffer() {
        let token = make_token(3000, 3600); // issued 3000s ago, expires at 3600s = 600s left > 300s buffer
        assert!(!token.is_expired());
    }

    #[test]
    fn test_default_scopes() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"dashboards_read"));
        assert!(scopes.contains(&"monitors_read"));
        assert!(scopes.contains(&"logs_read_data"));
        // Batch 2 additions
        assert!(scopes.contains(&"integrations_read"));
        assert!(scopes.contains(&"org_management"));
        assert!(scopes.contains(&"disaster_recovery_status_read"));
        assert!(scopes.contains(&"notebooks_read"));
        assert!(scopes.contains(&"rum_generate_metrics"));
        assert!(scopes.contains(&"ci_visibility_read"));
        assert!(scopes.contains(&"teams_read"));
        assert!(scopes.contains(&"apm_service_catalog_read"));
        assert!(scopes.contains(&"apm_service_catalog_write"));
        assert!(scopes.contains(&"apm_service_renaming_write"));
        assert!(scopes.contains(&"status_pages_settings_read"));
        assert!(scopes.contains(&"on_call_read"));
        assert!(scopes.contains(&"on_call_write"));
        assert!(scopes.contains(&"aws_configuration_read"));
        assert!(scopes.contains(&"gcp_configuration_read"));
        // Entity graph
        assert!(scopes.contains(&"repo_info_read"));
        assert!(scopes.contains(&"code_analysis_read"));
        assert!(scopes.contains(&"appsec_vm_read"));
        // Workflows
        assert!(scopes.contains(&"workflows_read"));
        assert!(scopes.contains(&"workflows_run"));
        assert!(scopes.contains(&"workflows_write"));
        // Observability Pipelines
        assert!(scopes.contains(&"observability_pipelines_read"));
        assert!(scopes.contains(&"observability_pipelines_deploy"));
        assert!(scopes.contains(&"observability_pipelines_delete"));
        // App Builder
        assert!(scopes.contains(&"apps_run"));
        assert!(scopes.contains(&"apps_write"));
        assert!(scopes.contains(&"connections_read"));
        assert!(!scopes.contains(&"connections_write"));
        // Data Scanner
        assert!(scopes.contains(&"data_scanner_read"));
        // Database Monitoring
        assert!(scopes.contains(&"dbm_read"));
        assert!(scopes.contains(&"built_in_features"));
        // Logs
        assert!(scopes.contains(&"logs_write_pipelines"));
        assert!(scopes.contains(&"saved_views_write"));
        // APM trace metrics
        assert!(scopes.contains(&"apm_generate_metrics"));
        // Batch 3 additions
        assert!(scopes.contains(&"synthetics_default_settings_write"));
        assert!(scopes.contains(&"ccm_budget_write"));
        assert!(scopes.contains(&"ccm_forecast_write"));
        assert!(scopes.contains(&"metrics_metadata_write"));
        assert!(scopes.contains(&"security_monitoring_cws_agent_rules_read"));
        assert!(scopes.contains(&"security_monitoring_cws_agent_rules_write"));
        assert!(scopes.contains(&"telemetry_rules_read"));
        assert!(scopes.contains(&"telemetry_rules_create"));
    }

    #[test]
    fn test_datastore_scopes() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"apps_datastore_manage"));
        assert!(scopes.contains(&"apps_datastore_read"));
        assert!(scopes.contains(&"apps_datastore_write"));

        let read_only = read_only_scopes();
        assert!(read_only.contains(&"apps_datastore_read"));
        assert!(!read_only.contains(&"apps_datastore_manage"));
        assert!(!read_only.contains(&"apps_datastore_write"));
    }

    #[test]
    fn test_event_pipeline_scopes() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"events_read"));
        assert!(scopes.contains(&"events_write_pipelines"));

        let read_only = read_only_scopes();
        assert!(read_only.contains(&"events_read"));
        assert!(!read_only.contains(&"events_write_pipelines"));
    }

    #[test]
    fn test_execution_policy_scopes() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"execution_groups_read"));
        assert!(scopes.contains(&"execution_groups_write"));

        let read_only = read_only_scopes();
        assert!(read_only.contains(&"execution_groups_read"));
        assert!(!read_only.contains(&"execution_groups_write"));
    }

    #[test]
    fn test_read_only_scopes_excludes_apm_generate_metrics() {
        let ro = read_only_scopes();
        assert!(!ro.contains(&"apm_generate_metrics"));
    }

    #[test]
    fn test_default_scopes_apm_retention_filters() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"apm_retention_filter_read"));
        assert!(scopes.contains(&"apm_retention_filter_write"));
    }

    #[test]
    fn test_read_only_scopes_apm_retention_filters() {
        let ro = read_only_scopes();
        assert!(ro.contains(&"apm_retention_filter_read"));
        assert!(!ro.contains(&"apm_retention_filter_write"));
    }

    #[test]
    fn test_default_scopes_feature_flags() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"feature_flag_config_read"));
        assert!(scopes.contains(&"feature_flag_config_write"));
        assert!(scopes.contains(&"feature_flag_environment_config_read"));
        assert!(scopes.contains(&"feature_flag_environment_config_write"));
        // No pup command exposes require-approval, so this scope shouldn't
        // be requested by default.
        assert!(!scopes.contains(&"feature_flag_approvals_override"));
    }

    #[test]
    fn test_read_only_scopes_feature_flags() {
        let ro = read_only_scopes();
        assert!(ro.contains(&"feature_flag_config_read"));
        assert!(ro.contains(&"feature_flag_environment_config_read"));
        assert!(!ro.contains(&"feature_flag_config_write"));
        assert!(!ro.contains(&"feature_flag_environment_config_write"));
        assert!(!ro.contains(&"feature_flag_approvals_override"));
    }

    #[test]
    fn test_default_scopes_experiments() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"product_analytics_experiments_read"));
        assert!(scopes.contains(&"product_analytics_experiments_write"));
        assert!(scopes.contains(&"product_analytics_metrics_read"));
        assert!(scopes.contains(&"product_analytics_metrics_write"));
        assert!(scopes.contains(&"product_analytics_settings_read"));
        assert!(scopes.contains(&"product_analytics_settings_write"));
        // No pup command manages warehouse SQL models.
        assert!(!scopes.contains(&"product_analytics_warehouse_model_write"));
    }

    #[test]
    fn test_read_only_scopes_experiments() {
        let ro = read_only_scopes();
        assert!(ro.contains(&"product_analytics_experiments_read"));
        assert!(ro.contains(&"product_analytics_metrics_read"));
        assert!(ro.contains(&"product_analytics_settings_read"));
        assert!(!ro.contains(&"product_analytics_experiments_write"));
        assert!(!ro.contains(&"product_analytics_metrics_write"));
        assert!(!ro.contains(&"product_analytics_settings_write"));
    }

    #[test]
    fn test_read_only_scopes_no_write_or_manage() {
        let ro = read_only_scopes();
        for scope in &ro {
            assert!(
                !scope.ends_with("_write")
                    && !scope.ends_with("_manage")
                    && *scope != "org_management",
                "read_only_scopes should not contain write/manage scope: {scope}"
            );
        }
        assert!(ro.contains(&"dashboards_read"));
        assert!(ro.contains(&"monitors_read"));
        assert!(!ro.contains(&"apps_run"));
        assert!(!ro.contains(&"data_scanner_read"));
        assert!(ro.contains(&"dbm_read"));
        assert!(ro.contains(&"built_in_features"));
        assert!(!ro.contains(&"org_management"));
        assert!(!ro.contains(&"teams_manage"));
        assert!(!ro.contains(&"monitors_write"));
        assert!(!ro.contains(&"logs_write_pipelines"));
        assert!(!ro.contains(&"ccm_budget_write"));
        assert!(!ro.contains(&"ccm_forecast_write"));
        assert!(!ro.contains(&"synthetics_default_settings_write"));
        assert!(!ro.contains(&"security_monitoring_cws_agent_rules_write"));
        assert!(!ro.contains(&"telemetry_rules_create"));
        assert!(ro.contains(&"security_monitoring_cws_agent_rules_read"));
        assert!(ro.contains(&"telemetry_rules_read"));
        assert!(ro.contains(&"repo_info_read"));
        assert!(ro.contains(&"code_analysis_read"));
        assert!(ro.contains(&"appsec_vm_read"));
        // connections_read is a ReadOnly-tier permission; connections_write
        // is intentionally opt-in (see --extra-scopes) and must not appear.
        assert!(ro.contains(&"connections_read"));
        assert!(!ro.contains(&"connections_write"));
    }

    #[test]
    fn test_default_scopes_excludes_workload_identity_federation() {
        let scopes = default_scopes();
        // workload_identity_federation_read/write are only ever granted to
        // admins, so they're opt-in only (see 'pup cloud-auth' AUTHENTICATION
        // doc) rather than requested by default.
        assert!(!scopes.contains(&"workload_identity_federation_read"));
        assert!(!scopes.contains(&"workload_identity_federation_write"));
    }

    #[test]
    fn test_read_only_scopes_excludes_workload_identity_federation() {
        let ro = read_only_scopes();
        assert!(!ro.contains(&"workload_identity_federation_read"));
        assert!(!ro.contains(&"workload_identity_federation_write"));
    }

    #[test]
    fn test_appsec_protect_scopes_requested_at_login() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"appsec_protect_read"));
        assert!(scopes.contains(&"appsec_protect_write"));
    }

    #[test]
    fn test_appsec_protect_read_in_read_only_scopes() {
        let ro = read_only_scopes();
        assert!(ro.contains(&"appsec_protect_read"));
        assert!(!ro.contains(&"appsec_protect_write"));
    }

    #[test]
    fn test_default_scopes_rum_archives_and_playlists() {
        let defaults = default_scopes();
        let ro = read_only_scopes();
        for scope in [
            "rum_rehydration_filter_read",
            "rum_rehydration_filter_write",
            "rum_rehydration_index",
            "rum_playlist_write",
        ] {
            assert!(defaults.contains(&scope), "{scope} missing from defaults");
        }
        assert!(ro.contains(&"rum_rehydration_filter_read"));
        assert!(!ro.contains(&"rum_rehydration_filter_write"));
        // rum_rehydration_index starts recovery jobs.
        assert!(!ro.contains(&"rum_rehydration_index"));
        assert!(!ro.contains(&"rum_playlist_write"));
    }

    #[test]
    fn test_ai_guard_evaluate_scope() {
        // AI Guard evaluate (POST /api/v2/ai-guard/evaluate) requires ai_guard_evaluate.
        assert!(default_scopes().contains(&"ai_guard_evaluate"));
        // Not a *_read scope: it stays out of the read-only profile (opt in with --extra-scopes).
        assert!(!read_only_scopes().contains(&"ai_guard_evaluate"));
    }

    #[test]
    fn test_security_pipelines_scopes() {
        let defaults = default_scopes();
        assert!(defaults.contains(&"security_pipelines_read"));
        assert!(defaults.contains(&"security_pipelines_write"));
        let ro = read_only_scopes();
        assert!(ro.contains(&"security_pipelines_read"));
        assert!(!ro.contains(&"security_pipelines_write"));
    }

    #[test]
    fn test_error_tracking_write_scope() {
        // Error Tracking issue writes (update state, assign, unassign) require error_tracking_write.
        assert!(default_scopes().contains(&"error_tracking_write"));
        assert!(!read_only_scopes().contains(&"error_tracking_write"));
    }

    #[test]
    fn test_default_scopes_rum_sourcemaps() {
        // rum sourcemaps delete/restore require rum_delete_data.
        assert!(default_scopes().contains(&"rum_delete_data"));
        // Deletes data, so it must stay out of the read-only profile.
        assert!(!read_only_scopes().contains(&"rum_delete_data"));
    }

    #[test]
    fn test_default_scopes_cover_generated_commands() {
        use crate::generated::permissions::{Operator, REQUIRED_PERMISSIONS};
        // Scopes intentionally excluded from default_scopes(); users opt in with
        // `pup auth login --extra-scopes <scope>`.
        const OPT_IN_SCOPES: &[&str] = &["connections_write", "user_access_manage"];
        // Pre-existing gaps owned by other teams.
        const KNOWN_GAPS: &[&str] = &[
            // Pre-existing commands (#1201); requesting org_app_keys_read is left to the
            // owning team.
            #[cfg(not(generated_op = "actions.app-key-registrations.get"))]
            "action app-key-registrations get",
            #[cfg(generated_op = "actions.app-key-registrations.get")]
            "actions app-key-registrations get",
            #[cfg(not(generated_op = "actions.app-key-registrations.list"))]
            "action app-key-registrations list",
            #[cfg(generated_op = "actions.app-key-registrations.list")]
            "actions app-key-registrations list",
        ];
        let scopes = default_scopes();
        let promoted: Vec<&&str> = OPT_IN_SCOPES
            .iter()
            .filter(|scope| scopes.contains(scope))
            .collect();
        assert!(
            promoted.is_empty(),
            "remove scopes now in default_scopes() from OPT_IN_SCOPES: {promoted:?}"
        );
        let granted =
            |permission: &&str| scopes.contains(permission) || OPT_IN_SCOPES.contains(permission);
        let unsatisfied: Vec<&str> = REQUIRED_PERMISSIONS
            .iter()
            .filter(|required| match required.operator {
                Some(Operator::Open) => false,
                Some(Operator::And) => !required.permissions.iter().all(granted),
                Some(Operator::Or) | None => !required.permissions.iter().any(granted),
            })
            .map(|required| required.command)
            .collect();
        let new_gaps: Vec<String> = REQUIRED_PERMISSIONS
            .iter()
            .filter(|r| unsatisfied.contains(&r.command) && !KNOWN_GAPS.contains(&r.command))
            .map(|r| match r.operator {
                None => format!("pup {} declares no x-permission in the API spec", r.command),
                Some(_) => format!("pup {} needs {:?}", r.command, r.permissions),
            })
            .collect();
        assert!(
            new_gaps.is_empty(),
            "OAuth logins would get 403 on these generated commands; add the scopes to \
             default_scopes() (or OPT_IN_SCOPES if intentionally opt-in via --extra-scopes) \
             and enable them on the datadog-pup-cli OAuth client:\n{}",
            new_gaps.join("\n")
        );
        let stale: Vec<&&str> = KNOWN_GAPS
            .iter()
            .filter(|command| !unsatisfied.contains(command))
            .collect();
        assert!(
            stale.is_empty(),
            "remove fixed entries from KNOWN_GAPS: {stale:?}"
        );
    }

    #[test]
    fn test_default_scopes_monitors_draft_write() {
        // Users who may only create draft monitors lack monitors_write.
        assert!(default_scopes().contains(&"monitors_draft_write"));
        assert!(!read_only_scopes().contains(&"monitors_draft_write"));
    }

    #[test]
    fn test_default_scopes_mcp_gateway() {
        assert!(default_scopes().contains(&"mcp_gateway_usage"));
        assert!(!read_only_scopes().contains(&"mcp_gateway_usage"));
    }

    #[test]
    fn test_default_scopes_live_debugger() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"debugger_read"));
        assert!(scopes.contains(&"debugger_write"));
        // Deprecated, so Datadog no longer offers it as an OAuth scope.
        assert!(!scopes.contains(&"debugger_capture_variables"));
    }

    #[test]
    fn test_read_only_scopes_subset_of_default() {
        let default: std::collections::HashSet<&str> = default_scopes().into_iter().collect();
        for scope in read_only_scopes() {
            assert!(
                default.contains(scope),
                "read_only scope not in default_scopes: {scope}"
            );
        }
    }

    #[test]
    fn test_token_serialization_roundtrip() {
        let token = make_token(0, 3600);
        let json = serde_json::to_string(&token).unwrap();
        let parsed: TokenSet = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.access_token, "test");
        assert_eq!(parsed.token_type, "Bearer");
    }
}
