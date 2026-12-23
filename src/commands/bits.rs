use anyhow::Result;

use crate::commands::assistant_api;
use crate::config::Config;
use crate::formatter;

/// Warning for the legacy agent flags, which the assistant and codegen APIs
/// have no equivalent for. Returns `None` when neither flag was used.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn ignored_agent_flags_warning(
    agent_id: Option<&str>,
    auto_create: bool,
) -> Option<String> {
    let mut flags = Vec::new();
    if agent_id.is_some_and(|id| !id.is_empty()) {
        flags.push("--agent-id");
    }
    if auto_create {
        flags.push("--auto-create");
    }
    if flags.is_empty() {
        return None;
    }
    let verb = if flags.len() == 1 { "is" } else { "are" };
    Some(format!(
        "Warning: {} {verb} ignored; Bits AI no longer uses agent IDs.",
        flags.join(" and ")
    ))
}

/// Ask Datadog Bits AI a natural-language question through the Bits Chat API.
///
/// Every turn goes to one conversation: `conversation_id` when given,
/// otherwise a new one. With `interactive`, keeps reading questions from stdin
/// after the optional initial `query`.
#[cfg(not(target_arch = "wasm32"))]
pub async fn ask(
    cfg: &Config,
    query: Option<&str>,
    conversation_id: Option<String>,
    agent_id: Option<String>,
    stream: bool,
    interactive: bool,
    auto_create: bool,
) -> Result<()> {
    cfg.validate_auth()?;

    if !interactive && query.is_none() {
        anyhow::bail!("a query is required (or use --interactive for a conversation)");
    }
    if let Some(warning) = ignored_agent_flags_warning(agent_id.as_deref(), auto_create) {
        eprintln!("{warning}");
    }

    let conversation_id = match conversation_id.filter(|id| !id.is_empty()) {
        Some(id) => {
            assistant_api::validate_conversation_id(&id)?;
            id
        }
        None => assistant_api::new_conversation_id(),
    };
    // Printed first so the ID survives Ctrl+C or a failed later turn.
    eprintln!("{}", continuation_hint(&conversation_id));

    if let Some(q) = query {
        send_turn(cfg, &conversation_id, q, stream).await?;
    }

    if interactive {
        interactive_loop(cfg, &conversation_id, stream).await?;
    }
    Ok(())
}

/// Tells the user how to continue a conversation later.
#[cfg(not(target_arch = "wasm32"))]
fn continuation_hint(conversation_id: &str) -> String {
    format!(
        "Conversation: {conversation_id} (continue it with: pup bits ask --conversation-id {conversation_id} \"...\")"
    )
}

#[cfg(not(target_arch = "wasm32"))]
async fn interactive_loop(cfg: &Config, conversation_id: &str, stream: bool) -> Result<()> {
    use std::io::{BufRead, Write};

    eprintln!("Bits AI interactive session (Ctrl+D or 'exit' to quit)");
    eprintln!("─────────────────────────────────────────────────────");

    let stdin = std::io::stdin();
    loop {
        eprint!("> ");
        let _ = std::io::stderr().flush();

        let mut line = String::new();
        match stdin.lock().read_line(&mut line) {
            Ok(0) => break, // EOF (Ctrl+D)
            Ok(_) => {}
            Err(e) => anyhow::bail!("Failed to read input: {e}"),
        }

        let input = line.trim();
        if input.is_empty() {
            continue;
        }
        if input == "exit" || input == "quit" {
            break;
        }

        send_turn(cfg, conversation_id, input, stream).await?;
        eprintln!(); // blank line between turns for readability
    }
    Ok(())
}

/// Sends one question and prints the answer: as it streams, or all at once.
#[cfg(not(target_arch = "wasm32"))]
async fn send_turn(cfg: &Config, conversation_id: &str, query: &str, stream: bool) -> Result<()> {
    use std::io::Write;

    let mut answer = String::new();
    assistant_api::send_message(cfg, conversation_id, query, |event| match event {
        assistant_api::StreamEvent::Text(text) => {
            if stream {
                print!("{text}");
                let _ = std::io::stdout().flush();
            }
            answer.push_str(text);
        }
        assistant_api::StreamEvent::ApprovalRequested(title) => {
            eprintln!("\n{}", approval_notice(title));
        }
        assistant_api::StreamEvent::Error(_) | assistant_api::StreamEvent::TurnEnded => {}
    })
    .await?;

    let streamed = !answer.trim().is_empty();
    if !streamed {
        // The stream carried no answer text pup recognizes; read the saved turn.
        let history = assistant_api::conversation_history(cfg, conversation_id).await?;
        answer = assistant_api::last_answer(&history);
    }

    if answer.trim().is_empty() {
        eprintln!("Bits AI returned no text answer for this question.");
    } else if stream && streamed {
        println!();
    } else {
        println!("{answer}");
    }
    Ok(())
}

