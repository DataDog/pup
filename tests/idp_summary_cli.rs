//! Run the actual CLI against a local UEG contract fixture.
// Release executables compile out the PUP_MOCK_SERVER override used here.
#![cfg(debug_assertions)]

#[path = "support/idp_cli.rs"]
mod support;

use mockito::{Matcher, Server};
use serde_json::json;
use support::{payload, pup};

#[test]
fn facets_preserve_null_counts_and_continuation() {
    let mut server = Server::new();
    let request = server
        .mock("GET", "/api/v2/idp/entity_graph/facets")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("query".into(), "kind:service".into()),
            Matcher::UrlEncoded("facets".into(), "owner".into()),
            Matcher::UrlEncoded("page[limit]".into(), "1".into()),
        ]))
        .with_header("content-type", "application/json")
        .with_body(
            json!({"data": [{"id": "facet", "type": "facet", "attributes": {
            "facet_name": "owner", "null_count": 1, "values": [{"value": "payments", "count": 2}]
        }}], "meta": {"page": {"next_cursor": "next"}}})
            .to_string(),
        )
        .create();
    let result = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "facets",
            "kind:service",
            "--facet",
            "owner",
            "--limit",
            "1",
        ],
    ));
    assert_eq!(result["results"][0]["null_count"], 1);
    assert_eq!(result["results"][0]["values"][0]["count"], 2);
    assert_eq!(result["page"]["next_cursor"], "next");
    assert_eq!(result["page"]["truncated"], true);
    request.assert();
}

#[test]
fn facets_bound_provider_responses_without_fabricating_a_cursor() {
    let mut server = Server::new();
    let response = json!({"data": [{"attributes": {
        "facet_name": "owner", "null_count": 9,
        "values": [{"value": "a", "count": 2}, {"value": "b", "count": 1}]
    }}]});
    let request = server
        .mock("GET", "/api/v2/idp/entity_graph/facets")
        .match_query(Matcher::Any)
        .with_header("content-type", "application/json")
        .with_body(response.to_string())
        .expect(2)
        .create();
    let args = [
        "idp",
        "entities",
        "facets",
        "kind:service",
        "--facet",
        "owner",
        "--limit",
        "1",
    ];
    let result = payload(pup(&server, &args));
    let data = &result["data"];
    assert_eq!(data["results"][0]["values"].as_array().unwrap().len(), 1);
    assert_eq!(data["results"][0]["values_returned"], 2);
    assert_eq!(data["results"][0]["values_truncated"], true);
    assert_eq!(data["results"][0]["null_count"], 9);
    assert!(data["page"]["next_cursor"].is_null());
    assert_eq!(result["metadata"]["truncated"], true);
    assert!(data["warnings"][0]
        .as_str()
        .unwrap()
        .contains("sampled locally"));
    let raw = payload(pup(
        &server,
        &[&["--no-envelope"][..], &args, &["--raw"]].concat(),
    ));
    assert_eq!(raw, response);
    request.assert();
}

#[test]
fn facets_reject_malformed_values_instead_of_reporting_empty_vocabulary() {
    let mut server = Server::new();
    let request = server
        .mock("GET", "/api/v2/idp/entity_graph/facets")
        .match_query(Matcher::Any)
        .with_header("content-type", "application/json")
        .with_body(r#"{"data":[{"attributes":{"facet_name":"owner"}}]}"#)
        .create();
    let output = pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "facets",
            "kind:service",
            "--facet",
            "owner",
        ],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("expected a values array"));
    request.assert();
}

#[test]
fn grouped_counts_use_jsonapi_and_ignore_the_legacy_agent_flag() {
    let mut server = Server::new();
    let request = server.mock("POST", "/api/v2/idp/entity_graph/aggregate")
        .match_header("content-type", "application/json")
        .match_body(Matcher::Json(json!({"data": {"attributes": {
            "query": "kind:service", "group_by": ["owner"],
            "metrics": [{"name": "count", "func": "count", "filter": "*"},
                {"name": "alerting", "func": "count", "filter": "alert_monitors_count:>0"}],
            "order_by": ["alerting:desc"], "pagination": {"limit": 25, "cursor": ""}
        }}})))
        .with_header("content-type", "application/json")
        .with_body(json!({"data": [{"id": "payments", "type": "aggregate", "attributes": {
            "group": {"owner": "payments"}, "metrics": [{"name": "count", "value": 2}, {"name": "alerting", "value": 1}]
        }}, {"id": "missing", "type": "aggregate", "attributes": {
            "group": {"owner": null}, "metrics": [{"name": "count", "value": 1}, {"name": "alerting", "value": 0}]
        }}]}).to_string()).create();
    let result = payload(pup(
        &server,
        &[
            "--agent",
            "idp",
            "entities",
            "aggregate",
            "kind:service",
            "--group-by",
            "owner",
            "--count",
            "alerting=alert_monitors_count:>0",
            "--order-by",
            "alerting:desc",
        ],
    ));
    assert_eq!(result["data"]["results"][0]["metrics"][1]["value"], 1);
    assert!(result["data"]["results"][1]["group"]["owner"].is_null());
    assert_eq!(result["data"]["page"]["truncated"], false);
    request.assert();
}

