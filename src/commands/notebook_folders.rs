//! Notebook folders are backed by the collections API.

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::config::Config;
use crate::{formatter, raw_client, util_ext};

const BASE_PATH: &str = "/api/unstable/collections";

#[derive(Debug, Subcommand)]
pub(crate) enum FolderActions {
    /// List folders, optionally filtered to those containing a notebook
    List {
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        page: u32,
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..=100))]
        page_size: u32,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        root_only: bool,
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        notebook_id: Option<i64>,
    },
    /// Get a folder and its nested contents
    Get {
        folder_id: Uuid,
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=10))]
        depth: u32,
    },
    /// Create a folder
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        description: Option<String>,
    },
    /// Move a notebook to a folder, adding it if it is unfiled
    Move {
        #[arg(value_parser = clap::value_parser!(i64).range(1..))]
        notebook_id: i64,
        destination_folder_id: Uuid,
    },
}

pub(crate) async fn run(cfg: &Config, action: FolderActions) -> Result<()> {
    match action {
        FolderActions::List {
            page,
            page_size,
            query,
            root_only,
            notebook_id,
        } => {
            list(
                cfg,
                page,
                page_size,
                query.as_deref(),
                root_only,
                notebook_id,
            )
            .await
        }
        FolderActions::Get { folder_id, depth } => get(cfg, folder_id, depth).await,
        FolderActions::Create { name, description } => {
            create(cfg, &name, description.as_deref()).await
        }
        FolderActions::Move {
            destination_folder_id,
            notebook_id,
        } => move_notebook(cfg, notebook_id, destination_folder_id).await,
    }
}

fn validate_text(value: &str, field: &str, max_length: usize) -> Result<()> {
    if value.chars().count() > max_length {
        bail!("{field} must contain at most {max_length} characters");
    }
    if field == "name" && value.trim().is_empty() {
        bail!("name cannot be blank");
    }
    Ok(())
}

fn validate_notebook_id(notebook_id: i64) -> Result<()> {
    if notebook_id <= 0 {
        bail!("notebook ID must be positive");
    }
    Ok(())
}

async fn list(
    cfg: &Config,
    page: u32,
    page_size: u32,
    query: Option<&str>,
    root_only: bool,
    notebook_id: Option<i64>,
) -> Result<()> {
    if let Some(query) = query {
        validate_text(query, "query", 255)?;
    }
    if let Some(notebook_id) = notebook_id {
        validate_notebook_id(notebook_id)?;
    }
    let page_param = page.to_string();
    let page_size_param = page_size.to_string();
    let notebook_id = notebook_id.map(|id| id.to_string());
    let mut params = vec![
        ("page[number]", page_param.as_str()),
        ("page[size]", page_size_param.as_str()),
    ];
    if let Some(query) = query {
        params.push(("filter[q]", query));
    }
    if root_only {
        params.push(("filter[root_only]", "true"));
    }
    if let Some(notebook_id) = notebook_id.as_deref() {
        params.push(("resource_id", notebook_id));
    }
    let response = raw_client::raw_get(cfg, BASE_PATH, &params)
        .await
        .context("failed to list notebook folders")?;
    let page_end = u64::from(page) * u64::from(page_size);
    let truncated = response
        .pointer("/meta/page/total_count")
        .and_then(Value::as_u64)
        .is_some_and(|total| total > page_end);
    let next_page = page.checked_add(1).filter(|_| truncated).map(u64::from);
    formatter::output_with_meta(
        cfg,
        &response,
        &formatter::Metadata {
            truncated,
            next_page,
            ..Default::default()
        },
    )
}

async fn get(cfg: &Config, folder_id: Uuid, depth: u32) -> Result<()> {
    let path = format!("{BASE_PATH}/{folder_id}");
    let depth = depth.to_string();
    let response = raw_client::raw_get(cfg, &path, &[("depth", depth.as_str())])
        .await
        .context("failed to get notebook folder")?;
    formatter::output(cfg, &response)
}

async fn create(cfg: &Config, name: &str, description: Option<&str>) -> Result<()> {
    validate_text(name, "name", 255)?;
    if let Some(description) = description {
        validate_text(description, "description", 1000)?;
    }
    if !util_ext::confirm_mutation(cfg, &format!("Create notebook folder {name:?}"), false)? {
        return Ok(());
    }
    let mut body = Map::new();
    body.insert("name".into(), Value::String(name.into()));
    if let Some(description) = description {
        body.insert("description".into(), Value::String(description.into()));
    }
    let response = raw_client::raw_post(cfg, BASE_PATH, Value::Object(body))
        .await
        .context("failed to create notebook folder")?;
    formatter::output(cfg, &response)
}

