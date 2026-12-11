use super::*;

const SAVED: &str = r#"{"data":{"type":"notebooks","id":"123","attributes":{}}}"#;

struct Editor {
    directory: PathBuf,
    record: PathBuf,
    script: PathBuf,
}

impl Editor {
    fn new(script: &str) -> Self {
        let directory =
            std::env::temp_dir().join(format!("pup editor test {}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let record = directory.join("path");
        let script_path = directory.join("editor.sh");
        std::fs::write(
            &script_path,
            format!("set -eu\nprintf '%s' \"$2\" > \"$1\"\n{script}"),
        )
        .unwrap();
        Self {
            directory,
            record,
            script: script_path,
        }
    }

    fn command(&self, server: &mockito::Server) -> Command {
        let mut command = pup_command(server);
        command
            .env("PUP_CONFIG_DIR", self.directory.join("config"))
            .env("DD_SITE", "datadoghq.com")
            .env("DD_ORG", "fixture")
            .env_remove("DD_ACCESS_TOKEN");
        command.args(["notebooks", "editor", "123"]).env(
            "EDITOR",
            shell_words::join([
                "sh",
                self.script.to_str().unwrap(),
                self.record.to_str().unwrap(),
            ]),
        );
        command
    }

    fn markdown_path(&self) -> PathBuf {
        PathBuf::from(std::fs::read_to_string(&self.record).unwrap())
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        if self.record.exists() {
            let path = self.markdown_path();
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn source(server: &mut mockito::Server, section: bool) -> mockito::Mock {
    server
        .mock(
            "GET",
            if section {
                "/api/v2/notebooks/123/sections/sec_1"
            } else {
                "/api/v2/notebooks/123"
            },
        )
        .match_header("accept", "text/markdown")
        .with_header("content-type", "text/markdown")
        .with_body("# Original\n")
        .create()
}

#[test]
fn editor_unchanged_file_does_not_write() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let write = server.mock("PATCH", Matcher::Any).expect(0).create();
    let editor = Editor::new("test \"$(cat \"$2\")\" = '# Original'\n");
    let output = editor.command(&server).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(!editor.markdown_path().exists());
    read.assert();
    write.assert();
}

#[test]
fn editor_exit_flushes_immediately_even_on_nonzero_exit() {
    for exit_code in [0, 7] {
        let mut server = mockito::Server::new();
        let read = source(&mut server, false);
        let write = server
            .mock("PATCH", "/api/v2/notebooks/123")
            .match_header("content-type", "text/markdown")
            .match_header("prefer", "handling=strict")
            .match_body("# Final\n")
            .with_header("content-type", "application/vnd.api+json")
            .with_body(SAVED)
            .create();
        let editor = Editor::new(&format!("printf '# Final\\n' > \"$2\"\nexit {exit_code}\n"));
        let output = editor.command(&server).arg("--strict").output().unwrap();
        assert_eq!(
            output.status.success(),
            exit_code == 0,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        if exit_code == 0 {
            assert!(!editor.markdown_path().exists());
        } else {
            assert_eq!(
                std::fs::read_to_string(editor.markdown_path()).unwrap(),
                "# Final\n"
            );
            assert!(String::from_utf8_lossy(&output.stderr).contains("pending changes were synced"));
        }
        read.assert();
        write.assert();
    }
}

#[test]
fn editor_syncs_atomic_saves_live_and_flushes_edits_made_during_a_request() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let editor = Editor::new(
        "printf '# First\\n' > \"$2.new\"\nmv \"$2.new\" \"$2\"\n\
         n=0\nwhile [ ! -f \"$1.saving\" ]; do\n\
         n=$((n+1)); [ \"$n\" -lt 200 ] || exit 9\nsleep 0.05\ndone\n\
         printf '# Final\\n' > \"$2\"\ntouch \"$1.exiting\"\n",
    );
    let record = editor.record.clone();
    let first = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_header("prefer", "handling=lenient")
        .match_body("# First\n")
        .with_header("content-type", "application/vnd.api+json")
        .with_chunked_body(move |writer| {
            std::fs::write(record.with_extension("saving"), "")?;
            for _ in 0..200 {
                if record.with_extension("exiting").exists() {
                    return writer.write_all(SAVED.as_bytes());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "editor did not finish",
            ))
        })
        .create();
    let final_write = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_body("# Final\n")
        .with_header("content-type", "application/vnd.api+json")
        .with_body(SAVED)
        .create();
    let output = editor.command(&server).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    read.assert();
    first.assert();
    final_write.assert();
}

#[test]
fn editor_section_saves_use_scoped_replacement() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, true);
    let write = server
        .mock("POST", "/api/v2/notebooks/123/content")
        .match_header("content-type", "application/json")
        .match_body(Matcher::Json(json!({"operations": [{
            "op": "replace", "scope": {"type": "notebook_sections", "id": "sec_1"},
            "data": {"markdown": "## Final\n"}
        }]})))
        .with_header("content-type", "application/vnd.api+json")
        .with_body(SAVED)
        .create();
    let editor = Editor::new("printf '## Final\\n' > \"$2\"\n");
    let output = editor
        .command(&server)
        .args(["--section", "sec_1"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    read.assert();
    write.assert();
}

#[test]
fn editor_final_sync_failure_preserves_the_file_and_reports_its_path() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let write = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_body("# Final\n")
        .with_status(422)
        .with_body(r#"{"errors":["invalid document"]}"#)
        .create();
    let editor = Editor::new("printf '# Final\\n' > \"$2\"\n");
    let output = editor.command(&server).output().unwrap();
    assert!(!output.status.success());
    let path = editor.markdown_path();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "# Final\n");
    assert!(String::from_utf8_lossy(&output.stderr).contains(path.to_str().unwrap()));
    read.assert();
    write.assert();
}

#[test]
fn editor_failed_live_save_still_flushes_a_revert_to_the_original_text() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let editor = Editor::new(
        "printf '# Changed\\n' > \"$2\"\n\
         n=0\nwhile [ ! -f \"$1.failed\" ]; do\n\
         n=$((n+1)); [ \"$n\" -lt 200 ] || exit 9\nsleep 0.05\ndone\n\
         printf '# Original\\n' > \"$2\"\n",
    );
    let marker = editor.record.with_extension("failed");
    let failed = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_body("# Changed\n")
        .with_status(422)
        .with_chunked_body(move |writer| {
            std::fs::write(&marker, "")?;
            writer.write_all(br#"{"errors":["invalid document"]}"#)
        })
        .create();
    let reverted = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_body("# Original\n")
        .with_header("content-type", "application/vnd.api+json")
        .with_body(SAVED)
        .create();
    let output = editor.command(&server).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("notebook sync failed"));
    read.assert();
    failed.assert();
    reverted.assert();
}

#[test]
fn editor_rejected_save_waits_until_exit_before_retrying_unchanged_text() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let editor = Editor::new(
        "printf '# Rejected\\n' > \"$2\"\n\
         n=0\nwhile [ ! -f \"$1.rejected\" ]; do\n\
         n=$((n+1)); [ \"$n\" -lt 200 ] || exit 9\nsleep 0.05\ndone\n\
         sleep 3\n",
    );
    let marker = editor.record.with_extension("rejected");
    let rejected = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_body("# Rejected\n")
        .with_status(422)
        .with_chunked_body(move |writer| {
            std::fs::write(&marker, "")?;
            writer.write_all(br#"{"errors":["invalid document"]}"#)
        })
        // Keep the editor open beyond the retry interval: only the initial save
        // and final exit flush should send the rejected document.
        .expect(2)
        .create();
    let output = editor.command(&server).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(
        std::fs::read_to_string(editor.markdown_path()).unwrap(),
        "# Rejected\n"
    );
    read.assert();
    rejected.assert();
}

#[test]
fn editor_retries_transient_failures_while_the_editor_is_open() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let editor = Editor::new(
        "printf '# Changed\\n' > \"$2\"\n\
         n=0\nwhile [ ! -f \"$1.saved\" ]; do\n\
         n=$((n+1)); [ \"$n\" -lt 200 ] || exit 9\nsleep 0.05\ndone\n",
    );
    let failed = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_body("# Changed\n")
        .with_status(503)
        .with_body(r#"{"errors":["temporarily unavailable"]}"#)
        .create();
    let marker = editor.record.with_extension("saved");
    let saved = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_body("# Changed\n")
        .with_header("content-type", "application/vnd.api+json")
        .with_chunked_body(move |writer| {
            std::fs::write(&marker, "")?;
            writer.write_all(SAVED.as_bytes())
        })
        .create();
    let output = editor.command(&server).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!editor.markdown_path().exists());
    read.assert();
    failed.assert();
    saved.assert();
}

#[test]
fn editor_invalid_command_fails_before_fetching() {
    let mut server = mockito::Server::new();
    let read = server.mock("GET", Matcher::Any).expect(0).create();
    let editor = Editor::new("exit 9\n");
    for value in ["", "'unterminated"] {
        let output = editor
            .command(&server)
            .env("EDITOR", value)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!editor.record.exists());
    }
    read.assert();
}

