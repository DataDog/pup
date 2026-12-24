use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use mockito::Matcher;
use serde_json::{json, Value};

#[cfg(unix)]
#[path = "notebooks_contract/editor.rs"]
mod editor;

fn local_pup_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pup"));
    command
        .env(
            "PUP_CONFIG_DIR",
            std::env::temp_dir().join("pup-notebook-contract-config"),
        )
        .env("DD_API_KEY", "test-api-key")
        .env("DD_APP_KEY", "test-app-key")
        .env("DD_TOKEN_STORAGE", "file")
        .env("PUP_NO_UPDATE_CHECK", "1")
        .env_remove("DD_OUTPUT")
        .env_remove("PUP_OUTPUT")
        .env_remove("PUP_FILTER")
        .env_remove("PUP_NO_ENVELOPE")
        .env_remove("DD_READ_ONLY")
        .env_remove("DD_CLI_READ_ONLY")
        .env_remove("PUP_READ_ONLY");
    command
}

fn pup_command(server: &mockito::Server) -> Command {
    let mut command = local_pup_command();
    command.arg("--yes").env("PUP_MOCK_SERVER", server.url());
    command
}

fn invalid_widget_fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/notebooks/invalid-widget-recovery")
        .join(name)
}

fn finish_with_piped_input(command: Command) -> std::process::Output {
    finish_with_stdin(command, b"# Unrelated piped content")
}

fn finish_with_stdin(mut command: Command, input: &[u8]) -> std::process::Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Err(error) = child.stdin.take().unwrap().write_all(input) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    child.wait_with_output().unwrap()
}

#[test]
fn title_only_create_ignores_an_open_pipe() {
    let mut server = mockito::Server::new();
    let create = server
        .mock("POST", "/api/v2/notebooks")
        .match_header("content-type", "application/vnd.api+json")
        .match_header("prefer", "handling=lenient")
        .match_header("accept", "text/markdown")
        .match_body(Matcher::Json(
            json!({"data":{"type":"notebooks","attributes":{"title":"Notes","markdown":""}}}),
        ))
        .with_status(201)
        .with_header("content-type", "text/markdown")
        .with_body("---\nid: \"98765\"\n---\n# Notes\n")
        .create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "create",
        "--output",
        "markdown",
        "--title",
        "Notes",
    ]);

    let output = finish_with_piped_input(command);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("# Notes\n"));
    create.assert();
}

#[test]
fn json_document_create_and_replace_prefer_lenient_handling() {
    for (action, path, content_type, input) in [
        (
            "create",
            "/api/v2/notebooks",
            "application/vnd.api+json",
            json!({"data":{"type":"notebooks","attributes":{"title":"Notes","markdown":"# Body"}}}),
        ),
        (
            "replace",
            "/api/v2/notebooks/123/content",
            "application/json",
            json!({"operations":[{"op":"replace","data":{"markdown":"# Body"}}]}),
        ),
    ] {
        let mut server = mockito::Server::new();
        let write = server
            .mock("POST", path)
            .match_header("content-type", content_type)
            .match_header("prefer", "handling=lenient")
            .match_query(Matcher::Missing)
            .match_body(Matcher::Json(input.clone()))
            .with_header("content-type", "application/vnd.api+json")
            .with_body(
                r##"{"data":{"type":"notebooks","id":"123","attributes":{"markdown":"# Body"}}}"##,
            )
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks", action]);
        if action != "create" {
            command.arg("123");
        }
        command.args(["--file-json", "-"]);
        let output = finish_with_stdin(command, &serde_json::to_vec(&input).unwrap());
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        write.assert();
    }
}

#[test]
fn title_only_update_ignores_an_open_pipe_and_preserves_the_body() {
    let mut server = mockito::Server::new();
    let update = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_header("content-type", "application/vnd.api+json")
        .match_header("accept", "application/vnd.api+json")
        .match_body(Matcher::Json(json!({
            "data": {
                "type": "notebooks",
                "id": "123",
                "attributes": {"title": "Renamed notebook"},
            },
        })))
        .with_status(200)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r##"{"data":{"type":"notebooks","id":"123","attributes":{"title":"Renamed notebook","markdown":"# Existing body"}}}"##)
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "update", "123", "--title", "Renamed notebook"]);

    let output = finish_with_piped_input(command);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("# Existing body"));
    update.assert();
}

#[test]
fn document_json_responses_require_a_single_resource_with_a_nonempty_matching_id() {
    for (method, path, args, resource_type, expected_id) in [
        (
            "POST",
            "/api/v2/notebooks",
            vec!["create", "--title", "Notes"],
            "notebooks",
            None,
        ),
        (
            "GET",
            "/api/v2/notebooks/123",
            vec!["get", "123"],
            "notebooks",
            Some("123"),
        ),
        (
            "GET",
            "/api/v2/notebooks/123/sections/sec_1",
            vec!["get", "123", "--section", "sec_1"],
            "notebook_sections",
            Some("sec_1"),
        ),
        (
            "POST",
            "/api/v2/notebooks/123/content",
            vec!["replace", "123", "--", "Body"],
            "notebooks",
            Some("123"),
        ),
        (
            "POST",
            "/api/v2/notebooks/123/content",
            vec!["edit", "123", "--", "old", "new"],
            "notebooks",
            Some("123"),
        ),
    ] {
        let invalid_responses = if args[0] == "replace" {
            vec![
                Value::Null,
                json!([]),
                json!([{"type":resource_type,"id":"123"}]),
                json!({"type":resource_type}),
                json!({"type":resource_type,"id":""}),
                json!({"type":resource_type,"id":"other"}),
            ]
        } else if expected_id.is_none() {
            vec![json!({"type":resource_type})]
        } else {
            vec![json!({"type":resource_type,"id":"other"})]
        };
        for data in invalid_responses {
            let mut server = mockito::Server::new();
            let request = server
                .mock(method, path)
                .match_header("accept", "application/vnd.api+json")
                .with_header("content-type", "application/vnd.api+json")
                .with_body(json!({"data":data}).to_string())
                .create();
            let mut command = pup_command(&server);
            command.args(["notebooks"]).args(&args);
            let output = command.output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{args:?}: {data}");
            assert!(output.stdout.is_empty());
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(error.contains("data.id"), "{args:?}: {error}");
            assert_eq!(
                error.contains("server returned a successful status"),
                method != "GET",
                "{error}"
            );
            request.assert();
        }
    }
}

#[test]
fn successful_status_with_jsonapi_errors_preserves_server_details() {
    for (method, path, args) in [
        (
            "POST",
            "/api/v2/notebooks",
            vec!["create", "--title", "Notes"],
        ),
        ("GET", "/api/v2/notebooks/123", vec!["get", "123"]),
        (
            "GET",
            "/api/v2/notebooks/123",
            vec!["get", "123", "--output", "markdown"],
        ),
        (
            "POST",
            "/api/v2/notebooks/123/content",
            vec!["replace", "123", "--", "Body"],
        ),
        (
            "POST",
            "/api/v2/notebooks/123/content",
            vec!["edit", "123", "--", "old", "new"],
        ),
        (
            "POST",
            "/api/v2/notebooks/123/content",
            vec!["edit", "123", "--output", "markdown", "--", "old", "new"],
        ),
    ] {
        let mut server = mockito::Server::new();
        let request = server
            .mock(method, path)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(
                r#"{"errors":[{"code":"render_failed","detail":"notebook renderer unavailable"}]}"#,
            )
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks"]).args(&args);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("render_failed") && error.contains("notebook renderer unavailable"),
            "{error}"
        );
        request.assert();
    }
}

#[test]
fn document_output_defaults_to_the_v2_json_envelope() {
    let mut server = mockito::Server::new();
    let get = server
        .mock("GET", "/api/v2/notebooks/123")
        .match_header("accept", "application/vnd.api+json")
        .with_status(200)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            r##"{"data":{"type":"notebooks","id":"123","attributes":{"markdown":"# Body"}}}"##,
        )
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "get", "123"]);

    let output = command.output().unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["data"]["id"],
        "123"
    );
    get.assert();
}

#[test]
fn empty_task_write_acknowledgments_print_null_without_followup_reads() {
    for (status, body) in [(204, ""), (200, ""), (200, r#"{"data":null}"#)] {
        let mut server = mockito::Server::new();
        let patch = server
            .mock("PATCH", "/api/v2/notebooks/123/tasks/task_1")
            .match_header("accept", "application/vnd.api+json")
            .match_body(Matcher::Json(json!({"data": {
                "type": "notebook_tasks", "id": "task_1", "attributes": {"checked": true},
            }})))
            .with_status(status)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(body)
            .create();
        let get = server.mock("GET", Matcher::Any).expect(0).create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "tasks", "check", "123", "task_1"]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(payload["status"], "success");
        assert!(payload["data"].is_null());
        patch.assert();
        get.assert();
    }
}

#[test]
fn widget_schema_discovery_returns_notebook_ready_definitions() {
    let mut types_command = local_pup_command();
    types_command.args(["notebooks", "widgets", "types"]);
    let types_output = types_command.output().unwrap();
    assert!(
        types_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&types_output.stderr)
    );
    let types: serde_json::Value = serde_json::from_slice(&types_output.stdout).unwrap();
    assert!(types["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["type"] == "timeseries"));
    assert!(!types["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["type"] == "group"));

    let mut schema_command = local_pup_command();
    schema_command.args(["notebooks", "widgets", "schema", "timeseries", "--offline"]);
    let schema_output = schema_command.output().unwrap();
    assert!(
        schema_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&schema_output.stderr)
    );
    let output: serde_json::Value = serde_json::from_slice(&schema_output.stdout).unwrap();
    let schema = &output["data"];
    assert_eq!(schema["source"], "bundled");
    assert_eq!(schema["template"]["type"], "timeseries");
    assert_eq!(schema["schema"]["type"], "object");
    assert!(schema["template"].get("definition").is_none());
    assert!(schema["template"].get("id").is_none());
    assert!(schema["template"].get("layout").is_none());
    assert!(schema["template"].get("title").is_some());
    assert!(schema["template"].get("title_text").is_none());
    assert!(schema.pointer("/schema/properties/title").is_some());
    assert!(schema.pointer("/schema/properties/title_text").is_none());
}

#[cfg(debug_assertions)]
#[test]
fn widget_schema_live_returns_notebook_reference_and_rejects_dashboard_only_types() {
    let config_dir =
        std::env::temp_dir().join(format!("pup-notebook-schema-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&config_dir);
    std::fs::create_dir_all(&config_dir).unwrap();

    let mut server = mockito::Server::new();
    let mock = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(mockito::Matcher::AllOf(vec![
            mockito::Matcher::UrlEncoded("widget_types".into(), "timeseries".into()),
            mockito::Matcher::UrlEncoded("resource".into(), "notebook".into()),
            mockito::Matcher::UrlEncoded("exclude_instructions".into(), "false".into()),
        ]))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# INSTRUCTIONS\nUse formulas.\n\n# SCHEMAS\ninterface TimeseriesWidgetDefinition {}"}"##)
        .expect(1)
        .create();

    let mut command = local_pup_command();
    command
        .env("PUP_CONFIG_DIR", &config_dir)
        .env("PUP_MOCK_SERVER", server.url())
        .args(["notebooks", "widgets", "schema", "timeseries"]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    let data = &payload["data"];
    assert_eq!(data["type"], "timeseries");
    assert_eq!(data["source"], "live");
    assert!(data["reference"]
        .as_str()
        .unwrap()
        .contains("TimeseriesWidgetDefinition"));
    assert!(data.get("schema").is_none());
    assert_eq!(data["template"]["type"], "timeseries");
    assert!(data["template"].get("definition").is_none());
    mock.assert();

    let mut group_command = local_pup_command();
    group_command
        .env("PUP_CONFIG_DIR", &config_dir)
        .env("PUP_MOCK_SERVER", server.url())
        .args(["notebooks", "widgets", "schema", "group"]);
    let group_output = group_command.output().unwrap();
    assert!(!group_output.status.success());
    assert!(
        String::from_utf8_lossy(&group_output.stderr)
            .contains("unknown or unavailable notebook widget type"),
        "stderr: {}",
        String::from_utf8_lossy(&group_output.stderr)
    );

    let _ = std::fs::remove_dir_all(&config_dir);
}

#[test]
fn editor_widget_imports_reach_the_transformer_unchanged() {
    let imports = [
        json!({"viz": "timeseries", "requests": [{"q": "avg:system.cpu.user{*}", "type": "line"}]}),
        json!({"type": "query_value", "definition": {"type": "query_value", "tile_def": {"viz": "query_value", "requests": []}, "title": true, "title_text": "Latency", "time": {"live_span": "4h"}}}),
        json!({"type": "notebook_cells", "id": "widget_1", "attributes": {"definition": {"type": "timeseries", "requests": []}}}),
        json!({"id": 42, "definition": {"type": "timeseries", "requests": []}, "layout": {"width": 4}}),
        json!({"type": "timeseries", "requests": []}),
        json!({"id": "widget_1", "definition": {"type": "timeseries", "title": "CPU", "requests": []}, "graph_size": "l"}),
    ];
    for payload in imports {
        let mut server = mockito::Server::new();
        let markdown = format!("```dd-widget\n{payload}\n```\n");
        let create = server
            .mock("POST", "/api/v2/notebooks")
            .match_header("content-type", "text/markdown")
            .match_header("prefer", "handling=lenient")
            .match_header("accept", "application/vnd.api+json")
            .match_body(markdown.as_str())
            .with_status(201)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(
                r#"{"data":{"type":"notebooks","id":"123","attributes":{"title":"Imported"}}}"#,
            )
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "create", "--file", "-"]);
        let output = finish_with_stdin(command, markdown.as_bytes());
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["status"],
            "success"
        );
        create.assert();
    }
}

#[test]
fn editor_widget_patch_fails_before_sending_a_request() {
    let mut server = mockito::Server::new();
    let patch = server
        .mock("PATCH", "/api/v2/notebooks/123/widgets/widget_1")
        .expect(0)
        .create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "widgets",
        "update",
        "123",
        "widget_1",
        "--file",
        "-",
    ]);
    let output = finish_with_stdin(command, br#"{"viz":"timeseries","requests":[]}"#);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("dd-widget Markdown fence"));
    patch.assert();
}

#[test]
fn invalid_widget_projection_can_be_corrected_and_submitted_in_place() {
    let mut server = mockito::Server::new();
    let get = server
        .mock("GET", "/api/v2/notebooks/123/widgets/widget-a")
        .match_header("accept", "application/vnd.api+json")
        .match_header("prefer", Matcher::Missing)
        .with_status(200)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            r#"{
                "data": {
                    "type": "notebook_widgets",
                    "id": "widget-a",
                    "attributes": {
                        "graph_size": "m",
                        "time": {"live_span": "30m"},
                        "definition": {
                            "type": "invalid_widget",
                            "original_definition": {
                                "type": "timeseries",
                                "title": "CPU",
                                "requests": "avg:system.cpu.user{*}"
                            },
                            "validation_errors": [
                                {"code": "invalid_widget", "message": "requests must be an array", "location": {"pointer": "/data/attributes/definition/original_definition/requests"}}
                            ]
                        }
                    }
                }
            }"#,
        )
        .create();
    let mut get_command = pup_command(&server);
    get_command.args(["notebooks", "widgets", "get", "123", "widget-a"]);

    let get_output = get_command.output().unwrap();

    assert!(
        get_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&get_output.stderr)
    );
    let mut projection: serde_json::Value = serde_json::from_slice(&get_output.stdout).unwrap();
    projection["data"]["attributes"]["definition"]["original_definition"]["requests"] =
        json!([{"q": "avg:system.cpu.user{*}"}]);
    projection["data"]["attributes"]["graph_size"] = serde_json::Value::Null;
    projection["data"]["attributes"]["time"] = serde_json::Value::Null;
    projection["data"]["attributes"]["split_by"] = serde_json::Value::Null;
    get.assert();

    let patch = server
        .mock("PATCH", "/api/v2/notebooks/123/widgets/widget-a")
        .match_header("content-type", "application/vnd.api+json")
        .match_header("prefer", "handling=strict")
        .match_body(Matcher::Json(json!({"data": projection["data"]})))
        .with_status(200)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            r#"{"data":{"type":"notebook_widgets","id":"widget-a","attributes":{"widget_type":"timeseries"}}}"#,
        )
        .create();
    let mut update_command = pup_command(&server);
    update_command.args([
        "notebooks",
        "widgets",
        "update",
        "123",
        "widget-a",
        "--file",
        "-",
    ]);

    let update_output =
        finish_with_stdin(update_command, &serde_json::to_vec(&projection).unwrap());

    assert!(
        update_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&update_output.stderr)
    );
    patch.assert();
}

