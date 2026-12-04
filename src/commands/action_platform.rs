use anyhow::{bail, Result};
use clap::Args;

use crate::config::Config;
#[cfg(not(all(
    generated_op = "action.app-key-registrations.get",
    generated_op = "action.app-key-registrations.register",
    generated_op = "action.app-key-registrations.unregister",
    generated_op = "action.execution-policies.get",
    generated_op = "action.catalog.get",
    generated_op = "action.saved-actions.update",
    generated_op = "action.saved-actions.delete",
    generated_op = "action.private-action-runners.delete"
)))]
use crate::util_ext;
use crate::{formatter, raw_client, util};

#[cfg(not(generated_op = "action.connections.list"))]
const CONNECTIONS: &str = "/api/v2/actions/connections";
#[cfg(not(all(
    generated_op = "action.execution-policies.list",
    generated_op = "action.execution-policies.get"
)))]
const POLICIES: &str = "/api/v2/actions/execution-policies";
#[cfg(not(all(
    generated_op = "action.app-key-registrations.list",
    generated_op = "action.app-key-registrations.get",
    generated_op = "action.app-key-registrations.register",
    generated_op = "action.app-key-registrations.unregister"
)))]
const APP_KEYS: &str = "/api/v2/actions/app_key_registrations";
#[cfg(not(all(
    generated_op = "action.catalog.list",
    generated_op = "action.catalog.get"
)))]
const CATALOG: &str = "/api/v2/workflow_actions";
#[cfg(not(all(
    generated_op = "action.saved-actions.list",
    generated_op = "action.saved-actions.create",
    generated_op = "action.saved-actions.update",
    generated_op = "action.saved-actions.delete"
)))]
const SAVED_ACTIONS: &str = "/api/v2/saved_action";
const RUNNERS: &str = "/api/v2/on_prem_runners";

#[derive(Args, Default)]
pub(crate) struct Page {
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..=i32::MAX as i64))]
    page_size: Option<i64>,
    #[arg(long, value_parser = clap::value_parser!(i64).range(0..=i32::MAX as i64))]
    page_number: Option<i64>,
}

impl Page {
    fn query(self) -> Vec<(String, String)> {
        let mut query = Vec::new();
        if let Some(size) = self.page_size {
            query.push(("page[size]".into(), size.to_string()));
        }
        if let Some(number) = self.page_number {
            query.push(("page[number]".into(), number.to_string()));
        }
        query
    }
}

fn parameter(query: &mut Vec<(String, String)>, name: &str, value: Option<String>) {
    if let Some(value) = value {
        query.push((name.into(), value));
    }
}

#[cfg(not(all(
    generated_op = "action.connections.list",
    generated_op = "action.execution-policies.list"
)))]
fn array_parameter(query: &mut Vec<(String, String)>, name: &str, value: Option<String>) {
    if let Some(value) = value {
        query.extend(value.split(',').map(|value| (name.into(), value.into())));
    }
}

#[cfg(not(generated_op = "action.connections.list"))]
#[derive(Args, Default)]
pub(crate) struct ConnectionList {
    #[command(flatten)]
    page: Page,
    #[arg(long)]
    filter_integration: Option<String>,
    #[arg(long)]
    filter_search: Option<String>,
    #[arg(long)]
    filter_tags: Option<String>,
    #[arg(long)]
    filter_environment: Option<String>,
    #[arg(long)]
    filter_connection_ids: Option<String>,
    #[arg(long)]
    filter_creator_ids: Option<String>,
    #[arg(long)]
    sort: Option<String>,
    #[arg(long)]
    include: Option<String>,
}

#[cfg(not(generated_op = "action.connections.list"))]
impl ConnectionList {
    fn query(self) -> Vec<(String, String)> {
        let mut query = self.page.query();
        array_parameter(&mut query, "filter[integration]", self.filter_integration);
        parameter(&mut query, "filter[search]", self.filter_search);
        array_parameter(&mut query, "filter[tags]", self.filter_tags);
        parameter(&mut query, "filter[environment]", self.filter_environment);
        array_parameter(
            &mut query,
            "filter[connection_ids]",
            self.filter_connection_ids,
        );
        array_parameter(&mut query, "filter[creator_ids]", self.filter_creator_ids);
        array_parameter(&mut query, "sort", self.sort);
        parameter(&mut query, "include", self.include);
        query
    }
}

