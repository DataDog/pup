//! Client for the Bits AI assistant (chat) API, used by `pup bits ask`.
//!
//! This is the conversation API the Bits CLI uses. The assistant runs
//! its own (server-side) tools; pup only sends the user's question and renders
//! the streamed answer.
//!
//! Wire format:
//! - `POST /api/v2/assistant/conversation/{id}` with a JSON:API body
//!   `{"data":{"type":"assistant-request","id":"assistant-request","attributes":{...}}}`.
//!   The client picks the conversation UUID; posting to a new ID starts a
//!   conversation and posting to an existing ID continues it.
//! - The response is `text/event-stream`, but each frame is a bare JSON
//!   document followed by a blank line (no `data:` prefix). Answer text arrives
//!   in `data.attributes.structured_message.content` with
//!   `type == "markdown_fragment"`. Errors arrive as `{"errors":[...]}` frames.
//!
//! Keep all wire-format details in this module so they can change in one place.

// WASM builds keep the list/history calls but not the streaming chat
// (`bits ask` is native-only), so the stream decoding is unused there.
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use anyhow::Result;

use crate::config::Config;
use crate::raw_client;

/// Sends a message, starting or continuing the conversation in the path.
pub const CONVERSATION_PATH: &str = "/api/v2/assistant/conversation";
/// Lists the caller's conversations.
pub const USER_CONVERSATIONS_PATH: &str = "/api/v2/assistant/user-conversations";
/// Reads one conversation's messages.
pub const CONVERSATION_HISTORY_PATH: &str = "/api/v2/assistant/conversation-history";

/// JSON:API resource type (and fixed ID) of a chat request.
const REQUEST_TYPE: &str = "assistant-request";
/// Request profile for terminal clients: standard Markdown, no widgets. The
/// Bits CLI sends the same profile, and its conversations appear in
/// the Bits AI web history.
const PROFILE: &str = "cli";
/// Surface header the Bits CLI sends alongside the `cli` profile.
const SURFACE_HEADER: (&str, &str) = ("X-Datadog-Bits-Surface", "cli");

/// One decoded event from the chat stream that pup acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent {
    /// A fragment of the assistant's Markdown answer.
    Text(String),
    /// The assistant asked the client to approve an action (pup cannot).
    ApprovalRequested(String),
    /// The server reported an error for this turn.
    Error(String),
    /// The assistant's turn ended.
    TurnEnded,
}

/// Returns a new random conversation ID.
pub fn new_conversation_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Validates a user-supplied conversation ID before it is placed in a URL path.
pub fn validate_conversation_id(id: &str) -> Result<()> {
    uuid::Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| anyhow::anyhow!("invalid conversation ID {id:?}: expected a UUID"))
}

/// Builds the request body that sends `message` to the assistant.
pub fn message_body(message: &str) -> serde_json::Value {
    serde_json::json!({
        "data": {
            "type": REQUEST_TYPE,
            "id": REQUEST_TYPE,
            "attributes": {
                "message": message,
                "profile": PROFILE,
            }
        }
    })
}

/// Splits a byte stream into frames separated by a blank line.
///
/// Works on bytes so a multi-byte UTF-8 character split across network chunks
/// is decoded only once the whole frame has arrived.
#[derive(Debug, Default)]
pub struct FrameSplitter {
    buffer: Vec<u8>,
}

impl FrameSplitter {
    /// Appends `chunk` and returns every frame it completed.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some((end, separator_len)) = find_frame_end(&self.buffer) {
            let rest = self.buffer.split_off(end + separator_len);
            self.buffer.truncate(end);
            frames.push(String::from_utf8_lossy(&self.buffer).into_owned());
            self.buffer = rest;
        }
        frames
    }

    /// Returns the trailing frame left when the stream closed without a separator.
    pub fn finish(self) -> Option<String> {
        let frame = String::from_utf8_lossy(&self.buffer).into_owned();
        (!frame.trim().is_empty()).then_some(frame)
    }
}

