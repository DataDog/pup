//! End-to-end tests for PII redaction through the real `pup` binary:
//! `--enable-pii-redaction`, `PUP_ENABLE_PII_REDACTION`, and `enable_pii_redaction: true`
//! in `config.yaml`, verifying JSON, YAML, table alignment, CSV, TSV, `--jq`, and `pup format`.
// Release executables compile out the PUP_MOCK_SERVER override used here.
#![cfg(debug_assertions)]

#[path = "support/idp_cli.rs"]
mod support;

use mockito::{Matcher, Mock, Server};
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Output, Stdio};
use support::{payload, pup};

fn pii_logs_body() -> Value {
    json!({
        "data": [
            {
                "id": "log-1",
                "type": "log",
                "attributes": {
                    "service": "checkout",
                    "status": "info",
                    "message": "refund to jane.doe@example.com card 4111 1111 1111 1111 phone +44 20 7946 0958",
                    "password": "super-secret-password"
                }
            },
            {
                "id": "log-2",
                "type": "log",
                "attributes": {
                    "service": "auth",
                    "status": "ok",
                    "message": "healthcheck passed"
                }
            }
        ],
        "meta": {"page": {"after": "cursor-next-123"}}
    })
}

fn mock_logs(server: &mut Server) -> Mock {
    server
        .mock("POST", "/api/v2/logs/events/search")
        .match_query(Matcher::Any)
        .with_header("content-type", "application/json")
        .with_body(pii_logs_body().to_string())
        .create()
}

fn run(server: &Server, args: &[&str]) -> (String, String) {
    let output: Output = pup(server, args);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(output.status.success(), "{stderr}");
    (stdout, stderr)
}

fn assert_no_pii_leaked(text: &str) {
    for secret in [
        "jane.doe@example.com",
        "4111 1111 1111 1111",
        "+44 20 7946 0958",
        "super-secret-password",
    ] {
        assert!(!text.contains(secret), "{secret} leaked in output:\n{text}");
    }
}

#[test]
fn disabled_by_default_leaves_output_unredacted() {
    let mut server = Server::new();
    let request = mock_logs(&mut server);
    let body = payload(pup(&server, &["logs", "search", "--query", "*"]));
    let text = body.to_string();
    assert!(text.contains("jane.doe@example.com"));
    assert!(text.contains("super-secret-password"));
    request.assert();
}

#[test]
fn flag_redacts_json_yaml_table_csv_tsv_and_keeps_table_alignment() {
    let mut server = Server::new();
    let request = mock_logs(&mut server).expect(5);

    // JSON with envelope: PII redacted, envelope status/metadata and cursor preserved.
    let (json_out, _) = run(
        &server,
        &["--enable-pii-redaction", "logs", "search", "--query", "*"],
    );
    assert_no_pii_leaked(&json_out);
    let doc: Value = serde_json::from_str(&json_out).expect("valid JSON");
    assert_eq!(doc["status"], "success");
    assert_eq!(doc["metadata"]["command"], "logs search");
    assert_eq!(doc["metadata"]["count"], 2);
    assert_eq!(doc["metadata"]["next_cursor"], "cursor-next-123");
    assert_eq!(doc["data"][0]["attributes"]["service"], "checkout");

    // YAML with envelope.
    let (yaml_out, _) = run(
        &server,
        &[
            "--enable-pii-redaction",
            "logs",
            "search",
            "--query",
            "*",
            "--output",
            "yaml",
        ],
    );
    assert_no_pii_leaked(&yaml_out);
    let yaml_doc: Value = serde_norway::from_str(&yaml_out).expect("valid YAML");
    assert_eq!(yaml_doc["status"], "success");

    // Table: redacted AND every border/row line stays identically aligned.
    let (table_out, _) = run(
        &server,
        &[
            "--enable-pii-redaction",
            "logs",
            "search",
            "--query",
            "*",
            "--output",
            "table",
        ],
    );
    assert_no_pii_leaked(&table_out);
    let lines: Vec<&str> = table_out.lines().collect();
    assert!(lines.len() >= 5, "unexpected table:\n{table_out}");
    let width = lines[0].chars().count();
    for line in &lines {
        assert_eq!(
            line.chars().count(),
            width,
            "table alignment broken:\n{table_out}"
        );
    }
    let header_pipes: Vec<usize> = lines[1]
        .chars()
        .enumerate()
        .filter_map(|(i, c)| (c == '|').then_some(i))
        .collect();
    for row in lines
        .iter()
        .filter(|l| l.starts_with('|') && !l.starts_with("|-"))
    {
        let pipes: Vec<usize> = row
            .chars()
            .enumerate()
            .filter_map(|(i, c)| (c == '|').then_some(i))
            .collect();
        assert_eq!(
            pipes, header_pipes,
            "table column pipes shifted:\n{table_out}"
        );
    }

    // CSV and TSV.
    let (csv_out, _) = run(
        &server,
        &[
            "--enable-pii-redaction",
            "logs",
            "search",
            "--query",
            "*",
            "--output",
            "csv",
        ],
    );
    assert_no_pii_leaked(&csv_out);
    assert_eq!(csv_out.lines().count(), 3);

    let (tsv_out, _) = run(
        &server,
        &[
            "--enable-pii-redaction",
            "logs",
            "search",
            "--query",
            "*",
            "--output",
            "tsv",
        ],
    );
    assert_no_pii_leaked(&tsv_out);
    assert_eq!(tsv_out.lines().count(), 3);

    request.assert();
}