#[cfg(not(generated_op = "action.saved-actions.list"))]
#[derive(Args, Default)]
pub(crate) struct SavedActionList {
    #[command(flatten)]
    page: Page,
    #[arg(long)]
    filter_search_text_like: Option<String>,
    #[arg(long)]
    client: Option<String>,
}

#[cfg(not(generated_op = "action.saved-actions.list"))]
impl SavedActionList {
    fn query(self) -> Vec<(String, String)> {
        let mut query = self.page.query();
        parameter(
            &mut query,
            "filter[search_text_like]",
            self.filter_search_text_like,
        );
        parameter(&mut query, "client", self.client);
        query
    }
}

#[cfg(not(generated_op = "action.catalog.list"))]
#[derive(Args, Default)]
pub(crate) struct CatalogList {
    #[arg(long)]
    client: Option<String>,
    #[arg(long)]
    filter_integrations: Option<String>,
    #[arg(long)]
    filter_environments: Option<String>,
}

#[cfg(not(generated_op = "action.catalog.list"))]
impl CatalogList {
    fn query(self) -> Vec<(String, String)> {
        let mut query = Vec::new();
        parameter(&mut query, "client", self.client);
        parameter(&mut query, "filter[integrations]", self.filter_integrations);
        parameter(&mut query, "filter[environments]", self.filter_environments);
        query
    }
}

#[derive(Args, Default)]
pub(crate) struct RunnerList {
    #[command(flatten)]
    page: Page,
    #[arg(long)]
    filter_search_text_like: Option<String>,
    #[arg(long)]
    filter_runner_id: Option<String>,
    #[arg(long)]
    filter_creator_id: Option<String>,
    #[arg(long)]
    filter_agent_hostname: Option<String>,
    #[arg(long)]
    filter_orch_cluster_id: Option<String>,
    #[arg(long)]
    filter_agent_flavor: Option<String>,
    #[arg(long)]
    filter_api_key_id: Option<String>,
    #[arg(long)]
    sort: Option<String>,
    #[arg(long)]
    filter_owner_only: Option<bool>,
}

impl RunnerList {
    fn query(self) -> Vec<(String, String)> {
        let mut query = self.page.query();
        parameter(
            &mut query,
            "filter[search_text_like]",
            self.filter_search_text_like,
        );
        parameter(&mut query, "filter[runnerId]", self.filter_runner_id);
        parameter(&mut query, "filter[creatorId]", self.filter_creator_id);
        parameter(
            &mut query,
            "filter[agent_hostname]",
            self.filter_agent_hostname,
        );
        parameter(
            &mut query,
            "filter[orch_cluster_id]",
            self.filter_orch_cluster_id,
        );
        parameter(&mut query, "filter[agent_flavor]", self.filter_agent_flavor);
        parameter(&mut query, "filter[api_key_id]", self.filter_api_key_id);
        parameter(&mut query, "sort", self.sort);
        parameter(
            &mut query,
            "filter[owner_only]",
            self.filter_owner_only.map(|v| v.to_string()),
        );
        query
    }
}

#[cfg(not(generated_op = "action.execution-policies.list"))]
#[derive(Args)]
pub(crate) struct PolicyList {
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(i64).range(1..=100))]
    page_size: i64,
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(i64).range(0..=1000))]
    page_number: i64,
    #[arg(long)]
    filter_name: Option<String>,
    #[arg(long)]
    filter_ids: Option<String>,
    #[arg(long)]
    filter_integration: Option<String>,
    #[arg(long)]
    filter_effects: Option<String>,
    #[arg(long)]
    filter_creator_ids: Option<String>,
    #[arg(long)]
    sort: Option<String>,
}

