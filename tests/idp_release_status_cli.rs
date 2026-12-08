//! Run the actual CLI against a local UEG fixture that hides experimental
//! kinds, fields, and relations unless the request sends `experimental=true`.
// Release executables compile out the PUP_MOCK_SERVER override used here.
#![cfg(debug_assertions)]

#[path = "support/idp_cli.rs"]
mod support;

use mockito::{Matcher, Mock, Server};
use serde_json::{json, Value};
use support::{payload, pup};

const KINDS: &str = "/api/v2/idp/entity_graph/kinds";
const ENTITIES: &str = "/api/v2/idp/entity_graph/entities";

fn opted_in() -> Matcher {
    Matcher::UrlEncoded("experimental".into(), "true".into())
}

/// UEG's 404 for a kind the organization cannot see, with the bodies staging
/// returned on 2026-12-07: the kind detail route omits the detail.
fn unsupported_kind(server: &mut Server, method: &str, path: &str, kind: &str) -> Mock {
    let body = if path.starts_with(KINDS) {
        json!({"errors": [{"status": "404", "title": "Not Found"}]})
    } else {
        json!({"errors": [{"title": "Generic Error", "detail": format!("unsupported kind: {kind}")}]})
    };
    server
        .mock(method, path)
        .match_query(Matcher::Any)
        .with_status(404)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(body.to_string())
        .create()
}

/// Shaped like UEG's EntityTypeResponse: fields inherit the kind's release status.
fn code_violation_schema() -> Value {
    json!({"id": "code_violation", "type": "entityType", "attributes": {
        "name": "code_violation", "display_name": "Code Violation",
        "release_status": "experimental",
        "attribute_types": {
            "status": {"name": "status", "dataType": "string", "release_status": "experimental"},
            "k9_severity": {"name": "k9_severity", "dataType": "string", "release_status": "experimental"},
            "ref": {"name": "ref", "dataType": "string", "release_status": "experimental"}
        }
    }})
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn describe_fails_for_a_hidden_kind_and_explains_the_opt_in() {
    let mut server = Server::new();
    let detail = unsupported_kind(
        &mut server,
        "GET",
        &format!("{KINDS}/code_violation"),
        "code_violation",
    );
    let list = server
        .mock("GET", KINDS)
        .match_query(Matcher::Missing)
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            json!({"data": [{"id": "service", "attributes": {"release_status": "prod"}}]})
                .to_string(),
        )
        .create();

    let output = pup(&server, &["idp", "kinds", "describe", "code_violation"]);

    assert!(
        !output.status.success(),
        "a hidden kind must not describe successfully"
    );
    let message = stderr(&output);
    assert!(
        message.contains("Kind \"code_violation\" is not available"),
        "{message}"
    );
    assert!(message.contains("passes --experimental"), "{message}");
    assert!(message.contains("pup idp kinds list --all"), "{message}");
    assert!(
        !message.contains("does not mean the kind is invalid"),
        "{message}"
    );
    assert!(
        output.stdout.is_empty(),
        "no curated fallback should be printed"
    );
    detail.assert();
    list.assert();
}

