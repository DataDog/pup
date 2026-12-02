//! Smoke-test real executable startup on every platform, including Windows.
use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pup"))
        .arg("--no-envelope")
        .args(args)
        .env("PUP_NO_UPDATE_CHECK", "1")
        .env(
            "PUP_CONFIG_DIR",
            std::env::temp_dir().join(format!("pup-startup-fixture-{}", std::process::id())),
        )
        .env_remove("DD_ACCESS_TOKEN")
        .env_remove("DD_API_KEY")
        .env_remove("DD_APP_KEY")
        .env_remove("DD_ORG")
        .output()
        .expect("execute pup")
}

#[test]
fn help_starts_without_authentication() {
    let output = run(&["--help"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Usage:"));
}

#[test]
fn invalid_command_reports_a_cli_error() {
    let output = run(&["pup-ci-command-that-does-not-exist"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized subcommand"));
}

#[test]
fn removed_bits_and_acp_commands_report_unrecognized_subcommand() {
    for args in [vec!["bits", "ask", "hello"], vec!["acp", "serve"]] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "args: {args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("unrecognized subcommand"),
            "args: {args:?}"
        );
    }
}

#[test]
fn investigations_help_still_succeeds() {
    let output = run(&["investigations", "--help"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn help_and_agent_surface_omit_removed_bits_and_acp_commands() {
    let help = run(&["--help"]);
    assert!(help.status.success());
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(!help.lines().any(|line| {
        let command = line.trim_start();
        command == "bits"
            || command.starts_with("bits ")
            || command == "acp"
            || command.starts_with("acp ")
    }));

    let surface = run(&["agent", "surface"]);
    assert!(surface.status.success());
    let document: serde_json::Value =
        serde_json::from_slice(&surface.stdout).expect("surface output must be valid JSON");
    let names: Vec<&str> = document["commands"]
        .as_array()
        .expect("surface must contain commands")
        .iter()
        .filter_map(|command| command["name"].as_str())
        .collect();
    assert!(!names.contains(&"bits"), "surface commands: {names:?}");
    assert!(!names.contains(&"acp"), "surface commands: {names:?}");
}

#[test]
fn api_help_points_to_live_documentation() {
    let output = run(&["api", "--help"]);
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("pup docs api monitors create-a-monitor")
    );
}

#[test]
fn docs_api_help_explains_live_discovery_without_auth() {
    let output = run(&["docs", "api", "--help"]);
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("--list"));
    assert!(help.contains("No authentication"));
    assert!(help.contains("Markdown"));
}

#[test]
fn docs_api_rejects_topic_with_list() {
    let output = run(&["docs", "api", "monitors", "--list"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be used with"));
}

#[test]
fn docs_api_operation_flags_require_topic_and_conflict_with_fetch() {
    for args in [
        vec!["docs", "api", "--operations"],
        vec![
            "docs",
            "api",
            "monitors",
            "create-a-monitor",
            "--operations",
        ],
        vec!["docs", "api", "monitors", "create-a-monitor", "--list"],
    ] {
        assert_eq!(run(&args).status.code(), Some(2));
    }
    let output = run(&["docs", "api", "--help"]);
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("--operations"));
    assert!(help.contains("create-a-monitor"));
}

#[test]
fn agent_surface_dispatches_versioned_projection() {
    let output = run(&["agent", "surface"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let document: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("surface output must be valid JSON");
    assert_eq!(document["format_version"], 1);
}

#[test]
fn recent_version_check_keeps_stdout_and_stderr_unchanged() {
    let dir = std::env::temp_dir().join(format!("pup-version-cache-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_string();
    let state = dir.join("version-check");
    std::fs::write(&state, &now).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_pup"))
        .arg("version")
        .env("PUP_CONFIG_DIR", &dir)
        .env_remove("PUP_NO_UPDATE_CHECK")
        .output()
        .expect("execute pup");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("Pup "));
    assert!(output.stderr.is_empty());
    assert_eq!(std::fs::read_to_string(&state).unwrap(), now);
    std::fs::remove_dir_all(dir).unwrap();
}