#[test]
fn markdown_success_preserves_document_and_reports_widget_warning() {
    let mut server = mockito::Server::new();
    let markdown = r#"---
id: '123'
warnings:
  - code: invalid_widget
    message: requests must not be empty
    meta:
      widget_id: broken-widget
      definition:
        type: timeseries
        requests: []
      validation_errors:
        - code: invalid_widget
          message: requests must not be empty
          location:
            pointer: /definition/requests
---
# Saved content
"#;
    let get = server
        .mock("GET", "/api/v2/notebooks/123")
        .match_header("accept", "text/markdown")
        .with_status(200)
        .with_header("content-type", "text/markdown")
        .with_body(markdown)
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "get", "123", "--markdown"]);

    let output = command.output().unwrap();

    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), markdown);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("broken-widget"));
    assert!(stderr.contains("requests must not be empty"));
    assert!(stderr.contains("source: /definition/requests"));
    assert!(stderr.contains("widgets get 123 broken-widget"));
    assert!(stderr.contains("widgets update 123 broken-widget"));
    get.assert();
}

#[test]
fn invalid_widget_create_and_repair_commands_match_the_api_contract() {
    let mut server = mockito::Server::new();
    let notebook_id = "123";
    let source = std::fs::read_to_string(invalid_widget_fixture("broken-widgets.md"))
        .expect("invalid widget fixture should be readable");
    let create = server
        .mock("POST", "/api/v2/notebooks")
        .match_header("content-type", "text/markdown")
        .match_header("prefer", "handling=lenient")
        .match_header("accept", "application/vnd.api+json")
        .match_body(source.as_str())
        .with_status(201)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(format!(
            r#"{{"data":{{"type":"notebooks","id":"{notebook_id}","attributes":{{"title":"Invalid widget recovery demo"}}}}}}"#
        ))
        .create();
    let mut create_command = pup_command(&server);
    create_command.args([
        "--output",
        "json",
        "notebooks",
        "create",
        "--file",
        invalid_widget_fixture("broken-widgets.md")
            .to_str()
            .unwrap(),
    ]);

    let create_output = create_command.output().unwrap();

    assert!(
        create_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&create_output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&create_output.stdout).unwrap()["data"]["id"],
        notebook_id
    );
    create.assert();

    let warning_markdown = format!(
        r#"---
id: '{notebook_id}'
warnings:
  - code: invalid_widget
    message: requests must be an array
    meta:
      widget_id: widget-a
      definition:
        type: timeseries
        requests: avg:system.cpu.user{{*}}
      validation_errors:
        - code: invalid_widget
          message: requests must be an array
          location:
            pointer: /definition/requests
  - code: invalid_widget
    message: requests must be an array
    meta:
      widget_id: widget-b
      definition:
        type: timeseries
        requests: avg:system.mem.used{{*}}
      validation_errors:
        - code: invalid_widget
          message: requests must be an array
          location:
            pointer: /definition/requests
  - code: invalid_widget
    message: requests must be an array
    meta:
      widget_id: widget-c
      definition:
        type: timeseries
        requests: avg:system.load.1{{*}}
      validation_errors:
        - code: invalid_widget
          message: requests must be an array
          location:
            pointer: /definition/requests
---
# Invalid widget recovery demo

# Incident investigation

The document and this context should survive even when the agent writes malformed widget definitions.

## Next steps

Repair each widget by its ID. This paragraph should remain unchanged.
"#
    );
    {
        let get_with_warnings = server
            .mock("GET", format!("/api/v2/notebooks/{notebook_id}").as_str())
            .match_header("accept", "text/markdown")
            .with_status(200)
            .with_header("content-type", "text/markdown")
            .with_body(warning_markdown.as_str())
            .create();
        let mut get_command = pup_command(&server);
        get_command.args(["notebooks", "get", notebook_id, "--markdown"]);

        let get_output = get_command.output().unwrap();

        assert!(
            get_output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&get_output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&get_output.stdout),
            warning_markdown
        );
        let warning_output = String::from_utf8_lossy(&get_output.stderr);
        assert!(warning_output.contains(
            "notebook \"123\" has 3 widget validation warnings; repair the widgets in place"
        ));
        assert_eq!(
            warning_output.matches("warning: notebook widget").count(),
            3
        );
        for widget in ["widget-a", "widget-b", "widget-c"] {
            assert!(warning_output.contains(widget));
            assert!(warning_output.contains(&format!("widgets get 123 {widget}")));
            assert!(warning_output.contains(&format!("widgets update 123 {widget}")));
        }
        get_with_warnings.assert();
    }

    for (widget, query) in [
        ("a", "avg:system.cpu.user{*}"),
        ("b", "avg:system.mem.used{*}"),
        ("c", "avg:system.load.1{*}"),
    ] {
        let widget_id = format!("widget-{widget}");
        let patch = server
            .mock(
                "PATCH",
                format!("/api/v2/notebooks/{notebook_id}/widgets/{widget_id}").as_str(),
            )
            .match_header("content-type", "application/vnd.api+json")
            .match_body(Matcher::Json(json!({
                "data": {
                    "type": "notebook_widgets",
                    "id": widget_id,
                    "attributes": {
                        "definition": {
                            "type": "timeseries",
                            "requests": [{"q": query}],
                        },
                    },
                },
            })))
            .with_status(200)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(format!(
                r#"{{"data":{{"type":"notebook_widgets","id":"{widget_id}","attributes":{{"widget_type":"timeseries"}}}}}}"#
            ))
            .create();
        let mut update_command = pup_command(&server);
        update_command.args([
            "notebooks",
            "widgets",
            "update",
            notebook_id,
            widget_id.as_str(),
            "--file",
            invalid_widget_fixture(&format!("repair-widget-{widget}.json"))
                .to_str()
                .unwrap(),
        ]);

        let update_output = update_command.output().unwrap();

        assert!(
            update_output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&update_output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&update_output.stdout).unwrap()["data"]
                ["id"],
            widget_id
        );
        patch.assert();
    }

    let repaired_markdown = format!(
        "---\nid: '{notebook_id}'\n---\n# Invalid widget recovery demo\n\n\
         # Incident investigation\n\n\
         The document and this context should survive even when the agent writes malformed widget definitions.\n\n\
         ## Next steps\n\n\
         Repair each widget by its ID. This paragraph should remain unchanged.\n"
    );
    let get_repaired = server
        .mock("GET", format!("/api/v2/notebooks/{notebook_id}").as_str())
        .match_header("accept", "text/markdown")
        .with_status(200)
        .with_header("content-type", "text/markdown")
        .with_body(repaired_markdown.as_str())
        .create();
    let mut get_command = pup_command(&server);
    get_command.args(["notebooks", "get", notebook_id, "--markdown"]);

    let get_output = get_command.output().unwrap();

    assert!(
        get_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&get_output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&get_output.stdout),
        repaired_markdown
    );
    assert!(get_output.stderr.is_empty());
    get_repaired.assert();
}

#[test]
fn json_envelope_raw_output_and_jq_preserve_recovery_information() {
    let body = json!({
        "data": {"type": "notebooks", "id": "123", "attributes": {"markdown": "# Saved"}},
        "meta": {"warnings": [{"code": "invalid_widget", "message": "invalid requests",
            "location": {"pointer": "/data/attributes/markdown"},
            "meta": {
                "widget_id": "widget_1", "definition": {"type": "timeseries", "requests": []},
                "validation_errors": [{"code": "invalid_widget", "message": "invalid requests", "location": {"pointer": "/definition/requests"}}],
            },
        }]}
    });
    for flags in [vec![], vec!["--no-envelope"], vec!["--jq", ".data.id"]] {
        let mut server = mockito::Server::new();
        let get = server
            .mock("GET", "/api/v2/notebooks/123")
            .match_header("accept", "application/vnd.api+json")
            .with_header("content-type", "application/vnd.api+json")
            .with_body(body.to_string())
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "get", "123"]).args(&flags);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        if flags.contains(&"--no-envelope") {
            assert_eq!(value, body);
        } else {
            assert_eq!(value["status"], "success");
            assert!(value["metadata"]["warnings"][0]
                .as_str()
                .unwrap()
                .contains("widget_1"));
            if flags.contains(&"--jq") {
                assert_eq!(value["data"], "123");
            } else {
                assert_eq!(value["data"], body["data"]);
                assert_eq!(value["meta"], body["meta"]);
            }
        }
        get.assert();
    }
}

#[test]
fn projection_warning_pointers_identify_widgets_in_single_list_and_included_resources() {
    for (args, path, resource_pointer) in [
        (
            vec!["widgets", "get", "123", "widget_1"],
            "/api/v2/notebooks/123/widgets/widget_1",
            "/data",
        ),
        (
            vec!["widgets", "list", "123"],
            "/api/v2/notebooks/123/widgets",
            "/data/0",
        ),
        (
            vec!["get", "123", "--include", "widgets"],
            "/api/v2/notebooks/123",
            "/included/0",
        ),
    ] {
        let pointer =
            format!("{resource_pointer}/attributes/definition/original_definition/requests");
        let warning = json!({"code": "invalid_widget", "message": "requests must not be empty", "location": {"pointer": pointer}});
        let widget = json!({
            "type": "notebook_widgets", "id": "widget_1",
            "attributes": {"definition": {
                "type": "invalid_widget",
                "original_definition": {"type": "timeseries", "requests": []},
                "validation_errors": [warning.clone()],
            }},
            "relationships": {"notebook": {"data": {"type": "notebooks", "id": "123"}}},
        });
        let mut body = match resource_pointer {
            "/data" => json!({"data": widget}),
            "/data/0" => json!({"data": [widget]}),
            _ => json!({"data": {"type": "notebooks", "id": "123"}, "included": [widget]}),
        };
        body["meta"] = json!({"warnings": [warning]});
        let mut server = mockito::Server::new();
        let get = server
            .mock("GET", path)
            .match_query(if resource_pointer == "/included/0" {
                Matcher::UrlEncoded("include".into(), "widgets".into())
            } else {
                Matcher::Any
            })
            .with_header("content-type", "application/vnd.api+json")
            .with_body(body.to_string())
            .create();
        let mut command = pup_command(&server);
        command.arg("notebooks").args(args).args(["--jq", ".data"]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let warnings = value["metadata"]["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1);
        let warning = warnings[0].as_str().unwrap();
        assert!(warning.contains("widget_1\" (timeseries)"));
        assert!(warning.contains("requests must not be empty"));
        assert!(warning.contains(&format!("source: {pointer}")));
        assert!(warning.contains("widgets get 123 widget_1"));
        assert!(warning.contains("widgets update 123 widget_1"));
        get.assert();
    }
}

#[test]
fn markdown_selection_is_explicit_and_jq_is_rejected_before_reading() {
    for flags in [vec!["--markdown"], vec!["--output", "markdown"]] {
        let mut server = mockito::Server::new();
        let get = server
            .mock("GET", "/api/v2/notebooks/123")
            .match_header("accept", "text/markdown")
            .with_header("content-type", "text/markdown")
            .with_body("# Body\n")
            .create();
        let mut command = pup_command(&server);
        command
            .args(["notebooks", "get", "123"])
            .args(flags)
            .env("PUP_FILTER", ".data.id");
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"# Body\n");
        get.assert();
    }
    let mut server = mockito::Server::new();
    let get = server
        .mock("GET", "/api/v2/notebooks/123")
        .expect(0)
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "get", "123", "--markdown", "--jq", "."]);
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--jq requires structured"));
    get.assert();
}

#[test]
fn mutations_fail_closed_in_read_only_mode() {
    let mut server = mockito::Server::new();
    let write = server.mock("POST", "/api/v2/notebooks").expect(0).create();
    for args in [
        vec!["create", "--title", "Blocked"],
        vec!["create", "--private", "--title", "Blocked"],
        vec!["replace", "123", "--", "# Blocked"],
        vec!["update", "123", "--title", "Blocked"],
        vec!["append", "123", "--", "# Blocked"],
        vec!["remove", "123"],
        vec!["delete", "123"],
        vec!["edit", "123", "--", "old", "new"],
        vec!["tasks", "check", "123", "task_1"],
        vec!["tasks", "uncheck", "123", "task_1"],
        vec!["tasks", "update", "123", "task_1", "--text", "Blocked"],
        vec!["tasks", "update", "123", "task_1", "--file", "-"],
        vec!["widgets", "update", "123", "widget_1", "--file", "-"],
    ] {
        let mut command = pup_command(&server);
        command.args(["--read-only", "notebooks"]).args(args);
        let output = command.output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("blocked in read-only mode"));
    }
    write.assert();
}

#[test]
fn piped_mutation_requires_approval_without_consuming_the_payload() {
    let mut server = mockito::Server::new();
    let write = server.mock("POST", "/api/v2/notebooks").expect(0).create();
    let mut unapproved = local_pup_command();
    unapproved.env("PUP_MOCK_SERVER", server.url()).args([
        "--no-agent",
        "notebooks",
        "create",
        "--file",
        "-",
    ]);
    for key in ["DD_AUTO_APPROVE", "DD_CLI_AUTO_APPROVE", "PUP_AUTO_APPROVE"] {
        unapproved.env_remove(key);
    }
    let output = finish_with_stdin(unapproved, b"yes\n# Must not be mistaken for approval");
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("requires --yes"));
    write.assert();
}