#[cfg(not(generated_op = "action.execution-policies.list"))]
impl PolicyList {
    fn query(self) -> Vec<(String, String)> {
        let mut query = vec![
            ("page[size]".into(), self.page_size.to_string()),
            ("page[number]".into(), self.page_number.to_string()),
        ];
        parameter(&mut query, "filter[name]", self.filter_name);
        for (name, value) in [
            ("filter[ids]", self.filter_ids),
            ("filter[integration]", self.filter_integration),
            ("filter[effects]", self.filter_effects),
            ("filter[creator_ids]", self.filter_creator_ids),
            ("sort", self.sort),
        ] {
            array_parameter(&mut query, name, value);
        }
        query
    }
}

struct Operation {
    method: &'static str,
    path: String,
    query: Vec<(String, String)>,
    file: Option<String>,
}

impl Operation {
    fn new(method: &'static str, path: impl Into<String>) -> Self {
        Self {
            method,
            path: path.into(),
            query: Vec::new(),
            file: None,
        }
    }

    fn query(mut self, query: Vec<(String, String)>) -> Self {
        self.query = query;
        self
    }

    #[cfg(not(all(
        generated_op = "action.saved-actions.create",
        generated_op = "action.saved-actions.update"
    )))]
    fn file(mut self, file: String) -> Self {
        self.file = Some(file);
        self
    }

    async fn run(self, cfg: &Config) -> Result<()> {
        let read_only = self.method == "GET";
        if cfg.read_only && !read_only {
            bail!("write operations are blocked by --read-only");
        }
        let body = self.file.as_deref().map(read_body).transpose()?;
        let query: Vec<_> = self
            .query
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let response = if read_only {
            raw_client::raw_request(
                cfg,
                self.method,
                &self.path,
                &query,
                body,
                Some("application/json"),
                "application/json",
                &[],
            )
            .await?
        } else {
            raw_client::raw_request_no_redirect(
                cfg,
                self.method,
                &self.path,
                &query,
                body,
                Some("application/json"),
                "application/json",
                &[],
            )
            .await?
        };
        let value = raw_client::parse_response_bytes(&response.bytes)?;
        formatter::output(cfg, &value)
    }
}

fn read_body(file: &str) -> Result<Vec<u8>> {
    let value: serde_json::Value = util::read_json_file(file)?;
    if !value.is_object() {
        bail!("request file must contain a JSON object");
    }
    Ok(serde_json::to_vec(&value)?)
}

#[cfg(not(all(
    generated_op = "action.app-key-registrations.get",
    generated_op = "action.app-key-registrations.register",
    generated_op = "action.app-key-registrations.unregister",
    generated_op = "action.execution-policies.get",
    generated_op = "action.catalog.get",
    generated_op = "action.saved-actions.update",
    generated_op = "action.saved-actions.delete",
    generated_op = "action.private-action-runners.delete"
)))]
fn member(base: &str, id: &str) -> Result<String> {
    if id.trim().is_empty() || matches!(id, "." | "..") {
        bail!("resource identifier must be nonempty and cannot be a dot segment");
    }
    Ok(format!("{base}/{}", util_ext::percent_encode(id)))
}

#[cfg(not(generated_op = "action.connections.list"))]
pub(crate) async fn connections_list(cfg: &Config, args: ConnectionList) -> Result<()> {
    Operation::new("GET", CONNECTIONS)
        .query(args.query())
        .run(cfg)
        .await
}

