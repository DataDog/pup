//! Cloning must be blocked before the CLI reads mutation inputs or calls the API.
#![cfg(all(debug_assertions, feature = "native"))]

#[path = "support/idp_cli.rs"]
#[allow(dead_code)]
mod support;

use mockito::{Matcher, Server};

#[test]
fn read_only_blocks_dataset_clone_before_input_is_read() {
    let mut server = Server::new();
    let request = server.mock("POST", Matcher::Any).expect(0).create();
    let input = std::env::temp_dir().join(format!("pup-clone-{}.json", uuid::Uuid::new_v4()));
    assert!(!input.exists());
    let output = support::pup(
        &server,
        &[
            "--read-only",
            "llm-obs",
            "datasets",
            "clone",
            "--project-id",
            "project",
            "--dataset-id",
            "dataset",
            "--file",
            input.to_str().unwrap(),
        ],
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains("read-only"), "{message}");
    assert!(message.contains("write operation 'clone'"), "{message}");
    request.assert();
}