/// Finds the first `\n\n` or `\r\n\r\n` and returns its start and length.
fn find_frame_end(buffer: &[u8]) -> Option<(usize, usize)> {
    let lf = buffer.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2));
    let crlf = buffer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| (i, 4));
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (a, b) => a.or(b),
    }
}

/// Decodes one stream frame. Keepalives, title updates, thinking, tool
/// progress and other content pup does not render return `None`.
pub fn parse_frame(frame: &str) -> Option<StreamEvent> {
    let json = frame_json(frame)?;
    let val: serde_json::Value = serde_json::from_str(&json).ok()?;

    if let Some(errors) = val.get("errors").and_then(|v| v.as_array()) {
        return Some(StreamEvent::Error(describe_errors(errors)));
    }

    let message = val.pointer("/data/attributes/structured_message")?;
    if message.get("role").and_then(|v| v.as_str()) == Some("user") {
        return None;
    }
    let content = message.get("content")?;
    let text = content
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let is_error = message.get("is_error").and_then(|v| v.as_bool()) == Some(true);

    match content.get("type").and_then(|v| v.as_str())? {
        "markdown_fragment" if is_error && !text.is_empty() => {
            Some(StreamEvent::Error(text.to_string()))
        }
        "markdown_fragment" if !text.is_empty() => Some(StreamEvent::Text(text.to_string())),
        "client_tool_call" => {
            let title = content
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("an action");
            Some(StreamEvent::ApprovalRequested(title.to_string()))
        }
        "turn_status" if content.get("status").and_then(|v| v.as_str()) == Some("ended") => {
            Some(StreamEvent::TurnEnded)
        }
        _ => None,
    }
}

/// Returns the JSON document in a frame, tolerating SSE `data:` framing.
fn frame_json(frame: &str) -> Option<String> {
    let mut parts = Vec::new();
    for line in frame.lines() {
        let line = line.trim_end_matches('\r');
        if line.starts_with(':') || line.starts_with("event:") || line.starts_with("id:") {
            continue;
        }
        let data = line
            .strip_prefix("data:")
            .map(|d| d.strip_prefix(' ').unwrap_or(d))
            .unwrap_or(line);
        parts.push(data);
    }
    let json = parts.join("\n");
    (!json.trim().is_empty()).then_some(json)
}

fn describe_errors(errors: &[serde_json::Value]) -> String {
    let parts: Vec<String> = errors
        .iter()
        .map(|e| {
            let title = e.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let detail = e.get("detail").and_then(|v| v.as_str()).unwrap_or("");
            let status = e.get("status").and_then(|v| v.as_str()).unwrap_or("");
            let text = match (title.is_empty(), detail.is_empty()) {
                (false, false) if title != detail => format!("{title}: {detail}"),
                (false, _) => title.to_string(),
                (true, false) => detail.to_string(),
                (true, true) => "unknown error".to_string(),
            };
            if status.is_empty() || text.contains(status) {
                text
            } else {
                format!("{text} (status {status})")
            }
        })
        .collect();
    parts.join("; ")
}

/// Sends `message` to the conversation and calls `on_event` for each decoded
/// stream event until the turn ends or the stream closes.
#[cfg(not(target_arch = "wasm32"))]
pub async fn send_message(
    cfg: &Config,
    conversation_id: &str,
    message: &str,
    mut on_event: impl FnMut(&StreamEvent),
) -> Result<()> {
    use futures::StreamExt;

    validate_conversation_id(conversation_id)?;
    let path = format!("{CONVERSATION_PATH}/{conversation_id}");
    let resp = raw_client::raw_post_stream(
        cfg,
        &path,
        message_body(message),
        "text/event-stream",
        &[SURFACE_HEADER],
    )
    .await
    .map_err(with_access_hint)?;

    let mut splitter = FrameSplitter::default();
    let mut bytes = resp.bytes_stream();
    while let Some(chunk) = bytes.next().await {
        let chunk = chunk.map_err(|e| anyhow::anyhow!("Bits AI stream read error: {e}"))?;
        for frame in splitter.push(&chunk) {
            if handle_frame(&frame, &mut on_event)? {
                return Ok(());
            }
        }
    }
    if let Some(frame) = splitter.finish() {
        handle_frame(&frame, &mut on_event)?;
    }
    Ok(())
}

