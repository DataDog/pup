use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Fixture(std::path::PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "pup-discovery-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, args: &[&str], site: &str) -> Output {
        self.command(args, site).output().unwrap()
    }

    fn command(&self, args: &[&str], site: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pup"));
        command.env_clear();
        command
            .args(args)
            .env("PUP_CONFIG_DIR", &self.0)
            .env("PUP_NO_UPDATE_CHECK", "1")
            .env("DD_TOKEN_STORAGE", "file")
            .env("DD_SITE", site)
            .env("DD_OUTPUT", "json");
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
            command.env("LLVM_PROFILE_FILE", profile);
        }
        command
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn discovery_works_without_credentials_and_ignores_untrusted_sessions() {
    let fixture = Fixture::new();
    let leaves: &[&[&str]] = &[
        &["agent", "schema"],
        &["agent", "surface"],
        &["skills", "list"],
        &["dashboards", "widgets", "types"],
        &["dashboards", "widgets", "schema", "timeseries", "--offline"],
        &["notebooks", "widgets", "types"],
        &["notebooks", "widgets", "schema", "timeseries", "--offline"],
    ];
    for expired in [false, true] {
        if expired {
            std::fs::write(
                fixture.0.join("sessions.json"),
                r#"[{"site":"untrusted.invalid","org":"fixture"}]"#,
            )
            .unwrap();
            std::fs::write(fixture.0.join("tokens_untrusted_invalid.json"),
                r#"{"fixture":{"access_token":"expired","refresh_token":"fixture","expires_in":1,"issued_at":1}}"#).unwrap();
        }
        for leaf in leaves {
            let mut args = vec!["--org", "fixture"];
            args.extend_from_slice(leaf);
            let output = fixture.run(&args, "untrusted.invalid");
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                output.stderr.is_empty(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap();
        }
    }
}

#[test]
fn discovery_does_not_consult_session_sites() {
    let fixture = Fixture::new();
    std::fs::write(
        fixture.0.join("sessions.json"),
        r#"[{"site":"https://invalid/path","org":"fixture"},{"site":"https://invalid/path","org":null}]"#,
    ).unwrap();
    for args in [
        vec!["dashboards", "widgets", "types"],
        vec!["notebooks", "widgets", "types"],
        vec!["--org", "fixture", "dashboards", "widgets", "types"],
        vec!["--org", "fixture", "notebooks", "widgets", "types"],
        vec![
            "--org",
            "fixture",
            "notebooks",
            "widgets",
            "schema",
            "timeseries",
            "--offline",
        ],
    ] {
        let output = fixture.run(&args, "");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn expired_session_discovery_never_attempts_refresh() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let site = listener.local_addr().unwrap().to_string();
    let fixture = Fixture::new();
    std::fs::write(
        fixture.0.join("config.yaml"),
        format!("trusted_sites: ['{site}']\n"),
    )
    .unwrap();
    let suffix: String = site
        .chars()
        .map(|character| {
            if character.is_alphanumeric() {
                character
            } else {
                '_'
            }
        })
        .collect();
    let tokens = r#"{"fixture":{"access_token":"expired","refresh_token":"fixture","expires_in":1,"issued_at":1}}"#;
    std::fs::write(fixture.0.join(format!("tokens_{suffix}.json")), tokens).unwrap();
    std::fs::write(
        fixture.0.join(format!("client_{suffix}.json")),
        serde_json::json!({"client_id":"fixture", "client_name":"fixture", "redirect_uris":[], "registered_at":1, "site":site}).to_string(),
    ).unwrap();
    for args in [
        vec!["--org", "fixture", "agent", "surface"],
        vec!["--org", "fixture", "dashboards", "widgets", "types"],
        vec!["--org", "fixture", "notebooks", "widgets", "types"],
        vec![
            "--org",
            "fixture",
            "notebooks",
            "widgets",
            "schema",
            "timeseries",
            "--offline",
        ],
    ] {
        let output = fixture.run(&args, &site);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(
        std::fs::read_to_string(fixture.0.join(format!("tokens_{suffix}.json"))).unwrap(),
        tokens
    );

    // Remove the client registration so this subcase checks the expired-session
    // error without waiting for an automatic refresh against the silent socket.
    std::fs::remove_file(fixture.0.join(format!("client_{suffix}.json"))).unwrap();
    let expired_live = fixture.run(
        &[
            "--org",
            "fixture",
            "dashboards",
            "widgets",
            "schema",
            "timeseries",
        ],
        &site,
    );
    assert!(!expired_live.status.success());
    assert!(
        String::from_utf8_lossy(&expired_live.stderr).contains("authentication expired"),
        "expected expired-session error, got: {}",
        String::from_utf8_lossy(&expired_live.stderr)
    );

    // Expired stored tokens without a refresh_token must still be detected and
    // instruct the user to sign in again instead of silently degrading.
    let login_only_tokens =
        r#"{"fixture":{"access_token":"expired","refresh_token":"","expires_in":1,"issued_at":1}}"#;
    std::fs::write(
        fixture.0.join(format!("tokens_{suffix}.json")),
        login_only_tokens,
    )
    .unwrap();
    let expired_login_only = fixture.run(
        &[
            "--org",
            "fixture",
            "dashboards",
            "widgets",
            "schema",
            "timeseries",
        ],
        &site,
    );
    assert!(!expired_login_only.status.success());
    let login_only_stderr = String::from_utf8_lossy(&expired_login_only.stderr);
    assert!(
        login_only_stderr.contains("authentication expired")
            && login_only_stderr.contains("pup auth login"),
        "expected login-only expired-session error, got: {login_only_stderr}"
    );
}

#[test]
fn unauthenticated_auto_schema_degrades_on_untrusted_custom_site() {
    let fixture = Fixture::new();
    for args in [
        &["dashboards", "widgets", "schema", "timeseries"][..],
        &["notebooks", "widgets", "schema", "timeseries"][..],
    ] {
        let output = fixture.run(args, "untrusted.invalid");
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let payload: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(payload["data"]["source"], "bundled");
        assert!(!payload["metadata"]["warnings"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    // --refresh still enforces the untrusted-site gate.
    let refresh = fixture.run(
        &["dashboards", "widgets", "schema", "timeseries", "--refresh"],
        "untrusted.invalid",
    );
    assert!(!refresh.status.success());
    assert!(
        String::from_utf8_lossy(&refresh.stderr).contains("not a Datadog-owned host"),
        "expected untrusted-site failure on --refresh, got: {}",
        String::from_utf8_lossy(&refresh.stderr)
    );
}

#[test]
fn local_output_options_and_errors_survive() {
    let fixture = Fixture::new();
    let output = fixture.run(
        &[
            "--no-envelope",
            "--output",
            "json",
            "--jq",
            ".[0].type",
            "dashboards",
            "widgets",
            "types",
        ],
        "untrusted.invalid",
    );
    assert!(output.status.success());
    assert!(serde_json::from_slice::<serde_json::Value>(&output.stdout)
        .unwrap()
        .is_string());
    let output = fixture.run(
        &["--output", "yaml", "dashboards", "widgets", "types"],
        "untrusted.invalid",
    );
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("type:"));
    let output = fixture.run(
        &[
            "dashboards",
            "widgets",
            "schema",
            "unknown-fixture",
            "--offline",
        ],
        "untrusted.invalid",
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown widget type"));

    let output = fixture.run(
        &[
            "--no-envelope",
            "--jq",
            ".template",
            "notebooks",
            "widgets",
            "schema",
            "timeseries",
            "--offline",
        ],
        "untrusted.invalid",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let template: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(template["type"], "timeseries");

    let output = fixture.run(
        &[
            "notebooks",
            "widgets",
            "schema",
            "unknown-fixture",
            "--offline",
        ],
        "untrusted.invalid",
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("unknown or unavailable notebook widget type"));
}

#[test]
fn local_settings_keep_output_and_filter_precedence() {
    let fixture = Fixture::new();
    std::fs::write(fixture.0.join("config.yaml"), "output: yaml\n").unwrap();
    let args = &["--no-envelope", "dashboards", "widgets", "types"];
    let output = fixture
        .command(args, "untrusted.invalid")
        .env_remove("DD_OUTPUT")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("type:"));
    let output = fixture
        .command(args, "untrusted.invalid")
        .env("DD_OUTPUT", "json")
        .env("PUP_OUTPUT", "yaml")
        .env("PUP_FILTER", ".[0].type")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(serde_json::from_slice::<serde_json::Value>(&output.stdout)
        .unwrap()
        .is_string());
}

#[test]
fn local_lists_honor_output_format_and_jq() {
    let fixture = Fixture::new();
    std::fs::write(
        fixture.0.join("aliases.yaml"),
        "errors: logs search --query=status:error\n",
    )
    .unwrap();
    let stdout = |args: &[&str]| {
        let output = fixture.run(args, "datadoghq.com");
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let json = |args: &[&str]| serde_json::from_str::<serde_json::Value>(&stdout(args)).unwrap();

    let aliases = json(&["alias", "list"]);
    assert_eq!(aliases["status"], "success");
    assert_eq!(
        aliases["data"],
        serde_json::json!([{"name": "errors", "command": "logs search --query=status:error"}])
    );
    assert_eq!(aliases["metadata"]["count"], 1);
    let name = json(&["--no-envelope", "--jq", ".[0].name", "alias", "list"]);
    assert_eq!(name, "errors");
    assert!(stdout(&["--output", "yaml", "alias", "list"]).contains("name: errors"));
    let csv = stdout(&["--output", "csv", "alias", "list"]);
    assert!(csv.lines().any(|line| line.contains("errors")), "{csv}");
    // The table branch keeps its human-readable rendering.
    assert_eq!(
        stdout(&["--output", "table", "alias", "list"]),
        "errors = logs search --query=status:error\n"
    );

    let skills = json(&["skills", "list"]);
    assert!(skills["data"].as_array().is_some_and(|s| !s.is_empty()));
    let count = json(&["--no-envelope", "--jq", "length", "skills", "list"]);
    assert_eq!(count, skills["data"].as_array().unwrap().len());

    let extensions = json(&["extension", "list"]);
    assert_eq!(extensions["data"], serde_json::json!([]));
    let extensions = json(&["--no-envelope", "--jq", "length", "extension", "list"]);
    assert_eq!(extensions, 0);
    assert!(
        stdout(&["--output", "table", "extension", "list"]).contains("No extensions installed.")
    );

    let output = fixture.run(&["--jq", ".[", "alias", "list"], "datadoghq.com");
    assert!(!output.status.success(), "an invalid --jq must fail");
}

#[test]
fn api_commands_keep_authentication_and_site_trust_gates() {
    let fixture = Fixture::new();
    for args in [
        &["dashboards", "list"][..],
        &["dashboards", "delete", "fixture"][..],
        &["notebooks", "search"][..],
        &["notebooks", "get", "fixture"][..],
        &["notebooks", "delete", "fixture"][..],
        &["notebooks", "widgets", "list", "fixture"][..],
        &["notebooks", "widgets", "get", "fixture", "widget"][..],
        &[
            "notebooks",
            "widgets",
            "update",
            "fixture",
            "widget",
            "--file",
            "missing.json",
        ][..],
    ] {
        let output = fixture.run(args, "datadoghq.com");
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("auth"));
        let output = fixture.run(args, "untrusted.invalid");
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("trust"));
    }
}

#[cfg(debug_assertions)]
#[test]
fn authenticated_api_reads_and_writes_still_dispatch() {
    let mut server = mockito::Server::new();
    let fixture = Fixture::new();
    for (method, path, args, response) in [
        (
            "GET",
            "/api/v1/dashboard",
            vec!["dashboards", "list"],
            r#"{"dashboards":[]}"#,
        ),
        (
            "DELETE",
            "/api/v1/dashboard/fixture",
            vec!["--yes", "dashboards", "delete", "fixture"],
            r#"{"deleted_dashboard_id":"fixture"}"#,
        ),
        (
            "GET",
            "/api/v2/notebooks/fixture",
            vec!["notebooks", "get", "fixture"],
            r##"{"data":{"type":"notebooks","id":"fixture","attributes":{"title":"Fixture","markdown":"# Fixture"}}}"##,
        ),
        (
            "DELETE",
            "/api/v1/notebooks/fixture",
            vec!["--yes", "notebooks", "delete", "fixture"],
            r#"{}"#,
        ),
    ] {
        let mock = server
            .mock(method, path)
            .match_header("authorization", "Bearer fixture-token")
            .with_header("content-type", "application/json")
            .with_body(response)
            .create();
        let output = fixture
            .command(&args, "datadoghq.com")
            .env("DD_ACCESS_TOKEN", "fixture-token")
            .env("PUP_MOCK_SERVER", server.url())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        mock.assert();
    }
}
