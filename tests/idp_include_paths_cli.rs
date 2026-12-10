//! Run the actual CLI against local UEG fixtures for dotted include paths.
// Release executables compile out the PUP_MOCK_SERVER override used here.
#![cfg(debug_assertions)]

#[path = "support/idp_cli.rs"]
mod support;

use mockito::{Matcher, Mock, Server};
use serde_json::{json, Value};
use support::{payload, pup};

const ENTITIES_PATH: &str = "/api/v2/idp/entity_graph/entities";
const INCLUDE: &str = "runtime_downstream_services.owner_teams.users";

fn kind_schema(server: &mut Server, kind: &str, attributes: Value, relations: Value) -> Mock {
    server
        .mock(
            "GET",
            format!("/api/v2/idp/entity_graph/kinds/{kind}").as_str(),
        )
        .with_header("content-type", "application/json")
        .with_body(
            json!({"data": {"id": kind, "attributes": {
                "attribute_types": attributes, "relations": relations
            }}})
            .to_string(),
        )
        .create()
}

/// Live staging relation names for service, team, and user.
fn schemas(server: &mut Server) -> Vec<Mock> {
    vec![
        kind_schema(
            server,
            "service",
            json!({"name": {"dataType": "string"}, "owner": {"dataType": "string"}}),
            json!({
                "owner_teams": {"target_kind": "team"},
                "runtime_downstream_services": {"target_kind": "service"}
            }),
        ),
        kind_schema(
            server,
            "team",
            json!({"name": {"dataType": "string"}, "handle": {"dataType": "string"}}),
            json!({
                "users": {"target_kind": "user"},
                "owned_services": {"target_kind": "service"}
            }),
        ),
        kind_schema(
            server,
            "user",
            json!({"name": {"dataType": "string"}, "email": {"dataType": "string"}}),
            json!({"teams": {"target_kind": "team"}}),
        ),
    ]
}

fn wire_contract() -> Vec<Matcher> {
    vec![
        Matcher::UrlEncoded("query".into(), "kind:service AND name:checkout".into()),
        Matcher::UrlEncoded("include".into(), INCLUDE.into()),
        Matcher::UrlEncoded("fields[service]".into(), "name,owner".into()),
        Matcher::UrlEncoded("fields[team]".into(), "name,handle".into()),
        Matcher::UrlEncoded("fields[user]".into(), "name,email".into()),
        Matcher::UrlEncoded(
            "fields[service.runtime_downstream_services]".into(),
            "requests_count".into(),
        ),
    ]
}

/// The JSON:API shape UEG returns for a three-hop include: the result's first
/// hop, then each later hop on the included entity it starts from.
fn three_hop_page(next_cursor: &str) -> String {
    json!({
        "data": [{"type": "service", "id": "ref:service:checkout",
            "attributes": {"name": "checkout", "owner": "web"},
            "relationships": {"runtime_downstream_services": {"data": [
                {"type": "service", "id": "ref:service:payments", "meta": {"requests_count": 42}}
            ]}}}],
        "included": [
            {"type": "service", "id": "ref:service:payments",
             "attributes": {"name": "payments", "owner": "payments-team"},
             "relationships": {"owner_teams": {"data": [
                {"type": "team", "id": "ref:team:payments-team"}
             ]}}},
            {"type": "team", "id": "ref:team:payments-team",
             "attributes": {"name": "Payments Team", "handle": "payments-team"},
             "relationships": {"users": {"data": [{"type": "user", "id": "ref:user:ana"}]}}},
            {"type": "user", "id": "ref:user:ana",
             "attributes": {"name": "Ana", "email": "ana@example.com"}}
        ],
        "meta": {"page": {"next_cursor": next_cursor}}
    })
    .to_string()
}

fn query_args() -> Vec<&'static str> {
    vec![
        "--no-envelope",
        "idp",
        "entities",
        "query",
        "kind:service AND name:checkout",
        "--field",
        "name,owner",
        "--include",
        INCLUDE,
        "--fields",
        "team=name,handle",
        "--fields",
        "user=name,email",
        "--edge-fields",
        "runtime_downstream_services=requests_count",
        "--relation-limit",
        "500",
    ]
}