/// Message shown when the assistant asks to run an action that needs approval.
#[cfg(not(target_arch = "wasm32"))]
fn approval_notice(title: &str) -> String {
    format!(
        "Bits AI wants to run \"{title}\", which needs your approval. pup cannot approve actions; \
         open this conversation in Bits AI in the Datadog app to review it."
    )
}

/// Lists your recent Bits AI conversations.
pub async fn conversations_list(
    cfg: &Config,
    page_size: Option<u32>,
    page_token: Option<&str>,
) -> Result<()> {
    cfg.validate_auth()?;
    let resp = assistant_api::list_conversations(cfg, page_size, page_token).await?;
    let conversations = resp
        .pointer("/data/attributes/conversations")
        .cloned()
        .unwrap_or_else(|| serde_json::json!([]));
    let meta = formatter::Metadata {
        count: conversations.as_array().map(Vec::len),
        next_cursor: resp
            .pointer("/data/attributes/next_page_token")
            .and_then(|v| v.as_str())
            .filter(|t| !t.is_empty())
            .map(str::to_owned),
        ..Default::default()
    };
    formatter::output_with_meta(cfg, &conversations, &meta)
}

/// Shows the messages of one Bits AI conversation.
pub async fn conversations_get(cfg: &Config, conversation_id: &str) -> Result<()> {
    cfg.validate_auth()?;
    let resp = assistant_api::conversation_history(cfg, conversation_id).await?;
    let attributes = resp.pointer("/data/attributes").cloned().unwrap_or(resp);
    formatter::output(cfg, &attributes)
}