#[test]
fn unsupported_summary_provider_is_an_error_not_an_empty_inventory() {
    let mut server = Server::new();
    let request = server
        .mock("GET", "/api/v2/idp/entity_graph/facets")
        .match_query(Matcher::Any)
        .with_status(400)
        .with_body("facets not supported for this provider")
        .create();
    let output = pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "facets",
            "kind:github.repository",
            "--facet",
            "name",
        ],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not supported"));
    request.assert();
}

#[test]
fn kind_counts_send_one_kindless_filter_and_flag_ambiguous_zeros() {
    let mut server = Server::new();
    let response = json!({"data": [
        {"id": "service", "type": "kind_count", "attributes": {"count": 3, "group_by": ["owner"]}},
        {"id": "datastore", "type": "kind_count", "attributes": {"count": 0, "group_by": ["owner"]}}
    ], "links": {"self": "/api/v2/idp/entity_graph/kind_counts"}});
    let request = server
        .mock("GET", "/api/v2/idp/entity_graph/kind_counts")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("query".into(), "lifecycle:production".into()),
            Matcher::UrlEncoded("kinds".into(), "service,datastore".into()),
            Matcher::UrlEncoded("group_by".into(), "owner".into()),
            Matcher::UrlEncoded("time[past]".into(), "24h".into()),
        ]))
        .with_header("content-type", "application/json")
        .with_body(response.to_string())
        .expect(4)
        .create();
    let args = [
        "idp",
        "entities",
        "count",
        "lifecycle:production",
        "--kind",
        "service",
        "--kind",
        "datastore",
        "--distinct",
        "owner",
        "--timeseries-interval",
        "24h",
    ];
    let result = payload(pup(&server, &args));
    let data = &result["data"];
    assert_eq!(
        data["results"],
        json!([
            {"kind": "service", "count": 3, "distinct": ["owner"]},
            {"kind": "datastore", "count": 0, "distinct": ["owner"]}
        ])
    );
    assert_eq!(data["query"]["filter"], "lifecycle:production");
    assert_eq!(result["metadata"]["count"], 2);
    let warnings = data["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0]
        .as_str()
        .unwrap()
        .contains("pup idp kinds describe datastore"));
    let raw = payload(pup(
        &server,
        &[&["--no-envelope"][..], &args, &["--raw"]].concat(),
    ));
    assert_eq!(raw, response);

    // The envelope keeps the warning when --jq selects only the rows.
    let rows = payload(pup(&server, &[&["--jq", ".results"][..], &args].concat()));
    assert_eq!(rows["data"][1]["count"], 0);
    assert_eq!(rows["metadata"]["warnings"], data["warnings"]);
    // A table has one row per kind, and prints the warning on stderr.
    let table = pup(&server, &[&args[..], &["--output", "table"]].concat());
    let stdout = String::from_utf8_lossy(&table.stdout);
    let stderr = String::from_utf8_lossy(&table.stderr);
    assert!(table.status.success(), "{stderr}");
    assert!(
        stdout
            .lines()
            .any(|line| line.contains("datastore") && line.contains('0')),
        "{stdout}"
    );
    assert!(!stdout.contains("fields}"), "{stdout}");
    assert!(stderr.contains("warning:"), "{stderr}");
    request.assert();
}

#[test]
fn kind_count_warnings_in_metadata_follow_pii_redaction() {
    let mut server = Server::new();
    let request = server
        .mock("GET", "/api/v2/idp/entity_graph/kind_counts")
        .match_query(Matcher::Any)
        .with_header("content-type", "application/json")
        .with_body(
            r#"{"data":[{"id":"4111111111111111","type":"kind_count","attributes":{"count":0}}]}"#,
        )
        .create();
    let result = payload(pup(
        &server,
        &[
            "--enable-pii-redaction",
            "idp",
            "entities",
            "count",
            "lifecycle:production",
            "--kind",
            "4111111111111111",
        ],
    ));
    let warning = result["metadata"]["warnings"][0].as_str().unwrap();
    assert!(warning.contains("counted 0"), "{warning}");
    assert!(!warning.contains("4111111111111111"), "{warning}");
    assert_eq!(result["metadata"]["warnings"], result["data"]["warnings"]);
    request.assert();
}

#[test]
fn kind_counts_reject_kind_scoped_filters_before_calling_ueg() {
    let mut server = Server::new();
    let request = server
        .mock("GET", "/api/v2/idp/entity_graph/kind_counts")
        .match_query(Matcher::Any)
        .expect(0)
        .create();
    let output = pup(
        &server,
        &[
            "idp",
            "entities",
            "count",
            "kind:service AND lifecycle:production",
            "--kind",
            "service",
        ],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("pass --kind service"));
    request.assert();
}