#[test]
fn editor_read_only_and_explicit_jq_fail_before_fetching_or_launching() {
    let mut server = mockito::Server::new();
    let read = server.mock("GET", Matcher::Any).expect(0).create();
    let editor = Editor::new("exit 9\n");
    for args in [vec!["--read-only"], vec!["--jq", "."]] {
        let output = editor.command(&server).args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(!editor.record.exists());
    }
    read.assert();
}

fn write_tokens(directory: &std::path::Path, token: &str, expires_in: i64) {
    std::fs::create_dir_all(directory).unwrap();
    std::fs::write(
        directory.join("tokens_datadoghq_com.json"),
        serde_json::to_vec(&json!({
            "fixture": {
                "access_token": token,
                "refresh_token": "",
                "expires_in": expires_in,
                "issued_at": chrono::Utc::now().timestamp()
            },
            "other": {
                "access_token": "wrong-org-token",
                "refresh_token": "",
                "expires_in": 3600,
                "issued_at": chrono::Utc::now().timestamp()
            }
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn editor_reloads_the_selected_session_after_unauthorized_and_keeps_it_for_later_saves() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let editor = Editor::new(
        "printf '# Changed\\n' > \"$2\"\n\
         n=0\nwhile [ ! -f \"$1.saved\" ]; do\n\
         n=$((n+1)); [ \"$n\" -lt 200 ] || exit 9\nsleep 0.05\ndone\n\
         printf '# Final\\n' > \"$2\"\n",
    );
    let config = editor.directory.join("config");
    write_tokens(&config, "old-token", 3600);
    let rejected = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_header("authorization", "Bearer old-token")
        .match_body("# Changed\n")
        .with_status(401)
        .with_chunked_body(move |writer| {
            write_tokens(&config, "new-token", 3600);
            writer.write_all(b"expired")
        })
        .create();
    let marker = editor.record.with_extension("saved");
    let retried = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_header("authorization", "Bearer new-token")
        .match_body("# Changed\n")
        .with_header("content-type", "application/vnd.api+json")
        .with_chunked_body(move |writer| {
            std::fs::write(&marker, "")?;
            writer.write_all(SAVED.as_bytes())
        })
        .create();
    let final_write = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_header("authorization", "Bearer new-token")
        .match_body("# Final\n")
        .with_header("content-type", "application/vnd.api+json")
        .with_body(SAVED)
        .create();
    let output = editor.command(&server).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    read.assert();
    rejected.assert();
    retried.assert();
    final_write.assert();
}

#[test]
fn editor_never_replaces_an_explicit_token_with_a_stored_session() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let editor = Editor::new("printf '# Final\\n' > \"$2\"\n");
    write_tokens(&editor.directory.join("config"), "stored-token", 3600);
    let rejected = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_header("authorization", "Bearer explicit-token")
        .with_status(401)
        .with_body("expired")
        .create();
    let unexpected = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_header("authorization", "Bearer stored-token")
        .expect(0)
        .create();
    let output = editor
        .command(&server)
        .env("DD_ACCESS_TOKEN", "explicit-token")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(
        std::fs::read_to_string(editor.markdown_path()).unwrap(),
        "# Final\n"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("HTTP 401"));
    read.assert();
    rejected.assert();
    unexpected.assert();
}

#[test]
fn editor_failed_refresh_preserves_the_final_file() {
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let editor = Editor::new("printf '# Final\\n' > \"$2\"\n");
    let config = editor.directory.join("config");
    write_tokens(&config, "old-token", 3600);
    let rejected = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .match_header("authorization", "Bearer old-token")
        .with_status(401)
        .with_chunked_body(move |writer| {
            write_tokens(&config, "old-token", 0);
            writer.write_all(b"expired")
        })
        .create();
    let output = editor.command(&server).output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("no refresh token available"), "{error}");
    assert!(
        error.contains(editor.markdown_path().to_str().unwrap()),
        "{error}"
    );
    assert_eq!(
        std::fs::read_to_string(editor.markdown_path()).unwrap(),
        "# Final\n"
    );
    read.assert();
    rejected.assert();
}

#[test]
fn editor_bounds_a_stalled_response_body_and_reports_the_recovery_file() {
    use std::time::{Duration, Instant};
    let mut server = mockito::Server::new();
    let read = source(&mut server, false);
    let editor = Editor::new("printf '# Final\\n' > \"$2\"\n");
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let stalled = server
        .mock("PATCH", "/api/v2/notebooks/123")
        .with_header("content-type", "application/vnd.api+json")
        .with_chunked_body(move |writer| {
            writer.write_all(b"{")?;
            let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(40));
            Ok(())
        })
        .create();
    let mut child = editor
        .command(&server)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(35);
    let exited = loop {
        if child.try_wait().unwrap().is_some() {
            break true;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            break false;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = child.wait_with_output().unwrap();
    let _ = release.send(());
    assert!(exited, "editor save exceeded its deadline");
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("notebook save timed out"), "{error}");
    assert!(
        error.contains(editor.markdown_path().to_str().unwrap()),
        "{error}"
    );
    assert_eq!(
        std::fs::read_to_string(editor.markdown_path()).unwrap(),
        "# Final\n"
    );
    read.assert();
    stalled.assert();
}