impl crate::ExecutionPolicyActions {
    async fn run(self, cfg: &Config) -> Result<()> {
        match self {
            #[cfg(not(generated_op = "action.execution-policies.list"))]
            Self::List(args) => {
                Operation::new("GET", format!("{POLICIES}/"))
                    .query(args.query())
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action.execution-policies.get"))]
            Self::Get { policy_id } => {
                Operation::new("GET", member(POLICIES, &policy_id)?)
                    .run(cfg)
                    .await
            }
            #[cfg(generated_subtag = "action/execution-policies")]
            Self::Generated(action) => {
                crate::generated::action::execution_policies::run(cfg, action).await
            }
        }
    }
}

impl crate::ActionCatalogActions {
    async fn run(self, cfg: &Config) -> Result<()> {
        if !cfg.has_api_keys() {
            bail!("The action catalog requires DD_API_KEY and DD_APP_KEY; its API does not accept a standard OAuth bearer token");
        }
        // Both fallback and generated catalog handlers must use the supported key authentication.
        let mut api_cfg = cfg.clone();
        api_cfg.access_token = None;
        let cfg = &api_cfg;
        match self {
            #[cfg(not(generated_op = "action.catalog.list"))]
            Self::List(args) => {
                Operation::new("GET", CATALOG)
                    .query(args.query())
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action.catalog.get"))]
            Self::Get {
                bundle_name,
                client,
            } => {
                Operation::new("GET", member(CATALOG, &bundle_name)?)
                    .query(client.into_iter().map(|v| ("client".into(), v)).collect())
                    .run(cfg)
                    .await
            }
            #[cfg(generated_subtag = "action/catalog")]
            Self::Generated(action) => crate::generated::action::catalog::run(cfg, action).await,
        }
    }
}

impl crate::SavedActionActions {
    async fn run(self, cfg: &Config) -> Result<()> {
        match self {
            #[cfg(not(generated_op = "action.saved-actions.list"))]
            Self::List(args) => {
                Operation::new("GET", SAVED_ACTIONS)
                    .query(args.query())
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action.saved-actions.create"))]
            Self::Create { file } => {
                Operation::new("POST", SAVED_ACTIONS)
                    .file(file)
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action.saved-actions.update"))]
            Self::Update {
                saved_action_id,
                file,
            } => {
                Operation::new("PATCH", member(SAVED_ACTIONS, &saved_action_id)?)
                    .file(file)
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action.saved-actions.delete"))]
            Self::Delete { saved_action_id } => {
                Operation::new("DELETE", member(SAVED_ACTIONS, &saved_action_id)?)
                    .run(cfg)
                    .await
            }
            #[cfg(generated_subtag = "action/saved-actions")]
            Self::Generated(action) => {
                crate::generated::action::saved_actions::run(cfg, action).await
            }
        }
    }
}

impl crate::PrivateActionRunnerActions {
    async fn run(self, cfg: &Config) -> Result<()> {
        match self {
            Self::List(args) => {
                Operation::new("GET", RUNNERS)
                    .query(args.query())
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action.private-action-runners.delete"))]
            Self::Delete { runner_id } => {
                Operation::new("DELETE", member(RUNNERS, &runner_id)?)
                    .run(cfg)
                    .await
            }
            #[cfg(generated_subtag = "action/private-action-runners")]
            Self::Generated(action) => {
                crate::generated::action::private_action_runners::run(cfg, action).await
            }
        }
    }
}

impl crate::ActionPlatformActions {
    pub(crate) async fn run(self, cfg: &Config) -> Result<()> {
        match self {
            Self::Connections { action } => {
                crate::run_action_platform_connections(cfg, action).await
            }
            Self::ExecutionPolicies { action } => action.run(cfg).await,
            Self::Catalog { action } => action.run(cfg).await,
            Self::SavedActions { action } => action.run(cfg).await,
            Self::PrivateActionRunners { action } => action.run(cfg).await,
            Self::AppKeyRegistrations { action } => action.run(cfg).await,
            #[cfg(generated_tag = "action")]
            Self::Generated(action) => crate::generated::action::run(cfg, action).await,
        }
    }
}

impl crate::AppKeyRegistrationActions {
    async fn run(self, cfg: &Config) -> Result<()> {
        match self {
            #[cfg(not(generated_op = "action.app-key-registrations.list"))]
            Self::List {
                page_size,
                page_number,
            } => {
                if page_size.is_some_and(|s| s <= 0) || page_number.is_some_and(|n| n < 0) {
                    bail!("page-size must be positive and page-number must be nonnegative");
                }
                Operation::new("GET", APP_KEYS)
                    .query(
                        Page {
                            page_size,
                            page_number,
                        }
                        .query(),
                    )
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action.app-key-registrations.get"))]
            Self::Get { app_key_id } => {
                Operation::new("GET", member(APP_KEYS, &app_key_id)?)
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action.app-key-registrations.register"))]
            Self::Register { app_key_id } => {
                Operation::new("PUT", member(APP_KEYS, &app_key_id)?)
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action.app-key-registrations.unregister"))]
            Self::Unregister { app_key_id } => {
                Operation::new("DELETE", member(APP_KEYS, &app_key_id)?)
                    .run(cfg)
                    .await
            }
            #[cfg(generated_subtag = "action/app-key-registrations")]
            Self::Generated(action) => {
                crate::generated::action::app_key_registrations::run(cfg, action).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    use clap::Parser;
    use mockito::Matcher;

    fn parse(args: &[&str]) -> crate::ActionPlatformActions {
        let cli =
            crate::Cli::try_parse_from(["pup", "action"].into_iter().chain(args.iter().copied()))
                .unwrap();
        match cli.command {
            crate::Commands::ActionPlatform { action } => action,
            _ => panic!("expected action"),
        }
    }

    fn cases() -> Vec<(Vec<&'static str>, &'static str, &'static str)> {
        vec![
            (
                vec!["connections", "list"],
                "GET",
                "/api/v2/actions/connections",
            ),
            (
                vec!["execution-policies", "list"],
                "GET",
                "/api/v2/actions/execution-policies/",
            ),
            (
                vec!["execution-policies", "get", "id"],
                "GET",
                "/api/v2/actions/execution-policies/id",
            ),
            (vec!["catalog", "list"], "GET", "/api/v2/workflow_actions"),
            (
                vec!["catalog", "get", "com.datadoghq.http"],
                "GET",
                "/api/v2/workflow_actions/com.datadoghq.http",
            ),
            (vec!["saved-actions", "list"], "GET", "/api/v2/saved_action"),
            (
                vec!["saved-actions", "create"],
                "POST",
                "/api/v2/saved_action",
            ),
            (
                vec!["saved-actions", "update", "id"],
                "PATCH",
                "/api/v2/saved_action/id",
            ),
            (
                vec!["saved-actions", "delete", "id"],
                "DELETE",
                "/api/v2/saved_action/id",
            ),
            (
                vec!["private-action-runners", "list"],
                "GET",
                "/api/v2/on_prem_runners",
            ),
            (
                vec!["private-action-runners", "delete", "id"],
                "DELETE",
                "/api/v2/on_prem_runners/id",
            ),
            (
                vec!["app-key-registrations", "list"],
                "GET",
                "/api/v2/actions/app_key_registrations",
            ),
            (
                vec!["app-key-registrations", "get", "id"],
                "GET",
                "/api/v2/actions/app_key_registrations/id",
            ),
            (
                vec!["app-key-registrations", "register", "id"],
                "PUT",
                "/api/v2/actions/app_key_registrations/id",
            ),
            (
                vec!["app-key-registrations", "unregister", "id"],
                "DELETE",
                "/api/v2/actions/app_key_registrations/id",
            ),
        ]
    }

    fn generated(args: &[&str]) -> bool {
        match (args[0], args[1]) {
            ("connections", "list") => cfg!(generated_op = "action.connections.list"),
            ("execution-policies", "list") => cfg!(generated_op = "action.execution-policies.list"),
            ("execution-policies", "get") => cfg!(generated_op = "action.execution-policies.get"),
            ("catalog", "list") => cfg!(generated_op = "action.catalog.list"),
            ("catalog", "get") => cfg!(generated_op = "action.catalog.get"),
            ("saved-actions", "list") => cfg!(generated_op = "action.saved-actions.list"),
            ("saved-actions", "create") => cfg!(generated_op = "action.saved-actions.create"),
            ("saved-actions", "update") => cfg!(generated_op = "action.saved-actions.update"),
            ("saved-actions", "delete") => cfg!(generated_op = "action.saved-actions.delete"),
            ("private-action-runners", "delete") => {
                cfg!(generated_op = "action.private-action-runners.delete")
            }
            ("app-key-registrations", "list") => {
                cfg!(generated_op = "action.app-key-registrations.list")
            }
            ("app-key-registrations", "get") => {
                cfg!(generated_op = "action.app-key-registrations.get")
            }
            ("app-key-registrations", "register") => {
                cfg!(generated_op = "action.app-key-registrations.register")
            }
            ("app-key-registrations", "unregister") => {
                cfg!(generated_op = "action.app-key-registrations.unregister")
            }
            _ => false,
        }
    }

    fn takes_body(args: &[&str]) -> bool {
        matches!(args[1], "create" | "update")
    }

    #[tokio::test]
    async fn action_platform_routes_auth_bodies_and_errors() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let file = write_temp_json(
            "pup_action_platform_request.json",
            r#"{"tags":["env:prod"]}"#,
        );
        for oauth in [false, true] {
            for prefix in ["action", "workflows"] {
                for tail in [
                    vec!["list"],
                    vec!["get", "id"],
                    vec!["delete", "id"],
                    vec!["create", "--file", "connection.json"],
                    vec!["update", "id", "--file", "connection.json"],
                ] {
                    let mut args = vec!["pup", prefix, "connections"];
                    args.extend(tail);
                    assert!(crate::Cli::try_parse_from(args).is_ok());
                }
            }
            for (args, method, path) in cases() {
                if generated(&args) {
                    continue;
                }
                let success = match method {
                    "DELETE" => 204,
                    "PUT" => 201,
                    _ => 200,
                };
                for status in [success, 403] {
                    let mut cfg = test_config(&server.url());
                    cfg.read_only = method == "GET";
                    if oauth {
                        if args[0] != "catalog" {
                            cfg.api_key = None;
                            cfg.app_key = None;
                        }
                        cfg.access_token = Some("test-oauth".into());
                    }
                    let mut mock = server.mock(method, path).match_query(
                        if args[..2] == ["execution-policies", "list"] {
                            Matcher::AllOf(vec![
                                Matcher::UrlEncoded("page[size]".into(), "100".into()),
                                Matcher::UrlEncoded("page[number]".into(), "0".into()),
                            ])
                        } else {
                            Matcher::Missing
                        },
                    );
                    mock = if oauth && args[0] != "catalog" {
                        mock.match_header("authorization", "Bearer test-oauth")
                    } else {
                        mock.match_header("DD-API-KEY", "test-api-key")
                            .match_header("DD-APPLICATION-KEY", "test-app-key")
                    };
                    if takes_body(&args) {
                        mock = mock
                            .match_header("content-type", "application/json")
                            .match_body(Matcher::Json(serde_json::json!({"tags":["env:prod"]})));
                    } else {
                        mock = mock.match_body("");
                    }
                    let body = if status == 403 {
                        r#"{"errors":["forbidden"]}"#
                    } else if args[1] == "list" {
                        r#"{"data":[]}"#
                    } else {
                        r#"{"data":{"type":"app_key_registration","id":"id"}}"#
                    };
                    let mock = mock
                        .with_status(status)
                        .with_body(body)
                        .create_async()
                        .await;
                    let mut invocation = args.clone();
                    if takes_body(&args) {
                        invocation.extend(["--file", file.to_str().unwrap()]);
                    }
                    let result = parse(&invocation).run(&cfg).await;
                    assert_eq!(
                        result.is_ok(),
                        status < 400,
                        "{args:?} {oauth} {status}: {result:?}"
                    );
                    if let Err(error) = result {
                        assert!(error.to_string().contains("403"));
                    }
                    mock.assert_async().await;
                }
            }
        }
        std::fs::remove_file(file).unwrap();
        cleanup_env();
    }

    #[test]
    fn action_platform_exposes_only_requested_commands() {
        crate::cli_command().debug_assert();
        for verb in ["create", "post", "update", "put", "patch", "delete"] {
            assert!(
                crate::Cli::try_parse_from(["pup", "action", "execution-policies", verb]).is_err()
            );
        }
        for (group, verb) in [
            ("connection-groups", "list"),
            ("connection-groups", "get"),
            ("connection-groups", "create"),
            ("connection-groups", "update"),
            ("connection-groups", "delete"),
            ("connection-groups", "resolve"),
            ("private-action-runners", "create"),
            ("private-action-runners", "update"),
            ("saved-actions", "get"),
        ] {
            assert!(crate::Cli::try_parse_from(["pup", "action", group, verb]).is_err());
        }
        for (args, method, path) in cases() {
            assert!(path.starts_with("/api/v2/"));
            let full_path = format!("action {} {}", args[0], args[1]);
            assert_eq!(
                crate::is_write_command(&full_path, args[1]),
                method != "GET",
                "{args:?}"
            );
        }
        for args in [
            vec!["pup", "action", "connections", "list", "--page-size", "0"],
            vec![
                "pup",
                "action",
                "private-action-runners",
                "list",
                "--query",
                "missing-equals",
            ],
            vec!["pup", "action", "catalog", "list", "--query", "=value"],
            vec!["pup", "action", "saved-actions", "create"],
        ] {
            assert!(crate::Cli::try_parse_from(args).is_err());
        }
    }

    #[cfg(not(generated_op = "action.connections.list"))]
    #[tokio::test]
    async fn action_platform_pagination_and_encoded_filters() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock("GET", "/api/v2/actions/connections")
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded("page[size]".into(), "10".into()),
                Matcher::UrlEncoded("page[number]".into(), "2".into()),
                Matcher::UrlEncoded("filter[search]".into(), "production & staging".into()),
                Matcher::UrlEncoded("include".into(), "creator".into()),
            ]))
            .with_body(r#"{"data":[],"meta":{"page":{"total_filtered_count":0}}}"#)
            .create_async()
            .await;
        parse(&[
            "connections",
            "list",
            "--page-size",
            "10",
            "--page-number",
            "2",
            "--filter-search",
            "production & staging",
            "--include",
            "creator",
        ])
        .run(&cfg)
        .await
        .unwrap();
        mock.assert_async().await;
        assert_eq!(
            member("/api/v2/actions/connections", "a/b?c#d").unwrap(),
            "/api/v2/actions/connections/a%2Fb%3Fc%23d"
        );
        for id in ["", " ", ".", ".."] {
            assert!(member("/api/v2/actions/connections", id).is_err());
        }
        cleanup_env();
    }

    #[tokio::test]
    async fn explicit_filters_map_to_api_parameters() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let cases = [
            (
                vec![
                    "catalog",
                    "list",
                    "--client",
                    "WORKFLOWS",
                    "--filter-environments",
                    "aws,azure",
                    "--filter-integrations",
                    "INTEGRATION_AWS",
                ],
                "/api/v2/workflow_actions",
                vec![
                    ("client", "WORKFLOWS"),
                    ("filter[environments]", "aws,azure"),
                    ("filter[integrations]", "INTEGRATION_AWS"),
                ],
            ),
            (
                vec![
                    "catalog",
                    "get",
                    "com.datadoghq.http",
                    "--client",
                    "WORKFLOWS",
                ],
                "/api/v2/workflow_actions/com.datadoghq.http",
                vec![("client", "WORKFLOWS")],
            ),
            (
                vec![
                    "saved-actions",
                    "list",
                    "--page-size",
                    "5",
                    "--page-number",
                    "1",
                    "--filter-search-text-like",
                    "a & b",
                    "--client",
                    "APP_BUILDER",
                ],
                "/api/v2/saved_action",
                vec![
                    ("page[size]", "5"),
                    ("page[number]", "1"),
                    ("filter[search_text_like]", "a & b"),
                    ("client", "APP_BUILDER"),
                ],
            ),
            (
                vec![
                    "execution-policies",
                    "list",
                    "--filter-name",
                    "a & b",
                    "--filter-ids",
                    "first,second",
                    "--filter-integration",
                    "INTEGRATION_SCRIPT",
                    "--filter-effects",
                    "allow",
                    "--filter-creator-ids",
                    "creator",
                    "--sort=-created_at",
                ],
                "/api/v2/actions/execution-policies/",
                vec![
                    ("page[size]", "100"),
                    ("page[number]", "0"),
                    ("filter[name]", "a & b"),
                    ("filter[ids]", "first"),
                    ("filter[ids]", "second"),
                    ("filter[integration]", "INTEGRATION_SCRIPT"),
                    ("filter[effects]", "allow"),
                    ("filter[creator_ids]", "creator"),
                    ("sort", "-created_at"),
                ],
            ),
            (
                vec![
                    "private-action-runners",
                    "list",
                    "--filter-owner-only",
                    "true",
                    "--filter-agent-hostname",
                    "test-host",
                    "--sort=-created_at",
                ],
                "/api/v2/on_prem_runners",
                vec![
                    ("filter[owner_only]", "true"),
                    ("filter[agent_hostname]", "test-host"),
                    ("sort", "-created_at"),
                ],
            ),
        ];
        for (args, path, pairs) in cases {
            if generated(&args) {
                continue;
            }
            let mock = server
                .mock("GET", path)
                .match_query(Matcher::AllOf(
                    pairs
                        .into_iter()
                        .map(|(k, v)| {
                            let encoded = url::form_urlencoded::Serializer::new(String::new())
                                .append_pair(k, v)
                                .finish();
                            Matcher::Regex(format!("(^|&){}(&|$)", regex::escape(&encoded)))
                        })
                        .collect(),
                ))
                .with_body(r#"{"data":[]}"#)
                .create_async()
                .await;
            parse(&args).run(&cfg).await.unwrap();
            mock.assert_async().await;
        }
        for group in [
            "connections",
            "execution-policies",
            "saved-actions",
            "private-action-runners",
            "catalog",
        ] {
            assert!(crate::Cli::try_parse_from([
                "pup",
                "action",
                group,
                "list",
                "--query",
                "client=WORKFLOWS"
            ])
            .is_err());
        }
        cleanup_env();
    }

    #[tokio::test]
    async fn action_platform_rejects_writes_bad_files_and_redirects() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.read_only = true;
        for (args, method, _) in cases() {
            if generated(&args) {
                continue;
            }
            if method == "GET" {
                continue;
            }
            // Generated handlers rely on CLI dispatch's write guard; this test calls fallbacks directly.
            if cfg!(generated_subtag = "action/app-key-registrations")
                && args[0] == "app-key-registrations"
            {
                continue;
            }
            let mut invocation = args.clone();
            if takes_body(&args) {
                invocation.extend(["--file", "/missing/file.json"]);
            }
            assert!(parse(&invocation)
                .run(&cfg)
                .await
                .unwrap_err()
                .to_string()
                .contains("read-only"));
        }
        cfg.read_only = false;
        let mut oauth_only = cfg.clone();
        oauth_only.api_key = None;
        oauth_only.app_key = None;
        oauth_only.access_token = Some("test-oauth".into());
        for args in [
            vec!["catalog", "list"],
            vec!["catalog", "get", "com.datadoghq.http"],
        ] {
            assert!(parse(&args)
                .run(&oauth_only)
                .await
                .unwrap_err()
                .to_string()
                .contains("requires DD_API_KEY and DD_APP_KEY"));
        }
        #[cfg(not(generated_op = "action.saved-actions.create"))]
        for content in ["invalid json", "[]", "null"] {
            let file = write_temp_json("pup_action_platform_invalid.json", content);
            let error = parse(&["saved-actions", "create", "--file", file.to_str().unwrap()])
                .run(&cfg)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("parse JSON") || error.contains("JSON object"),
                "{error}"
            );
            std::fs::remove_file(file).unwrap();
        }
        assert!(
            parse(&["saved-actions", "create", "--file", "/missing/file.json"])
                .run(&cfg)
                .await
                .is_err()
        );
        #[cfg(not(generated_op = "action.private-action-runners.delete"))]
        {
            let redirected = server
                .mock("DELETE", "/api/v2/on_prem_runners/other")
                .expect(0)
                .create_async()
                .await;
            let mock = server
                .mock("DELETE", "/api/v2/on_prem_runners/id")
                .with_status(307)
                .with_header(
                    "location",
                    &format!("{}/api/v2/on_prem_runners/other", server.url()),
                )
                .create_async()
                .await;
            assert!(parse(&["private-action-runners", "delete", "id"])
                .run(&cfg)
                .await
                .is_err());
            mock.assert_async().await;
            redirected.assert_async().await;
        }
        cleanup_env();
    }
}
