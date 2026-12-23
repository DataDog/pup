//! End-to-end CLI tests for `pup dashboards widgets` on group-nested widgets.
// Release executables compile out the PUP_MOCK_SERVER override used here.
#![cfg(debug_assertions)]

use mockito::Server;
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

const DASHBOARD_JSON: &str = r#"{
    "id": "abc-123",
    "title": "Grouped Dashboard",
    "layout_type": "ordered",
    "widgets": [
        {
            "id": 10,
            "definition": {
                "type": "group",
                "title": "Core Metrics",
                "layout_type": "ordered",
                "widgets": [
                    {"id": 11, "definition": {"type": "timeseries", "title": "CPU", "requests": [{"q": "avg:system.cpu.user{*}"}]}},
                    {"id": 12, "definition": {"type": "note", "content": "Original"}}
                ]
            }
        }
    ]
}"#;

fn run_pup(server: &Server, args: &[&str], stdin_bytes: Option<&[u8]>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pup"));
    command
        .args(["--output", "json"])
        .args(args)
        .env("PUP_NO_UPDATE_CHECK", "1")
        .env("PUP_MOCK_SERVER", server.url())
        .env("DD_ACCESS_TOKEN", "local-fixture-token")
        .env("DD_SITE", "datadoghq.com")
        .env("DD_TOKEN_STORAGE", "file")
        .env(
            "PUP_CONFIG_DIR",
            std::env::temp_dir().join(format!(
                "pup-dashboards-widgets-{}",
                server.host_with_port().replace(':', "-")
            )),
        )
        .env_remove("PUP_FILTER")
        .env_remove("PUP_NO_ENVELOPE")
        .env_remove("PUP_READ_ONLY")
        .env_remove("DD_READ_ONLY")
        .env_remove("DD_CLI_READ_ONLY")
        .env_remove("DD_ORG")
        .env_remove("DD_API_KEY")
        .env_remove("DD_APP_KEY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(bytes) = stdin_bytes {
        command.stdin(Stdio::piped());
        let mut child = command.spawn().expect("spawn pup");
        child
            .stdin
            .as_mut()
            .expect("stdin pipe")
            .write_all(bytes)
            .expect("write stdin");
        child.wait_with_output().expect("wait pup")
    } else {
        command.output().expect("execute pup")
    }
}

fn json_payload(output: Output) -> Value {
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("stdout must be JSON")
}

#[test]
fn list_and_get_find_group_nested_widgets() {
    let mut server = Server::new();
    let _get = server
        .mock("GET", "/api/v1/dashboard/abc-123")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(DASHBOARD_JSON)
        .expect(2)
        .create();

    let listed = json_payload(run_pup(
        &server,
        &["dashboards", "widgets", "list", "abc-123"],
        None,
    ));
    let rows = listed["data"].as_array().expect("rows array");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["index"], 0);
    assert_eq!(rows[0]["id"], 10);
    assert!(rows[0].get("group_id").is_none());
    assert!(rows[1]["index"].is_null());
    assert_eq!(rows[1]["group_id"], 10);
    assert_eq!(rows[1]["group_index"], 0);
    assert_eq!(rows[1]["id"], 11);
    assert_eq!(rows[2]["group_id"], 10);
    assert_eq!(rows[2]["group_index"], 1);
    assert_eq!(rows[2]["id"], 12);

    let got = json_payload(run_pup(
        &server,
        &[
            "dashboards",
            "widgets",
            "get",
            "abc-123",
            "--widget-id",
            "12",
        ],
        None,
    ));
    assert_eq!(got["data"]["id"], 12);
    assert_eq!(got["data"]["definition"]["type"], "note");
    assert_eq!(got["data"]["definition"]["content"], "Original");
}

#[test]
fn update_and_remove_modify_group_nested_widgets_by_id() {
    let mut server = Server::new();
    let _get = server
        .mock("GET", "/api/v1/dashboard/abc-123")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(DASHBOARD_JSON)
        .expect(2)
        .create();
    let captured_update: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let captured_update_cb = Arc::clone(&captured_update);
    let put_update = server
        .mock("PUT", "/api/v1/dashboard/abc-123")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body_from_request(move |req| {
            let body: Value = serde_json::from_slice(req.body().unwrap()).unwrap();
            *captured_update_cb.lock().unwrap() = Some(body);
            DASHBOARD_JSON.as_bytes().to_vec()
        })
        .expect(1)
        .create();

    let updated = json_payload(run_pup(
        &server,
        &[
            "dashboards",
            "widgets",
            "update",
            "abc-123",
            "--widget-id",
            "12",
            "--file",
            "-",
        ],
        Some(br#"{"definition":{"type":"note","content":"Edited"}}"#),
    ));
    assert_eq!(updated["status"], "success");
    put_update.assert();
    let update_body = captured_update
        .lock()
        .unwrap()
        .clone()
        .expect("update PUT body captured");
    let update_top = update_body["widgets"].as_array().unwrap();
    assert_eq!(update_top.len(), 1);
    assert_eq!(update_top[0]["id"], 10);
    let update_children = update_top[0]["definition"]["widgets"].as_array().unwrap();
    let update_child_ids: Vec<i64> = update_children
        .iter()
        .map(|w| w["id"].as_i64().unwrap())
        .collect();
    assert_eq!(update_child_ids, vec![11, 12]);
    assert_eq!(update_children[1]["definition"]["type"], "note");
    assert_eq!(update_children[1]["definition"]["content"], "Edited");

    let captured_remove: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let captured_remove_cb = Arc::clone(&captured_remove);
    let put_remove = server
        .mock("PUT", "/api/v1/dashboard/abc-123")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body_from_request(move |req| {
            let body: Value = serde_json::from_slice(req.body().unwrap()).unwrap();
            *captured_remove_cb.lock().unwrap() = Some(body);
            DASHBOARD_JSON.as_bytes().to_vec()
        })
        .expect(1)
        .create();

    let removed = json_payload(run_pup(
        &server,
        &[
            "dashboards",
            "widgets",
            "remove",
            "abc-123",
            "--widget-id",
            "12",
        ],
        None,
    ));
    assert_eq!(removed["status"], "success");
    put_remove.assert();
    let remove_body = captured_remove
        .lock()
        .unwrap()
        .clone()
        .expect("remove PUT body captured");
    let remove_top = remove_body["widgets"].as_array().unwrap();
    assert_eq!(remove_top.len(), 1);
    assert_eq!(remove_top[0]["id"], 10);
    let remove_children = remove_top[0]["definition"]["widgets"].as_array().unwrap();
    let remove_child_ids: Vec<i64> = remove_children
        .iter()
        .map(|w| w["id"].as_i64().unwrap())
        .collect();
    assert_eq!(remove_child_ids, vec![11]);
}

#[test]
fn missing_nested_widget_id_returns_error() {
    let mut server = Server::new();
    let _get = server
        .mock("GET", "/api/v1/dashboard/abc-123")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(DASHBOARD_JSON)
        .expect(1)
        .create();

    let output = run_pup(
        &server,
        &[
            "dashboards",
            "widgets",
            "get",
            "abc-123",
            "--widget-id",
            "999",
        ],
        None,
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no widget with id 999 found in dashboard"),
        "unexpected stderr: {stderr}"
    );
}
