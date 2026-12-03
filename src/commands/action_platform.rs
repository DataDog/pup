use anyhow::{bail, Result};
use clap::{Args, Subcommand};

use crate::config::Config;
use crate::{formatter, raw_client, util, util_ext};

const CONNECTIONS: &str = "/api/v2/actions/connections";
const GROUPS: &str = "/api/v2/actions/connections/groups";
const POLICIES: &str = "/api/v2/actions/execution-policies";
#[cfg(not(all(
    generated_op = "action-platform.app-key-registrations.list",
    generated_op = "action-platform.app-key-registrations.get",
    generated_op = "action-platform.app-key-registrations.register",
    generated_op = "action-platform.app-key-registrations.unregister"
)))]
const APP_KEYS: &str = "/api/v2/actions/app_key_registrations";
const CATALOG: &str = "/api/v2/workflow_actions";
const SAVED_ACTIONS: &str = "/api/v2/saved_action";
const RUNNERS: &str = "/api/v2/on_prem_runners";

#[derive(Args, Default)]
pub(crate) struct Query {
    /// API query parameter, repeatable (for example --query 'filter[name]=production')
    #[arg(long = "query", value_name = "NAME=VALUE", value_parser = parse_query)]
    values: Vec<(String, String)>,
}

fn parse_query(value: &str) -> std::result::Result<(String, String), String> {
    let (key, value) = value.split_once('=').ok_or("expected NAME=VALUE")?;
    if key.is_empty() {
        return Err("query parameter name cannot be empty".into());
    }
    Ok((key.into(), value.into()))
}

#[derive(Args, Default)]
pub(crate) struct Page {
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..=i32::MAX as i64))]
    page_size: Option<i64>,
    #[arg(long, value_parser = clap::value_parser!(i64).range(0..=i32::MAX as i64))]
    page_number: Option<i64>,
    #[command(flatten)]
    query: Query,
}

impl Page {
    fn query(self) -> Vec<(String, String)> {
        let mut query = self.query.values;
        if let Some(size) = self.page_size {
            query.push(("page[size]".into(), size.to_string()));
        }
        if let Some(number) = self.page_number {
            query.push(("page[number]".into(), number.to_string()));
        }
        query
    }
}

#[derive(Subcommand)]
pub(crate) enum ConnectionGroups {
    /// List connection groups
    List(Page),
    /// Get a connection group
    Get {
        connection_group_id: String,
        #[command(flatten)]
        query: Query,
    },
    /// Create a connection group from a JSON request file
    Create {
        #[arg(long)]
        file: String,
    },
    /// Update a connection group from a JSON request file
    Update {
        connection_group_id: String,
        #[arg(long)]
        file: String,
    },
    /// Delete a connection group
    Delete { connection_group_id: String },
}

#[derive(Subcommand)]
pub(crate) enum ExecutionPolicies {
    /// List EP-first V2 execution policies (preview access required)
    List(Page),
    /// Get an EP-first V2 execution policy (preview access required)
    Get { policy_id: String },
}

#[derive(Subcommand)]
pub(crate) enum Catalog {
    /// List action bundles; supports client and filter parameters via --query
    List(Query),
    /// Get a bundle manifest
    Get {
        bundle_name: String,
        #[command(flatten)]
        query: Query,
    },
}

#[derive(Subcommand)]
pub(crate) enum SavedActions {
    /// List saved actions; supports client and search filters via --query
    List(Page),
    /// Create a saved action from a JSON request file
    Create {
        #[arg(long)]
        file: String,
    },
    /// Update a saved action from a JSON request file
    Update {
        saved_action_id: String,
        #[arg(long)]
        file: String,
    },
    /// Delete a saved action
    Delete { saved_action_id: String },
}

