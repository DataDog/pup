#![cfg(debug_assertions)]

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use mockito::Matcher;
use serde_json::Value;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "pup-widget-schema-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pup"));
        command.env_clear();
        command
            .args(args)
            .env("PUP_CONFIG_DIR", &self.0)
            .env("PUP_NO_UPDATE_CHECK", "1")
            .env("DD_TOKEN_STORAGE", "file")
            .env("DD_SITE", "datadoghq.com")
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

    fn run_authed(&self, mock_url: &str, args: &[&str]) -> Output {
        self.command(args)
            .env("DD_API_KEY", "test-api-key")
            .env("DD_APP_KEY", "test-app-key")
            .env("PUP_MOCK_SERVER", mock_url)
            .output()
            .unwrap()
    }

    fn cache_files(&self) -> Vec<PathBuf> {
        let dir = self.0.join("cache").join("widget-reference");
        let Ok(entries) = std::fs::read_dir(dir) else {
            return vec![];
        };
        entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn live_fetch_caches_24h_and_supports_no_instructions_and_refresh() {
    let fixture = Fixture::new();
    let mut server = mockito::Server::new();

    let with_instructions = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("widget_types".into(), "query_table".into()),
            Matcher::UrlEncoded("resource".into(), "dashboard".into()),
            Matcher::UrlEncoded("exclude_instructions".into(), "false".into()),
        ]))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# INSTRUCTIONS\nUse advanced_query.\n\n# SCHEMAS\ninterface TableWidgetDefinition {}"}"##)
        .expect(1)
        .create();

    let first = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_json: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first_json["data"]["type"], "query_table");
    assert_eq!(first_json["data"]["source"], "live");
    assert!(first_json["data"]["reference"]
        .as_str()
        .unwrap()
        .contains("# INSTRUCTIONS"));
    assert!(first_json["data"].get("schema").is_none());
    assert_eq!(
        first_json["data"]["template"]["definition"]["type"],
        "query_table"
    );
    assert!(first_json["metadata"].get("warnings").is_none());

    // Second identical call serves from cache without contacting the server again.
    let second = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(second.status.success());
    let second_json: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second_json["data"]["source"], "cache");
    assert_eq!(
        second_json["data"]["reference"],
        first_json["data"]["reference"]
    );
    with_instructions.assert();

    // Verify cache file exists, uses 0600 permissions on Unix, and stores no raw credentials.
    let cache_files = fixture.cache_files();
    assert_eq!(cache_files.len(), 1);
    let raw_cache = std::fs::read_to_string(&cache_files[0]).unwrap();
    assert!(!raw_cache.contains("test-api-key"));
    assert!(!raw_cache.contains("test-app-key"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&cache_files[0])
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // --no-instructions uses exclude_instructions=true and its own cache key.
    let no_instructions_mock = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("widget_types".into(), "query_table".into()),
            Matcher::UrlEncoded("resource".into(), "dashboard".into()),
            Matcher::UrlEncoded("exclude_instructions".into(), "true".into()),
        ]))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# SCHEMAS\ninterface TableWidgetDefinition {}"}"##)
        .expect(1)
        .create();

    let no_instr = fixture.run_authed(
        &server.url(),
        &[
            "dashboards",
            "widgets",
            "schema",
            "query_table",
            "--no-instructions",
        ],
    );
    assert!(no_instr.status.success());
    let no_instr_json: Value = serde_json::from_slice(&no_instr.stdout).unwrap();
    assert_eq!(no_instr_json["data"]["source"], "live");
    assert!(!no_instr_json["data"]["reference"]
        .as_str()
        .unwrap()
        .contains("# INSTRUCTIONS"));
    let no_instr_cached = fixture.run_authed(
        &server.url(),
        &[
            "dashboards",
            "widgets",
            "schema",
            "query_table",
            "--no-instructions",
        ],
    );
    let no_instr_cached_json: Value = serde_json::from_slice(&no_instr_cached.stdout).unwrap();
    assert_eq!(no_instr_cached_json["data"]["source"], "cache");
    no_instructions_mock.assert();
    assert_eq!(fixture.cache_files().len(), 2);

    // --refresh bypasses fresh cache and updates the cached entry.
    let refreshed_mock = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("widget_types".into(), "query_table".into()),
            Matcher::UrlEncoded("resource".into(), "dashboard".into()),
            Matcher::UrlEncoded("exclude_instructions".into(), "false".into()),
        ]))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# INSTRUCTIONS\nRefreshed content."}"##)
        .expect(1)
        .create();

    let refreshed = fixture.run_authed(
        &server.url(),
        &[
            "dashboards",
            "widgets",
            "schema",
            "query_table",
            "--refresh",
        ],
    );
    assert!(refreshed.status.success());
    let refreshed_json: Value = serde_json::from_slice(&refreshed.stdout).unwrap();
    assert_eq!(refreshed_json["data"]["source"], "live");
    assert!(refreshed_json["data"]["reference"]
        .as_str()
        .unwrap()
        .contains("Refreshed content."));
    refreshed_mock.assert();
}