#[test]
fn describe_with_experimental_returns_live_schema_and_release_status() {
    let mut server = Server::new();
    let detail = server
        .mock("GET", &*format!("{KINDS}/code_violation"))
        .match_query(opted_in())
        .with_header("content-type", "application/vnd.api+json")
        .with_body(json!({"data": code_violation_schema()}).to_string())
        .create();
    // An experimental kind has nothing released to compare against.
    let released = server
        .mock("GET", &*format!("{KINDS}/code_violation"))
        .match_query(Matcher::Missing)
        .expect(0)
        .create();

    let result = payload(pup(
        &server,
        &[
            "idp",
            "kinds",
            "describe",
            "code_violation",
            "--experimental",
        ],
    ));

    let data = &result["data"];
    assert_eq!(data["kind"], "code_violation");
    assert_eq!(data["release_status"], "experimental");
    assert_eq!(data["schema_available"], true);
    let status = data["attributes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["name"] == "status")
        .unwrap();
    // A field that matches its kind's status is not repeated.
    assert!(status.get("release_status").is_none(), "{status}");
    let action = result["metadata"]["next_action"].as_str().unwrap();
    assert!(
        action.ends_with("'kind:code_violation' --experimental"),
        "{action}"
    );
    detail.assert();
    released.assert();
}

/// Staging's host schema on 2026-12-08. With the opt-in, UEG adds
/// `aws_ec2_instance`, which it marks experimental, and `containers`, which it
/// reports as prod but hides without the opt-in because its target kind is
/// experimental.
fn host_schema(opted_in: bool) -> Value {
    let relation =
        |target: &str, status: &str| json!({"target_kind": target, "release_status": status});
    let mut relations = json!({
        "pods": relation("pod", "prod"),
        "services": relation("service", "prod")
    });
    if opted_in {
        relations["aws_ec2_instance"] = relation("aws.ec2_instance", "experimental");
        relations["containers"] = relation("container", "prod");
    }
    json!({"data": {"id": "host", "type": "entityType", "attributes": {
        "release_status": "prod",
        "attribute_types": {"name": {"dataType": "string", "release_status": "prod"}},
        "relations": relations
    }}})
}

fn describe_host(server: &Server) -> Value {
    payload(pup(
        server,
        &[
            "--no-envelope",
            "idp",
            "kinds",
            "describe",
            "host",
            "--experimental",
            "--no-examples",
        ],
    ))
}

fn relation_statuses(result: &Value) -> Vec<(String, Value)> {
    result["relations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|relation| {
            let status = relation
                .get("release_status")
                .cloned()
                .unwrap_or(Value::Null);
            (relation["name"].as_str().unwrap().to_string(), status)
        })
        .collect()
}

#[test]
fn describe_calls_out_experimental_relations_on_a_prod_kind() {
    let mut server = Server::new();
    let mut kind_detail = |opt_in: bool, query: Matcher| {
        server
            .mock("GET", &*format!("{KINDS}/host"))
            .match_query(query)
            .with_header("content-type", "application/vnd.api+json")
            .with_body(host_schema(opt_in).to_string())
            .create()
    };
    let detail = kind_detail(true, opted_in());
    let released = kind_detail(false, Matcher::Missing);

    let result = describe_host(&server);

    assert_eq!(result["release_status"], "prod");
    assert!(result["attributes"][0].get("release_status").is_none());
    assert_eq!(
        relation_statuses(&result),
        [
            ("aws_ec2_instance".to_string(), json!("experimental")),
            ("containers".to_string(), json!("experimental")),
            ("pods".to_string(), Value::Null),
            ("services".to_string(), Value::Null),
        ]
    );
    assert!(result.get("warnings").is_none(), "{result}");
    detail.assert();
    released.assert();
}

#[test]
fn describe_keeps_reported_statuses_when_the_released_schema_is_unavailable() {
    let mut server = Server::new();
    let detail = server
        .mock("GET", &*format!("{KINDS}/host"))
        .match_query(opted_in())
        .with_header("content-type", "application/vnd.api+json")
        .with_body(host_schema(true).to_string())
        .create();
    let released = server
        .mock("GET", &*format!("{KINDS}/host"))
        .match_query(Matcher::Missing)
        .with_status(500)
        .with_body(r#"{"errors":[{"title":"Internal Server Error"}]}"#)
        .create();

    let result = describe_host(&server);

    // Only the status UEG reports is marked; describe still succeeds.
    let statuses = relation_statuses(&result);
    assert_eq!(
        statuses[0],
        ("aws_ec2_instance".into(), json!("experimental"))
    );
    assert_eq!(statuses[1], ("containers".into(), Value::Null));
    let warning = result["warnings"][0].as_str().unwrap();
    assert!(
        warning.contains("without --experimental was unavailable"),
        "{warning}"
    );
    detail.assert();
    released.assert();
}

#[test]
fn live_kind_inventory_reports_release_status_and_honors_the_opt_in() {
    let mut server = Server::new();
    let list = server
        .mock("GET", KINDS)
        .match_query(opted_in())
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            json!({"data": [
                {"id": "service", "attributes": {"display_name": "Service", "release_status": "prod"}},
                code_violation_schema(),
                {"id": "integration.github.pull_request", "attributes": {"release_status": "prod"}}
            ]})
            .to_string(),
        )
        .create();

    let result = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "kinds",
            "list",
            "--all",
            "--experimental",
        ],
    ));

    let kinds = result["kinds"].as_array().unwrap();
    let status = |kind: &str| {
        kinds
            .iter()
            .find(|summary| summary["kind"] == kind)
            .map(|summary| summary["release_status"].clone())
    };
    assert_eq!(status("code_violation"), Some(json!("experimental")));
    assert_eq!(status("service"), Some(json!("prod")));
    assert_eq!(
        status("integration.github.pull_request"),
        Some(json!("prod"))
    );
    list.assert();
}