#[test]
fn three_hop_include_renders_nested_samples_and_replays_its_continuation() {
    let mut server = Server::new();
    let _schemas = schemas(&mut server);
    let first = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::AllOf(wire_contract()))
        .with_header("content-type", "application/json")
        .with_body(three_hop_page("next page"))
        .create();

    let result = payload(pup(&server, &query_args()));

    first.assert();
    let callee = &result["results"][0]["relationships"]["runtime_downstream_services"]["sample"][0];
    assert_eq!(callee["ref"], "ref:service:payments");
    assert_eq!(callee["edge_fields"]["requests_count"], 42);
    let team = &callee["relationships"]["owner_teams"]["sample"][0];
    assert_eq!(team["display_name"], "Payments Team");
    assert_eq!(team["fields"]["handle"], "payments-team");
    let user = &team["relationships"]["users"]["sample"][0];
    assert_eq!(user["ref"], "ref:user:ana");
    assert_eq!(user["fields"]["email"], "ana@example.com");
    assert!(user.get("relationships").is_none());
    assert_eq!(result["query"]["include"], json!([INCLUDE]));
    assert_eq!(result["query"]["relation_limit"], 500);
    // Only the continuation notice: every nested relationship was returned whole.
    assert_eq!(
        result["warnings"],
        json!(["The API returned a continuation cursor. Use next_request.args to check for more results."])
    );

    let args: Vec<&str> = result["next_request"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    let has_pair = |flag: &str, value: &str| {
        args.windows(2)
            .any(|pair| pair[0] == flag && pair[1] == value)
    };
    assert!(has_pair("--include", INCLUDE), "{args:?}");
    assert!(
        has_pair(
            "--edge-fields",
            "runtime_downstream_services=requests_count"
        ),
        "{args:?}"
    );
    assert!(has_pair("--relation-limit", "500"), "{args:?}");

    let mut continued = wire_contract();
    continued.push(Matcher::UrlEncoded(
        "page[cursor]".into(),
        "next page".into(),
    ));
    let second = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::AllOf(continued))
        .with_header("content-type", "application/json")
        .with_body(three_hop_page(""))
        .create();
    let mut replay = vec!["--no-envelope"];
    replay.extend(args);
    let next = payload(pup(&server, &replay));
    second.assert();
    assert_eq!(next["page"]["truncated"], false);
    assert_eq!(
        next["results"][0]["relationships"]["runtime_downstream_services"]["sample"][0]
            ["relationships"]["owner_teams"]["sample"][0]["relationships"]["users"]["count"],
        1
    );
}

#[test]
fn nested_hop_typos_fail_before_the_entity_request() {
    for (include, expected) in [
        (
            "owner_teams.members",
            r#"kind "team" has no relation "members". Valid relations include: owned_services, users"#,
        ),
        (
            "owner_teams.handle",
            r#""handle" is an attribute of kind "team", not a relation"#,
        ),
        ("owner_teams..users", "one relation per hop"),
    ] {
        let mut server = Server::new();
        let _schemas = schemas(&mut server);
        let entities = server
            .mock("GET", ENTITIES_PATH)
            .match_query(Matcher::Any)
            .expect(0)
            .create();
        let output = pup(
            &server,
            &[
                "--no-envelope",
                "idp",
                "entities",
                "query",
                "kind:service",
                "--include",
                include,
            ],
        );
        assert!(!output.status.success(), "{include}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(expected), "{include}: {error}");
        entities.assert();
    }
}

#[test]
fn include_depth_errors_explain_how_to_continue() {
    let mut server = Server::new();
    let _schemas = schemas(&mut server);
    // UEG's response to a four-hop include of a traversed kind.
    let entities = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::Any)
        .with_status(400)
        .with_header("content-type", "application/json")
        .with_body(
            json!({"errors": [{"title": "Generic Error",
                "detail": "includes are 4 relations deep; at most 3 are supported for this kind"}]})
            .to_string(),
        )
        .create();
    let output = pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "query",
            "kind:service",
            "--include",
            "owner_teams.users.teams.owned_services",
        ],
    );
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("Query the kind an earlier hop reaches, then --include the remaining hops"),
        "{error}"
    );
    assert!(
        error.contains("includes are 4 relations deep; at most 3 are supported"),
        "{error}"
    );
    entities.assert();
}