#[test]
fn invalid_widget_patch_is_not_retried_or_replaced_with_a_document_write() {
    let mut server = mockito::Server::new();
    let patch = server
        .mock("PATCH", "/api/v2/notebooks/123/widgets/widget_1")
        .match_header("prefer", "handling=strict")
        .with_status(422)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"errors":[{"detail":"definition must describe a widget"}]}"#)
        .expect(1)
        .create();
    let document_write = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .expect(0)
        .create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "widgets",
        "update",
        "123",
        "widget_1",
        "--file",
        "-",
    ]);
    let output = finish_with_stdin(command, br#"{"type":"timeseries","requests":[]}"#);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("422"));
    patch.assert();
    document_write.assert();
}

#[test]
fn empty_implicit_stdin_cannot_clear_a_document_or_section() {
    let mut server = mockito::Server::new();
    let writes = server.mock("POST", Matcher::Any).expect(0).create();
    for section in [false, true] {
        let mut command = pup_command(&server);
        command.args(["notebooks", "replace", "123"]);
        if section {
            command.args(["--section", "sec_1"]);
        }
        let output = finish_with_stdin(command, b"");
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("Markdown input is required"));
    }
    writes.assert();
}

#[test]
fn explicitly_empty_markdown_can_clear_a_document() {
    let mut server = mockito::Server::new();
    let update = server
        .mock("POST", "/api/v2/notebooks/123/content")
        .match_header("content-type", "application/json")
        .match_header("prefer", "handling=lenient")
        .match_body(Matcher::Json(
            json!({"operations":[{"op":"replace","data":{"markdown":""}}]}),
        ))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"data":{"type":"notebooks","id":"123","attributes":{"markdown":""}}}"#)
        .expect(2)
        .create();
    for args in [
        vec!["notebooks", "replace", "123", "--", ""],
        vec!["notebooks", "replace", "123", "--file", "-"],
    ] {
        let mut command = pup_command(&server);
        command.args(args);
        let output = finish_with_stdin(command, b"");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    update.assert();
}

#[test]
fn scoped_append_accepts_markdown_and_json_and_returns_the_full_notebook() {
    let fragment = "# New sibling\nAdditional evidence.\n";
    let revision = "123e4567-e89b-12d3-a456-426614174456";
    let body = "# Existing\nPreserved.\n## Investigation\n### Child\nKept.\n# New sibling\nAdditional evidence.\n## Next\nUnchanged.\n";
    let markdown = format!("---\nid: '123'\ndocument_revision: {revision}\n---\n{body}");
    let resource = json!({"data":{"type":"notebooks","id":"123","attributes":{"markdown":body,"document_revision":revision}}});
    let file = std::env::temp_dir().join(format!("pup-scoped-append-{}.md", std::process::id()));
    std::fs::write(&file, fragment).unwrap();
    for source in ["inline", "file", "stdin", "json"] {
        for output_format in ["json", "markdown"] {
            let mut server = mockito::Server::new();
            let mut input = json!({"operations":[{"op":"append","scope":{"type":"notebook_sections","id":"sec_1"},"data":{"markdown":fragment}}]});
            if source == "json" {
                input["document_revision"] = json!(revision);
            }
            let accept = if output_format == "markdown" {
                "text/markdown"
            } else {
                "application/vnd.api+json"
            };
            let append = server
                .mock("POST", "/api/v2/notebooks/123/content")
                .match_header("content-type", "application/json")
                .match_header("prefer", "handling=lenient")
                .match_header("accept", accept)
                .match_body(Matcher::Json(input.clone()))
                .with_header("content-type", accept)
                .with_body(if output_format == "markdown" {
                    markdown.clone()
                } else {
                    resource.to_string()
                })
                .expect(1)
                .create();
            let get = server.mock("GET", Matcher::Any).expect(0).create();
            let patch = server.mock("PATCH", Matcher::Any).expect(0).create();
            let mut command = pup_command(&server);
            command.args(["notebooks", "append", "123", "--output", output_format]);
            if source != "json" {
                command.args(["--section", "sec_1"]);
            }
            let output = match source {
                "inline" => command.args(["--", fragment]).output().unwrap(),
                "file" => command.arg("--file").arg(&file).output().unwrap(),
                "stdin" => {
                    command.args(["--file", "-"]);
                    finish_with_stdin(command, fragment.as_bytes())
                }
                "json" => {
                    command.args(["--file-json", "-"]);
                    finish_with_stdin(command, &serde_json::to_vec(&input).unwrap())
                }
                _ => unreachable!(),
            };
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            if output_format == "markdown" {
                assert_eq!(output.stdout, markdown.as_bytes());
            } else {
                let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(value["data"], resource["data"]);
            }
            append.assert();
            get.assert();
            patch.assert();
        }
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn blank_scoped_append_returns_the_unchanged_notebook() {
    for fragment in ["", " \n\t"] {
        let mut server = mockito::Server::new();
        let resource = json!({"data":{"type":"notebooks","id":"123","attributes":{"markdown":"# Unchanged\n"}}});
        let append = server.mock("POST", "/api/v2/notebooks/123/content")
            .match_body(Matcher::Json(json!({"operations":[{"op":"append","scope":{"type":"notebook_sections","id":"sec_1"},"data":{"markdown":fragment}}]})))
            .with_header("content-type", "application/vnd.api+json")
            .with_body(resource.to_string()).expect(1).create();
        let get = server.mock("GET", Matcher::Any).expect(0).create();
        let mut command = pup_command(&server);
        command.args([
            "notebooks",
            "append",
            "123",
            "--section",
            "sec_1",
            "--",
            fragment,
        ]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["data"], resource["data"]);
        append.assert();
        get.assert();
    }
}

#[test]
fn malformed_append_scopes_fail_before_network() {
    let mut server = mockito::Server::new();
    let post = server.mock("POST", Matcher::Any).expect(0).create();
    let get = server.mock("GET", Matcher::Any).expect(0).create();
    for scope in [
        json!(null),
        json!([]),
        json!({}),
        json!({"type":"notebook_sections"}),
        json!({"id":"sec_1"}),
        json!({"type":"notebook_sections","id":""}),
        json!({"type":"notebook_sections","id":1}),
        json!({"type":"notebook_widgets","id":"widget_1"}),
        json!({"type":"notebook_sections","id":"sec_1","extra":true}),
    ] {
        let input =
            json!({"operations":[{"op":"append","scope":scope,"data":{"markdown":"Added"}}]});
        let mut command = pup_command(&server);
        command.args(["notebooks", "append", "123", "--file-json", "-"]);
        let output = finish_with_stdin(command, &serde_json::to_vec(&input).unwrap());
        assert!(!output.status.success(), "accepted {scope}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("scope"));
    }
    post.assert();
    get.assert();
}

#[test]
fn missing_append_scope_is_not_retried_or_replaced_with_an_unscoped_write() {
    let mut server = mockito::Server::new();
    let append = server.mock("POST", "/api/v2/notebooks/123/content")
        .match_body(Matcher::Json(json!({"operations":[{"op":"append","scope":{"type":"notebook_sections","id":"missing"},"data":{"markdown":"Added"}}]})))
        .with_status(409)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"errors":[{"status":"409","code":"scope_not_found","detail":"Section 'missing' is not available in the current notebook body.","source":{"pointer":"/operations/0/scope/id"}}]}"#)
        .expect(1).create();
    let get = server.mock("GET", Matcher::Any).expect(0).create();
    let patch = server.mock("PATCH", Matcher::Any).expect(0).create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "append",
        "123",
        "--section",
        "missing",
        "--",
        "Added",
    ]);
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("scope_not_found"));
    append.assert();
    get.assert();
    patch.assert();
}

#[test]
fn append_validates_embedded_revision() {
    let mut server = mockito::Server::new();
    let revision = "123e4567-e89b-12d3-a456-426614174456";
    let append = server.mock("POST", "/api/v2/notebooks/123/content")
        .match_header("prefer", "handling=lenient")
        .match_body(Matcher::Json(json!({"operations":[{"op":"append","data":{"markdown":"# More"}}],"document_revision":revision})))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r##"{"data":{"type":"notebooks","id":"123","attributes":{"markdown":"# More"}}}"##)
        .create();
    let input = br##"{"operations":[{"op":"append","data":{"markdown":"# More"}}],"document_revision":"invalid"}"##;
    let mut command = pup_command(&server);
    command.args(["notebooks", "append", "123", "--file-json", "-"]);
    let valid = String::from_utf8_lossy(input).replace("invalid", revision);
    let output = finish_with_stdin(command, valid.as_bytes());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    append.assert();
    let mut command = pup_command(&server);
    command.args(["notebooks", "append", "123", "--file-json", "-"]);
    let output = finish_with_stdin(command, input);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid document revision UUID"));
    append.assert();
}

#[test]
fn metadata_updates_reject_content_and_legacy_cells_before_writing() {
    let mut server = mockito::Server::new();
    let patch = server.mock("PATCH", Matcher::Any).expect(0).create();
    for (attributes, message) in [
        (json!({"markdown": "# Replace?"}), "metadata only"),
        (json!({"cells": []}), "legacy cell JSON"),
        (json!({"titel": "Typo"}), "unknown notebook attribute"),
        (json!({}), "at least one writable"),
    ] {
        let mut command = pup_command(&server);
        command.args(["notebooks", "update", "123", "--file", "-"]);
        let input =
            serde_json::to_vec(&json!({"data": {"type":"notebooks", "attributes":attributes}}))
                .unwrap();
        let output = finish_with_stdin(command, &input);
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(message),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    patch.assert();
}

#[test]
fn metadata_patch_preserves_the_requested_fields_without_sending_content() {
    let mut server = mockito::Server::new();
    let attrs = json!({"title":"Incident", "tags":["team:payments"], "time":{"live_span":"4h"}, "template_variables":[]});
    let patch = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_body(Matcher::Json(
            json!({"data":{"type":"notebooks","id":"123","attributes":attrs}}),
        ))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(json!({"data":{"type":"notebooks","id":"123","attributes":attrs}}).to_string())
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "update", "123", "--file", "-"]);
    let input =
        serde_json::to_vec(&json!({"data":{"type":"notebooks","id":"123","attributes":attrs}}))
            .unwrap();
    let output = finish_with_stdin(command, &input);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    patch.assert();
}

#[test]
fn coarse_replacement_preserves_authored_structure_without_client_splicing() {
    let mut server = mockito::Server::new();
    let markdown = "---\ntitle: Reordered\n---\n# Results\n\n```dd-widget\n{\"id\":\"widget_2\",\"definition\":{\"type\":\"query_value\",\"title\":\"Latency\",\"requests\":[]}}\n```\n\n- [x] Follow up\n\nRewritten prose.\n";
    let patch = server
        .mock("POST", "/api/v2/notebooks/123/content")
        .match_header("content-type", "application/json")
        .match_header("prefer", "handling=lenient")
        .match_body(Matcher::Json(
            json!({"operations":[{"op":"replace","data":{"markdown":markdown}}]}),
        ))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            json!({"data":{"type":"notebooks","id":"123","attributes":{"markdown":markdown}}})
                .to_string(),
        )
        .create();
    let get = server.mock("GET", Matcher::Any).expect(0).create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "replace", "123", "--file", "-"]);
    let output = finish_with_stdin(command, markdown.as_bytes());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    patch.assert();
    get.assert();
}

#[test]
fn section_replacement_and_deletion_return_the_full_notebook_without_a_read() {
    for (fragment, body) in [
        (
            "# Promoted\n",
            "# Before\nPreserved.\n# Promoted\n## Following\nKept.\n",
        ),
        ("", "# Before\nPreserved.\n## Following\nKept.\n"),
        ("", ""),
        ("## Unchanged\n", "# Before\n## Unchanged\n## Following\n"),
    ] {
        for output_format in ["json", "markdown"] {
            let mut server = mockito::Server::new();
            let revision = "123e4567-e89b-12d3-a456-426614174456";
            let markdown = format!("---\nid: '123'\ndocument_revision: {revision}\n---\n{body}");
            let resource = json!({"data":{"type":"notebooks","id":"123","attributes":{"markdown":body,"document_revision":revision}}});
            let accept = if output_format == "markdown" {
                "text/markdown"
            } else {
                "application/vnd.api+json"
            };
            let patch = server.mock("POST", "/api/v2/notebooks/123/content")
                .match_header("content-type", "application/json")
                .match_header("prefer", "handling=lenient")
                .match_header("accept", accept)
                .match_body(Matcher::Json(json!({"operations":[{"op":"replace","scope":{"type":"notebook_sections","id":"sec_1"},"data":{"markdown":fragment}}]})))
                .with_status(200)
                .with_header("content-type", accept)
                .with_body(if output_format == "markdown" { markdown.clone() } else { resource.to_string() })
                .expect(1).create();
            let get = server.mock("GET", Matcher::Any).expect(0).create();
            let mut command = pup_command(&server);
            command.args([
                "notebooks",
                "replace",
                "123",
                "--section",
                "sec_1",
                "--output",
                output_format,
                "--",
                fragment,
            ]);
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            if output_format == "markdown" {
                assert_eq!(output.stdout, markdown.as_bytes());
            } else {
                let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(value["data"], resource["data"]);
            }
            patch.assert();
            get.assert();
        }
    }
}

#[test]
fn section_write_rejects_a_section_only_response_without_reading_or_retrying() {
    let mut server = mockito::Server::new();
    let patch = server.mock("POST", "/api/v2/notebooks/123/content")
        .with_header("content-type", "application/vnd.api+json")
        .with_body(json!({"data":{"type":"notebook_sections","id":"sec_1","attributes":{"markdown":"## Changed"}}}).to_string())
        .expect(1).create();
    let get = server.mock("GET", Matcher::Any).expect(0).create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "replace",
        "123",
        "--section",
        "sec_1",
        "--",
        "## Changed",
    ]);
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error
        .contains("the server returned a successful status, but its response could not be read"));
    assert!(error.contains("expected \"notebooks\""));
    patch.assert();
    get.assert();
}

#[test]
fn task_json_update_is_one_patch_to_the_task_resource() {
    let mut server = mockito::Server::new();
    let patch = server.mock("PATCH", "/api/v2/notebooks/123/tasks/task_1")
        .match_body(Matcher::Json(json!({"data":{"type":"notebook_tasks","id":"task_1","attributes":{"text":"Verified", "checked":true,"document_revision":"123e4567-e89b-12d3-a456-426614174456"}}})))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"data":{"type":"notebook_tasks","id":"task_1","attributes":{"text":"Verified","checked":true}}}"#).create();
    let other = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .expect(0)
        .create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "tasks",
        "update",
        "123",
        "task_1",
        "--file",
        "-",
    ]);
    let output = finish_with_stdin(command, br#"{"data":{"type":"notebook_tasks","id":"task_1","attributes":{"text":"Verified","checked":true,"position":3,"document_revision":"123e4567-e89b-12d3-a456-426614174456"},"links":{"self":"/api/v2/notebooks/123/tasks/task_1"},"relationships":{"notebook":{"data":{"type":"notebooks","id":"123"}}}}}"#);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["data"]["id"], "task_1");
    assert_eq!(
        value["data"]["attributes"],
        json!({"text":"Verified","checked":true})
    );
    patch.assert();
    other.assert();
}