/// Dispatches one frame. Returns `Ok(true)` once the turn has ended.
fn handle_frame(frame: &str, on_event: &mut impl FnMut(&StreamEvent)) -> Result<bool> {
    let Some(event) = parse_frame(frame) else {
        return Ok(false);
    };
    if let StreamEvent::Error(msg) = &event {
        anyhow::bail!("Bits AI error: {msg}");
    }
    on_event(&event);
    Ok(event == StreamEvent::TurnEnded)
}

/// Lists the caller's conversations, newest first.
pub async fn list_conversations(
    cfg: &Config,
    page_size: Option<u32>,
    page_token: Option<&str>,
) -> Result<serde_json::Value> {
    let page_size = page_size.map(|n| n.to_string());
    let mut query: Vec<(&str, &str)> = Vec::new();
    if let Some(size) = page_size.as_deref() {
        query.push(("page_size", size));
    }
    if let Some(token) = page_token.filter(|t| !t.is_empty()) {
        query.push(("page_token", token));
    }
    raw_client::raw_get(cfg, USER_CONVERSATIONS_PATH, &query)
        .await
        .map_err(with_access_hint)
}

/// Reads the messages of one conversation.
pub async fn conversation_history(
    cfg: &Config,
    conversation_id: &str,
) -> Result<serde_json::Value> {
    validate_conversation_id(conversation_id)?;
    let path = format!("{CONVERSATION_HISTORY_PATH}/{conversation_id}");
    raw_client::raw_get(cfg, &path, &[])
        .await
        .map_err(with_access_hint)
}