#[test]
fn relation_limit_accepts_at_most_five_hundred() {
    let server = Server::new();
    let output = pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "query",
            "kind:service",
            "--relation-limit",
            "501",
        ],
    );
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("--relation-limit must be between 1 and 500, got 501"),
        "{error}"
    );
}

fn opted_in() -> Matcher {
    Matcher::UrlEncoded("experimental".into(), "true".into())
}

/// A kind schema served only to requests with (or only without) the opt-in.
fn opt_in_schema(
    server: &mut Server,
    kind: &str,
    opted_in_request: bool,
    relations: Value,
) -> Mock {
    server
        .mock(
            "GET",
            format!("/api/v2/idp/entity_graph/kinds/{kind}").as_str(),
        )
        .match_query(if opted_in_request {
            opted_in()
        } else {
            Matcher::Missing
        })
        .with_header("content-type", "application/json")
        .with_body(
            json!({"data": {"id": kind, "attributes": {
                "attribute_types": {"name": {"dataType": "string"}}, "relations": relations
            }}})
            .to_string(),
        )
        .create()
}

/// Staging hides service's `containers` relation unless a request opts in,
/// because its target kind is experimental.
fn service_relations(opted_in_request: bool) -> Value {
    let mut relations = json!({"owner_teams": {"target_kind": "team"}});
    if opted_in_request {
        relations["containers"] = json!({"target_kind": "container"});
    }
    relations
}

#[test]
fn experimental_include_paths_check_every_hop_with_the_opt_in() {
    let mut server = Server::new();
    let owned_services = json!({"owned_services": {"target_kind": "service"}});
    let team = opt_in_schema(&mut server, "team", true, owned_services);
    let service = opt_in_schema(&mut server, "service", true, service_relations(true));
    let released = server
        .mock(
            "GET",
            Matcher::Regex("^/api/v2/idp/entity_graph/kinds/".into()),
        )
        .match_query(Matcher::Missing)
        .expect(0)
        .create();
    let entities = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::AllOf(vec![
            opted_in(),
            Matcher::UrlEncoded("include".into(), "owned_services.containers".into()),
        ]))
        .with_header("content-type", "application/json")
        .with_body(
            json!({
                "data": [{"type": "team", "id": "ref:team:payments-team",
                    "attributes": {"name": "Payments Team"},
                    "relationships": {"owned_services": {"data": [
                        {"type": "service", "id": "ref:service:payments"}
                    ]}}}],
                "included": [
                    {"type": "service", "id": "ref:service:payments",
                     "attributes": {"name": "payments"},
                     "relationships": {"containers": {"data": [
                        {"type": "container", "id": "ref:container:payments-api"}
                     ]}}},
                    {"type": "container", "id": "ref:container:payments-api",
                     "attributes": {"name": "payments-api"}}
                ],
                "meta": {"page": {"next_cursor": ""}}
            })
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
            "kind:team AND handle:payments-team",
            "--include",
            "owned_services.containers",
            "--experimental",
        ],
    ));

    let callee = &result["results"][0]["relationships"]["owned_services"]["sample"][0];
    assert_eq!(
        callee["relationships"]["containers"]["sample"][0]["ref"],
        "ref:container:payments-api"
    );
    assert_eq!(result["query"]["experimental"], true);
    team.assert();
    service.assert();
    released.assert();
    entities.assert();
}

#[test]
fn include_paths_through_hidden_relations_fail_without_the_opt_in() {
    let mut server = Server::new();
    let owned_services = json!({"owned_services": {"target_kind": "service"}});
    let team = opt_in_schema(&mut server, "team", false, owned_services);
    let service = opt_in_schema(&mut server, "service", false, service_relations(false));
    let entities = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::Any)
        .expect(0)
        .create();

    let output = pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "query",
            "kind:team",
            "--include",
            "owned_services.containers",
        ],
    );

    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(r#"kind "service" has no relation "containers""#),
        "{error}"
    );
    team.assert();
    service.assert();
    entities.assert();
}