#[test]
fn curated_index_lists_only_kinds_every_org_can_query() {
    // The curated index is local; any request would hit this unmatched server.
    let server = Server::new();

    let result = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "kinds",
            "list",
            "--include-low-level",
        ],
    ));

    let kinds: Vec<&Value> = result["categories"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|category| category["kinds"].as_array().unwrap())
        .collect();
    let names: Vec<&str> = kinds
        .iter()
        .map(|kind| kind["kind"].as_str().unwrap())
        .collect();
    for hidden in [
        "scorecard_outcome",
        "scorecard_rule",
        "scorecard_entity",
        "source_code_vulnerability_secfinding",
        "code_violation",
        "container",
    ] {
        assert!(
            !names.contains(&hidden),
            "{hidden} is hidden or removed in UEG"
        );
    }
    let frontend = kinds
        .iter()
        .find(|kind| kind["kind"] == "frontend")
        .unwrap();
    assert_eq!(frontend["top_relations"], json!(["services", "monitors"]));
    let ai_skill = kinds
        .iter()
        .find(|kind| kind["kind"] == "ai_skill")
        .unwrap();
    assert!(!ai_skill["top_fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|field| field == "scope" || field == "tags"));
}

#[test]
fn integration_filter_keeps_its_legacy_flag_and_experimental_needs_the_live_list() {
    let server = Server::new();
    for flag in ["--exclude-integrations", "--exclude-experimental"] {
        let result = payload(pup(
            &server,
            &["--no-envelope", "idp", "kinds", "list", flag],
        ));
        let categories: Vec<&str> = result["categories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|category| category["name"].as_str().unwrap())
            .collect();
        assert!(categories.contains(&"core"), "{flag}");
        assert!(!categories.contains(&"work_integrations"), "{flag}");
        assert!(!categories.contains(&"agent_native"), "{flag}");
    }

    let output = pup(&server, &["idp", "kinds", "list", "--experimental"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("--all"), "{}", stderr(&output));
}

#[test]
fn query_opt_in_reaches_schema_validation_entities_and_continuation() {
    let mut server = Server::new();
    let schema = server
        .mock("GET", &*format!("{KINDS}/integration.terraform.workspace"))
        .match_query(opted_in())
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            json!({"data": {"id": "integration.terraform.workspace", "attributes": {
                "release_status": "prod",
                "attribute_types": {"name": {"dataType": "string"}},
                "relations": {"terraform_assessment_result": {
                    "target_kind": "integration.terraform.assessment_result",
                    "release_status": "experimental"
                }}
            }}})
            .to_string(),
        )
        .create();
    let related = server
        .mock("GET", &*format!("{KINDS}/integration.terraform.assessment_result"))
        .match_query(opted_in())
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            json!({"data": {"id": "integration.terraform.assessment_result", "attributes": {
                "release_status": "experimental",
                "attribute_types": {"drifted": {"dataType": "bool", "release_status": "experimental"}}
            }}})
            .to_string(),
        )
        .create();
    let entities = server
        .mock("GET", ENTITIES)
        .match_query(Matcher::AllOf(vec![
            opted_in(),
            Matcher::UrlEncoded("include".into(), "terraform_assessment_result".into()),
            Matcher::UrlEncoded(
                "fields[integration.terraform.assessment_result]".into(),
                "drifted".into(),
            ),
        ]))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            json!({"data": [{"type": "integration.terraform.workspace", "id": "ws-1",
                "attributes": {"name": "network"},
                "relationships": {"terraform_assessment_result": {"data": {
                    "type": "integration.terraform.assessment_result", "id": "ar-1"}}}}],
                "included": [{"type": "integration.terraform.assessment_result", "id": "ar-1",
                    "attributes": {"drifted": true}}],
                "meta": {"page": {"next_cursor": "page-2"}}})
            .to_string(),
        )
        .create();

    let result = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "query",
            "kind:integration.terraform.workspace",
            "--field",
            "name",
            "--include",
            "terraform_assessment_result",
            "--fields",
            "integration.terraform.assessment_result=drifted",
            "--experimental",
        ],
    ));

    assert_eq!(result["query"]["experimental"], true);
    let sample = &result["results"][0]["relationships"]["terraform_assessment_result"]["sample"][0];
    assert_eq!(sample["fields"]["drifted"], true);
    let args: Vec<&str> = result["next_request"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    assert!(args.contains(&"--experimental"), "{args:?}");
    assert!(args.contains(&"page-2"), "{args:?}");
    schema.assert();
    related.assert();
    entities.assert();
}