fn task_resource(id: &str, checked: bool) -> Value {
    json!({"type":"notebook_tasks", "id":id, "attributes": {
        "text":"Task", "checked":checked, "position":1,
        "document_revision":"123e4567-e89b-12d3-a456-426614174456",
    }})
}

#[test]
fn task_lists_preserve_document_order_and_apply_both_filters_and_shorthand() {
    for (args, expected) in [
        (vec!["list", "123"], vec!["task_b", "task_a", "task_c"]),
        (vec!["123"], vec!["task_b", "task_a", "task_c"]),
        (vec!["list", "123", "--checked"], vec!["task_a"]),
        (vec!["list", "123", "--unchecked"], vec!["task_b", "task_c"]),
        (vec!["123", "--unchecked"], vec!["task_b", "task_c"]),
    ] {
        let mut server = mockito::Server::new();
        let get = server.mock("GET", "/api/v2/notebooks/123/tasks")
            .match_header("prefer", Matcher::Missing)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(json!({"data":[
                task_resource("task_b", false), task_resource("task_a", true), task_resource("task_c", false),
            ]}).to_string()).create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "tasks"]).args(&args);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        let ids: Vec<_> = value["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|task| task["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, expected, "{args:?}");
        get.assert();
    }
}

#[test]
fn task_filters_reject_malformed_states_instead_of_hiding_tasks() {
    for flag in ["--checked", "--unchecked"] {
        let mut server = mockito::Server::new();
        let get = server.mock("GET", "/api/v2/notebooks/123/tasks")
            .with_header("content-type", "application/vnd.api+json")
            .with_body(json!({"data":[{"type":"notebook_tasks","id":"task_1","attributes":{"text":"Unknown"}}]}).to_string()).create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "tasks", "123", flag]);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("data[0].attributes.checked"));
        get.assert();
    }
}

#[test]
fn task_get_check_uncheck_and_plain_text_updates_print_the_target_resource() {
    for (method, args, attributes) in [
        ("GET", vec!["get", "123", "task_1"], None),
        (
            "PATCH",
            vec!["check", "123", "task_1"],
            Some(json!({"checked":true})),
        ),
        (
            "PATCH",
            vec!["uncheck", "123", "task_1"],
            Some(json!({"checked":false})),
        ),
        (
            "PATCH",
            vec!["update", "123", "task_1", "--text", "**Plain text**"],
            Some(json!({"text":"**Plain text**"})),
        ),
        (
            "PATCH",
            vec!["update", "123", "task_1", "--text", ""],
            Some(json!({"text":""})),
        ),
    ] {
        let mut server = mockito::Server::new();
        let mut expected = task_resource("task_1", true);
        let mut request = server
            .mock(method, "/api/v2/notebooks/123/tasks/task_1")
            .match_header("accept", "application/vnd.api+json");
        if let Some(attributes) = attributes {
            request = request.match_body(Matcher::Json(json!({"data":{
                "type":"notebook_tasks", "id":"task_1", "attributes":attributes,
            }})));
            expected["attributes"]
                .as_object_mut()
                .unwrap()
                .extend(attributes.as_object().unwrap().clone());
        }
        let request = request
            .with_header("content-type", "application/vnd.api+json")
            .with_body(json!({"data":expected}).to_string())
            .create();
        let unexpected = server.mock("POST", Matcher::Any).expect(0).create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "tasks"]).args(&args);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["status"], "success");
        assert_eq!(value["data"], expected);
        request.assert();
        unexpected.assert();
    }
}

#[test]
fn task_paths_encode_both_ids() {
    let mut server = mockito::Server::new();
    let get = server
        .mock("GET", "/api/v2/notebooks/12%2F3/tasks/task%2Fone%3F%23")
        .with_header("content-type", "application/vnd.api+json")
        .with_body(json!({"data":task_resource("task/one?#",false)}).to_string())
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "tasks", "get", "12/3", "task/one?#"]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["data"]["id"], "task/one?#");
    get.assert();
}

#[test]
fn task_reads_and_writes_reject_wrong_resource_ids_and_shapes() {
    for method in ["GET", "PATCH"] {
        for data in [
            json!({"type":"notebook_tasks","id":"other"}),
            json!({"type":"notebook_tasks"}),
            json!([task_resource("task_1", true)]),
            json!({"type":"notebook_widgets","id":"task_1"}),
            Value::Null,
        ] {
            if method == "PATCH" && data.is_null() {
                continue; // Empty write acknowledgments are supported separately.
            }
            let mut server = mockito::Server::new();
            let request = server
                .mock(method, "/api/v2/notebooks/123/tasks/task_1")
                .with_header("content-type", "application/vnd.api+json")
                .with_body(json!({"data":data}).to_string())
                .create();
            let mut command = pup_command(&server);
            let action = if method == "GET" { "get" } else { "check" };
            command.args(["notebooks", "tasks", action, "123", "task_1"]);
            let output = command.output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{method}: {data}");
            assert!(output.stdout.is_empty());
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                error.contains("task") || error.contains("resource type"),
                "{error}"
            );
            if method == "PATCH" {
                assert!(
                    error.contains("the server returned a successful status"),
                    "{error}"
                );
            }
            request.assert();
        }
    }
}

#[test]
fn task_api_errors_propagate_without_success_output() {
    for (method, args, status) in [
        ("GET", vec!["list", "123"], 403),
        ("GET", vec!["get", "123", "missing"], 404),
        ("PATCH", vec!["check", "123", "task_1"], 403),
        ("PATCH", vec!["uncheck", "123", "task_1"], 404),
        (
            "PATCH",
            vec!["update", "123", "task_1", "--text", "Changed"],
            422,
        ),
    ] {
        let mut server = mockito::Server::new();
        let path = if args[0] == "list" {
            "/api/v2/notebooks/123/tasks".to_string()
        } else {
            format!("/api/v2/notebooks/123/tasks/{}", args[2])
        };
        let request = server
            .mock(method, path.as_str())
            .with_status(status)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(r#"{"errors":[{"detail":"task request rejected"}]}"#)
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "tasks"]).args(&args);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("task request rejected"), "{error}");
        assert!(
            !error.contains("the server returned a successful status"),
            "{error}"
        );
        request.assert();
    }
}

#[test]
fn piped_task_writes_require_approval_before_sending_requests() {
    for args in [
        vec!["check", "123", "task_1"],
        vec!["uncheck", "123", "task_1"],
        vec!["update", "123", "task_1", "--text", "Changed"],
        vec!["update", "123", "task_1", "--file", "-"],
    ] {
        let mut server = mockito::Server::new();
        let request = server.mock("PATCH", Matcher::Any).expect(0).create();
        let mut command = local_pup_command();
        command
            .env("PUP_MOCK_SERVER", server.url())
            .args(["--no-agent", "notebooks", "tasks"])
            .args(&args);
        for key in ["DD_AUTO_APPROVE", "DD_CLI_AUTO_APPROVE", "PUP_AUTO_APPROVE"] {
            command.env_remove(key);
        }
        let output = finish_with_stdin(command, b"yes\nMust not be confirmation");
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("requires --yes"));
        request.assert();
    }
}

#[test]
fn related_resource_reads_forward_includes_and_section_fields() {
    for include in ["sections,widgets", "sections,tasks,widgets"] {
        let mut server = mockito::Server::new();
        let mut included =
            vec![json!({"type":"notebook_sections","id":"sec_1","attributes":{"heading":"Hello"}})];
        if include.contains("tasks") {
            included.push(task_resource("task_1", false));
        }
        let get = server
            .mock("GET", "/api/v2/notebooks/123")
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded("include".into(), include.into()),
                Matcher::UrlEncoded(
                    "fields[notebook_sections]".into(),
                    "heading,markdown".into(),
                ),
            ]))
            .with_header("content-type", "application/vnd.api+json")
            .with_body(
                json!({"data":{"type":"notebooks","id":"123","attributes":{}},"included":included})
                    .to_string(),
            )
            .create();
        let mut command = pup_command(&server);
        command.args([
            "notebooks",
            "get",
            "123",
            "--include",
            include,
            "--section-fields",
            "heading,markdown",
        ]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["included"], json!(included));
        get.assert();
    }
    let mut server = mockito::Server::new();
    let get = server.mock("GET", Matcher::Any).expect(0).create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "get", "123", "--section-fields", "markdown"]);
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("requires --section or --include sections"));
    get.assert();
}

#[test]
fn empty_document_writes_are_reported_without_a_followup_read_or_retry() {
    for (method, path, args) in [
        (
            "POST",
            "/api/v2/notebooks/123/content",
            vec!["replace", "123"],
        ),
        (
            "POST",
            "/api/v2/notebooks/123/content",
            vec!["replace", "123", "--section", "sec_1"],
        ),
        (
            "POST",
            "/api/v2/notebooks/123/content",
            vec!["append", "123", "--section", "sec_1"],
        ),
        (
            "POST",
            "/api/v2/notebooks/123/content",
            vec!["remove", "123"],
        ),
    ] {
        for output_format in ["json", "markdown"] {
            for status in [200, 204] {
                let mut server = mockito::Server::new();
                let write = server
                    .mock(method, path)
                    .with_status(status)
                    .expect(1)
                    .create();
                let get = server.mock("GET", Matcher::Any).expect(0).create();
                let mut command = pup_command(&server);
                command
                    .arg("notebooks")
                    .args(&args)
                    .args(["--output", output_format]);
                if args[0] != "remove" {
                    command.args(["--", ""]);
                }
                let output = command.output().unwrap();
                assert!(!output.status.success());
                assert!(output.stdout.is_empty());
                assert!(String::from_utf8_lossy(&output.stderr).contains(
                    "the server returned a successful status, but its response could not be read"
                ));
                write.assert();
                get.assert();
            }
        }
    }
}

#[test]
fn unseparated_document_content_and_flags_fail_before_any_request() {
    let mut server = mockito::Server::new();
    let request = server.mock("GET", Matcher::Any).expect(0).create();
    let create = server.mock("POST", Matcher::Any).expect(0).create();
    let patch = server.mock("PATCH", Matcher::Any).expect(0).create();
    for action in ["create", "replace", "append", "diff"] {
        for value in ["--dry-run", "--titel", "# Body", "plain text", "doc.md", ""] {
            let mut command = pup_command(&server);
            command.args(["notebooks", action]);
            if action != "create" {
                command.arg("123");
            }
            command.arg(value);
            let output = command.output().unwrap();
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert!(String::from_utf8_lossy(&output.stderr).contains("unexpected argument"));
        }
    }
    request.assert();
    create.assert();
    patch.assert();
}

