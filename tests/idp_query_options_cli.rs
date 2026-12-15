//! Run the actual CLI against a local UEG contract fixture.
// Release executables compile out the PUP_MOCK_SERVER override used here.
#![cfg(debug_assertions)]

#[path = "support/idp_cli.rs"]
mod support;

use mockito::{Matcher, Server};
use serde_json::{json, Value};
use support::{payload, pup};

const ENTITIES_PATH: &str = "/api/v2/idp/entity_graph/entities";

fn entity_page(kind: &str, name: &str, next_cursor: &str) -> String {
    json!({"data": [{"type": kind, "id": format!("ref:{kind}:{name}"), "attributes": {
        "name": name, "owner": "payments", "updated_at": "2026-12-01T00:00:00Z"
    }}], "meta": {"page": {"next_cursor": next_cursor}}})
    .to_string()
}

fn my_teams(server: &mut Server, handles: &[&str]) -> mockito::Mock {
    let data: Vec<Value> = handles
        .iter()
        .map(|handle| json!({"type": "team", "id": handle, "attributes": {"handle": handle}}))
        .collect();
    server
        .mock("GET", "/api/v2/team")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("filter[me]".into(), "true".into()),
            Matcher::UrlEncoded("page[size]".into(), "100".into()),
            Matcher::UrlEncoded("page[number]".into(), "0".into()),
        ]))
        .with_header("content-type", "application/json")
        .with_body(json!({"data": data}).to_string())
        .create()
}

fn kind_schema(server: &mut Server, kind: &str, field: &str) -> mockito::Mock {
    server
        .mock(
            "GET",
            format!("/api/v2/idp/entity_graph/kinds/{kind}").as_str(),
        )
        .with_header("content-type", "application/json")
        .with_body(
            json!({"data": {"id": kind, "attributes": {"attribute_types": {
                "name": {"dataType": "string"}, field: {"dataType": "string"}
            }}}})
            .to_string(),
        )
        .create()
}

fn next_args(result: &Value) -> Vec<String> {
    serde_json::from_value(result["next_request"]["args"].clone()).expect("next_request args")
}

#[test]
fn owned_by_my_teams_scopes_queries_and_replays_the_resolved_owners() {
    let mut server = Server::new();
    let schema = kind_schema(&mut server, "service", "owner");
    let teams = my_teams(&mut server, &["web", "payments"]);
    let scoped = r#"kind:service AND (owner:"payments" OR owner:"web")"#;
    let entities = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::UrlEncoded("query".into(), scoped.into()))
        .with_header("content-type", "application/json")
        .with_body(entity_page("service", "checkout", "next"))
        .create();
    let result = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "list",
            "--filter-kind",
            "service",
            "--owned-by-my-teams",
        ],
    ));
    assert_eq!(result["query"]["query"], scoped);
    assert_eq!(result["query"]["owner_teams"], json!(["payments", "web"]));
    let args = next_args(&result);
    assert!(args.iter().any(|arg| arg == scoped), "{args:?}");
    assert!(
        !args.iter().any(|arg| arg == "--owned-by-my-teams"),
        "{args:?}"
    );
    schema.assert();
    teams.assert();
    entities.assert();
}

fn no_entity_query(server: &mut Server) -> mockito::Mock {
    server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::Any)
        .expect(0)
        .create()
}

#[test]
fn owned_by_my_teams_fails_before_querying_when_it_cannot_scope() {
    let mut server = Server::new();
    let _schema = kind_schema(&mut server, "service", "owner");
    let teams = my_teams(&mut server, &[]);
    let entities = no_entity_query(&mut server);
    let output = pup(
        &server,
        &[
            "idp",
            "entities",
            "query",
            "kind:service",
            "--owned-by-my-teams",
        ],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("found no teams for the current user"));
    teams.assert();
    entities.assert();

    // UEG answers an owner filter on a kind without that field with no rows.
    let mut server = Server::new();
    let schema = kind_schema(&mut server, "team", "handle");
    let teams = server
        .mock("GET", "/api/v2/team")
        .match_query(Matcher::Any)
        .expect(0)
        .create();
    let entities = no_entity_query(&mut server);
    let output = pup(
        &server,
        &[
            "idp",
            "entities",
            "query",
            "kind:team",
            "--owned-by-my-teams",
        ],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("has no owner field"));
    schema.assert();
    teams.assert();
    entities.assert();
}