/// One page whose result calls a service that comes back without owner teams.
fn page_without_owner_teams(
    server: &mut Server,
    cursor: &str,
    caller: &str,
    callee: &str,
    next: &str,
) -> Mock {
    server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::UrlEncoded("page[cursor]".into(), cursor.into()))
        .with_header("content-type", "application/json")
        .with_body(
            json!({
                "data": [{"type": "service", "id": format!("ref:service:{caller}"),
                    "relationships": {"runtime_downstream_services": {"data": [
                        {"type": "service", "id": format!("ref:service:{callee}")}
                    ]}}}],
                "included": [{"type": "service", "id": format!("ref:service:{callee}")}],
                "meta": {"page": {"next_cursor": next}}
            })
            .to_string(),
        )
        .create()
}

#[test]
fn nested_coverage_warnings_count_every_page_once() {
    let mut server = Server::new();
    let _schemas = schemas(&mut server);
    let first = page_without_owner_teams(&mut server, "start", "checkout", "payments", "second");
    let second = page_without_owner_teams(&mut server, "second", "cart", "inventory", "");

    let result = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "query",
            "kind:service",
            "--include",
            "runtime_downstream_services.owner_teams",
            "--cursor",
            "start",
            "--limit",
            "1",
            "--max-results",
            "2",
        ],
    ));

    first.assert();
    second.assert();
    assert_eq!(result["page"]["pages_fetched"], 2);
    let nested: Vec<&str> = result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .filter(|warning| warning.contains("runtime_downstream_services.owner_teams"))
        .collect();
    assert_eq!(
        nested,
        [
            r#"Relationship "runtime_downstream_services.owner_teams" was not returned for 2 of 2 sampled related entities; absence does not establish that no related entities exist."#
        ]
    );
}

/// A continuation sends the first page's projection, including the defaults
/// pup generated for related kinds. These schemas lack most of those defaults.
#[test]
fn continuations_replay_generated_projections() {
    let mut server = Server::new();
    let schemas = schemas(&mut server);
    let projection = vec![
        Matcher::UrlEncoded("include".into(), INCLUDE.into()),
        Matcher::UrlEncoded("fields[service]".into(), "name,owner".into()),
        Matcher::UrlEncoded(
            "fields[team]".into(),
            "name,handle,description,user_count,html_url,ref".into(),
        ),
        Matcher::UrlEncoded(
            "fields[user]".into(),
            "name,email,handle,title,status,ref".into(),
        ),
    ];
    let first = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::AllOf(projection.clone()))
        .with_header("content-type", "application/json")
        .with_body(three_hop_page("next page"))
        .create();

    let result = payload(pup(
        &server,
        &[
            "--no-envelope",
            "idp",
            "entities",
            "query",
            "kind:service AND name:checkout",
            "--include",
            INCLUDE,
        ],
    ));

    first.assert();
    let mut continued = projection;
    continued.push(Matcher::UrlEncoded(
        "page[cursor]".into(),
        "next page".into(),
    ));
    let second = server
        .mock("GET", ENTITIES_PATH)
        .match_query(Matcher::AllOf(continued))
        .with_header("content-type", "application/json")
        .with_body(three_hop_page(""))
        .expect(2)
        .create();
    let mut replay = vec!["--no-envelope"];
    replay.extend(
        result["next_request"]["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap()),
    );
    let next = payload(pup(&server, &replay));
    // The echo reports the fields sent, including the ones pup chose.
    assert_eq!(next["query"]["fields"], json!(["name", "owner"]));
    assert_eq!(
        next["query"]["fields_by_kind"],
        json!({
            "team": ["name", "handle", "description", "user_count", "html_url", "ref"],
            "user": ["name", "email", "handle", "title", "status", "ref"]
        })
    );
    // Without the team schema, the replay cannot resolve the users hop.
    schemas[1].remove();
    let _team = server
        .mock("GET", "/api/v2/idp/entity_graph/kinds/team")
        .with_status(503)
        .create();
    payload(pup(&server, &replay));
    second.assert();
}