#[test]
fn inline_markdown_is_submitted_with_an_explicit_separator() {
    for (action, method, path) in [
        ("create", "POST", "/api/v2/notebooks"),
        ("replace", "POST", "/api/v2/notebooks/123/content"),
        ("append", "POST", "/api/v2/notebooks/123/content"),
    ] {
        for markdown in ["plain text", "- list item"] {
            let mut server = mockito::Server::new();
            let body = if action != "create" {
                Matcher::Json(json!({"operations":[{"op":action,"data":{"markdown":markdown}}]}))
            } else {
                Matcher::Exact(markdown.into())
            };
            let write = server
                .mock(method, path)
                .match_body(body)
                .with_header("content-type", "application/vnd.api+json")
                .with_body(r#"{"data":{"type":"notebooks","id":"123"}}"#)
                .create();
            let mut command = pup_command(&server);
            command.args(["notebooks", action]);
            if action != "create" {
                command.arg("123");
            }
            command.args(["--", markdown]);
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            write.assert();
        }
    }
}

#[test]
fn empty_source_responses_fail_reads_and_diff() {
    for (status, body) in [(200, ""), (200, " \t\r\n"), (204, "")] {
        for args in [
            vec!["get", "123", "--output", "markdown"],
            vec!["diff", "123", "--", ""],
            vec!["diff", "123", "--exact", "--", ""],
            vec!["diff", "123", "--section", "section_1", "--", ""],
        ] {
            let mut server = mockito::Server::new();
            let path = if args.contains(&"--section") {
                "/api/v2/notebooks/123/sections/section_1"
            } else {
                "/api/v2/notebooks/123"
            };
            let get = server
                .mock("GET", path)
                .with_status(status)
                .with_header("content-type", "text/markdown")
                .with_body(body)
                .create();
            let mut command = pup_command(&server);
            command.arg("notebooks").args(args);
            let output = command.output().unwrap();
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert!(String::from_utf8_lossy(&output.stderr).contains("empty notebook response"));
            get.assert();
        }
    }
}

#[test]
fn diff_ignores_read_only_frontmatter_with_an_empty_body() {
    let mut server = mockito::Server::new();
    let get = server
        .mock("GET", "/api/v2/notebooks/123")
        .with_header("content-type", "text/markdown")
        .with_body("---\nid: '123'\n---\n")
        .expect(2)
        .create();
    for candidate in ["", "---\n{}\n---\n"] {
        let mut command = pup_command(&server);
        command.args(["notebooks", "diff", "123", "--", candidate]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
    get.assert();
}

#[test]
fn diff_normalizes_yaml_frontmatter_unless_exact_is_requested() {
    let mut server = mockito::Server::new();
    let get = server
        .mock("GET", "/api/v2/notebooks/123")
        .with_header("content-type", "text/markdown")
        .with_body("---\n{id: 123, title: Notes, tags: [prod]}\n---\n# Body\n")
        .expect(2)
        .create();
    for exact in [false, true] {
        let mut command = pup_command(&server);
        command.args(["notebooks", "diff", "123"]);
        if exact {
            command.arg("--exact");
        }
        command.args(["--", "---\ntitle: Notes\ntags:\n- prod\n---\n# Body\n"]);
        let output = command.output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(if exact { 1 } else { 0 }),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout.is_empty(), !exact);
    }
    get.assert();
}

#[test]
fn legacy_create_prints_only_the_id_and_keeps_repair_warnings() {
    let mut server = mockito::Server::new();
    let body = json!({
        "data": {"type": "notebooks", "id": "98765", "attributes": {"markdown": "# Body"}},
        "meta": {"warnings": [{"code": "invalid_widget", "message": "broken query", "location": {"pointer": "/data/attributes/markdown"}, "meta": {
            "widget_id": "widget-1", "definition": {"type": "timeseries", "requests": []},
            "validation_errors": [{"code": "invalid_widget", "message": "broken query", "location": {"pointer": "/definition/requests"}}],
        }}]},
    });
    let create = server
        .mock("POST", "/api/v2/notebooks")
        .match_header("accept", "application/vnd.api+json")
        .match_header("prefer", "handling=lenient")
        .match_body("# Body")
        .with_header("content-type", "application/vnd.api+json")
        .with_body(body.to_string())
        .create();
    let mut command = pup_command(&server);
    command
        .args(["notebooks", "create", "--markdown", "--file", "-"])
        .env("PUP_FILTER", ".data.id");
    let output = finish_with_stdin(command, b"# Body");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"98765\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("widget-1")
            && stderr.contains("timeseries")
            && stderr.contains("broken query")
    );
    create.assert();
}

#[test]
fn private_create_initializes_all_input_forms_before_printing_the_legacy_id() {
    let cases = [
        (
            ["--", "# Secret"].as_slice(),
            None,
            "text/markdown",
            Matcher::Exact("# Secret".into()),
        ),
        (
            ["--", "body only"].as_slice(),
            None,
            "text/markdown",
            Matcher::Exact("body only".into()),
        ),
        (
            ["--strict", "--", "# Secret"].as_slice(),
            None,
            "text/markdown",
            Matcher::Exact("# Secret".into()),
        ),
        (
            ["--", "---\ntitle: Secret\n---\nBody"].as_slice(),
            None,
            "text/markdown",
            Matcher::Exact("---\ntitle: Secret\n---\nBody".into()),
        ),
        (
            ["--title", "T", "--", "# T"].as_slice(),
            None,
            "application/vnd.api+json",
            Matcher::Json(json!({
                "data": {"type": "notebooks", "id": "98765", "attributes": {"title": "T", "markdown": "# T"}}
            })),
        ),
        (
            ["--file-json", "-"].as_slice(),
            Some(br##"{"data":{"type":"notebooks","attributes":{"title":"T","markdown":"# T"}}}"##),
            "application/vnd.api+json",
            Matcher::Json(json!({
                "data": {"type": "notebooks", "id": "98765", "attributes": {"title": "T", "markdown": "# T"}}
            })),
        ),
    ];
    for (args, input, content_type, body) in cases {
        let prefer = if args.contains(&"--strict") {
            "handling=strict"
        } else {
            "handling=lenient"
        };
        let mut server = mockito::Server::new();
        let user = server
            .mock("GET", "/api/v2/current_user")
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":{"attributes":{"uuid":"user-42"}}}"#)
            .create();
        let create = server
            .mock("POST", "/api/v2/notebooks")
            .match_header("prefer", prefer)
            .match_header("content-type", "application/vnd.api+json")
            .match_body(Matcher::Json(
                json!({"data":{"type":"notebooks","attributes":{"title":"","markdown":""}}}),
            ))
            .match_header("accept", "application/vnd.api+json")
            .with_header("content-type", "application/vnd.api+json")
            .with_body(r#"{"data":{"type":"notebooks","id":"98765"}}"#)
            .create();
        let restrict = server
            .mock("POST", "/api/v2/restriction_policy/notebook:98765")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(private_policy_document().to_string())
            .create();
        let initialize = server
            .mock("PATCH", "/api/v2/notebooks/98765")
            .match_header("content-type", content_type)
            .match_header("prefer", prefer)
            .match_body(body)
            .match_header("accept", "application/vnd.api+json")
            .with_header("content-type", "application/vnd.api+json")
            .with_body(r#"{"data":{"type":"notebooks","id":"98765"}}"#)
            .create();
        let mut command = pup_command(&server);
        command
            .args(["notebooks", "create", "--private", "--markdown"])
            .args(args);
        let output = if let Some(input) = input {
            finish_with_stdin(command, input)
        } else {
            command.output().unwrap()
        };
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"98765\n");
        user.assert();
        create.assert();
        restrict.assert();
        initialize.assert();
    }
}

#[test]
fn legacy_create_rejects_explicit_filters_and_missing_response_ids() {
    let mut server = mockito::Server::new();
    let create = server
        .mock("POST", "/api/v2/notebooks")
        .match_header("accept", "application/vnd.api+json")
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"data":{"type":"notebooks","attributes":{}}}"#)
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "create", "--markdown", "--", "# Body"]);
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("server returned a successful status") && stderr.contains("data.id"));
    // An explicit filter must fail before a second POST.
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "create",
        "--markdown",
        "--jq",
        ".",
        "--",
        "# Body",
    ]);
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--jq requires structured"));
    create.assert();
}

#[test]
fn diff_distinguishes_equality_differences_and_failures_with_an_inherited_filter() {
    let mut server = mockito::Server::new();
    let get = server
        .mock("GET", "/api/v2/notebooks/123")
        .with_header("content-type", "text/markdown")
        .with_body("# Live\n")
        .expect(2)
        .create();
    for (candidate, code) in [("# Live\n", 0), ("# Changed\n", 1)] {
        let mut command = pup_command(&server);
        command
            .args(["notebooks", "diff", "123", "--", candidate])
            .env("PUP_FILTER", ".data.id");
        let output = command.output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout.is_empty(), code == 0);
        if code == 1 {
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                "--- notebook:123\n+++ supplied\n@@ -1 +1 @@\n-# Live\n+# Changed\n"
            );
        }
    }
    let mut command = pup_command(&server);
    command.args(["notebooks", "diff", "123", "--jq", ".", "--", "# Live\n"]);
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("does not support --jq"));
    get.assert();
}

#[test]
fn diff_errors_use_exit_two_including_early_configuration_and_auth_failures() {
    for status in [404, 500, 429] {
        let mut server = mockito::Server::new();
        let get = server
            .mock("GET", "/api/v2/notebooks/123")
            .with_status(status)
            .with_header("content-type", "application/json")
            .with_body(r#"{"errors":["failed"]}"#)
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "diff", "123", "--", "# Body"]);
        let output = command.output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        if status == 429 {
            assert!(String::from_utf8_lossy(&output.stderr).contains("rate limited"));
        }
        get.assert();
    }
    let mut server = mockito::Server::new();
    let get = server.mock("GET", Matcher::Any).expect(0).create();
    let dir = std::env::temp_dir().join(format!("pup-diff-errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for kind in ["file", "output", "auth"] {
        let mut command = pup_command(&server);
        command.args(["notebooks", "diff", "123"]);
        match kind {
            "file" => {
                command.arg("--file").arg(dir.join("missing.md"));
            }
            "output" => {
                command.args(["--output", "not-a-format", "--", "# Body"]);
            }
            "auth" => {
                command
                    .args(["--", "# Body"])
                    .env("PUP_CONFIG_DIR", &dir)
                    .env_remove("DD_API_KEY")
                    .env_remove("DD_APP_KEY")
                    .env_remove("DD_ACCESS_TOKEN")
                    .env_remove("DD_ORG");
            }
            _ => unreachable!(),
        }
        let output = command.output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "{kind}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
    get.assert();
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn delete_uses_shared_output_and_reports_failed_requests() {
    for flags in [vec![], vec!["--no-envelope"], vec!["--jq", ". == null"]] {
        let mut server = mockito::Server::new();
        let delete = server
            .mock("DELETE", "/api/v1/notebooks/123")
            .match_header("prefer", Matcher::Missing)
            .with_status(204)
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "delete", "123"]).args(&flags);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        if flags.contains(&"--no-envelope") {
            assert!(value.is_null());
        } else {
            assert_eq!(value["status"], "success");
            assert_eq!(
                value["data"],
                if flags.contains(&"--jq") {
                    json!(true)
                } else {
                    json!(null)
                }
            );
        }
        delete.assert();
    }
    let mut server = mockito::Server::new();
    let delete = server
        .mock("DELETE", "/api/v1/notebooks/123")
        .with_status(204)
        .create();
    let mut command = pup_command(&server);
    command
        .args(["notebooks", "delete", "123"])
        .env("PUP_FILTER", ". == null");
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["data"],
        true
    );
    delete.assert();
    let mut server = mockito::Server::new();
    let delete = server
        .mock("DELETE", "/api/v1/notebooks/123")
        .with_status(403)
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "delete", "123"]);
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    delete.assert();
}

#[test]
fn guarded_edit_stdin_sources_require_approval_before_consuming_input() {
    for args in [
        vec!["--file-json", "-"],
        vec!["--base", "-", "--", "old", "new"],
    ] {
        let mut server = mockito::Server::new();
        let post = server.mock("POST", Matcher::Any).expect(0).create();
        let mut command = local_pup_command();
        command
            .env("PUP_MOCK_SERVER", server.url())
            .args(["--no-agent", "notebooks", "edit", "123"])
            .args(&args);
        for key in ["DD_AUTO_APPROVE", "DD_CLI_AUTO_APPROVE", "PUP_AUTO_APPROVE"] {
            command.env_remove(key);
        }
        let output = finish_with_stdin(command, b"yes\nMust not be confirmation");
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("requires --yes"));
        post.assert();
    }
}

#[test]
fn guarded_edit_valid_first_and_invalid_second_operation_sends_no_request() {
    let mut server = mockito::Server::new();
    let post = server.mock("POST", Matcher::Any).expect(0).create();
    let get = server.mock("GET", Matcher::Any).expect(0).create();
    let input = json!({"operations":[
        {"op":"edit","data":{"old_text":"one","new_text":"two"}},
        {"op":"edit","data":{"old_text":"two","new_text":42}},
    ]});
    let mut command = pup_command(&server);
    command.args(["notebooks", "edit", "123", "--file-json", "-"]);
    let output = finish_with_stdin(command, &serde_json::to_vec(&input).unwrap());
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("operation 1 data.new_text must be a string"),
        "{error}"
    );
    post.assert();
    get.assert();
}

#[test]
fn guarded_inline_edits_preserve_multiline_unicode_dashes_and_noop_text() {
    for (old, new) in [
        ("héllo\n世界", "γειά\n🌍"),
        ("- old", "--new"),
        ("unchanged", "unchanged"),
    ] {
        let mut server = mockito::Server::new();
        let resource =
            json!({"data":{"type":"notebooks","id":"123","attributes":{"markdown":new}}});
        let post = server
            .mock("POST", "/api/v2/notebooks/123/content")
            .match_body(Matcher::Json(json!({"operations":[{"op":"edit","data":{
                "old_text":old,"new_text":new,"expected_match_count":1,
            }}]})))
            .with_header("content-type", "application/vnd.api+json")
            .with_body(resource.to_string())
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "edit", "123", "--", old, new]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["data"], resource["data"]);
        post.assert();
    }
}

#[test]
fn guarded_inline_edits_read_advisory_revision_from_stdin() {
    let mut server = mockito::Server::new();
    let revision = "123e4567-e89b-12d3-a456-426614174456";
    let post = server
        .mock("POST", "/api/v2/notebooks/123/content")
        .match_body(Matcher::Json(json!({"operations":[{"op":"edit","data":{
            "old_text":"old","new_text":"new","expected_match_count":1,
        }}],"document_revision":revision})))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"data":{"type":"notebooks","id":"123","attributes":{"markdown":"new"}}}"#)
        .create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "edit",
        "123",
        "--base",
        "-",
        "--",
        "old",
        "new",
    ]);
    let output = finish_with_stdin(
        command,
        format!("---\ndocument_revision: {revision}\n---\n# Saved\n").as_bytes(),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    post.assert();
}

#[test]
fn guarded_prose_edits_send_one_lenient_request_with_optional_scope_and_revision() {
    let revision = "123e4567-e89b-12d3-a456-426614174456";
    let updated = "---\nid: '123'\n---\n# Updated\n";
    for (flags, count, section, revision) in [
        (vec![], 1, None, None),
        (vec!["--expect", "1"], 1, None, None),
        (vec!["--expect", "2"], 2, None, None),
        (vec!["--section", "sec_1"], 1, Some("sec_1"), None),
        (vec!["--revision", revision], 1, None, Some(revision)),
    ] {
        let mut server = mockito::Server::new();
        let mut body = json!({"operations":[{"op":"edit","data":{
            "old_text":"- pending", "new_text":"", "expected_match_count":count,
        }}]});
        if let Some(section) = section {
            body["operations"][0]["scope"] = json!({"type":"notebook_sections","id":section});
        }
        if let Some(revision) = revision {
            body["document_revision"] = json!(revision);
        }
        let post = server
            .mock("POST", "/api/v2/notebooks/123/content")
            .match_header("content-type", "application/json")
            .match_header("accept", "text/markdown")
            .match_header("prefer", "handling=lenient")
            .match_body(Matcher::Json(body))
            .with_header("content-type", "text/markdown")
            .with_body(updated)
            .create();
        let reads = server.mock("GET", Matcher::Any).expect(0).create();
        let mut command = pup_command(&server);
        command
            .args(["notebooks", "edit", "123", "--output", "markdown"])
            .args(&flags)
            .args(["--", "- pending", ""]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{flags:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, updated.as_bytes());
        post.assert();
        reads.assert();
    }
}

#[test]
fn guarded_inline_edits_read_revision_from_exported_yaml() {
    let mut server = mockito::Server::new();
    let revision = "123e4567-e89b-12d3-a456-426614174456";
    let path =
        std::env::temp_dir().join(format!("pup-notebook-edit-base-{}.md", std::process::id()));
    std::fs::write(
        &path,
        format!("\u{feff}---\n{{document_revision: '{revision}'}}\n---\n# Saved\n"),
    )
    .unwrap();
    let edits = json!([
        {"op":"edit","data":{"old_text":"one", "new_text":"three", "expected_match_count":2},
         "scope":{"type":"notebook_sections", "id":"sec_1"}},
    ]);
    let post = server
        .mock("POST", "/api/v2/notebooks/123/content")
        .match_header("accept", "application/vnd.api+json")
        .match_header("prefer", "handling=lenient")
        .match_body(Matcher::Json(
            json!({"operations":edits, "document_revision":revision}),
        ))
        .with_status(200)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"data":{"type":"notebooks","id":"123","attributes":{"markdown":"three"}}}"#)
        .create();
    let reads = server.mock("GET", Matcher::Any).expect(0).create();
    let mut command = pup_command(&server);
    command
        .args(["notebooks", "edit", "123", "--base"])
        .arg(&path)
        .args([
            "--section",
            "sec_1",
            "--expect",
            "2",
            "--jq",
            ".data.attributes.markdown",
            "--",
            "one",
            "three",
        ]);
    let output = command.output().unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(payload["status"], "success");
    assert_eq!(payload["data"], "three");
    post.assert();
    reads.assert();
}

