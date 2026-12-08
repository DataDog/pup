//! Run the dd-idp skill's documented commands against a live Datadog org, to
//! catch recipes that drifted from the Unified Entity Graph API.
//!
//! Every `cargo test` checks the helpers below offline. The live check runs
//! only with `PUP_IDP_RECIPES_LIVE=1`, as the scheduled `idp-recipes-live`
//! workflow sets, and uses the usual `DD_*` credentials or a `pup auth login`
//! session. `PUP_IDP_RECIPE_<PLACEHOLDER>` variables, such as
//! `PUP_IDP_RECIPE_SERVICE_NAME`, give placeholders real values.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

// Only `pup` is used here; release executables compile out its mock server.
#[cfg(debug_assertions)]
#[allow(dead_code)]
#[path = "support/idp_cli.rs"]
mod support;

/// Stand-in for placeholders without a configured value. Queries for it are
/// valid and match nothing, which is enough to detect drift.
const SAMPLE_VALUE: &str = "pup-recipe-check";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    /// The command succeeded.
    Ok,
    /// A lookup found no entity for a sample value; the command itself is valid.
    NoData,
    /// An access, rate-limit, server, or network failure, which says nothing
    /// about the docs.
    Unavailable,
    /// The command no longer works with the current CLI or API.
    Drift,
}

impl Outcome {
    fn label(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::NoData => "no data",
            Outcome::Unavailable => "unavailable",
            Outcome::Drift => "drift",
        }
    }
}

struct Run {
    file: String,
    command: String,
    outcome: Outcome,
    stderr: String,
}

fn skill_files() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/dd-idp");
    let mut references: Vec<PathBuf> = std::fs::read_dir(root.join("references"))
        .expect("read the dd-idp references")
        .map(|entry| entry.expect("read a dd-idp reference").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "md"))
        .collect();
    references.sort();
    let mut files = vec![root.join("SKILL.md")];
    files.extend(references);
    files
}

/// `pup` commands in fenced code blocks, with `\` continuations joined.
fn documented_commands(markdown: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut in_code = false;
    let mut pending: Option<String> = None;
    for line in markdown.lines() {
        let line = line.trim();
        if line.starts_with("```") {
            in_code = !in_code;
            pending = None;
            continue;
        }
        if !in_code {
            continue;
        }
        let (text, continues) = match line.strip_suffix('\\') {
            Some(text) => (text.trim_end(), true),
            None => (line, false),
        };
        let command = match pending.take() {
            Some(command) => format!("{command} {text}"),
            None if text.starts_with("pup ") => text.to_string(),
            None => continue,
        };
        if continues {
            pending = Some(command);
        } else {
            commands.push(command);
        }
    }
    commands
}