#[test]
fn live_only_widget_type_works_live_and_fails_offline() {
    let fixture = Fixture::new();
    let mut server = mockito::Server::new();
    let mock = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::AllOf(vec![
            Matcher::UrlEncoded("widget_types".into(), "bar_chart".into()),
            Matcher::UrlEncoded("resource".into(), "dashboard".into()),
            Matcher::UrlEncoded("exclude_instructions".into(), "false".into()),
        ]))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# SCHEMAS\ninterface BarChartWidgetDefinition {}"}"##)
        .expect(1)
        .create();

    let live = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "bar_chart"],
    );
    assert!(
        live.status.success(),
        "{}",
        String::from_utf8_lossy(&live.stderr)
    );
    let live_json: Value = serde_json::from_slice(&live.stdout).unwrap();
    assert_eq!(live_json["data"]["source"], "live");
    assert_eq!(
        live_json["data"]["template"]["definition"]["type"],
        "bar_chart"
    );
    mock.assert();

    let offline = fixture
        .command(&["dashboards", "widgets", "schema", "bar_chart", "--offline"])
        .output()
        .unwrap();
    assert!(!offline.status.success());
    assert!(String::from_utf8_lossy(&offline.stderr).contains("unknown widget type"));
}

#[test]
fn degradable_errors_fall_back_to_stale_cache_then_bundled_with_warnings() {
    let fixture = Fixture::new();
    let mut server = mockito::Server::new();

    // Without cache, 503 degrades to bundled fallback with metadata.warnings.
    let fail_503 = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(503)
        .with_body(r#"{"error":"service unavailable"}"#)
        .expect(1)
        .create();

    let bundled_fallback = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(
        bundled_fallback.status.success(),
        "{}",
        String::from_utf8_lossy(&bundled_fallback.stderr)
    );
    let fallback_json: Value = serde_json::from_slice(&bundled_fallback.stdout).unwrap();
    assert_eq!(fallback_json["data"]["source"], "bundled");
    assert!(fallback_json["data"].get("schema").is_some());
    assert!(fallback_json["data"].get("reference").is_none());
    let warnings = fallback_json["metadata"]["warnings"].as_array().unwrap();
    assert!(!warnings.is_empty());
    assert!(warnings[0].as_str().unwrap().contains("HTTP 503"));
    fail_503.assert();

    // 403 also degrades to bundled fallback with an actionable warning.
    let fail_403 = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(403)
        .with_body(r#"{"errors":["Forbidden"]}"#)
        .expect(1)
        .create();
    let forbidden_fallback = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(forbidden_fallback.status.success());
    let forbidden_json: Value = serde_json::from_slice(&forbidden_fallback.stdout).unwrap();
    assert_eq!(forbidden_json["data"]["source"], "bundled");
    assert!(forbidden_json["metadata"]["warnings"][0]
        .as_str()
        .unwrap()
        .contains("HTTP 403"));
    fail_403.assert();

    // Populate cache, then age it past 24h to simulate a stale cache entry.
    let seed = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# SCHEMAS\nStale cached query_table reference"}"##)
        .expect(1)
        .create();
    let seeded = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(seeded.status.success());
    seed.assert();

    let cache_files = fixture.cache_files();
    assert_eq!(cache_files.len(), 1);
    let mut entry: Value =
        serde_json::from_str(&std::fs::read_to_string(&cache_files[0]).unwrap()).unwrap();
    entry["fetched_at"] = Value::from(1_u64);
    std::fs::write(&cache_files[0], serde_json::to_vec(&entry).unwrap()).unwrap();

    // With stale cache and 429, auto mode degrades to stale_cache with warning.
    let fail_429 = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(429)
        .with_body(r#"{"error":"rate limited"}"#)
        .expect(1)
        .create();

    let stale = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(
        stale.status.success(),
        "{}",
        String::from_utf8_lossy(&stale.stderr)
    );
    let stale_json: Value = serde_json::from_slice(&stale.stdout).unwrap();
    assert_eq!(stale_json["data"]["source"], "stale_cache");
    assert!(stale_json["data"]["reference"]
        .as_str()
        .unwrap()
        .contains("Stale cached query_table reference"));
    assert!(stale_json["data"].get("schema").is_none());
    let warnings = stale_json["metadata"]["warnings"].as_array().unwrap();
    assert!(warnings[0].as_str().unwrap().contains("HTTP 429"));
    fail_429.assert();

    // Explicit --refresh fails loudly on 429 even when stale cache exists.
    let fail_refresh = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(429)
        .with_body(r#"{"error":"rate limited"}"#)
        .expect(1)
        .create();
    let refresh_err = fixture.run_authed(
        &server.url(),
        &[
            "dashboards",
            "widgets",
            "schema",
            "query_table",
            "--refresh",
        ],
    );
    assert!(!refresh_err.status.success());
    fail_refresh.assert();
}

#[test]
fn non_degradable_errors_401_and_400_fail_loudly_even_with_stale_cache() {
    let fixture = Fixture::new();
    let mut server = mockito::Server::new();

    // Seed cache and mark stale.
    let seed = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# SCHEMAS\nCached"}"##)
        .expect(1)
        .create();
    assert!(fixture
        .run_authed(
            &server.url(),
            &["dashboards", "widgets", "schema", "query_table"]
        )
        .status
        .success());
    seed.assert();

    let cache_files = fixture.cache_files();
    let mut entry: Value =
        serde_json::from_str(&std::fs::read_to_string(&cache_files[0]).unwrap()).unwrap();
    entry["fetched_at"] = Value::from(1_u64);
    std::fs::write(&cache_files[0], serde_json::to_vec(&entry).unwrap()).unwrap();

    // 401 must fail loudly even though stale cache exists.
    let fail_401 = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(401)
        .with_body(r#"{"errors":["Unauthorized"]}"#)
        .expect(1)
        .create();
    let unauth = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(!unauth.status.success());
    assert!(String::from_utf8_lossy(&unauth.stderr).contains("HTTP 401"));
    fail_401.assert();

    // 400 unknown widget type must fail loudly with server message.
    let fail_400 = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(400)
        .with_body(r#"{"error":"Unknown widget type(s): bogus_type. Available: query_table"}"#)
        .expect(1)
        .create();
    let unknown = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "bogus_type"],
    );
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("Unknown widget type(s): bogus_type"));
    fail_400.assert();
}

#[test]
fn unauthenticated_auto_mode_degrades_to_bundled_with_warning_while_refresh_fails() {
    let fixture = Fixture::new();

    let auto = fixture
        .command(&["dashboards", "widgets", "schema", "query_table"])
        .output()
        .unwrap();
    assert!(
        auto.status.success(),
        "{}",
        String::from_utf8_lossy(&auto.stderr)
    );
    let auto_json: Value = serde_json::from_slice(&auto.stdout).unwrap();
    assert_eq!(auto_json["data"]["source"], "bundled");
    let warnings = auto_json["metadata"]["warnings"].as_array().unwrap();
    assert!(!warnings.is_empty());
    assert!(warnings[0]
        .as_str()
        .unwrap()
        .contains("No Datadog credentials configured"));

    let refresh = fixture
        .command(&[
            "dashboards",
            "widgets",
            "schema",
            "query_table",
            "--refresh",
        ])
        .output()
        .unwrap();
    assert!(!refresh.status.success());
    assert!(String::from_utf8_lossy(&refresh.stderr).contains("authentication required"));
}

#[test]
fn offline_query_table_schema_documents_formulas_and_inline_ddsql() {
    let fixture = Fixture::new();
    let out = fixture
        .command(&[
            "dashboards",
            "widgets",
            "schema",
            "query_table",
            "--offline",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["data"]["source"], "bundled");
    assert!(json["metadata"].get("warnings").is_none());
    let req_props = json
        .pointer("/data/schema/properties/definition/properties/requests/items/properties")
        .unwrap();
    assert!(req_props.get("formulas").is_some());
    assert!(req_props.get("queries").is_some());
    assert!(req_props.get("request_type").is_some());
    assert!(req_props.get("dataset_to_query").is_some());
    assert!(req_props.get("datasets").is_some());
}

#[test]
fn network_unavailable_and_malformed_responses_degrade_and_live_only_without_fallback_fails() {
    let fixture = Fixture::new();

    // Closed loopback port triggers reqwest network error -> degrades to bundled in auto mode,
    // fails loudly with --refresh.
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let unreachable_url = format!("http://127.0.0.1:{closed_port}");

    let auto_net = fixture.run_authed(
        &unreachable_url,
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(
        auto_net.status.success(),
        "{}",
        String::from_utf8_lossy(&auto_net.stderr)
    );
    let auto_net_json: Value = serde_json::from_slice(&auto_net.stdout).unwrap();
    assert_eq!(auto_net_json["data"]["source"], "bundled");
    assert!(auto_net_json["metadata"]["warnings"][0]
        .as_str()
        .unwrap()
        .contains("network unavailable"));

    let refresh_net = fixture.run_authed(
        &unreachable_url,
        &[
            "dashboards",
            "widgets",
            "schema",
            "query_table",
            "--refresh",
        ],
    );
    assert!(!refresh_net.status.success());

    // Malformed / empty-content 200 degrades to bundled in auto mode.
    let mut server = mockito::Server::new();
    let empty_content = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r#"{"content":"   "}"#)
        .expect(1)
        .create();
    let empty_resp = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(empty_resp.status.success());
    let empty_json: Value = serde_json::from_slice(&empty_resp.stdout).unwrap();
    assert_eq!(empty_json["data"]["source"], "bundled");
    assert!(!empty_json["metadata"]["warnings"]
        .as_array()
        .unwrap()
        .is_empty());
    empty_content.assert();

    // 503 on a live-only widget type with no cache and no bundled fallback fails clearly.
    let live_only_503 = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(503)
        .with_body(r#"{"error":"unavailable"}"#)
        .expect(1)
        .create();
    let bar_chart_err = fixture.run_authed(
        &server.url(),
        &["dashboards", "widgets", "schema", "bar_chart"],
    );
    assert!(!bar_chart_err.status.success());
    assert!(String::from_utf8_lossy(&bar_chart_err.stderr).contains("no bundled fallback"));
    live_only_503.assert();
}

#[test]
fn redirect_is_rejected_without_forwarding_credentials_and_trailing_json_is_rejected() {
    let fixture = Fixture::new();
    let mut origin = mockito::Server::new();
    let mut other = mockito::Server::new();

    let other_hit = other.mock("GET", Matcher::Any).expect(0).create();
    let redirect = origin
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(302)
        .with_header("location", &format!("{}/steal", other.url()))
        .expect(1)
        .create();

    let redirect_out = fixture.run_authed(
        &origin.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(!redirect_out.status.success());
    assert!(
        String::from_utf8_lossy(&redirect_out.stderr).contains("HTTP 302"),
        "expected HTTP 302 failure, got: {}",
        String::from_utf8_lossy(&redirect_out.stderr)
    );
    redirect.assert();
    other_hit.assert();
    assert!(fixture.cache_files().is_empty());

    // Valid JSON followed by trailing garbage bytes must degrade in auto mode
    // (without caching) and fail under --refresh.
    let trailing_auto = origin
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            r##"{"content":"# SCHEMAS\ninterface TableWidgetDefinition {}"}TRAILING_GARBAGE"##,
        )
        .expect(1)
        .create();
    let auto_out = fixture.run_authed(
        &origin.url(),
        &["dashboards", "widgets", "schema", "query_table"],
    );
    assert!(
        auto_out.status.success(),
        "{}",
        String::from_utf8_lossy(&auto_out.stderr)
    );
    let auto_json: Value = serde_json::from_slice(&auto_out.stdout).unwrap();
    assert_eq!(auto_json["data"]["source"], "bundled");
    assert!(!auto_json["metadata"]["warnings"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(fixture.cache_files().is_empty());
    trailing_auto.assert();

    let trailing_refresh = origin
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_query(Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            r##"{"content":"# SCHEMAS\ninterface TableWidgetDefinition {}"}TRAILING_GARBAGE"##,
        )
        .expect(1)
        .create();
    let refresh_out = fixture.run_authed(
        &origin.url(),
        &[
            "dashboards",
            "widgets",
            "schema",
            "query_table",
            "--refresh",
        ],
    );
    assert!(!refresh_out.status.success());
    assert!(fixture.cache_files().is_empty());
    trailing_refresh.assert();

    // Invalid credential header character must surface as a fatal error, not a network fallback.
    let bad_header = fixture
        .command(&["dashboards", "widgets", "schema", "query_table"])
        .env("DD_API_KEY", "bad\nkey")
        .env("DD_APP_KEY", "test-app-key")
        .env("PUP_MOCK_SERVER", origin.url())
        .output()
        .unwrap();
    assert!(!bad_header.status.success());
    assert!(fixture.cache_files().is_empty());
}

#[test]
fn stored_oauth_cache_survives_access_token_refresh() {
    let fixture = Fixture::new();
    let mut server = mockito::Server::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let jwt = |payload_json: &str| {
        // Minimal base64url encoder without padding for test JWT payloads.
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let bytes = payload_json.as_bytes();
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[((n >> 6) & 63) as usize] as char);
            }
            if chunk.len() > 2 {
                out.push(TABLE[(n & 63) as usize] as char);
            }
        }
        format!("eyJhbGciOiJFUzI1NiJ9.{out}.sig")
    };
    let jwt_before = jwt(
        r#"{"sub":"user-1","dd_oid":"org-1","scp":"dashboards_read metrics_read","jti":"tok-1"}"#,
    );
    let jwt_after_reordered_scopes = jwt(
        r#"{"sub":"user-1","dd_oid":"org-1","scp":["metrics_read","dashboards_read"],"jti":"tok-2"}"#,
    );
    let jwt_other_user = jwt(
        r#"{"sub":"user-2","dd_oid":"org-1","scp":"dashboards_read metrics_read","jti":"tok-3"}"#,
    );

    std::fs::write(
        fixture.0.join("sessions.json"),
        r#"[{"site":"datadoghq.com","org":"default","org_uuid":"00000000-1111-2222-3333-444444444444"}]"#,
    )
    .unwrap();
    std::fs::write(
        fixture.0.join("tokens_datadoghq_com.json"),
        serde_json::json!({
            "default": {
                "access_token": jwt_before,
                "refresh_token": "refresh-1",
                "expires_in": 3600,
                "issued_at": now,
                "scope": "dashboards_read metrics_read",
                "client_id": "client-1"
            }
        })
        .to_string(),
    )
    .unwrap();

    let live_once = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_header("authorization", format!("Bearer {jwt_before}").as_str())
        .match_query(Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# SCHEMAS\ninterface BarChartWidgetDefinition {}"}"##)
        .expect(1)
        .create();

    let first = fixture
        .command(&[
            "--org",
            "default",
            "dashboards",
            "widgets",
            "schema",
            "bar_chart",
        ])
        .env("PUP_MOCK_SERVER", server.url())
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_json: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first_json["data"]["source"], "live");
    live_once.assert();

    // Rotate the stored access token (simulating OAuth refresh with reordered scopes) for the same user.
    std::fs::write(
        fixture.0.join("tokens_datadoghq_com.json"),
        serde_json::json!({
            "default": {
                "access_token": jwt_after_reordered_scopes,
                "refresh_token": "refresh-2",
                "expires_in": 3600,
                "issued_at": now + 60,
                "scope": "metrics_read dashboards_read",
                "client_id": "client-1"
            }
        })
        .to_string(),
    )
    .unwrap();

    let second = fixture
        .command(&[
            "--org",
            "default",
            "dashboards",
            "widgets",
            "schema",
            "bar_chart",
        ])
        .env("PUP_MOCK_SERVER", server.url())
        .output()
        .unwrap();
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second_json: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second_json["data"]["source"], "cache");
    assert_eq!(fixture.cache_files().len(), 1);

    // Different user signing into the same profile/org must not share the cache entry.
    let live_other_user = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_header("authorization", format!("Bearer {jwt_other_user}").as_str())
        .match_query(Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# SCHEMAS\ninterface BarChartWidgetDefinition {}"}"##)
        .expect(1)
        .create();
    std::fs::write(
        fixture.0.join("tokens_datadoghq_com.json"),
        serde_json::json!({
            "default": {
                "access_token": jwt_other_user,
                "refresh_token": "refresh-3",
                "expires_in": 3600,
                "issued_at": now + 120,
                "scope": "dashboards_read metrics_read",
                "client_id": "client-1"
            }
        })
        .to_string(),
    )
    .unwrap();
    let third = fixture
        .command(&[
            "--org",
            "default",
            "dashboards",
            "widgets",
            "schema",
            "bar_chart",
        ])
        .env("PUP_MOCK_SERVER", server.url())
        .output()
        .unwrap();
    assert!(third.status.success());
    let third_json: Value = serde_json::from_slice(&third.stdout).unwrap();
    assert_eq!(third_json["data"]["source"], "live");
    live_other_user.assert();
    assert_eq!(fixture.cache_files().len(), 2);

    // Opaque tokens (no user identifier) must retain per-token isolation even when org_uuid is set.
    let live_opaque_a = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_header("authorization", "Bearer opaque-login-a")
        .match_query(Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# SCHEMAS\ninterface BarChartWidgetDefinition {}"}"##)
        .expect(1)
        .create();
    std::fs::write(
        fixture.0.join("tokens_datadoghq_com.json"),
        serde_json::json!({
            "default": {
                "access_token": "opaque-login-a",
                "refresh_token": "refresh-4",
                "expires_in": 3600,
                "issued_at": now + 180,
                "scope": "dashboards_read metrics_read",
                "client_id": "client-1"
            }
        })
        .to_string(),
    )
    .unwrap();
    let fourth = fixture
        .command(&[
            "--org",
            "default",
            "dashboards",
            "widgets",
            "schema",
            "bar_chart",
        ])
        .env("PUP_MOCK_SERVER", server.url())
        .output()
        .unwrap();
    assert!(fourth.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&fourth.stdout).unwrap()["data"]["source"],
        "live"
    );
    live_opaque_a.assert();

    let live_opaque_b = server
        .mock("GET", "/api/unstable/graphing/get_widget_reference")
        .match_header("authorization", "Bearer opaque-login-b")
        .match_query(Matcher::Any)
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(r##"{"content":"# SCHEMAS\ninterface BarChartWidgetDefinition {}"}"##)
        .expect(1)
        .create();
    std::fs::write(
        fixture.0.join("tokens_datadoghq_com.json"),
        serde_json::json!({
            "default": {
                "access_token": "opaque-login-b",
                "refresh_token": "refresh-5",
                "expires_in": 3600,
                "issued_at": now + 240,
                "scope": "dashboards_read metrics_read",
                "client_id": "client-1"
            }
        })
        .to_string(),
    )
    .unwrap();
    let fifth = fixture
        .command(&[
            "--org",
            "default",
            "dashboards",
            "widgets",
            "schema",
            "bar_chart",
        ])
        .env("PUP_MOCK_SERVER", server.url())
        .output()
        .unwrap();
    assert!(fifth.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&fifth.stdout).unwrap()["data"]["source"],
        "live"
    );
    live_opaque_b.assert();
}