#[test]
fn guarded_edit_invalid_inputs_fail_before_network() {
    let mut server = mockito::Server::new();
    let posts = server.mock("POST", Matcher::Any).expect(0).create();
    let reads = server.mock("GET", Matcher::Any).expect(0).create();
    for args in [
        vec!["--file", "edits.json"],
        vec!["--file", "edits.json", "--", "old", "new"],
    ] {
        let output = pup_command(&server)
            .args(["notebooks", "edit", "123"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("unexpected argument '--file'"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    for (args, input, expected) in [
        (vec!["--", "", "new"], "", "OLD text must not be empty"),
        (
            vec!["--base", "-", "--", "old", "new"],
            "",
            "YAML mapping frontmatter",
        ),
        (
            vec!["--base", "-", "--", "old", "new"],
            "---\n[one, two]\n---\n",
            "YAML mapping frontmatter",
        ),
        (
            vec!["--revision", "bad", "--", "old", "new"],
            "",
            "document revision",
        ),
        (
            vec!["--file-json", "-"],
            "{\"operations\":[]}",
            "at least one operation",
        ),
        (
            vec!["--file-json", "-"],
            "not json",
            "failed to parse content operations JSON",
        ),
        (
            vec!["--file-json", "-"],
            r#"[{"old_text":"old","new_text":"new"}]"#,
            "must be an object containing operations[]",
        ),
        (
            vec!["--file-json", "-"],
            r#"{"operations":[{"op":"edit","data":{"old_text":"old","new_text":"new"},"scope":{"type":"notebooks","id":"other"}}]}"#,
            "notebook ID must match",
        ),
        (
            vec!["--output", "markdown", "--jq", ".", "--", "old", "new"],
            "",
            "--jq requires structured",
        ),
    ] {
        let mut command = pup_command(&server);
        command.args(["notebooks", "edit", "123"]).args(args);
        let output = finish_with_stdin(command, input.as_bytes());
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    posts.assert();
    reads.assert();
}

#[test]
fn guarded_edit_failures_do_not_retry_or_replace_the_document() {
    for (status, content_type, response, expected, section) in [
        (
            409,
            "application/vnd.api+json",
            r#"{"errors":[{"code":"match_count_mismatch","detail":"expected 1 exact match, found 0"}]}"#,
            "match_count_mismatch",
            None,
        ),
        (
            409,
            "application/vnd.api+json",
            r#"{"errors":[{"code":"scope_not_found","detail":"requested section is unavailable"}]}"#,
            "scope_not_found",
            Some("missing"),
        ),
        (
            404,
            "application/vnd.api+json",
            r#"{"errors":[{"detail":"notebook not found"}]}"#,
            "notebook not found",
            None,
        ),
        (
            412,
            "application/vnd.api+json",
            r#"{"errors":[{"detail":"precondition failed"}]}"#,
            "precondition failed",
            None,
        ),
        (
            422,
            "application/vnd.api+json",
            r#"{"errors":[{"detail":"invalid edit"}]}"#,
            "invalid edit",
            None,
        ),
        (
            500,
            "application/vnd.api+json",
            r#"{"errors":[{"detail":"internal edit error"}]}"#,
            "internal edit error",
            None,
        ),
        (
            503,
            "text/html",
            "<html>temporarily unavailable</html>",
            "temporarily unavailable",
            None,
        ),
        (
            204,
            "application/vnd.api+json",
            "",
            "server returned a successful status",
            None,
        ),
    ] {
        let mut server = mockito::Server::new();
        let mut body = json!({"operations":[{"op":"edit","data":{
            "old_text":"old","new_text":"new","expected_match_count":1,
        }}]});
        if let Some(section) = section {
            body["operations"][0]["scope"] = json!({"type":"notebook_sections","id":section});
        }
        let post = server
            .mock("POST", "/api/v2/notebooks/123/content")
            .match_header("prefer", "handling=lenient")
            .match_body(Matcher::Json(body))
            .with_status(status)
            .with_header("content-type", content_type)
            .with_body(response)
            .create();
        let reads = server.mock("GET", Matcher::Any).expect(0).create();
        let replacement = server.mock("PATCH", Matcher::Any).expect(0).create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "edit", "123"]);
        if let Some(section) = section {
            command.args(["--section", section]);
        }
        command.args(["--", "old", "new"]);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{status}: {error}");
        post.assert();
        reads.assert();
        replacement.assert();
    }
}

#[test]
fn json_create_accepts_a_document_h1_without_an_explicit_title() {
    let mut server = mockito::Server::new();
    let markdown = "# Notes\n\n# Notes\n\nBody with `code` and **formatting**.\n";
    let input = json!({"data":{"type":"notebooks","attributes":{"markdown":markdown}}});
    let response = json!({"data":{"type":"notebooks","id":"123","attributes":{"title":"Notes","markdown":markdown}}});
    let create = server
        .mock("POST", "/api/v2/notebooks")
        .match_header("content-type", "application/vnd.api+json")
        .match_header("prefer", "handling=lenient")
        .match_body(Matcher::Json(input.clone()))
        .with_status(201)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(response.to_string())
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "create", "--file-json", "-", "--no-envelope"]);
    let output = finish_with_stdin(command, &serde_json::to_vec(&input).unwrap());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        response
    );
    create.assert();
}

#[test]
fn explicit_title_carries_frontmatter_and_leaves_h1_parsing_to_the_api() {
    let mut server = mockito::Server::new();
    let revision = "123e4567-e89b-12d3-a456-426614174456";
    let body = "# A \\*literal\\* `code`\r\n\r\n# A second H1\r\n\r\nBody.\r\n";
    let markdown = format!("---\nid: 'old'\ncreated_by: Ada\ntitle: Legacy\ntags: [prod]\ntime: {{live_span: 4h}}\ndocument_revision: {revision}\nwarnings: []\nmodified: yesterday\n---\n{body}");
    let create = server
        .mock("POST", "/api/v2/notebooks")
        .match_header("content-type", "application/vnd.api+json")
        .match_body(Matcher::Json(
            json!({"data":{"type":"notebooks","attributes":{
                "title":"A *literal* `code`", "markdown":body, "tags":["prod"],
                "time":{"live_span":"4h"}, "document_revision":revision
            }}}),
        ))
        .with_status(201)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"data":{"type":"notebooks","id":"123"}}"#)
        .create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "create",
        "--title",
        "A *literal* `code`",
        "--",
        &markdown,
    ]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    create.assert();
}

#[test]
fn explicit_title_conflicts_preserve_api_guidance_without_retry_or_rewrite() {
    let detail =
        "title conflicts with the Markdown document title. Supply matching titles or omit title.";
    for action in ["create", "replace"] {
        for format in ["json", "markdown"] {
            let mut server = mockito::Server::new();
            let (method, path) = if action == "create" {
                ("POST", "/api/v2/notebooks")
            } else {
                ("PATCH", "/api/v2/notebooks/123")
            };
            let mut body = json!({"data":{"type":"notebooks","attributes":{"title":"Explicit", "markdown":"# Different\n\nBody"}}});
            if action == "replace" {
                body["data"]["id"] = "123".into();
            }
            let write = server.mock(method, path)
                .match_body(Matcher::Json(body))
                .with_status(422)
                .with_header("content-type", "application/vnd.api+json")
                .with_body(json!({"errors":[{"status":"422","code":"invalid_attribute","detail":detail,"source":{"pointer":"/data/attributes/title"}}]}).to_string())
                .expect(1).create();
            let reads = server.mock("GET", Matcher::Any).expect(0).create();
            let content_write = server
                .mock("POST", "/api/v2/notebooks/123/content")
                .expect(0)
                .create();
            let mut command = pup_command(&server);
            command.args(["notebooks", action]);
            if action == "replace" {
                command.arg("123");
            }
            command.args([
                "--title",
                "Explicit",
                "--output",
                format,
                "--",
                "# Different\n\nBody",
            ]);
            let output = command.output().unwrap();
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(error.contains(detail), "{error}");
            write.assert();
            reads.assert();
            content_write.assert();
        }
    }
}

#[test]
fn json_create_requires_markdown_and_validates_an_optional_title_before_any_request() {
    let mut server = mockito::Server::new();
    let create = server.mock("POST", Matcher::Any).expect(0).create();
    for attributes in [
        json!({}),
        json!({"title": "Notes"}),
        json!({"title": 42, "markdown": "# Body"}),
        json!({"title": null, "markdown": "# Body"}),
        json!({"title": "Notes", "markdown": 42}),
    ] {
        let mut command = pup_command(&server);
        command.args(["notebooks", "create", "--file-json", "-"]);
        let input = json!({"data": {"type": "notebooks", "attributes": attributes}});
        let output = finish_with_stdin(command, &serde_json::to_vec(&input).unwrap());
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("string"), "{error}");
    }
    create.assert();
}

#[test]
fn json_create_accepts_empty_title_and_markdown_strings() {
    let mut server = mockito::Server::new();
    let input = json!({"data": {"type": "notebooks", "attributes": {"title": "", "markdown": ""}}});
    let create = server
        .mock("POST", "/api/v2/notebooks")
        .match_body(Matcher::Json(input.clone()))
        .with_status(201)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            r##"{"data":{"type":"notebooks","id":"123","attributes":{"title":"","markdown":"# "}}}"##,
        )
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "create", "--file-json", "-"]);
    let output = finish_with_stdin(command, &serde_json::to_vec(&input).unwrap());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    create.assert();
}

#[test]
fn explicit_title_flags_preserve_empty_strings_and_whitespace() {
    for title in ["", "  Padded title  "] {
        for action in ["create", "update", "replace"] {
            let mut server = mockito::Server::new();
            let mut input = json!({"data":{"type":"notebooks","attributes":{"title":title}}});
            let (method, path) = if action == "create" {
                ("POST", "/api/v2/notebooks")
            } else {
                input["data"]["id"] = "123".into();
                ("PATCH", "/api/v2/notebooks/123")
            };
            if action != "update" {
                input["data"]["attributes"]["markdown"] = "".into();
            }
            let write = server
                .mock(method, path)
                .match_header("content-type", "application/vnd.api+json")
                .match_body(Matcher::Json(input))
                .with_header("content-type", "application/vnd.api+json")
                .with_body(
                    json!({"data":{"type":"notebooks","id":"123","attributes":{"title":title}}})
                        .to_string(),
                )
                .create();
            let mut command = pup_command(&server);
            command.args(["notebooks", action]);
            if action != "create" {
                command.arg("123");
            }
            command.args(["--title", title]);
            if action == "replace" {
                command.args(["--", ""]);
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            write.assert();
        }
    }
}

#[test]
fn missing_create_titles_preserve_api_guidance_without_retry() {
    let detail = "A title is required when creating a notebook. Add a leading H1 to markdown or supply title.";
    for markdown in ["", "Body without a title", "# \n\nBody"] {
        for json_input in [false, true] {
            let mut server = mockito::Server::new();
            let input = json!({"data":{"type":"notebooks","attributes":{"markdown":markdown}}});
            let create = server.mock("POST", "/api/v2/notebooks")
                .match_body(if json_input { Matcher::Json(input.clone()) } else { Matcher::Exact(markdown.into()) })
                .with_status(422).with_header("content-type", "application/vnd.api+json")
                .with_body(json!({"errors":[{"status":"422","code":"invalid_attribute","detail":detail,"source":{"pointer":"/data/attributes/title"}}]}).to_string())
                .expect(1).create();
            let mut command = pup_command(&server);
            command.args(["notebooks", "create"]);
            let output = if json_input {
                command.args(["--file-json", "-"]);
                finish_with_stdin(command, &serde_json::to_vec(&input).unwrap())
            } else {
                command.args(["--", markdown]).output().unwrap()
            };
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert!(String::from_utf8_lossy(&output.stderr).contains(detail));
            create.assert();
        }
    }
}

#[test]
fn create_with_title_preserves_literal_frontmatter_fences() {
    for markdown in [
        "---\n---\n# Body",
        "---\n42\n---\n# Body",
        "---\ntitle: Body text\n",
    ] {
        let mut server = mockito::Server::new();
        let create = server
            .mock("POST", "/api/v2/notebooks")
            .match_header("content-type", "application/vnd.api+json")
            .match_body(Matcher::Json(json!({"data":{"type":"notebooks","attributes":{"title":"Notes","markdown":markdown}}})))
            .with_status(201)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(r#"{"data":{"type":"notebooks","id":"123"}}"#)
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "create", "--title", "Notes", "--", markdown]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        create.assert();
    }
    let mut server = mockito::Server::new();
    let create = server.mock("POST", Matcher::Any).expect(0).create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "create",
        "--title",
        "Notes",
        "--",
        "---\n{title: Broken\n---\n# Body",
    ]);
    let output = command.output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("invalid notebook Markdown YAML frontmatter"));
    create.assert();
}