fn is_placeholder_name(name: &str) -> bool {
    name.starts_with(|character: char| character.is_ascii_alphabetic())
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

/// Replace `<name>` placeholders, leaving comparisons such as `level:<2` alone.
fn fill_placeholders(command: &str, value: impl Fn(&str) -> String) -> String {
    let mut filled = String::new();
    let mut rest = command;
    while let Some(start) = rest.find('<') {
        filled.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after
            .find('>')
            .filter(|&end| is_placeholder_name(&after[..end]))
        {
            Some(end) => {
                filled.push_str(&value(&after[..end]));
                rest = &after[end + 1..];
            }
            None => {
                filled.push('<');
                rest = after;
            }
        }
    }
    filled.push_str(rest);
    filled
}

fn placeholder_value(name: &str, configured: impl Fn(&str) -> Option<String>) -> String {
    if let Some(value) = configured(name) {
        return value;
    }
    match name {
        "service-ref" | "entity-ref" => {
            let service = configured("service-name").unwrap_or_else(|| SAMPLE_VALUE.into());
            format!("ref:service:{service}")
        }
        "kind" => "service".into(),
        "number" => "1".into(),
        "method" => "GET".into(),
        "route" => "/".into(),
        _ => SAMPLE_VALUE.into(),
    }
}

fn configured_value(name: &str) -> Option<String> {
    let key = format!(
        "PUP_IDP_RECIPE_{}",
        name.to_ascii_uppercase().replace('-', "_")
    );
    std::env::var(key)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn classify(success: bool, stderr: &str) -> Outcome {
    if success {
        return Outcome::Ok;
    }
    if stderr.contains("no entity found matching") {
        return Outcome::NoData;
    }
    let status = stderr
        .split("(HTTP ")
        .nth(1)
        .and_then(|rest| rest.get(..3))
        .and_then(|code| code.parse::<u16>().ok());
    // UEG reports some invalid requests, such as unsupported relationships, as a
    // 500 whose gRPC detail still says the request was at fault.
    let rejected = stderr.contains("code = InvalidArgument") || stderr.contains("USER_ERROR");
    match status {
        Some(500..=599) if rejected => Outcome::Drift,
        Some(401 | 403 | 408 | 429 | 500..=599) => Outcome::Unavailable,
        Some(_) => Outcome::Drift,
        None if [
            "error sending request",
            "authentication required",
            "authentication expired",
        ]
        .iter()
        .any(|message| stderr.contains(message)) =>
        {
            Outcome::Unavailable
        }
        None => Outcome::Drift,
    }
}

/// Arguments after `pup`, up to the first shell operator.
fn command_args(command: &str) -> Vec<String> {
    let mut args = shell_words::split(command).expect("documented commands are valid shell");
    args.remove(0);
    if let Some(operator) = args
        .iter()
        .position(|arg| matches!(arg.as_str(), "|" | "||" | "&&" | ";" | ">" | ">>"))
    {
        args.truncate(operator);
    }
    args
}

fn run(file: &str, command: &str) -> Run {
    let mut args = command_args(command);
    if !args.iter().any(|arg| arg == "--read-only") {
        args.insert(0, "--read-only".into());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_pup"))
        .args(&args)
        .env("PUP_NO_UPDATE_CHECK", "1")
        .env_remove("PUP_MOCK_SERVER")
        .output()
        .expect("execute pup");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Run {
        file: file.to_string(),
        command: command.to_string(),
        outcome: classify(output.status.success(), &stderr),
        stderr,
    }
}

/// A Markdown summary: one row per command, then the errors of failed ones.
fn report(runs: &[Run]) -> String {
    let mut report = String::from(
        "## dd-idp documented commands\n\n| Result | File | Command |\n| --- | --- | --- |\n",
    );
    for run in runs {
        report.push_str(&format!(
            "| {} | {} | `{}` |\n",
            run.outcome.label(),
            run.file,
            run.command.replace('|', "\\|")
        ));
    }
    for run in runs
        .iter()
        .filter(|run| matches!(run.outcome, Outcome::Drift | Outcome::Unavailable))
    {
        let error: Vec<&str> = run.stderr.lines().take(5).collect();
        report.push_str(&format!(
            "\n### {}: `{}`\n\n```text\n{}\n```\n",
            run.outcome.label(),
            run.command.replace('`', "'"),
            error.join("\n")
        ));
    }
    report
}

#[test]
fn documented_idp_commands_still_run_against_a_live_org() {
    if std::env::var("PUP_IDP_RECIPES_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set PUP_IDP_RECIPES_LIVE=1 with Datadog credentials to run the documented dd-idp commands live");
        return;
    }
    let mut runs = Vec::new();
    for path in skill_files() {
        let markdown = std::fs::read_to_string(&path).expect("read a dd-idp skill file");
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        for command in documented_commands(&markdown) {
            let command =
                fill_placeholders(&command, |name| placeholder_value(name, configured_value));
            let mut result = run(&file, &command);
            if result.outcome == Outcome::Unavailable {
                result = run(&file, &command);
            }
            runs.push(result);
        }
    }
    let summary = report(&runs);
    println!("{summary}");
    if let Ok(path) = std::env::var("GITHUB_STEP_SUMMARY") {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .expect("open the step summary");
        writeln!(file, "{summary}").expect("write the step summary");
    }
    // `idp kinds list` can answer from Pup's curated index, but entity
    // commands always reach the API, so one of them must get through.
    assert!(
        runs.iter().any(|run| run.command.contains(" idp entities ")
            && matches!(run.outcome, Outcome::Ok | Outcome::NoData)),
        "no documented dd-idp entities command succeeded; check the credentials, DD_SITE, and access to the org"
    );
    let drifted = runs
        .iter()
        .filter(|run| run.outcome == Outcome::Drift)
        .count();
    assert_eq!(
        drifted, 0,
        "{drifted} documented dd-idp commands no longer run; see the report above"
    );
}

#[test]
fn commands_come_from_code_blocks_with_continuations_joined() {
    let markdown = "Run `pup idp kinds list` first.\n\n```bash\n# pup in a comment\n\
        pup --read-only idp entities query 'kind:service' \\\n  --field name \\\n  --limit 5\n\
        curl https://example.com \\\n  pup-not-a-command\npup --read-only idp kinds list\n```\n\n\
        ```text\nkind:service\n```\n";
    assert_eq!(
        documented_commands(markdown),
        vec![
            "pup --read-only idp entities query 'kind:service' --field name --limit 5",
            "pup --read-only idp kinds list",
        ]
    );
    assert!(documented_commands("Prose with `pup idp kinds list` only.").is_empty());
}

fn sample_commands() -> Vec<String> {
    skill_files()
        .iter()
        .flat_map(|file| documented_commands(&std::fs::read_to_string(file).unwrap()))
        .map(|command| fill_placeholders(&command, |name| placeholder_value(name, |_| None)))
        .collect()
}

#[test]
fn the_dd_idp_skill_documents_commands_to_check() {
    let commands = sample_commands();
    assert!(commands.len() >= 10, "found only {commands:?}");
    for command in commands {
        assert!(command.contains(" idp "), "{command}");
        assert!(!command_args(&command).is_empty(), "{command}");
    }
}

/// Sample values must suit each flag, or the live check would report drift
/// that is only in this file. A server with no routes keeps the run local.
#[cfg(debug_assertions)]
#[test]
fn documented_commands_parse_with_their_sample_values() {
    let server = mockito::Server::new();
    for command in sample_commands() {
        let args = command_args(&command);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = support::pup(&server, &args);
        assert_ne!(
            output.status.code(),
            Some(2),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn placeholders_get_configured_or_sample_values() {
    let configured = |name: &str| (name == "team-handle").then(|| "payments".to_string());
    let value = |name: &str| placeholder_value(name, configured);
    assert_eq!(
        fill_placeholders(
            r#"'kind:service AND owner:"<team-handle>" AND level:<2 AND count:>0'"#,
            value
        ),
        r#"'kind:service AND owner:"payments" AND level:<2 AND count:>0'"#
    );
    assert_eq!(
        fill_placeholders(r#"'ref:"<service-ref>"' a<b"#, value),
        r#"'ref:"ref:service:pup-recipe-check"' a<b"#
    );
    assert_eq!(
        fill_placeholders(
            r#"repository:"<org>/<repository>" AND number:<number>"#,
            value
        ),
        r#"repository:"pup-recipe-check/pup-recipe-check" AND number:1"#
    );
    let configured = |name: &str| (name == "service-name").then(|| "checkout".to_string());
    assert_eq!(
        placeholder_value("entity-ref", configured),
        "ref:service:checkout"
    );
}

#[test]
fn failures_are_classified_by_what_they_say_about_the_docs() {
    assert_eq!(classify(true, ""), Outcome::Ok);
    assert_eq!(
        classify(false, "Error: no entity found matching 'pup-recipe-check'"),
        Outcome::NoData
    );
    for stderr in [
        "Error: GET https://api.datad0g.com/api/v2/x failed (HTTP 503): busy",
        "Error: GET https://api.datad0g.com/api/v2/x failed (HTTP 500): {\"detail\":\"rpc error: code = ResourceExhausted desc = RESOURCE_EXHAUSTED\"}",
        "Error: GET https://api.datad0g.com/api/v2/x failed (HTTP 429): slow down",
        "Error: GET https://api.datad0g.com/api/v2/x failed (HTTP 403): forbidden",
        "Error: error sending request for url (https://api.datad0g.com/api/v2/x)",
        "Error: authentication required: set DD_ACCESS_TOKEN for bearer auth",
    ] {
        assert_eq!(classify(false, stderr), Outcome::Unavailable, "{stderr}");
    }
    for stderr in [
        "Error: failed to query Datadog entities: GET https://api.datad0g.com/x failed (HTTP 400): unknown field",
        "Error: GET https://api.datad0g.com/x failed (HTTP 404): unsupported kind: widget",
        "Error: GET https://api.datad0g.com/x failed (HTTP 500): {\"detail\":\"rpc error: code = InvalidArgument desc = USER_ERROR: requested relationship is not supported\"}",
        "error: unexpected argument '--feild' found",
        "Error: unknown field \"owenr\" for kind \"service\"",
    ] {
        assert_eq!(classify(false, stderr), Outcome::Drift, "{stderr}");
    }
}

#[test]
fn the_report_lists_every_command_and_explains_failures() {
    let runs = [
        Run {
            file: "SKILL.md".into(),
            command: "pup idp kinds list --jq '.kinds | length'".into(),
            outcome: Outcome::Ok,
            stderr: String::new(),
        },
        Run {
            file: "recipes.md".into(),
            command: "pup idp entities query 'kind:widget'".into(),
            outcome: Outcome::Drift,
            stderr: "Error: GET x failed (HTTP 404): unsupported kind: widget\n".into(),
        },
    ];
    let report = report(&runs);
    assert!(report.contains("| ok | SKILL.md | `pup idp kinds list --jq '.kinds \\| length'` |"));
    assert!(report.contains("| drift | recipes.md |"));
    assert!(report.contains("### drift: `pup idp entities query 'kind:widget'`"));
    assert!(report.contains("unsupported kind: widget"));
    assert!(!report.contains("### ok"));
}