#[test]
fn entity_commands_explain_a_kind_hidden_from_the_org() {
    let cases: &[&[&str]] = &[
        &["idp", "entities", "query", "kind:code_violation"],
        &["idp", "entities", "list", "--filter-kind", "code_violation"],
        &[
            "idp",
            "entities",
            "facets",
            "kind:code_violation",
            "--facet",
            "status",
        ],
        &[
            "idp",
            "entities",
            "aggregate",
            "kind:code_violation",
            "--group-by",
            "status",
        ],
    ];
    for args in cases {
        let mut server = Server::new();
        let path = match args[2] {
            "facets" => "/api/v2/idp/entity_graph/facets",
            "aggregate" => "/api/v2/idp/entity_graph/aggregate",
            _ => ENTITIES,
        };
        let method = if args[2] == "aggregate" {
            "POST"
        } else {
            "GET"
        };
        let request = unsupported_kind(&mut server, method, path, "code_violation");

        let output = pup(&server, args);

        assert!(!output.status.success(), "{args:?}");
        let message = stderr(&output);
        assert!(
            message.contains("Kind \"code_violation\" is not available"),
            "{args:?}: {message}"
        );
        assert!(
            message.contains("passes --experimental"),
            "{args:?}: {message}"
        );
        request.assert();
    }
}

#[test]
fn summaries_send_the_opt_in_on_get_and_post() {
    let mut server = Server::new();
    let facets = server
        .mock("GET", "/api/v2/idp/entity_graph/facets")
        .match_query(Matcher::AllOf(vec![
            opted_in(),
            Matcher::UrlEncoded("facets".into(), "status".into()),
        ]))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            json!({"data": [{"type": "facet", "id": "status", "attributes": {
                "facet_name": "status", "null_count": 0, "values": [{"value": "open", "count": 3}]
            }}]})
            .to_string(),
        )
        .create();
    let aggregate = server
        .mock("POST", "/api/v2/idp/entity_graph/aggregate")
        .match_query(opted_in())
        .match_body(Matcher::PartialJson(json!({"data": {"attributes": {
            "query": "kind:code_violation", "group_by": ["status"]
        }}})))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(
            json!({"data": [{"type": "aggregate", "id": "open", "attributes": {
                "group": {"status": "open"}, "metrics": [{"name": "count", "value": 3}]
            }}]})
            .to_string(),
        )
        .create();

    let faceted = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "facets",
            "kind:code_violation",
            "--facet",
            "status",
            "--experimental",
        ],
    ));
    let grouped = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "aggregate",
            "kind:code_violation",
            "--group-by",
            "status",
            "--experimental",
        ],
    ));

    assert_eq!(faceted["results"][0]["values"][0]["count"], 3);
    assert_eq!(grouped["results"][0]["metrics"][0]["value"], 3);
    facets.assert();
    aggregate.assert();
}
