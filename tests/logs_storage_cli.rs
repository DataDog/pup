//! `logs list` and `logs query` share `logs search`'s `auto` storage default.
// Release executables compile out the PUP_MOCK_SERVER override used here.
#![cfg(debug_assertions)]

#[path = "support/idp_cli.rs"]
mod support;

use mockito::{Matcher, Server};
use support::{payload, pup};

#[test]
fn list_and_query_try_flex_by_default() {
    for subcommand in ["list", "query"] {
        let mut server = Server::new();
        let flex = server
            .mock("POST", "/api/v2/logs/events/search")
            .match_query(Matcher::Any)
            .match_body(Matcher::Regex(r#""storage_tier":"flex""#.to_string()))
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": [], "meta": {"page": {}}}"#)
            .expect(1)
            .create();
        payload(pup(&server, &["logs", subcommand, "--query", "*"]));
        flex.assert();
    }
}

const SEARCH_PATH: &str = "/api/v2/logs/events/search";
const AGGREGATE_PATH: &str = "/api/v2/logs/analytics/aggregate";
const FALLBACK_WARNING_PREFIX: &str = "Flex log storage is unavailable";

/// Flex rejects the request (403) and the indexed-logs retry succeeds.
fn mock_flex_fallback(server: &mut Server, path: &str) -> (mockito::Mock, mockito::Mock) {
    let flex = server
        .mock("POST", path)
        .match_query(Matcher::Any)
        .match_body(Matcher::Regex(r#""storage_tier":"flex""#.to_string()))
        .with_status(403)
        .with_header("content-type", "application/json")
        .with_body(r#"{"errors": ["Flex storage forbidden"]}"#)
        .expect(1)
        .create();
    let indexed = server
        .mock("POST", path)
        .match_query(Matcher::Any)
        .with_header("content-type", "application/json")
        .with_body(r#"{"data": [], "meta": {"page": {}}}"#)
        .expect(1)
        .create();
    (flex, indexed)
}

#[test]
fn search_and_aggregate_report_flex_fallback_in_metadata_warnings() {
    for (path, subcommand) in [(SEARCH_PATH, "search"), (AGGREGATE_PATH, "aggregate")] {
        let mut server = Server::new();
        let (flex, indexed) = mock_flex_fallback(&mut server, path);
        let body = payload(pup(&server, &["logs", subcommand, "--query", "*"]));
        flex.assert();
        indexed.assert();
        let warnings = body["metadata"]["warnings"]
            .as_array()
            .unwrap_or_else(|| panic!("logs {subcommand}: missing metadata.warnings: {body}"));
        assert_eq!(warnings.len(), 1, "logs {subcommand}: {body}");
        let warning = warnings[0].as_str().unwrap();
        assert!(warning.starts_with(FALLBACK_WARNING_PREFIX), "{warning}");
        assert!(warning.contains("retention"), "{warning}");
    }
}

#[test]
fn flex_fallback_warning_goes_to_stderr_without_envelope() {
    for (path, subcommand) in [(SEARCH_PATH, "search"), (AGGREGATE_PATH, "aggregate")] {
        let mut server = Server::new();
        let (flex, indexed) = mock_flex_fallback(&mut server, path);
        let output = pup(
            &server,
            &["--no-envelope", "logs", subcommand, "--query", "*"],
        );
        flex.assert();
        indexed.assert();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let body = payload(output);
        assert!(body.get("metadata").is_none(), "raw body expected: {body}");
        let warning_lines = stderr
            .lines()
            .filter(|line| line.starts_with(&format!("warning: {FALLBACK_WARNING_PREFIX}")))
            .count();
        assert_eq!(warning_lines, 1, "logs {subcommand} stderr: {stderr}");
    }
}

#[test]
fn search_and_aggregate_without_fallback_add_no_warnings() {
    for (path, subcommand) in [(SEARCH_PATH, "search"), (AGGREGATE_PATH, "aggregate")] {
        let mut server = Server::new();
        let flex = server
            .mock("POST", path)
            .match_query(Matcher::Any)
            .match_body(Matcher::Regex(r#""storage_tier":"flex""#.to_string()))
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": [], "meta": {"page": {}}}"#)
            .expect(1)
            .create();
        let output = pup(&server, &["logs", subcommand, "--query", "*"]);
        flex.assert();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let body = payload(output);
        assert!(
            body["metadata"].get("warnings").is_none(),
            "logs {subcommand}: {body}"
        );
        assert!(
            !stderr.contains(FALLBACK_WARNING_PREFIX),
            "logs {subcommand} stderr: {stderr}"
        );
    }
}