#[test]
fn document_render_errors_preserve_api_details_without_fallback_advice() {
    for output_format in ["json", "markdown"] {
        for (action, method, path) in [
            ("get", "GET", "/api/v2/notebooks/123"),
            ("create", "POST", "/api/v2/notebooks"),
            ("replace", "POST", "/api/v2/notebooks/123/content"),
            ("append", "POST", "/api/v2/notebooks/123/content"),
        ] {
            let mut server = mockito::Server::new();
            let request = server
                .mock(method, path)
                .with_status(500)
                .with_header("content-type", "application/vnd.api+json")
                .with_body(r#"{"errors":[{"status":"500","detail":"Unable to render the notebook as Markdown"}]}"#)
                .expect(1)
                .create();
            let mut command = pup_command(&server);
            command.args(["notebooks", action, "--output", output_format]);
            if action != "create" {
                command.arg("123");
            }
            if action != "get" {
                command.args(["--", "# Body"]);
            }
            let output = command.output().unwrap();
            assert!(!output.status.success());
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(
                error.contains("Unable to render the notebook as Markdown"),
                "{error}"
            );
            assert!(!error.contains("use --output json"), "{error}");
            assert!(!error.contains("after the write"), "{error}");
            assert!(!error.contains("succeeded"), "{error}");
            request.assert();
        }
    }
}

#[test]
fn remove_clears_content_and_returns_the_notebook_without_deleting_it() {
    for scoped in [false, true] {
        for output_format in ["json", "markdown"] {
            for json_input in [false, true] {
                let mut server = mockito::Server::new();
                let mut input = json!({"operations":[{"op":"remove"}]});
                if scoped {
                    input["operations"][0]["scope"] =
                        json!({"type":"notebook_sections","id":"sec_1"});
                }
                let resource = json!({"data":{"type":"notebooks","id":"123","attributes":{"title":"Kept","tags":["team:notes"],"markdown":"# Kept"}}});
                let markdown = "---\nid: '123'\ntags: [team:notes]\n---\n# Kept";
                let accept = if output_format == "markdown" {
                    "text/markdown"
                } else {
                    "application/vnd.api+json"
                };
                let write = server
                    .mock("POST", "/api/v2/notebooks/123/content")
                    .match_header("content-type", "application/json")
                    .match_header("accept", accept)
                    .match_header("prefer", "handling=lenient")
                    .match_query(Matcher::Missing)
                    .match_body(Matcher::Json(input.clone()))
                    .with_status(200)
                    .with_header("content-type", accept)
                    .with_body(if output_format == "markdown" {
                        markdown.to_string()
                    } else {
                        resource.to_string()
                    })
                    .expect(1)
                    .create();
                let reads = server.mock("GET", Matcher::Any).expect(0).create();
                let deletes = server.mock("DELETE", Matcher::Any).expect(0).create();
                let patches = server.mock("PATCH", Matcher::Any).expect(0).create();
                let mut command = pup_command(&server);
                command.args(["notebooks", "remove", "123", "--output", output_format]);
                let output = if json_input {
                    command.args(["--file-json", "-"]);
                    finish_with_stdin(command, &serde_json::to_vec(&input).unwrap())
                } else {
                    if scoped {
                        command.args(["--section", "sec_1"]);
                    }
                    // remove must not interpret stdin as replacement content.
                    finish_with_stdin(command, b"unrelated piped input")
                };
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                if output_format == "markdown" {
                    assert_eq!(output.stdout, markdown.as_bytes());
                } else {
                    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                    assert_eq!(value["data"], resource["data"]);
                }
                write.assert();
                reads.assert();
                deletes.assert();
                patches.assert();
            }
        }
    }
}

#[test]
fn content_operations_validate_json_and_preserve_explicit_context() {
    for action in ["append", "replace", "remove"] {
        let mut server = mockito::Server::new();
        let mut operation = json!({"op":action,"scope":{"type":"notebooks","id":"123"}});
        if action != "remove" {
            operation["data"] = json!({"markdown":"---\ntitle: Ignored\n---\n# Body\n"});
        }
        let input = json!({"operations":[operation],"document_revision":"123e4567-e89b-12d3-a456-426614174456","reasoning":{"explanation":"Requested change"}});
        let (title, markdown) = match action {
            "replace" => ("Body", "# Body\n"),
            "append" => ("Preserved", "# Preserved\n\n# Body\n"),
            _ => ("Preserved", "# Preserved\n"),
        };
        let resource = json!({"data":{"type":"notebooks","id":"123","attributes":{"title":title,"markdown":markdown}}});
        let write = server
            .mock("POST", "/api/v2/notebooks/123/content")
            .match_header("content-type", "application/json")
            .match_header("prefer", "handling=lenient")
            .match_query(Matcher::Missing)
            .match_body(Matcher::Json(input.clone()))
            .with_header("content-type", "application/vnd.api+json")
            .with_body(resource.to_string())
            .expect(1)
            .create();
        let reads = server.mock("GET", Matcher::Any).expect(0).create();
        let patches = server.mock("PATCH", Matcher::Any).expect(0).create();
        let mut command = pup_command(&server);
        command.args(["notebooks", action, "123", "--file-json", "-"]);
        let output = finish_with_stdin(command, &serde_json::to_vec(&input).unwrap());
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["data"], resource["data"]);
        for bad in [
            json!({"data":{"type":"notebook_content_fragments","attributes":{"markdown":"x"}}}),
            json!({"data":{"type":"notebook_sections","id":"sec","attributes":{"markdown":"## x"}}}),
            json!({"operations":[{"op":"edit","data":{"old_text":"x","new_text":"y"}}]}),
            json!({"operations":[{"op":action,"scope":null}]}),
            json!({"operations":[{"op":action,"data":{}}]}),
            json!({"operations":[{"op":action,"data":{"markdown":"x"},"scope":{"type":"notebooks","id":"other"}}]}),
            json!({"operations":[operation.clone(),operation.clone()]}),
        ] {
            let mut command = pup_command(&server);
            command.args(["notebooks", action, "123", "--file-json", "-"]);
            let output = finish_with_stdin(command, &serde_json::to_vec(&bad).unwrap());
            assert!(!output.status.success(), "accepted {bad}");
            assert!(output.stdout.is_empty());
        }
        for args in [
            vec!["--file-json", "-", "--section", "sec"],
            vec!["--section", ""],
        ] {
            let mut command = pup_command(&server);
            command.args(["notebooks", action, "123"]).args(args);
            let output = finish_with_stdin(command, &serde_json::to_vec(&input).unwrap());
            assert!(!output.status.success());
        }
        write.assert();
        reads.assert();
        patches.assert();
    }
}

#[test]
fn replacement_with_explicit_title_keeps_the_combined_document_write() {
    let mut server = mockito::Server::new();
    let write=server.mock("PATCH","/api/v2/notebooks/123")
        .match_header("content-type","application/vnd.api+json").match_header("prefer","handling=lenient")
        .match_body(Matcher::Json(json!({"data":{"type":"notebooks","id":"123","attributes":{"title":"Renamed","markdown":"# Original\n\n# Body\n"}}})))
        .with_header("content-type","application/vnd.api+json")
        .with_body(r##"{"data":{"type":"notebooks","id":"123","attributes":{"title":"Renamed","markdown":"# Renamed\n\n# Body\n"}}}"##).create();
    let post = server.mock("POST", Matcher::Any).expect(0).create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "replace",
        "123",
        "--title",
        "Renamed",
        "--",
        "# Original\n\n# Body\n",
    ]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    write.assert();
    post.assert();
}

#[test]
fn canonical_edit_operations_preserve_literal_text_order_and_context() {
    let mut server = mockito::Server::new();
    let literal = "---\ntitle: literal\n---\n# Replacement\n\n";
    let input = json!({
        "document_revision":"123e4567-e89b-12d3-a456-426614174456",
        "reasoning":{"explanation":"Apply requested prose corrections"},
        "operations":[
            {"op":"edit","scope":{"type":"notebooks","id":"123"},"data":{"old_text":"old","new_text":literal}},
            {"op":"edit","scope":{"type":"notebook_sections","id":"sec_1"},"data":{"old_text":"pending","new_text":"","expected_match_count":2}},
        ]
    });
    let write = server
        .mock("POST", "/api/v2/notebooks/123/content")
        .match_header("content-type", "application/json")
        .match_header("accept", "application/vnd.api+json")
        .match_header("prefer", "handling=lenient")
        .match_query(Matcher::Missing)
        .match_body(Matcher::Json(input.clone()))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            json!({"data":{"type":"notebooks","id":"123","attributes":{"markdown":literal}}})
                .to_string(),
        )
        .expect(2)
        .create();
    let reads = server.mock("GET", Matcher::Any).expect(0).create();
    let old_endpoint = server
        .mock("POST", "/api/v2/notebooks/123/content/edits")
        .expect(0)
        .create();
    let path = std::env::temp_dir().join(format!(
        "pup-notebook-edit-operations-{}.json",
        std::process::id()
    ));
    let bytes = serde_json::to_vec(&input).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    for source in [std::path::Path::new("-"), path.as_path()] {
        let mut command = pup_command(&server);
        command
            .args(["notebooks", "edit", "123", "--file-json"])
            .arg(source);
        let output = if source == std::path::Path::new("-") {
            finish_with_stdin(command, &bytes)
        } else {
            command.output().unwrap()
        };
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::remove_file(path).unwrap();
    for (bad, expected) in [
        (
            json!({"data":{"type":"notebook_content_edits","attributes":{"edits":[{"old_text":"old","new_text":"new"}]}}}),
            "operations array",
        ),
        (
            json!({"operations":[{"op":"edit","data":{"old_text":"a","new_text":"b"}},{"op":"append","data":{"markdown":"c"}}]}),
            "operation 1 op must be",
        ),
        (
            json!({"operations":vec![json!({"op":"edit","data":{"old_text":"a","new_text":"b"}});101]}),
            "at most 100",
        ),
        (
            json!({"operations":[{"op":"edit","data":{"old_text":"a","new_text":"b","expected_match_count":0}}]}),
            "positive integer",
        ),
    ] {
        let mut command = pup_command(&server);
        command.args(["notebooks", "edit", "123", "--file-json", "-"]);
        let output = finish_with_stdin(command, &serde_json::to_vec(&bad).unwrap());
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{error}");
    }
    write.assert();
    reads.assert();
    old_endpoint.assert();
}

#[test]
fn strict_content_writes_request_api_validation_and_preserve_api_results() {
    for action in ["create", "replace", "append", "edit", "remove"] {
        let input = match action {
            "create" => {
                json!({"data":{"type":"notebooks","attributes":{"title":"Notes","markdown":"# Notes\nBody"}}})
            }
            "edit" => {
                json!({"operations":[{"op":"edit","data":{"old_text":"old","new_text":"new"}}]})
            }
            "remove" => json!({"operations":[{"op":"remove"}]}),
            _ => json!({"operations":[{"op":action,"data":{"markdown":"Body"}}]}),
        };
        let (path, content_type) = if action == "create" {
            ("/api/v2/notebooks", "application/vnd.api+json")
        } else {
            ("/api/v2/notebooks/123/content", "application/json")
        };
        for output_format in ["json", "markdown"] {
            for rejected in [false, true] {
                let mut server = mockito::Server::new();
                // Strict validation can still report unchanged invalid widgets.
                let saved = json!({"data":{"type":"notebooks","id":"123","attributes":{}},
                    "meta":{"warnings":[{"code":"invalid_widget","message":"Previously saved invalid widget","meta":{"widget_id":"existing-widget"}}]}});
                let failure = json!({"errors":[{"status":"422","code":"invalid_widget","detail":"requests must not be empty"}]}).to_string();
                let accept = if output_format == "markdown" {
                    "text/markdown"
                } else {
                    "application/vnd.api+json"
                };
                let response = if rejected {
                    failure
                } else if output_format == "markdown" {
                    "# Saved\n".to_string()
                } else {
                    saved.to_string()
                };
                let write = server
                    .mock("POST", path)
                    .match_header("prefer", "handling=strict")
                    .match_header("content-type", content_type)
                    .match_header("accept", accept)
                    .match_body(Matcher::Json(input.clone()))
                    .with_status(if rejected { 422 } else { 200 })
                    .with_header(
                        "content-type",
                        if rejected {
                            "application/vnd.api+json"
                        } else {
                            accept
                        },
                    )
                    .with_body(response)
                    .expect(1)
                    .create();
                let reads = server.mock("GET", Matcher::Any).expect(0).create();
                let mut command = pup_command(&server);
                command.args(["notebooks", action]);
                if action != "create" {
                    command.arg("123");
                }
                command.args(["--strict", "--output", output_format, "--file-json", "-"]);
                let result = finish_with_stdin(command, &serde_json::to_vec(&input).unwrap());
                assert_eq!(
                    result.status.code(),
                    Some(if rejected { 1 } else { 0 }),
                    "{action}: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                if rejected {
                    assert!(result.stdout.is_empty());
                    assert!(
                        String::from_utf8_lossy(&result.stderr).contains("invalid_widget"),
                        "{}",
                        String::from_utf8_lossy(&result.stderr)
                    );
                } else if output_format == "json" {
                    assert!(String::from_utf8_lossy(&result.stdout).contains("invalid_widget"));
                } else {
                    assert_eq!(result.stdout, b"# Saved\n");
                }
                write.assert();
                reads.assert();
            }
        }
    }
}

#[test]
fn strict_markdown_create_and_inline_edits_select_strict_handling() {
    for (args, expected_body, content_type) in [
        (
            vec!["create", "--file", "-"],
            "# Notes\nBody".to_string(),
            "text/markdown",
        ),
        (
            vec!["replace", "123", "--", "Body"],
            json!({"operations":[{"op":"replace","data":{"markdown":"Body"}}]}).to_string(),
            "application/json",
        ),
        (
            vec!["append", "123", "--", "Body"],
            json!({"operations":[{"op":"append","data":{"markdown":"Body"}}]}).to_string(),
            "application/json",
        ),
        (
            vec!["edit", "123", "--", "old", "new"],
            json!({"operations":[{"op":"edit","data":{"old_text":"old","new_text":"new","expected_match_count":1}}]})
                .to_string(),
            "application/json",
        ),
        (
            vec!["remove", "123"],
            json!({"operations":[{"op":"remove"}]}).to_string(),
            "application/json",
        ),
    ] {
        let mut server = mockito::Server::new();
        let write = server
            .mock(
                "POST",
                if args[0] == "create" {
                    "/api/v2/notebooks"
                } else {
                    "/api/v2/notebooks/123/content"
                },
            )
            .match_header("prefer", "handling=strict")
            .match_header("content-type", content_type)
            .match_body(expected_body.as_str())
            .with_header("content-type", "application/vnd.api+json")
            .with_body(r#"{"data":{"type":"notebooks","id":"123","attributes":{}}}"#)
            .expect(1)
            .create();
        let mut command = pup_command(&server);
        command
            .args(["notebooks", args[0], "--strict"])
            .args(&args[1..]);
        let output = finish_with_stdin(command, b"# Notes\nBody");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        write.assert();
    }
}

#[test]
fn strict_is_not_a_widget_update_option() {
    let output = local_pup_command()
        .args([
            "notebooks",
            "widgets",
            "update",
            "123",
            "widget_abc",
            "--strict",
            "--file",
            "widget.json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unexpected argument '--strict'"));
}

#[test]
fn metadata_updates_reject_mismatched_or_nonstring_resource_ids() {
    let mut server = mockito::Server::new();
    let patch = server.mock("PATCH", Matcher::Any).expect(0).create();
    for id in [json!("other"), json!(123), Value::Null, json!("")] {
        let mut command = pup_command(&server);
        command.args(["notebooks", "update", "123", "--file", "-"]);
        let input = json!({"data":{"type":"notebooks","id":id,"attributes":{"title":"Renamed"}}});
        let output = finish_with_stdin(command, input.to_string().as_bytes());
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("data.id must match notebook ID"));
    }
    patch.assert();
}

#[test]
fn notebook_search_alias_preserves_filter_values_and_reports_truncation() {
    let mut server = mockito::Server::new();
    let search = server
        .mock("GET", "/api/v2/notebooks/search")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("query".into(), "incident".into()),
            Matcher::UrlEncoded("filter[metadata.type]".into(), "Threat Hunting".into()),
            Matcher::UrlEncoded("filter[tags]".into(), "team:Platform Engineering".into()),
            Matcher::UrlEncoded("page[size]".into(), "1".into()),
        ]))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"data":[{"type":"notebooks","id":"123"}],"meta":{"total":2}}"#)
        .expect(2)
        .create();
    for verb in ["search", "list"] {
        let mut command = pup_command(&server);
        command.args([
            "notebooks",
            verb,
            "--query",
            "incident",
            "--filter",
            "metadata.type:Threat Hunting",
            "--filter",
            "tags:team:Platform Engineering",
            "--limit",
            "1",
        ]);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["data"][0]["id"], "123");
        assert_eq!(value["meta"]["total"], 2);
        assert_eq!(value["metadata"]["truncated"], true);
        assert_eq!(value["metadata"]["command"], "notebooks search");
    }
    search.assert();
}

#[test]
fn notebook_search_rejects_missing_or_invalid_totals() {
    for meta in [
        Value::Null,
        json!({}),
        json!({"total":"2"}),
        json!({"total":-1}),
    ] {
        let mut server = mockito::Server::new();
        let search = server
            .mock("GET", "/api/v2/notebooks/search")
            .match_query(Matcher::Any)
            .with_body(json!({"data":[{"id":"123"}],"meta":meta}).to_string())
            .create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "search"]);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("valid meta.total"));
        search.assert();
    }
}