async fn notebook_folder(cfg: &Config, notebook_id: i64) -> Result<Option<Uuid>> {
    validate_notebook_id(notebook_id)?;
    let notebook_id = notebook_id.to_string();
    let response = raw_client::raw_get(
        cfg,
        BASE_PATH,
        &[("resource_id", notebook_id.as_str()), ("page[size]", "2")],
    )
    .await
    .context("failed to check notebook folder membership")?;
    let count = response
        .pointer("/meta/page/total_count")
        .and_then(Value::as_u64)
        .context("folder lookup response has no total count")?;
    if count > 1 {
        bail!("notebook {notebook_id} is in multiple folders; resolve its memberships before continuing");
    }
    let folders = response
        .get("data")
        .and_then(Value::as_array)
        .context("folder lookup response has no data array")?;
    if folders.len() as u64 != count {
        bail!("folder lookup response has inconsistent pagination");
    }
    if count == 0 {
        return Ok(None);
    }
    let id = folders[0]
        .get("id")
        .and_then(Value::as_str)
        .context("folder lookup response has no folder ID")?;
    Ok(Some(
        Uuid::parse_str(id).context("folder lookup response has invalid folder ID")?,
    ))
}

async fn move_notebook(cfg: &Config, notebook_id: i64, destination_folder_id: Uuid) -> Result<()> {
    match notebook_folder(cfg, notebook_id).await? {
        Some(source_folder_id) if source_folder_id == destination_folder_id => formatter::output(
            cfg,
            &json!({"notebook_id": notebook_id, "folder_id": destination_folder_id.to_string(), "already_in_folder": true}),
        ),
        Some(source_folder_id) => {
            if !util_ext::confirm_mutation(
                cfg,
                &format!("Move notebook {notebook_id} from folder {source_folder_id} to {destination_folder_id}"),
                false,
            )? {
                return Ok(());
            }
            let path = format!("{BASE_PATH}/{source_folder_id}/items/move");
            let response = raw_client::raw_post(
                cfg,
                &path,
                json!({
                    "destination_collection_id": destination_folder_id.to_string(),
                    "resources": [{"resource_type": "notebook", "resource_id": notebook_id}],
                }),
            )
            .await
            .context("failed to move notebook between folders")?;
            formatter::output(cfg, &response)
        }
        None => {
            if !util_ext::confirm_mutation(
                cfg,
                &format!("Add unfiled notebook {notebook_id} to folder {destination_folder_id}"),
                false,
            )? {
                return Ok(());
            }
            let path = format!("{BASE_PATH}/{destination_folder_id}/items");
            let response = raw_client::raw_post(cfg, &path, json!({"notebook_ids": [notebook_id]}))
                .await
                .context("failed to add notebook to folder")?;
            formatter::output(cfg, &response)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{cleanup_env, lock_env, test_config};
    use mockito::Matcher;

    const ID: &str = "123e4567-e89b-12d3-a456-426614174000";
    const OTHER_ID: &str = "223e4567-e89b-12d3-a456-426614174000";

    fn id(value: &str) -> Uuid {
        Uuid::parse_str(value).unwrap()
    }

    #[tokio::test]
    async fn list_get_and_create_use_collection_routes() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.auto_approve = true;
        let list_mock = server
            .mock("GET", BASE_PATH)
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded("page[number]".into(), "2".into()),
                Matcher::UrlEncoded("page[size]".into(), "50".into()),
                Matcher::UrlEncoded("filter[q]".into(), "team".into()),
                Matcher::UrlEncoded("filter[root_only]".into(), "true".into()),
                Matcher::UrlEncoded("resource_id".into(), "12345".into()),
            ]))
            .with_status(200)
            .with_body(r#"{"data":[],"meta":{"page":{"total_count":0}}}"#)
            .create_async()
            .await;
        let get_mock = server
            .mock("GET", format!("{BASE_PATH}/{ID}").as_str())
            .match_query(Matcher::UrlEncoded("depth".into(), "3".into()))
            .with_status(200)
            .with_body(format!(r#"{{"data":{{"id":"{ID}"}}}}"#))
            .create_async()
            .await;
        let create_mock = server
            .mock("POST", BASE_PATH)
            .match_body(Matcher::Json(
                json!({"name":"Team", "description":"Reports"}),
            ))
            .with_status(200)
            .with_body(format!(r#"{{"data":{{"id":"{ID}"}}}}"#))
            .create_async()
            .await;

        list(&cfg, 2, 50, Some("team"), true, Some(12345))
            .await
            .unwrap();
        get(&cfg, id(ID), 3).await.unwrap();
        create(&cfg, "Team", Some("Reports")).await.unwrap();
        list_mock.assert_async().await;
        get_mock.assert_async().await;
        create_mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn move_adds_unfiled_notebook() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.auto_approve = true;
        let lookup = server
            .mock("GET", BASE_PATH)
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded("resource_id".into(), "12345".into()),
                Matcher::UrlEncoded("page[size]".into(), "2".into()),
            ]))
            .with_status(200)
            .with_body(r#"{"data":[],"meta":{"page":{"total_count":0}}}"#)
            .create_async()
            .await;
        let post = server
            .mock("POST", format!("{BASE_PATH}/{ID}/items").as_str())
            .match_body(Matcher::Json(json!({"notebook_ids":[12345]})))
            .with_status(200)
            .with_body(r#"{"data":[]}"#)
            .create_async()
            .await;

        move_notebook(&cfg, 12345, id(ID)).await.unwrap();
        lookup.assert_async().await;
        post.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn move_uses_atomic_collection_move_for_filed_notebook() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.auto_approve = true;
        let lookup = server
            .mock("GET", BASE_PATH)
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded("resource_id".into(), "12345".into()),
                Matcher::UrlEncoded("page[size]".into(), "2".into()),
            ]))
            .with_status(200)
            .with_body(format!(
                r#"{{"data":[{{"id":"{ID}"}}],"meta":{{"page":{{"total_count":1}}}}}}"#
            ))
            .create_async()
            .await;
        let post = server
            .mock("POST", format!("{BASE_PATH}/{ID}/items/move").as_str())
            .match_body(Matcher::Json(json!({
                "destination_collection_id": OTHER_ID,
                "resources": [{"resource_type":"notebook", "resource_id":12345}],
            })))
            .with_status(200)
            .with_body(r#"{"data":[]}"#)
            .create_async()
            .await;

        move_notebook(&cfg, 12345, id(OTHER_ID)).await.unwrap();
        lookup.assert_async().await;
        post.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn move_to_current_folder_succeeds_without_writing() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.auto_approve = true;
        let lookup = server
            .mock("GET", BASE_PATH)
            .match_query(Matcher::Any)
            .with_status(200)
            .with_body(format!(
                r#"{{"data":[{{"id":"{OTHER_ID}"}}],"meta":{{"page":{{"total_count":1}}}}}}"#
            ))
            .create_async()
            .await;
        move_notebook(&cfg, 12345, id(OTHER_ID)).await.unwrap();
        lookup.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn invalid_input_and_inconsistent_lookup_fail_closed() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.auto_approve = true;
        assert!(create(&cfg, "  ", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("blank"));
        assert!(create(&cfg, "Team", Some(&"x".repeat(1001)))
            .await
            .unwrap_err()
            .to_string()
            .contains("1000"));
        assert!(list(&cfg, 1, 25, Some(&"x".repeat(256)), false, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("255"));
        assert!(move_notebook(&cfg, 0, id(ID))
            .await
            .unwrap_err()
            .to_string()
            .contains("positive"));
        let lookup = server
            .mock("GET", BASE_PATH)
            .match_query(Matcher::Any)
            .with_status(200)
            .with_body(format!(
                r#"{{"data":[{{"id":"{OTHER_ID}"}}],"meta":{{"page":{{"total_count":0}}}}}}"#
            ))
            .create_async()
            .await;
        let error = move_notebook(&cfg, 12345, id(ID)).await.unwrap_err();
        assert!(error.to_string().contains("inconsistent pagination"));
        lookup.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn move_rejects_multiple_folder_memberships() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.auto_approve = true;
        let multiple_lookup = server
            .mock("GET", BASE_PATH)
            .match_query(Matcher::Any)
            .with_status(200)
            .with_body(r#"{"data":[],"meta":{"page":{"total_count":2}}}"#)
            .create_async()
            .await;
        let error = move_notebook(&cfg, 12345, id(ID)).await.unwrap_err();
        assert!(error.to_string().contains("multiple folders"));
        multiple_lookup.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn create_rejects_read_only_mode_before_posting() {
        let _lock = lock_env().await;
        let server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.read_only = true;
        let error = create(&cfg, "Team", None).await.unwrap_err();
        assert!(error.to_string().contains("read-only"));
        cleanup_env();
    }

    #[tokio::test]
    async fn move_rejects_read_only_mode_before_posting() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.read_only = true;
        let lookup = server
            .mock("GET", BASE_PATH)
            .match_query(Matcher::Any)
            .with_status(200)
            .with_body(r#"{"data":[],"meta":{"page":{"total_count":0}}}"#)
            .create_async()
            .await;

        let error = move_notebook(&cfg, 12345, id(ID)).await.unwrap_err();
        assert!(error.to_string().contains("read-only"));
        lookup.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn unavailable_folder_route_returns_the_api_error() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock("GET", format!("{BASE_PATH}/{ID}").as_str())
            .match_query(Matcher::Any)
            .with_status(404)
            .with_body("folder unavailable")
            .create_async()
            .await;
        let error = get(&cfg, id(ID), 1).await.unwrap_err();
        assert!(format!("{error:#}").contains("HTTP 404"));
        mock.assert_async().await;
        cleanup_env();
    }
}