#[test]
fn semantic_search_sends_one_ranked_request_and_says_so() {
    let mut server = Server::new();
    let entities = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded(
                "query".into(),
                "kind:ai_skill AND triage flaky tests".into(),
            ),
            Matcher::UrlEncoded("free_text_match".into(), "semantic".into()),
            Matcher::UrlEncoded("page[limit]".into(), "10".into()),
        ]))
        .with_header("content-type", "application/json")
        .with_body(entity_page("ai_skill", "flaky-test-triage", ""))
        .create();
    let args = [
        "--no-envelope",
        "idp",
        "entities",
        "query",
        "kind:ai_skill AND triage flaky tests",
        "--free-text-match",
        "semantic",
        "--limit",
        "10",
    ];
    let result = payload(pup(&server, &args));
    assert_eq!(result["count"], 1);
    assert!(result["next_request"].is_null());
    assert_eq!(result["page"]["stop_reason"], "ranked_results");
    assert!(result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|warning| warning.as_str().unwrap().contains("ranked by relevance")));

    for extra in [["--cursor", "next"], ["--order-by", "name"]] {
        let output = pup(&server, &[&args[..], &extra[..]].concat());
        assert!(!output.status.success(), "{extra:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("--free-text-match semantic"),
            "{extra:?}"
        );
    }
    entities.assert();
}

#[test]
fn similarity_order_and_iso_timestamps_are_sent_and_replayed() {
    let mut server = Server::new();
    let entities = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("query".into(), "kind:service AND paymnts".into()),
            Matcher::UrlEncoded("free_text_match".into(), "fuzzy".into()),
            Matcher::UrlEncoded("order_by".into(), "_similarity:desc".into()),
            Matcher::UrlEncoded("feature[timestamp_format]".into(), "iso".into()),
        ]))
        .with_header("content-type", "application/json")
        .with_body(entity_page("service", "payments", "next"))
        .create();
    let result = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "query",
            "kind:service AND paymnts",
            "--free-text-match",
            "fuzzy",
            "--order-by",
            "_similarity:desc",
            "--timestamp-format",
            "iso",
            "--field",
            "name,updated_at",
        ],
    ));
    assert_eq!(result["query"]["timestamp_format"], "iso");
    assert_eq!(
        result["results"][0]["fields"]["updated_at"],
        "2026-12-01T00:00:00Z"
    );
    let args = next_args(&result).join(" ");
    assert!(args.contains("--order-by _similarity:desc"), "{args}");
    assert!(args.contains("--free-text-match fuzzy"), "{args}");
    assert!(args.contains("--timestamp-format iso"), "{args}");
    entities.assert();

    let output = pup(
        &server,
        &[
            "idp",
            "entities",
            "query",
            "kind:service AND paymnts",
            "--order-by",
            "_similarity:desc",
        ],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("add --free-text-match fuzzy"));
}

fn facet_window(server: &mut Server, window: Vec<Matcher>) -> mockito::Mock {
    let mut query = vec![
        Matcher::UrlEncoded("query".into(), "kind:service".into()),
        Matcher::UrlEncoded("facets".into(), "requests_per_second".into()),
    ];
    query.extend(window);
    server
        .mock("GET", "/api/v2/idp/entity_graph/facets")
        .match_query(Matcher::AllOf(query))
        .with_header("content-type", "application/json")
        .with_body(
            json!({"data": [{"id": "facet", "type": "facet", "attributes": {
                "facet_name": "requests_per_second", "null_count": 3,
                "values": [{"value": 1.5, "count": 2}]
            }}]})
            .to_string(),
        )
        .create()
}

#[test]
fn facets_measure_timeseries_fields_over_the_requested_window() {
    let facet_args = [
        "--no-envelope",
        "idp",
        "entities",
        "facets",
        "kind:service",
        "--facet",
        "requests_per_second",
    ];
    let past = |value: &str| vec![Matcher::UrlEncoded("time[past]".into(), value.into())];
    let cases: [(&[&str], Vec<Matcher>, Value); 3] = [
        (&[], past("1h"), json!({"timeseries_interval": "1h"})),
        (
            &["--timeseries-interval", "24h"],
            past("24h"),
            json!({"timeseries_interval": "24h"}),
        ),
        (
            &[
                "--from",
                "2026-12-01T00:00:00Z",
                "--to",
                "2026-12-02T00:00:00Z",
            ],
            vec![
                Matcher::UrlEncoded("time[start]".into(), "1796083200000".into()),
                Matcher::UrlEncoded("time[end]".into(), "1796169600000".into()),
            ],
            json!({"from": 1796083200000_i64, "to": 1796169600000_i64}),
        ),
    ];
    for (window_args, window, echo) in cases {
        let mut server = Server::new();
        let facets = facet_window(&mut server, window);
        let result = payload(pup(&server, &[&facet_args[..], window_args].concat()));
        for (key, value) in echo.as_object().unwrap() {
            assert_eq!(&result["query"][key], value, "{window_args:?}");
        }
        assert_eq!(result["results"][0]["values"][0]["count"], 2);
        facets.assert();
    }

    let server = Server::new();
    let output = pup(
        &server,
        &[
            &facet_args[..],
            &[
                "--from",
                "2026-12-02T00:00:00Z",
                "--to",
                "2026-12-01T00:00:00Z",
            ],
        ]
        .concat(),
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--from must be earlier than --to"));
}