#[test]
fn section_reads_use_resource_endpoints_and_encode_ids() {
    for (args, path, resource) in [
        (
            vec!["sections", "123"],
            "/api/v2/notebooks/123/sections",
            json!([{"type":"notebook_sections","id":"sec_1"}]),
        ),
        (
            vec!["sections", "list", "123"],
            "/api/v2/notebooks/123/sections",
            json!([{"type":"notebook_sections","id":"sec_1"}]),
        ),
        (
            vec!["sections", "get", "123", "sec_1"],
            "/api/v2/notebooks/123/sections/sec_1",
            json!({"type":"notebook_sections","id":"sec_1"}),
        ),
        (
            vec!["sections", "get", "123/other", "sec/a b?"],
            "/api/v2/notebooks/123%2Fother/sections/sec%2Fa%20b%3F",
            json!({"type":"notebook_sections","id":"sec/a b?"}),
        ),
    ] {
        let mut server = mockito::Server::new();
        let get = server
            .mock("GET", path)
            .match_query(Matcher::Missing)
            .match_header("prefer", Matcher::Missing)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(json!({"data":resource}).to_string())
            .create();
        let mut command = pup_command(&server);
        command.arg("notebooks").args(args);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"],
            resource
        );
        get.assert();
    }
    let mut server = mockito::Server::new();
    let get = server
        .mock("GET", "/api/v2/notebooks/123/sections/sec_1")
        .match_header("accept", "text/markdown")
        .match_header("prefer", Matcher::Missing)
        .with_header("content-type", "text/markdown")
        .with_body("## Evidence\nBody\n")
        .create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "get",
        "123",
        "--section",
        "sec_1",
        "--output",
        "markdown",
    ]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"## Evidence\nBody\n");
    get.assert();
}

#[test]
fn section_diff_uses_the_scoped_endpoint_and_labels_live_to_supplied_changes() {
    let mut server = mockito::Server::new();
    let get = server
        .mock("GET", "/api/v2/notebooks/123/sections/sec_1")
        .match_header("accept", "text/markdown")
        .match_header("prefer", Matcher::Missing)
        .with_header("content-type", "text/markdown")
        .with_body("# Before\n")
        .create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "diff",
        "123",
        "--section",
        "sec_1",
        "--",
        "# After\n",
    ]);
    let output = command.output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "--- notebook:123/sections/sec_1\n+++ supplied\n@@ -1 +1 @@\n-# Before\n+# After\n"
    );
    get.assert();
}

#[test]
fn warnings_survive_without_widget_context_or_a_known_code() {
    let warnings = json!([
        {"code":"invalid_widget","message":"Widget needs attention"},
        {"code":"future_warning","message":"Keep this message"},
        {"code":"future_unstructured"},
    ]);
    for mode in ["json", "markdown", "legacy-id"] {
        let mut server = mockito::Server::new();
        let markdown = format!(
            "---\n{}\n---\n# Notes\n",
            json!({"id":"123","warnings":warnings})
        );
        let response = json!({"data":{"type":"notebooks","id":"123","attributes":{"markdown":"# Notes\n"}},"meta":{"warnings":warnings}});
        let mut mock = server.mock(
            if mode == "legacy-id" { "POST" } else { "GET" },
            if mode == "legacy-id" {
                "/api/v2/notebooks"
            } else {
                "/api/v2/notebooks/123"
            },
        );
        mock = if mode == "markdown" {
            mock.with_header("content-type", "text/markdown")
                .with_body(&markdown)
        } else {
            mock.with_header("content-type", "application/vnd.api+json")
                .with_body(response.to_string())
        };
        let request = mock.create();
        let mut command = pup_command(&server);
        if mode == "legacy-id" {
            command.args(["notebooks", "create", "--markdown", "--", "# Notes"]);
        } else {
            command.args(["notebooks", "get", "123", "--output", mode]);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let summaries = if mode == "json" {
            let value: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(value["meta"]["warnings"], warnings);
            assert_eq!(value["metadata"]["warnings"].as_array().unwrap().len(), 3);
            value["metadata"]["warnings"].to_string()
        } else {
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                if mode == "markdown" {
                    markdown.as_str()
                } else {
                    "123\n"
                }
            );
            String::from_utf8(output.stderr).unwrap()
        };
        for message in [
            "Widget needs attention",
            "Keep this message",
            "future_unstructured",
        ] {
            assert!(summaries.contains(message), "{summaries}");
        }
        assert!(!summaries.contains("widgets get"));
        request.assert();
    }
}

#[test]
fn malformed_response_frontmatter_keeps_output_and_reports_warning_parse_failure() {
    let mut server = mockito::Server::new();
    let markdown = "---\nid: [broken\n---\n# Notes\n";
    let get = server
        .mock("GET", "/api/v2/notebooks/123")
        .with_header("content-type", "text/markdown")
        .with_body(markdown)
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "get", "123", "--output", "markdown"]);
    let output = command.output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, markdown.as_bytes());
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not read notebook warnings"));
    get.assert();
}

#[test]
fn strict_title_replacement_requests_content_validation() {
    let mut server = mockito::Server::new();
    let patch = server.mock("PATCH", "/api/v2/notebooks/123")
        .match_header("prefer", "handling=strict")
        .match_body(Matcher::Json(json!({"data":{"type":"notebooks","id":"123","attributes":{"title":"Renamed","markdown":"Body"}}})))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(r#"{"data":{"type":"notebooks","id":"123"}}"#).create();
    let mut command = pup_command(&server);
    command.args([
        "notebooks",
        "replace",
        "123",
        "--strict",
        "--title",
        "Renamed",
        "--",
        "Body",
    ]);
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    patch.assert();
}

fn private_policy_document() -> Value {
    json!({"data":{"type":"restriction_policy","id":"notebook:98765","attributes":{
        "bindings":[{"relation":"editor","principals":["user:user-42"]}]
    }}})
}

fn mock_private_create_start(server: &mut mockito::Server) -> [mockito::Mock; 2] {
    [
        server
            .mock("GET", "/api/v2/current_user")
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":{"attributes":{"uuid":"user-42"}}}"#)
            .create(),
        server
            .mock("POST", "/api/v2/notebooks")
            .match_body(Matcher::Json(
                json!({"data":{"type":"notebooks","attributes":{"title":"","markdown":""}}}),
            ))
            .with_status(201)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(r#"{"data":{"type":"notebooks","id":"98765"}}"#)
            .create(),
    ]
}

#[test]
fn private_create_default_json_initializes_title_only_and_file_content() {
    let file = std::env::temp_dir().join(format!("pup-private-notes-{}.md", std::process::id()));
    std::fs::write(&file, "# Secret\nBody").unwrap();
    for from_file in [false, true] {
        let mut server = mockito::Server::new();
        let start = mock_private_create_start(&mut server);
        let policy = server
            .mock("POST", "/api/v2/restriction_policy/notebook:98765")
            .match_header("accept", "application/json")
            .with_header("content-type", "application/json")
            .with_body(private_policy_document().to_string())
            .create();
        let response = json!({"data":{"type":"notebooks","id":"98765","attributes":{"title":"Secret","markdown":if from_file { "# Secret\nBody" } else { "# Secret\n" }}}});
        let patch = server.mock("PATCH", "/api/v2/notebooks/98765")
            .match_body(if from_file { Matcher::Exact("# Secret\nBody".into()) } else {
                Matcher::Json(json!({"data":{"type":"notebooks","id":"98765","attributes":{"title":"Secret","markdown":""}}}))
            })
            .match_header("accept", "application/vnd.api+json")
            .with_header("content-type", "application/vnd.api+json")
            .with_body(response.to_string()).create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "create", "--private"]);
        if from_file {
            command.arg("--file").arg(&file);
        } else {
            command.args(["--title", "Secret"]);
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["status"], "success");
        assert_eq!(value["data"], response["data"]);
        for mock in start {
            mock.assert();
        }
        policy.assert();
        patch.assert();
    }
    std::fs::remove_file(file).unwrap();
}

#[test]
fn private_create_accepts_a_markdown_export_with_source_identity_and_revision() {
    let mut server = mockito::Server::new();
    let markdown = "---\nid: '123'\ndocument_revision: 123e4567-e89b-12d3-a456-426614174456\ntags: [team:platform]\n---\n# Secret\nBody\n";
    let source = server
        .mock("GET", "/api/v2/notebooks/123")
        .match_header("accept", "text/markdown")
        .match_header("prefer", Matcher::Missing)
        .with_header("content-type", "text/markdown")
        .with_body(markdown)
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "get", "123", "--output", "markdown"]);
    let exported = command.output().unwrap();
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    assert_eq!(exported.stdout, markdown.as_bytes());
    source.assert();

    let start = mock_private_create_start(&mut server);
    let policy = server
        .mock("POST", "/api/v2/restriction_policy/notebook:98765")
        .match_body(Matcher::Json(private_policy_document()))
        .with_header("content-type", "application/json")
        .with_body(private_policy_document().to_string())
        .create();
    let response = json!({"data":{"type":"notebooks","id":"98765","attributes":{
        "title":"Secret", "markdown":"# Secret\nBody\n", "tags":["team:platform"]
    }}});
    let initialize = server
        .mock("PATCH", "/api/v2/notebooks/98765")
        .match_header("content-type", "text/markdown")
        .match_header("prefer", "handling=lenient")
        .match_body(markdown)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(response.to_string())
        .create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "create", "--private", "--file", "-"]);
    let output = finish_with_stdin(command, &exported.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "success");
    assert_eq!(value["data"], response["data"]);
    for mock in start {
        mock.assert();
    }
    policy.assert();
    initialize.assert();
}

#[test]
fn private_create_rejected_empty_creates_only_warn_when_the_outcome_is_uncertain() {
    for status in [400, 401, 403, 404, 422, 429, 500, 408] {
        let mut server = mockito::Server::new();
        let user = server
            .mock("GET", "/api/v2/current_user")
            .with_header("content-type", "application/json")
            .with_body(r#"{"data":{"attributes":{"uuid":"user-42"}}}"#)
            .create();
        let create = server
            .mock("POST", "/api/v2/notebooks")
            .with_status(status)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(r#"{"errors":[{"detail":"create rejected"}]}"#)
            .create();
        let policy = server
            .mock(
                "POST",
                Matcher::Regex("^/api/v2/restriction_policy/".into()),
            )
            .expect(0)
            .create();
        let content = server.mock("PATCH", Matcher::Any).expect(0).create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "create", "--private", "--title", "Secret"]);
        let output = command.output().unwrap();
        let expected_exit = if status == 429 {
            if cfg!(unix) {
                429 % 256
            } else {
                429
            }
        } else {
            1
        };
        assert_eq!(output.status.code(), Some(expected_exit));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("create rejected"), "{error}");
        assert_eq!(
            error.contains("may have been created"),
            matches!(status, 500 | 408),
            "{status}: {error}"
        );
        user.assert();
        create.assert();
        policy.assert();
        content.assert();
    }
}

#[test]
fn private_create_redirected_policy_acknowledgment_cannot_release_content() {
    let mut server = mockito::Server::new();
    let start = mock_private_create_start(&mut server);
    let policy = server
        .mock("POST", "/api/v2/restriction_policy/notebook:98765")
        .with_status(302)
        .with_header("location", "/login")
        .create();
    let login = server
        .mock("GET", "/login")
        .with_header("content-type", "text/html")
        .with_body("<html>Sign in</html>")
        .create();
    let cleanup = server
        .mock("DELETE", "/api/v1/notebooks/98765")
        .with_status(204)
        .create();
    let content = server.mock("PATCH", Matcher::Any).expect(0).create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "create", "--private", "--", "# Secret"]);
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("restriction policy response content type"),
        "{error}"
    );
    assert!(
        error.contains("cleanup request returned a successful status"),
        "{error}"
    );
    for mock in start {
        mock.assert();
    }
    policy.assert();
    login.assert();
    cleanup.assert();
    content.assert();
}

#[test]
fn private_create_initialization_errors_keep_the_id_and_recovery_commands() {
    for (status, content_type, response) in [
        (
            400,
            "application/vnd.api+json",
            r#"{"errors":[{"detail":"invalid content"}]}"#,
        ),
        (
            500,
            "application/vnd.api+json",
            r#"{"errors":[{"detail":"initialization outcome unknown"}]}"#,
        ),
        (200, "text/html", "<html>Unexpected response</html>"),
        (200, "application/vnd.api+json", "invalid JSON"),
    ] {
        let mut server = mockito::Server::new();
        let start = mock_private_create_start(&mut server);
        let policy = server
            .mock("POST", "/api/v2/restriction_policy/notebook:98765")
            .with_header("content-type", "application/json")
            .with_body(private_policy_document().to_string())
            .create();
        let patch = server
            .mock("PATCH", "/api/v2/notebooks/98765")
            .with_status(status)
            .with_header("content-type", content_type)
            .with_body(response)
            .create();
        let cleanup = server.mock("DELETE", Matcher::Any).expect(0).create();
        let mut command = pup_command(&server);
        command.args(["notebooks", "create", "--private", "--", "# Secret"]);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("initialization could not be confirmed"),
            "{error}"
        );
        assert!(!error.contains("failed to initialize"), "{error}");
        for command in ["get", "replace", "update", "delete"] {
            assert!(
                error.contains(&format!("pup notebooks {command} 98765")),
                "{error}"
            );
        }
        for mock in start {
            mock.assert();
        }
        policy.assert();
        patch.assert();
        cleanup.assert();
    }
}

#[test]
fn private_create_uncertain_policy_and_cleanup_do_not_claim_an_unrestricted_notebook() {
    let mut server = mockito::Server::new();
    let start = mock_private_create_start(&mut server);
    let policy = server
        .mock("POST", "/api/v2/restriction_policy/notebook:98765")
        .with_status(503)
        .with_body(r#"{"errors":["policy outcome unknown"]}"#)
        .create();
    let cleanup = server
        .mock("DELETE", "/api/v1/notebooks/98765")
        .with_status(500)
        .with_body(r#"{"errors":["cleanup outcome unknown"]}"#)
        .create();
    let content = server.mock("PATCH", Matcher::Any).expect(0).create();
    let mut command = pup_command(&server);
    command.args(["notebooks", "create", "--private", "--title", "Secret"]);
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    for text in [
        "existence and restriction state are unknown",
        "no requested content",
        "pup notebooks delete 98765",
        "policy outcome unknown",
        "cleanup outcome unknown",
    ] {
        assert!(
            error.to_lowercase().contains(&text.to_lowercase()),
            "{error}"
        );
    }
    assert!(!error.contains("unrestricted"), "{error}");
    for mock in start {
        mock.assert();
    }
    policy.assert();
    cleanup.assert();
    content.assert();
}