#[test]
fn kind_count_errors_name_the_failed_request() {
    let mut server = Server::new();
    let request = server
        .mock("GET", "/api/v2/idp/entity_graph/kind_counts")
        .match_query(Matcher::Any)
        .with_status(404)
        .with_header("content-type", "application/json")
        .with_body(
            r#"{"errors":[{"status":"404","title":"kind not supported: integration.unknown"}]}"#,
        )
        .create();
    let output = pup(
        &server,
        &["idp", "entities", "count", "--kind", "integration.unknown"],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to count Datadog entities"),
        "{stderr}"
    );
    assert!(stderr.contains("kind not supported"), "{stderr}");
    assert!(stderr.contains("passes --experimental"), "{stderr}");
    request.assert();
}

#[test]
fn kind_counts_send_the_experimental_opt_in_and_explain_hidden_kinds() {
    let mut server = Server::new();
    let opted_in = server
        .mock("GET", "/api/v2/idp/entity_graph/kind_counts")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("kinds".into(), "code_violation".into()),
            Matcher::UrlEncoded("experimental".into(), "true".into()),
        ]))
        .with_header("content-type", "application/json")
        .with_body(
            json!({"data": [
                {"id": "code_violation", "type": "kind_count", "attributes": {"count": 4}}
            ]})
            .to_string(),
        )
        .create();
    let result = payload(pup(
        &server,
        &[
            "idp",
            "entities",
            "count",
            "--kind",
            "code_violation",
            "--experimental",
        ],
    ));
    assert_eq!(
        result["data"]["results"],
        json!([{"kind": "code_violation", "count": 4}])
    );
    opted_in.assert();

    // UEG fails the whole request when it cannot see one of the kinds.
    let hidden = server
        .mock("GET", "/api/v2/idp/entity_graph/kind_counts")
        .match_query(Matcher::UrlEncoded(
            "kinds".into(),
            "service,code_violation".into(),
        ))
        .with_status(404)
        .with_header("content-type", "application/json")
        .with_body(r#"{"errors":[{"status":"404","title":"kind not supported: code_violation"}]}"#)
        .expect(2)
        .create();
    let output = pup(
        &server,
        &[
            "idp",
            "entities",
            "count",
            "--kind",
            "service,code_violation",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to count Datadog entities"),
        "{stderr}"
    );
    assert!(stderr.contains("One of the kinds"), "{stderr}");
    assert!(stderr.contains("passes --experimental"), "{stderr}");
    let output = pup(
        &server,
        &[
            "idp",
            "entities",
            "count",
            "--kind",
            "service,code_violation",
            "--experimental",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Passing --experimental did not make it visible"),
        "{stderr}"
    );
    hidden.assert();
}

#[test]
fn aggregate_formulas_are_sent_validated_and_returned_as_metrics() {
    let mut server = Server::new();
    let request = server
        .mock("POST", "/api/v2/idp/entity_graph/aggregate")
        .match_body(Matcher::Json(json!({"data": {"attributes": {
            "query": "kind:service", "group_by": ["team"],
            "metrics": [{"name": "count", "func": "count", "filter": "*"},
                {"name": "unowned", "func": "count", "filter": "_missing_:owner"}],
            "formulas": [{"name": "unowned_pct", "expression": "unowned * 100 / count"}],
            "order_by": ["unowned_pct:desc"], "pagination": {"limit": 25, "cursor": ""}
        }}})))
        .with_header("content-type", "application/json")
        .with_body(
            json!({"data": [{"id": "web", "type": "aggregate", "attributes": {
                "group": {"team": "web"}, "metrics": [{"name": "count", "value": 4},
                    {"name": "unowned", "value": 1}, {"name": "unowned_pct", "value": 25.0}]
            }}]})
            .to_string(),
        )
        .create();
    let args = [
        "idp",
        "entities",
        "aggregate",
        "kind:service",
        "--group-by",
        "team",
        "--count",
        "unowned=_missing_:owner",
        "--formula",
        "unowned_pct=unowned * 100 / count",
        "--order-by",
        "unowned_pct:desc",
    ];
    let result = payload(pup(&server, &args));
    assert_eq!(
        result["data"]["results"][0]["metrics"][2],
        json!({"name": "unowned_pct", "value": 25.0})
    );
    request.assert();

    let rejected = server
        .mock("POST", "/api/v2/idp/entity_graph/aggregate")
        .expect(0)
        .create();
    let mut bad = args;
    bad[9] = "unowned_pct=unowned * 100 / services";
    let output = pup(&server, &bad);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains(r#""services" is not a metric (count, unowned) or --group-by field"#));
    rejected.assert();
}