#[derive(Subcommand)]
pub(crate) enum Runners {
    /// List private action runners; supports pagination and filters via --query
    List(Page),
    /// Delete a private action runner
    Delete { runner_id: String },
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

fn member(base: &str, id: &str) -> Result<String> {
    if id.trim().is_empty() || matches!(id, "." | "..") {
        bail!("resource identifier must be nonempty and cannot be a dot segment");
    }
    Ok(format!("{base}/{}", util_ext::percent_encode(id)))
}

pub(crate) async fn connections_list(cfg: &Config, page: Page) -> Result<()> {
    Operation::new("GET", CONNECTIONS)
        .query(page.query())
        .run(cfg)
        .await
}

impl ConnectionGroups {
    fn operation(self) -> Result<Operation> {
        Ok(match self {
            Self::List(page) => Operation::new("GET", format!("{GROUPS}/")).query(page.query()),
            Self::Get {
                connection_group_id,
                query,
            } => Operation::new("GET", member(GROUPS, &connection_group_id)?).query(query.values),
            Self::Create { file } => Operation::new("POST", format!("{GROUPS}/")).file(file),
            Self::Update {
                connection_group_id,
                file,
            } => Operation::new("PATCH", member(GROUPS, &connection_group_id)?).file(file),
            Self::Delete {
                connection_group_id,
            } => Operation::new("DELETE", member(GROUPS, &connection_group_id)?),
        })
    }
}

impl ExecutionPolicies {
    fn operation(self) -> Result<Operation> {
        Ok(match self {
            Self::List(page) => Operation::new("GET", format!("{POLICIES}/")).query(page.query()),
            Self::Get { policy_id } => Operation::new("GET", member(POLICIES, &policy_id)?),
        })
    }
}

impl Catalog {
    fn operation(self) -> Result<Operation> {
        Ok(match self {
            Self::List(query) => Operation::new("GET", CATALOG).query(query.values),
            Self::Get { bundle_name, query } => {
                Operation::new("GET", member(CATALOG, &bundle_name)?).query(query.values)
            }
        })
    }
}

impl SavedActions {
    fn operation(self) -> Result<Operation> {
        Ok(match self {
            Self::List(page) => Operation::new("GET", SAVED_ACTIONS).query(page.query()),
            Self::Create { file } => Operation::new("POST", SAVED_ACTIONS).file(file),
            Self::Update {
                saved_action_id,
                file,
            } => Operation::new("PATCH", member(SAVED_ACTIONS, &saved_action_id)?).file(file),
            Self::Delete { saved_action_id } => {
                Operation::new("DELETE", member(SAVED_ACTIONS, &saved_action_id)?)
            }
        })
    }
}

impl Runners {
    fn operation(self) -> Result<Operation> {
        Ok(match self {
            Self::List(page) => Operation::new("GET", RUNNERS).query(page.query()),
            Self::Delete { runner_id } => Operation::new("DELETE", member(RUNNERS, &runner_id)?),
        })
    }
}

impl crate::ActionPlatformActions {
    pub(crate) async fn run(self, cfg: &Config) -> Result<()> {
        let operation = match self {
            Self::ConnectionGroups { action } => action.operation()?,
            Self::ExecutionPolicies { action } => action.operation()?,
            Self::Catalog { action } => {
                if !cfg.has_api_keys() {
                    bail!("The action catalog requires DD_API_KEY and DD_APP_KEY; its API does not accept a standard OAuth bearer token");
                }
                // The catalog route accepts API keys and browser/mobile sessions, not bearer OAuth.
                let mut api_cfg = cfg.clone();
                api_cfg.access_token = None;
                return action.operation()?.run(&api_cfg).await;
            }
            Self::SavedActions { action } => action.operation()?,
            Self::Runners { action } => action.operation()?,
            Self::AppKeyRegistrations { action } => return action.run(cfg).await,
            #[cfg(generated_tag = "action-platform")]
            Self::Generated(action) => {
                return crate::generated::action_platform::run(cfg, action).await
            }
        };
        operation.run(cfg).await
    }
}

impl crate::AppKeyRegistrationActions {
    async fn run(self, cfg: &Config) -> Result<()> {
        match self {
            #[cfg(not(generated_op = "action-platform.app-key-registrations.list"))]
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
                            query: Query::default(),
                        }
                        .query(),
                    )
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action-platform.app-key-registrations.get"))]
            Self::Get { app_key_id } => {
                Operation::new("GET", member(APP_KEYS, &app_key_id)?)
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action-platform.app-key-registrations.register"))]
            Self::Register { app_key_id } => {
                Operation::new("PUT", member(APP_KEYS, &app_key_id)?)
                    .run(cfg)
                    .await
            }
            #[cfg(not(generated_op = "action-platform.app-key-registrations.unregister"))]
            Self::Unregister { app_key_id } => {
                Operation::new("DELETE", member(APP_KEYS, &app_key_id)?)
                    .run(cfg)
                    .await
            }
            #[cfg(generated_subtag = "action-platform/app-key-registrations")]
            Self::Generated(action) => {
                crate::generated::action_platform::app_key_registrations::run(cfg, action).await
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

    struct Invocation(crate::Commands);

    impl Invocation {
        async fn run(self, cfg: &Config) -> Result<()> {
            match self.0 {
                crate::Commands::ActionPlatform { action } => action.run(cfg).await,
                crate::Commands::Workflows {
                    action:
                        crate::WorkflowActions::Connections {
                            action: crate::WorkflowConnectionActions::List(page),
                        },
                } => connections_list(cfg, page).await,
                _ => panic!("unexpected command"),
            }
        }
    }

    fn parse(args: &[&str]) -> Invocation {
        let prefix = if args[0] == "connections" {
            "workflows"
        } else {
            "action-platform"
        };
        let cli =
            crate::Cli::try_parse_from(["pup", prefix].into_iter().chain(args.iter().copied()))
                .unwrap();
        Invocation(cli.command)
    }

    fn cases() -> Vec<(Vec<&'static str>, &'static str, &'static str)> {
        vec![
            (
                vec!["connections", "list"],
                "GET",
                "/api/v2/actions/connections",
            ),
            (
                vec!["connection-groups", "list"],
                "GET",
                "/api/v2/actions/connections/groups/",
            ),
            (
                vec!["connection-groups", "get", "id"],
                "GET",
                "/api/v2/actions/connections/groups/id",
            ),
            (
                vec!["connection-groups", "create"],
                "POST",
                "/api/v2/actions/connections/groups/",
            ),
            (
                vec!["connection-groups", "update", "id"],
                "PATCH",
                "/api/v2/actions/connections/groups/id",
            ),
            (
                vec!["connection-groups", "delete", "id"],
                "DELETE",
                "/api/v2/actions/connections/groups/id",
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
            (vec!["runners", "list"], "GET", "/api/v2/on_prem_runners"),
            (
                vec!["runners", "delete", "id"],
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
            for (args, method, path) in cases() {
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
                    let mut mock = server.mock(method, path).match_query(Matcher::Missing);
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
            assert!(crate::Cli::try_parse_from([
                "pup",
                "action-platform",
                "execution-policies",
                verb
            ])
            .is_err());
        }
        for (group, verb) in [
            ("connection-groups", "resolve"),
            ("connections", "create"),
            ("connections", "update"),
            ("runners", "create"),
            ("runners", "update"),
            ("saved-actions", "get"),
        ] {
            assert!(crate::Cli::try_parse_from(["pup", "action-platform", group, verb]).is_err());
        }
        for (args, method, path) in cases() {
            assert!(path.starts_with("/api/v2/"));
            let full_path = format!("action-platform {} {}", args[0], args[1]);
            assert_eq!(
                crate::is_write_command(&full_path, args[1]),
                method != "GET",
                "{args:?}"
            );
        }
        for args in [
            vec![
                "pup",
                "action-platform",
                "connections",
                "list",
                "--page-size",
                "0",
            ],
            vec![
                "pup",
                "action-platform",
                "runners",
                "list",
                "--query",
                "missing-equals",
            ],
            vec![
                "pup",
                "action-platform",
                "catalog",
                "list",
                "--query",
                "=value",
            ],
            vec!["pup", "action-platform", "saved-actions", "create"],
        ] {
            assert!(crate::Cli::try_parse_from(args).is_err());
        }
    }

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
            "--query",
            "filter[search]=production & staging",
            "--query",
            "include=creator",
        ])
        .run(&cfg)
        .await
        .unwrap();
        mock.assert_async().await;
        assert_eq!(
            member(CONNECTIONS, "a/b?c#d").unwrap(),
            "/api/v2/actions/connections/a%2Fb%3Fc%23d"
        );
        for id in ["", " ", ".", ".."] {
            assert!(member(CONNECTIONS, id).is_err());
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
            if method == "GET" {
                continue;
            }
            // Generated handlers rely on CLI dispatch's write guard; this test calls fallbacks directly.
            if cfg!(generated_subtag = "action-platform/app-key-registrations")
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
        assert!(parse(&["runners", "delete", "id"]).run(&cfg).await.is_err());
        mock.assert_async().await;
        redirected.assert_async().await;
        cleanup_env();
    }
}