// ---------------------------------------------------------------------------
// WASM stub
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
pub async fn ask(
    _cfg: &Config,
    _query: Option<&str>,
    _conversation_id: Option<String>,
    _agent_id: Option<String>,
    _stream: bool,
    _interactive: bool,
    _auto_create: bool,
) -> Result<()> {
    anyhow::bail!("bits ask is not supported in WASM builds")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;

    const CONV: &str = "d0c017f6-c926-45d4-ad35-03b12e1c0aa1";

    fn fragment(text: &str) -> String {
        serde_json::json!({"data": {"attributes": {"conversation_id": CONV, "structured_message": {
            "role": "assistant", "message_id": "m1",
            "content": {"type": "markdown_fragment", "content": text}
        }}}})
        .to_string()
    }

    #[test]
    fn test_ignored_agent_flags_warning() {
        assert_eq!(ignored_agent_flags_warning(None, false), None);
        assert_eq!(ignored_agent_flags_warning(Some(""), false), None);
        let w = ignored_agent_flags_warning(Some("abc"), false).unwrap();
        assert!(w.contains("--agent-id") && !w.contains("--auto-create"));
        assert!(w.contains("--agent-id is ignored"));
        let w = ignored_agent_flags_warning(Some("abc"), true).unwrap();
        assert!(w.contains("--agent-id and --auto-create are ignored"));
        assert!(ignored_agent_flags_warning(None, true)
            .unwrap()
            .contains("--auto-create"));
    }

    #[test]
    fn test_approval_notice_names_action() {
        assert!(approval_notice("Create notebook").contains("\"Create notebook\""));
    }

    #[test]
    fn test_continuation_hint_names_resume_command() {
        let id = "550e8400-e29b-41d4-a716-446655440000";
        let hint = continuation_hint(id);
        assert!(hint.starts_with(&format!("Conversation: {id} ")), "{hint}");
        assert!(hint.contains(&format!("pup bits ask --conversation-id {id} ")));
    }

    #[tokio::test]
    async fn test_ask_requires_query_without_interactive() {
        let _lock = lock_env().await;
        let server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let err = ask(&cfg, None, None, None, true, false, false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("a query is required"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_ask_requires_auth() {
        let _lock = lock_env().await;
        let mut cfg = default_test_config();
        cfg.api_key = None;
        cfg.app_key = None;
        let err = ask(&cfg, Some("q"), None, None, true, false, false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("authentication"), "{err}");
    }

    #[tokio::test]
    async fn test_ask_rejects_invalid_conversation_id() {
        let _lock = lock_env().await;
        let server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let err = ask(
            &cfg,
            Some("q"),
            Some("../../x".into()),
            None,
            true,
            false,
            false,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("expected a UUID"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_ask_streams_answer_to_given_conversation() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock(
                "POST",
                format!("{}/{CONV}", assistant_api::CONVERSATION_PATH).as_str(),
            )
            .with_status(200)
            .with_body(format!("{}\n\n{}\n\n", fragment("All "), fragment("good")))
            .expect(1)
            .create_async()
            .await;
        // Deprecated flags are accepted and ignored.
        ask(
            &cfg,
            Some("status?"),
            Some(CONV.into()),
            Some("agent".into()),
            true,
            false,
            true,
        )
        .await
        .expect("ask should succeed");
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_ask_new_conversation_without_stream() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock(
                "POST",
                mockito::Matcher::Regex(format!(
                    "^{}/[0-9a-f-]{{36}}$",
                    assistant_api::CONVERSATION_PATH
                )),
            )
            .with_status(200)
            .with_body(fragment("answer"))
            .expect(1)
            .create_async()
            .await;
        ask(&cfg, Some("q"), None, None, false, false, false)
            .await
            .unwrap();
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_ask_falls_back_to_history_when_stream_has_no_text() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let post = server
            .mock(
                "POST",
                format!("{}/{CONV}", assistant_api::CONVERSATION_PATH).as_str(),
            )
            .with_status(200)
            .with_body("{\"data\":{\"attributes\":{\"structured_message\":null}}}\n\n")
            .create_async()
            .await;
        let history = server
            .mock(
                "GET",
                format!("{}/{CONV}", assistant_api::CONVERSATION_HISTORY_PATH).as_str(),
            )
            .with_status(200)
            .with_body(
                r#"{"data":{"attributes":{"messages":[
                    {"role":"user","content":{"type":"markdown_fragment","content":"q"}},
                    {"role":"assistant","content":{"type":"markdown_fragment","content":"saved"}}
                ]}}}"#,
            )
            .expect(1)
            .create_async()
            .await;
        ask(&cfg, Some("q"), Some(CONV.into()), None, true, false, false)
            .await
            .unwrap();
        post.assert_async().await;
        history.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_ask_propagates_http_errors() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _m = server
            .mock(
                "POST",
                format!("{}/{CONV}", assistant_api::CONVERSATION_PATH).as_str(),
            )
            .with_status(500)
            .with_body("boom")
            .create_async()
            .await;
        let err = ask(&cfg, Some("q"), Some(CONV.into()), None, true, false, false)
            .await
            .unwrap_err();
        assert_eq!(
            err.downcast_ref::<crate::raw_client::HttpError>()
                .unwrap()
                .status,
            500
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_conversations_list_and_get() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let list = server
            .mock("GET", assistant_api::USER_CONVERSATIONS_PATH)
            .match_query(mockito::Matcher::UrlEncoded("page_size".into(), "2".into()))
            .with_status(200)
            .with_body(
                r#"{"data":{"attributes":{"conversations":[{"conversation_id":"c1","title":"t"}],"next_page_token":"n"}}}"#,
            )
            .create_async()
            .await;
        conversations_list(&cfg, Some(2), None).await.unwrap();
        list.assert_async().await;

        let get = server
            .mock(
                "GET",
                format!("{}/{CONV}", assistant_api::CONVERSATION_HISTORY_PATH).as_str(),
            )
            .with_status(200)
            .with_body(r#"{"data":{"attributes":{"title":"t","messages":[]}}}"#)
            .create_async()
            .await;
        conversations_get(&cfg, CONV).await.unwrap();
        get.assert_async().await;

        assert!(conversations_get(&cfg, "nope").await.is_err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_conversations_list_tolerates_missing_attributes() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _m = server
            .mock("GET", assistant_api::USER_CONVERSATIONS_PATH)
            .with_status(200)
            .with_body("{}")
            .create_async()
            .await;
        conversations_list(&cfg, None, None).await.unwrap();
        cleanup_env();
    }
}