#[test]
fn jq_operates_on_redacted_values() {
    let mut server = Server::new();
    let request = mock_logs(&mut server);
    let body = payload(pup(
        &server,
        &[
            "--enable-pii-redaction",
            "logs",
            "search",
            "--query",
            "*",
            "--jq",
            r#".data[0].attributes.message | contains("jane.doe@example.com")"#,
        ],
    ));
    assert_eq!(
        body["data"], false,
        "--jq must not observe raw PII when redaction is enabled"
    );
    request.assert();
}

#[test]
fn config_file_enable_pii_redaction_redacts_output() {
    let mut server = Server::new();
    let request = mock_logs(&mut server);
    let cfg_dir = std::env::temp_dir().join(format!(
        "pup-pii-config-{}",
        server.host_with_port().replace(':', "-")
    ));
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(cfg_dir.join("config.yaml"), "enable_pii_redaction: true\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pup"))
        .args([
            "--read-only",
            "--output",
            "json",
            "logs",
            "search",
            "--query",
            "*",
        ])
        .env("PUP_NO_UPDATE_CHECK", "1")
        .env("PUP_MOCK_SERVER", server.url())
        .env("DD_ACCESS_TOKEN", "local-fixture-token")
        .env("DD_SITE", "datadoghq.com")
        .env("DD_TOKEN_STORAGE", "file")
        .env("PUP_CONFIG_DIR", &cfg_dir)
        .env_remove("PUP_ENABLE_PII_REDACTION")
        .env_remove("DD_ENABLE_PII_REDACTION")
        .output()
        .expect("execute pup");
    let _ = std::fs::remove_dir_all(&cfg_dir);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_no_pii_leaked(&stdout);
    let doc: Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(doc["status"], "success");
    assert_eq!(doc["data"][0]["attributes"]["service"], "checkout");
    request.assert();
}

#[test]
fn env_var_enables_pii_redaction() {
    let mut server = Server::new();
    let request = mock_logs(&mut server);
    let cfg_dir = std::env::temp_dir().join(format!(
        "pup-pii-env-{}",
        server.host_with_port().replace(':', "-")
    ));

    let output = Command::new(env!("CARGO_BIN_EXE_pup"))
        .args([
            "--read-only",
            "--output",
            "json",
            "logs",
            "search",
            "--query",
            "*",
        ])
        .env("PUP_NO_UPDATE_CHECK", "1")
        .env("PUP_MOCK_SERVER", server.url())
        .env("DD_ACCESS_TOKEN", "local-fixture-token")
        .env("DD_SITE", "datadoghq.com")
        .env("DD_TOKEN_STORAGE", "file")
        .env("PUP_CONFIG_DIR", &cfg_dir)
        .env("PUP_ENABLE_PII_REDACTION", "1")
        .output()
        .expect("execute pup");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_no_pii_leaked(&stdout);
    request.assert();
}

#[test]
fn format_command_redacts_piped_envelope_while_preserving_metadata() {
    let envelope = json!({
        "status": "success",
        "data": [{"email": "jane.doe@example.com", "service": "checkout"}],
        "metadata": {
            "command": "users list",
            "count": 1,
            "truncated": false
        }
    });

    let mut child = Command::new(env!("CARGO_BIN_EXE_pup"))
        .args(["--enable-pii-redaction", "format", "--output", "json"])
        .env("PUP_NO_UPDATE_CHECK", "1")
        .env("PUP_CONFIG_DIR", "/tmp/pup-pii-format-nonexistent")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn pup format");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(envelope.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("jane.doe@example.com"));
    let parsed: Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(parsed["status"], "success");
    assert_eq!(parsed["metadata"], envelope["metadata"]);
    assert_eq!(parsed["data"][0]["service"], "checkout");
}
