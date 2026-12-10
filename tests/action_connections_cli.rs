//! Both connection command paths must use the same request and error handling.
#![cfg(debug_assertions)]

use mockito::{Matcher, Server};
use serde_json::{json, Value};
use std::process::{Command, Output};

const CONNECTION_ID: &str = "00000000-0000-4000-8000-000000000001";
const DOMAINS: [&str; 2] = ["action", "workflows"];

fn run(server: &Server, args: &[&str], body: Option<&str>) -> Output {
    let dir = std::env::temp_dir().join(format!(
        "pup-action-connections-{}-{}",
        std::process::id(),
        server.host_with_port().replace(':', "-")
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_pup"));
    command.args(["--no-envelope", "--yes"]).args(args);
    if let Some(body) = body {
        let file = dir.join("request.json");
        std::fs::write(&file, body).unwrap();
        command.arg("--file").arg(file);
    }
    let output = command
        .env("PUP_NO_UPDATE_CHECK", "1")
        .env("PUP_MOCK_SERVER", server.url())
        .env("PUP_CONFIG_DIR", dir.join("config"))
        .env("DD_ACCESS_TOKEN", "connection-fixture-token")
        .env("DD_SITE", "datadoghq.com")
        .env("DD_TOKEN_STORAGE", "file")
        .env_remove("DD_ORG")
        .env_remove("DD_API_KEY")
        .env_remove("DD_APP_KEY")
        .env_remove("PUP_FILTER")
        .env_remove("DD_OUTPUT")
        .env_remove("PUP_OUTPUT")
        .env_remove("PUP_READ_ONLY")
        .env_remove("DD_READ_ONLY")
        .env_remove("DD_CLI_READ_ONLY")
        .output()
        .expect("execute pup");
    std::fs::remove_dir_all(dir).unwrap();
    output
}

fn request() -> Value {
    json!({"data":{"type":"action_connection","attributes":{
        "name":"Fixture connection",
        "integration":{"type":"AWS","credentials":{
            "type":"AWSAssumeRole","account_id":"123456789123","role":"FixtureRole"
        }}
    }}})
}

#[test]
fn both_paths_send_the_same_crud_requests() {
    let mut server = Server::new();
    let path = format!("/api/v2/actions/connections/{CONNECTION_ID}");
    let response = json!({"data":{"id":CONNECTION_ID,"type":"action_connection",
        "attributes":{"name":"Fixture connection","integration":{"type":"AWS"}}}});
    for domain in DOMAINS {
        for (verb, method) in [
            ("get", "GET"),
            ("create", "POST"),
            ("update", "PATCH"),
            ("delete", "DELETE"),
        ] {
            let body = matches!(verb, "create" | "update").then(request);
            let mock = server
                .mock(
                    method,
                    if verb == "create" {
                        "/api/v2/actions/connections"
                    } else {
                        &path
                    },
                )
                .match_header("authorization", "Bearer connection-fixture-token")
                .match_body(
                    body.clone()
                        .map(Matcher::Json)
                        .unwrap_or(Matcher::Exact(String::new())),
                )
                .with_status(match verb {
                    "create" => 201,
                    "delete" => 204,
                    _ => 200,
                })
                .with_header("content-type", "application/json")
                .with_body(if verb == "delete" {
                    String::new()
                } else {
                    response.to_string()
                })
                .create();
            let mut args = vec![domain, "connections", verb];
            if verb != "create" {
                args.push(CONNECTION_ID);
            }
            let output = run(
                &server,
                &args,
                body.as_ref().map(Value::to_string).as_deref(),
            );
            assert!(
                output.status.success(),
                "{domain} {verb}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            if verb != "delete" {
                assert_eq!(
                    serde_json::from_slice::<Value>(&output.stdout).unwrap(),
                    response
                );
            } else {
                assert!(String::from_utf8_lossy(&output.stderr).contains("deleted"));
            }
            mock.assert();
        }
    }
}

#[test]
fn both_paths_propagate_api_errors() {
    let mut server = Server::new();
    let mock = server
        .mock(
            "GET",
            format!("/api/v2/actions/connections/{CONNECTION_ID}").as_str(),
        )
        .with_status(403)
        .with_header("content-type", "application/json")
        .with_body(r#"{"errors":["Forbidden"]}"#)
        .expect(2)
        .create();
    for domain in DOMAINS {
        let output = run(
            &server,
            &[domain, "connections", "get", CONNECTION_ID],
            None,
        );
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("failed to get action connection"));
    }
    mock.assert();
}

#[test]
fn both_paths_reject_invalid_json_before_sending_requests() {
    let mut server = Server::new();
    let mocks =
        ["POST", "PATCH"].map(|method| server.mock(method, Matcher::Any).expect(0).create());
    for domain in DOMAINS {
        for verb in ["create", "update"] {
            let mut args = vec![domain, "connections", verb];
            if verb == "update" {
                args.push(CONNECTION_ID);
            }
            let output = run(&server, &args, Some("not json"));
            assert!(!output.status.success());
            assert!(String::from_utf8_lossy(&output.stderr).contains("failed to parse JSON"));
        }
    }
    for mock in mocks {
        mock.assert();
    }
}

#[test]
fn both_paths_enforce_read_only_for_writes() {
    let mut server = Server::new();
    let mocks = ["POST", "PATCH", "DELETE"]
        .map(|method| server.mock(method, Matcher::Any).expect(0).create());
    for domain in DOMAINS {
        for verb in ["create", "update", "delete"] {
            let mut args = vec!["--read-only", domain, "connections", verb];
            if verb != "create" {
                args.push(CONNECTION_ID);
            }
            let body = (verb != "delete").then(|| request().to_string());
            let output = run(&server, &args, body.as_deref());
            assert!(!output.status.success());
            assert!(String::from_utf8_lossy(&output.stderr).contains("blocked in read-only mode"));
        }
    }
    for mock in mocks {
        mock.assert();
    }
}

#[test]
fn both_paths_require_ids_and_request_files() {
    let server = Server::new();
    for domain in DOMAINS {
        for args in [
            vec![domain, "connections", "get"],
            vec![domain, "connections", "delete"],
            vec![domain, "connections", "create"],
            vec![domain, "connections", "update", CONNECTION_ID],
        ] {
            let output = run(&server, &args, None);
            assert_eq!(output.status.code(), Some(2));
            assert!(String::from_utf8_lossy(&output.stderr).contains("required arguments"));
        }
    }
}

#[test]
fn action_help_includes_connections_and_generated_commands() {
    let server = Server::new();
    let output = run(&server, &["action", "--help"], None);
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("connections"));
    assert!(help.contains("app-key-registrations"));
    let output = run(
        &server,
        &["action", "app-key-registrations", "list", "--help"],
        None,
    );
    assert!(output.status.success());
}