/// Returns the assistant's Markdown answer to the most recent user message in
/// a conversation-history response.
pub fn last_answer(history: &serde_json::Value) -> String {
    let Some(messages) = history
        .pointer("/data/attributes/messages")
        .and_then(|v| v.as_array())
    else {
        return String::new();
    };
    let start = messages
        .iter()
        .rposition(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        .map_or(0, |i| i + 1);
    let parts: Vec<&str> = messages[start..]
        .iter()
        .filter(|m| m.get("role").and_then(|v| v.as_str()) == Some("assistant"))
        .filter(|m| {
            m.pointer("/content/type").and_then(|v| v.as_str()) == Some("markdown_fragment")
        })
        .filter_map(|m| m.pointer("/content/content").and_then(|v| v.as_str()))
        .filter(|text| !text.is_empty())
        .collect();
    parts.join("\n\n")
}

/// Hint appended to Bits Chat authentication and permission failures.
const ACCESS_HINT: &str = "Bits AI chat requires the assistant_access permission. With OAuth, run 'pup auth login' again so the token includes the assistant_access scope; with DD_API_KEY + DD_APP_KEY, check that the application key and its owner's role allow Bits AI.";

/// Adds an actionable hint to 401/403 responses, keeping the original error
/// (and its typed [`raw_client::HttpError`]) in the chain.
fn with_access_hint(err: anyhow::Error) -> anyhow::Error {
    let status = err
        .downcast_ref::<raw_client::HttpError>()
        .map(|e| e.status);
    match status {
        Some(401 | 403) => err.context(ACCESS_HINT),
        _ => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;

    const CONV: &str = "d0c017f6-c926-45d4-ad35-03b12e1c0aa1";

    fn fragment(text: &str) -> String {
        serde_json::json!({
            "data": {
                "type": "assistant-response",
                "id": "x",
                "attributes": {
                    "conversation_id": CONV,
                    "structured_message": {
                        "role": "assistant",
                        "message_id": "m1",
                        "content": {"type": "markdown_fragment", "content": text}
                    }
                }
            }
        })
        .to_string()
    }

    fn content_frame(content: serde_json::Value) -> String {
        serde_json::json!({
            "data": {"attributes": {"conversation_id": CONV, "structured_message": {
                "role": "assistant", "message_id": "m1", "content": content
            }}}
        })
        .to_string()
    }

    #[test]
    fn test_message_body_shape() {
        let body = message_body("hello");
        assert_eq!(body["data"]["type"], "assistant-request");
        assert_eq!(body["data"]["id"], "assistant-request");
        assert_eq!(body["data"]["attributes"]["message"], "hello");
        assert_eq!(body["data"]["attributes"]["profile"], "cli");
        assert!(body["data"]["attributes"].get("conversation_id").is_none());
    }

    #[test]
    fn test_validate_conversation_id() {
        assert!(validate_conversation_id(CONV).is_ok());
        assert!(validate_conversation_id(&new_conversation_id()).is_ok());
        for bad in [
            "",
            "abc",
            "../etc/passwd",
            "d0c017f6-c926-45d4-ad35-03b12e1c0aa1/x",
        ] {
            let err = validate_conversation_id(bad).unwrap_err().to_string();
            assert!(err.contains("expected a UUID"), "{bad}: {err}");
        }
    }

    #[test]
    fn test_frame_splitter_handles_split_chunks_and_utf8() {
        let mut splitter = FrameSplitter::default();
        let text = "héllo\n\nwörld\r\n\r\ntail";
        let bytes = text.as_bytes();
        // Split inside the two-byte 'é' and inside the separators.
        let mut frames = splitter.push(&bytes[..2]);
        frames.extend(splitter.push(&bytes[2..8]));
        frames.extend(splitter.push(&bytes[8..]));
        assert_eq!(frames, vec!["héllo".to_string(), "wörld".to_string()]);
        assert_eq!(splitter.finish(), Some("tail".to_string()));
    }

    #[test]
    fn test_frame_splitter_finish_ignores_blank_tail() {
        let mut splitter = FrameSplitter::default();
        assert!(splitter.push(b"a\n\n\n").len() == 1);
        assert_eq!(splitter.finish(), None);
    }

    #[test]
    fn test_parse_frame_markdown_fragment() {
        assert_eq!(
            parse_frame(&fragment("Hi")),
            Some(StreamEvent::Text("Hi".into()))
        );
        // SSE `data:` framing is tolerated.
        assert_eq!(
            parse_frame(&format!("event: message\ndata: {}", fragment("Yo"))),
            Some(StreamEvent::Text("Yo".into()))
        );
    }

    #[test]
    fn test_parse_frame_ignores_non_answer_content() {
        // Keepalive / title-only frames.
        let keepalive =
            r#"{"data":{"attributes":{"conversation_id":"c","structured_message":null}}}"#;
        assert_eq!(parse_frame(keepalive), None);
        assert_eq!(parse_frame(""), None);
        assert_eq!(parse_frame(": ping"), None);
        assert_eq!(parse_frame("not json"), None);
        // Empty fork-point chunk, thinking and tool progress.
        assert_eq!(parse_frame(&fragment("")), None);
        let thinking = content_frame(serde_json::json!({"type": "thinking", "content": "hmm"}));
        assert_eq!(parse_frame(&thinking), None);
        let tool = content_frame(serde_json::json!({"type": "tool_call", "tool_call_id": "t"}));
        assert_eq!(parse_frame(&tool), None);
        // Echoed user message.
        let user = serde_json::json!({"data": {"attributes": {"structured_message": {
            "role": "user", "content": {"type": "markdown_fragment", "content": "question"}
        }}}})
        .to_string();
        assert_eq!(parse_frame(&user), None);
    }

    #[test]
    fn test_parse_frame_errors_approval_and_turn_end() {
        let errors =
            r#"{"errors":[{"title":"Request timed out","detail":"Please retry.","status":"504"}]}"#;
        assert_eq!(
            parse_frame(errors),
            Some(StreamEvent::Error(
                "Request timed out: Please retry. (status 504)".into()
            ))
        );
        let same = r#"{"errors":[{"title":"403","detail":"403","status":"403"}]}"#;
        assert_eq!(parse_frame(same), Some(StreamEvent::Error("403".into())));
        let empty = r#"{"errors":[{}]}"#;
        assert_eq!(
            parse_frame(empty),
            Some(StreamEvent::Error("unknown error".into()))
        );

        let marker = serde_json::json!({"data": {"attributes": {"structured_message": {
            "role": "assistant", "is_error": true,
            "content": {"type": "markdown_fragment", "content": "agent failed"}
        }}}})
        .to_string();
        assert_eq!(
            parse_frame(&marker),
            Some(StreamEvent::Error("agent failed".into()))
        );

        let approval = content_frame(serde_json::json!({
            "type": "client_tool_call", "tool_call_id": "c1", "title": "Create notebook",
            "metadata": {"name": "approval_request"}
        }));
        assert_eq!(
            parse_frame(&approval),
            Some(StreamEvent::ApprovalRequested("Create notebook".into()))
        );

        let ended = content_frame(serde_json::json!({"type": "turn_status", "status": "ended"}));
        assert_eq!(parse_frame(&ended), Some(StreamEvent::TurnEnded));
        let started =
            content_frame(serde_json::json!({"type": "turn_status", "status": "started"}));
        assert_eq!(parse_frame(&started), None);
    }

    #[test]
    fn test_last_answer_returns_reply_to_latest_question() {
        let history = serde_json::json!({"data": {"attributes": {"messages": [
            {"role": "user", "content": {"type": "markdown_fragment", "content": "first"}},
            {"role": "assistant", "content": {"type": "markdown_fragment", "content": "old"}},
            {"role": "user", "content": {"type": "markdown_fragment", "content": "second"}},
            {"role": "assistant", "content": {"type": "thinking", "content": "hidden"}},
            {"role": "assistant", "content": {"type": "markdown_fragment", "content": "new 1"}},
            {"role": "assistant", "content": {"type": "markdown_fragment", "content": ""}},
            {"role": "assistant", "content": {"type": "markdown_fragment", "content": "new 2"}}
        ]}}});
        assert_eq!(last_answer(&history), "new 1\n\nnew 2");
        assert_eq!(last_answer(&serde_json::json!({})), "");
        let no_user = serde_json::json!({"data": {"attributes": {"messages": [
            {"role": "assistant", "content": {"type": "markdown_fragment", "content": "hi"}}
        ]}}});
        assert_eq!(last_answer(&no_user), "hi");
    }

    #[tokio::test]
    async fn test_send_message_streams_events_until_turn_end() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let ended = content_frame(serde_json::json!({"type": "turn_status", "status": "ended"}));
        let body = format!(
            "{}\n\n\n\n{}\n\n{}\n\n{}\n\n",
            fragment("Hello"),
            fragment(", world"),
            ended,
            fragment("after end is ignored")
        );
        let mock = server
            .mock("POST", format!("{CONVERSATION_PATH}/{CONV}").as_str())
            .match_header("X-Datadog-Bits-Surface", "cli")
            .match_header("Accept", "text/event-stream")
            .match_header("DD-API-KEY", "test-api-key")
            .match_body(mockito::Matcher::Json(message_body("hi there")))
            .with_status(200)
            .with_header("content-type", "text/event-stream; charset=utf-8")
            .with_body(body)
            .create_async()
            .await;

        let mut events = Vec::new();
        send_message(&cfg, CONV, "hi there", |e| events.push(e.clone()))
            .await
            .expect("send_message should succeed");
        assert_eq!(
            events,
            vec![
                StreamEvent::Text("Hello".into()),
                StreamEvent::Text(", world".into()),
                StreamEvent::TurnEnded,
            ]
        );
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_send_message_handles_unterminated_final_frame() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("POST", format!("{CONVERSATION_PATH}/{CONV}").as_str())
            .with_status(200)
            .with_body(fragment("only frame"))
            .create_async()
            .await;
        let mut events = Vec::new();
        send_message(&cfg, CONV, "q", |e| events.push(e.clone()))
            .await
            .unwrap();
        assert_eq!(events, vec![StreamEvent::Text("only frame".into())]);
        cleanup_env();
    }

    #[tokio::test]
    async fn test_send_message_surfaces_stream_error_frame() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("POST", format!("{CONVERSATION_PATH}/{CONV}").as_str())
            .with_status(200)
            .with_body(format!(
                "{}\n\n{}\n\n",
                fragment("partial"),
                r#"{"errors":[{"title":"Internal service error","detail":"An error occurred during streaming","status":"500"}]}"#
            ))
            .create_async()
            .await;
        let mut events = Vec::new();
        let err = send_message(&cfg, CONV, "q", |e| events.push(e.clone()))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Bits AI error: Internal service error"),
            "{err}"
        );
        assert_eq!(events, vec![StreamEvent::Text("partial".into())]);
        cleanup_env();
    }

    #[tokio::test]
    async fn test_send_message_403_adds_access_hint_and_keeps_http_error() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("POST", format!("{CONVERSATION_PATH}/{CONV}").as_str())
            .with_status(403)
            .with_body(r#"{"errors":["Forbidden"]}"#)
            .create_async()
            .await;
        let err = send_message(&cfg, CONV, "q", |_| {}).await.unwrap_err();
        assert!(format!("{err:#}").contains("assistant_access"));
        assert_eq!(
            err.downcast_ref::<raw_client::HttpError>().unwrap().status,
            403
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn test_send_message_rejects_bad_conversation_id_without_request() {
        let _lock = lock_env().await;
        let server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let err = send_message(&cfg, "../x", "q", |_| {}).await.unwrap_err();
        assert!(err.to_string().contains("expected a UUID"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_list_conversations_passes_paging() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock("GET", USER_CONVERSATIONS_PATH)
            .match_query(mockito::Matcher::AllOf(vec![
                mockito::Matcher::UrlEncoded("page_size".into(), "5".into()),
                mockito::Matcher::UrlEncoded("page_token".into(), "tok".into()),
            ]))
            .with_status(200)
            .with_body(r#"{"data":{"attributes":{"conversations":[]}}}"#)
            .create_async()
            .await;
        let val = list_conversations(&cfg, Some(5), Some("tok"))
            .await
            .unwrap();
        assert!(val.pointer("/data/attributes/conversations").is_some());
        mock.assert_async().await;

        // Empty page token is not sent.
        let bare = server
            .mock("GET", USER_CONVERSATIONS_PATH)
            .match_query(mockito::Matcher::Missing)
            .with_status(200)
            .with_body("{}")
            .create_async()
            .await;
        list_conversations(&cfg, None, Some("")).await.unwrap();
        bare.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_conversation_history_success_and_errors() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _ok = server
            .mock(
                "GET",
                format!("{CONVERSATION_HISTORY_PATH}/{CONV}").as_str(),
            )
            .with_status(200)
            .with_body(r#"{"data":{"attributes":{"title":"t","messages":[]}}}"#)
            .create_async()
            .await;
        let val = conversation_history(&cfg, CONV).await.unwrap();
        assert_eq!(val["data"]["attributes"]["title"], "t");

        let missing = "00000000-0000-0000-0000-000000000000";
        let _nf = server
            .mock(
                "GET",
                format!("{CONVERSATION_HISTORY_PATH}/{missing}").as_str(),
            )
            .with_status(404)
            .with_body("not found")
            .create_async()
            .await;
        let err = conversation_history(&cfg, missing).await.unwrap_err();
        assert_eq!(
            err.downcast_ref::<raw_client::HttpError>().unwrap().status,
            404
        );
        assert!(!format!("{err:#}").contains("assistant_access"));

        assert!(conversation_history(&cfg, "bad id").await.is_err());
        cleanup_env();
    }
}
