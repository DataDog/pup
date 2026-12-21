//! ACP (Agent Communication Protocol) server that proxies to Datadog Bits Code.
//!
//! Starts a local HTTP server implementing ACP (and an OpenAI-compatible chat
//! completions endpoint) and runs each request as a Datadog Bits Code session
//! through the codegen API (see [`crate::commands::codegen_api`]). The ACP
//! `session_id` is the Bits Code session ID, so passing it back continues the
//! same session. Requires OAuth2 with the `bits_dev_write` scope, or API keys.
//!
//! Protocol:  https://agentcommunicationprotocol.dev/
//! Endpoint:  GET  /agent.json       — agent card
//!            POST /runs             — synchronous run
//!            POST /runs/stream      — streaming run (SSE)

use anyhow::Result;

#[cfg(not(target_arch = "wasm32"))]
use crate::commands::codegen_api::{self, PollConfig, TurnUpdate, TurnWatcher};
use crate::config::Config;

#[cfg(not(target_arch = "wasm32"))]
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{tcp::OwnedWriteHalf, TcpListener},
};

pub const DEFAULT_PORT: u16 = 9099;
pub const DEFAULT_HOST: &str = "127.0.0.1";

/// Agent identifier reported in ACP responses and the agent card.
#[cfg(not(target_arch = "wasm32"))]
const AGENT_NAME: &str = "datadog-bits-code";

/// Upstream settings shared by every connection.
#[cfg(not(target_arch = "wasm32"))]
struct Backend {
    cfg: Config,
    repo: Option<String>,
    poll: PollConfig,
}

/// Starts the ACP server on the given host and port.
#[cfg(not(target_arch = "wasm32"))]
pub async fn serve(
    cfg: &Config,
    port: u16,
    host: &str,
    agent_id: Option<String>,
    auto_create: bool,
    repo: Option<String>,
) -> Result<()> {
    cfg.validate_auth()?;
    if let Some(warning) =
        crate::commands::bits::ignored_agent_flags_warning(agent_id.as_deref(), auto_create)
    {
        eprintln!("{warning}");
    }

    let addr = format!("{host}:{port}");
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| anyhow::anyhow!("Failed to bind to {addr}: {e}"))?;

    let base_url = format!("http://{addr}");
    eprintln!("ACP server running at {base_url}");
    eprintln!("  Agent card:  GET  {base_url}/agent.json");
    eprintln!("  Sync run:    POST {base_url}/runs");
    eprintln!("  Stream run:  POST {base_url}/runs/stream");
    eprintln!(
        "  Datadog Bits Code API: {}{}",
        cfg.api_base_url(),
        codegen_api::CHAT_PATH
    );
    if let Some(repo) = &repo {
        eprintln!("  Repository:  {repo}");
    }
    eprintln!("Press Ctrl+C to stop.");

    let backend = Backend {
        cfg: cfg.clone(),
        repo,
        poll: PollConfig::default(),
    };
    accept_loop(listener, std::sync::Arc::new(backend)).await
}

#[cfg(not(target_arch = "wasm32"))]
async fn accept_loop(listener: TcpListener, backend: std::sync::Arc<Backend>) -> Result<()> {
    loop {
        let (stream, peer_addr) = listener.accept().await?;
        let backend = backend.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_connection(stream, peer_addr, &backend).await {
                eprintln!("[{peer_addr}] Error: {e}");
            }
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn handle_connection(
    stream: tokio::net::TcpStream,
    peer_addr: std::net::SocketAddr,
    backend: &Backend,
) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);

    // Read request line
    let mut request_line = String::new();
    reader.read_line(&mut request_line).await?;
    let request_line = request_line.trim();
    let parts: Vec<&str> = request_line.splitn(3, ' ').collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let path = parts[1];

    eprintln!("[{peer_addr}] {method} {path}");

    // Read headers, capture Content-Length
    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(val) = trimmed.to_lowercase().strip_prefix("content-length:") {
            content_length = val.trim().parse().unwrap_or(0);
        }
    }

    // Read body
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body).await?;
    }

    match (method, path) {
        ("GET", "/agent.json") | ("GET", "/.well-known/agent.json") => {
            write_agent_card(&mut writer).await
        }
        // ACP endpoints
        ("POST", "/runs") => handle_run(&mut writer, backend, &body, false).await,
        ("POST", "/runs/stream") => handle_run(&mut writer, backend, &body, true).await,
        // OpenAI-compatible endpoints (for opencode / ai-sdk clients)
        ("GET", "/models") | ("GET", "/v1/models") => {
            write_json_response(
                &mut writer,
                200,
                serde_json::json!({
                    "object": "list",
                    "data": [{"id": "datadog-ai", "object": "model", "owned_by": "datadog"}]
                }),
            )
            .await
        }
        ("POST", "/chat/completions") | ("POST", "/v1/chat/completions") => {
            handle_openai_completions(&mut writer, backend, &body).await
        }
        ("OPTIONS", _) => {
            writer
                .write_all(
                    b"HTTP/1.1 204 No Content\r\n\
                      Access-Control-Allow-Origin: *\r\n\
                      Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
                      Access-Control-Allow-Headers: Content-Type\r\n\
                      \r\n",
                )
                .await?;
            Ok(())
        }
        _ => write_json_response(&mut writer, 404, serde_json::json!({"error": "not found"})).await,
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn write_agent_card(writer: &mut OwnedWriteHalf) -> Result<()> {
    let card = serde_json::json!({
        "name": "Datadog AI Agent",
        "description": "Datadog Bits Code agent — answers questions about your Datadog environment, metrics, logs, monitors, and code.",
        "version": "1.0.0",
        "url": "",
        "capabilities": {
            "streaming": true
        },
        "metadata": {
            "provider": "Datadog",
            "backend": "datadog-bits-code",
            "agent_id": AGENT_NAME,
            "endpoint": codegen_api::CHAT_PATH
        }
    });
    write_json_response(writer, 200, card).await
}

/// Handles both sync (`POST /runs`) and streaming (`POST /runs/stream`) ACP requests.
#[cfg(not(target_arch = "wasm32"))]
async fn handle_run(
    writer: &mut OwnedWriteHalf,
    backend: &Backend,
    body: &[u8],
    streaming: bool,
) -> Result<()> {
    let acp_req: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            return write_json_response(
                writer,
                400,
                serde_json::json!({"error": format!("invalid JSON: {e}")}),
            )
            .await;
        }
    };

    let Some(message) = extract_acp_message(&acp_req) else {
        return write_json_response(
            writer,
            400,
            serde_json::json!({"error": "missing user message in input"}),
        )
        .await;
    };

    let session_id = acp_req
        .get("session_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    if let Some(id) = session_id {
        if codegen_api::validate_chat_id(id).is_err() {
            return write_json_response(
                writer,
                400,
                serde_json::json!({"error": "session_id must be a session_id returned by an earlier run"}),
            )
            .await;
        }
    }

    let chat_id = match start_turn(backend, session_id, &message).await {
        Ok(id) => id,
        Err(e) => {
            return write_json_response(
                writer,
                upstream_status(&e),
                serde_json::json!({"error": format!("Datadog Bits Code error: {e:#}")}),
            )
            .await;
        }
    };

    let run_id = uuid::Uuid::new_v4().to_string();
    if streaming {
        stream_run(writer, backend, &chat_id, &run_id).await
    } else {
        collect_run(writer, backend, &chat_id, &run_id).await
    }
}

/// Waits for the turn and returns a single ACP run response.
#[cfg(not(target_arch = "wasm32"))]
async fn collect_run(
    writer: &mut OwnedWriteHalf,
    backend: &Backend,
    chat_id: &str,
    run_id: &str,
) -> Result<()> {
    match drive_turn(backend, chat_id, &mut Sink::Silent).await {
        Ok(text) => {
            let body = serde_json::json!({
                "run_id": run_id,
                "agent_id": AGENT_NAME,
                "session_id": chat_id,
                "status": "completed",
                "output": acp_output(&text)
            });
            write_json_response(writer, 200, body).await
        }
        Err(e) => {
            let body = serde_json::json!({
                "run_id": run_id,
                "agent_id": AGENT_NAME,
                "session_id": chat_id,
                "status": "error",
                "error": format!("{e:#}")
            });
            write_json_response(writer, 502, body).await
        }
    }
}

/// Streams the turn as ACP SSE events.
#[cfg(not(target_arch = "wasm32"))]
async fn stream_run(
    writer: &mut OwnedWriteHalf,
    backend: &Backend,
    chat_id: &str,
    run_id: &str,
) -> Result<()> {
    write_sse_headers(writer).await?;
    write_sse_event(
        writer,
        "run_created",
        &serde_json::json!({
            "type": "run_created",
            "run_id": run_id,
            "agent_id": AGENT_NAME,
            "session_id": chat_id,
            "status": "running"
        }),
    )
    .await?;

    let mut sink = Sink::Acp {
        writer,
        run_id: run_id.to_string(),
        message_started: false,
    };
    let result = drive_turn(backend, chat_id, &mut sink).await;
    let Sink::Acp { writer, .. } = sink else {
        unreachable!("sink variant is fixed above");
    };

    match result {
        Ok(text) => {
            write_sse_event(
                writer,
                "message_completed",
                &serde_json::json!({
                    "type": "message_completed",
                    "run_id": run_id,
                    "message": {"role": "assistant", "content": [{"type": "text", "text": &text}]}
                }),
            )
            .await?;
            write_sse_event(
                writer,
                "run_completed",
                &serde_json::json!({
                    "type": "run_completed",
                    "run_id": run_id,
                    "agent_id": AGENT_NAME,
                    "session_id": chat_id,
                    "status": "completed",
                    "output": acp_output(&text)
                }),
            )
            .await
        }
        Err(e) => {
            write_sse_event(
                writer,
                "run_completed",
                &serde_json::json!({
                    "type": "run_completed",
                    "run_id": run_id,
                    "agent_id": AGENT_NAME,
                    "session_id": chat_id,
                    "status": "error",
                    "error": format!("{e:#}")
                }),
            )
            .await
        }
    }
}

/// Handles OpenAI-compatible POST /chat/completions as a new Bits Code session.
#[cfg(not(target_arch = "wasm32"))]
async fn handle_openai_completions(
    writer: &mut OwnedWriteHalf,
    backend: &Backend,
    body: &[u8],
) -> Result<()> {
    let req: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => {
            return write_json_response(
                writer,
                400,
                openai_error(&format!("invalid JSON: {e}"), "invalid_request_error"),
            )
            .await;
        }
    };

    let streaming = req.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    let model = req
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("datadog-ai")
        .to_string();

    let Some(message) = extract_openai_message(&req) else {
        return write_json_response(
            writer,
            400,
            openai_error("no user message found", "invalid_request_error"),
        )
        .await;
    };

    let chat_id = match start_turn(backend, None, &message).await {
        Ok(id) => id,
        Err(e) => {
            return write_json_response(
                writer,
                upstream_status(&e),
                openai_error(&format!("Datadog Bits Code error: {e:#}"), "api_error"),
            )
            .await;
        }
    };

    let chunk = OpenAiChunk {
        id: format!("chatcmpl-{}", uuid::Uuid::new_v4()),
        created: unix_now(),
        model,
    };
    if streaming {
        stream_openai(writer, backend, &chat_id, chunk).await
    } else {
        collect_openai(writer, backend, &chat_id, &chunk).await
    }
}

/// Waits for the turn and returns an OpenAI chat completion.
#[cfg(not(target_arch = "wasm32"))]
async fn collect_openai(
    writer: &mut OwnedWriteHalf,
    backend: &Backend,
    chat_id: &str,
    chunk: &OpenAiChunk,
) -> Result<()> {
    let text = match drive_turn(backend, chat_id, &mut Sink::Silent).await {
        Ok(text) => text,
        Err(e) => {
            return write_json_response(writer, 502, openai_error(&format!("{e:#}"), "api_error"))
                .await;
        }
    };

    let body = serde_json::json!({
        "id": &chunk.id,
        "object": "chat.completion",
        "created": chunk.created,
        "model": &chunk.model,
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": text},
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 0,
            "completion_tokens": 0,
            "total_tokens": 0
        }
    });
    write_json_response(writer, 200, body).await
}

/// Streams the turn as OpenAI chat completion chunks.
#[cfg(not(target_arch = "wasm32"))]
async fn stream_openai(
    writer: &mut OwnedWriteHalf,
    backend: &Backend,
    chat_id: &str,
    chunk: OpenAiChunk,
) -> Result<()> {
    write_sse_headers(writer).await?;
    let role = chunk.with_delta(
        serde_json::json!({"role": "assistant", "content": ""}),
        None,
    );
    write_sse_data(writer, &role).await?;

    let mut sink = Sink::OpenAi { writer, chunk };
    let result = drive_turn(backend, chat_id, &mut sink).await;
    let Sink::OpenAi { writer, chunk } = sink else {
        unreachable!("sink variant is fixed above");
    };

    if let Err(e) = result {
        write_sse_data(writer, &openai_error(&format!("{e:#}"), "api_error")).await?;
    }
    let finish = chunk.with_delta(serde_json::json!({}), Some("stop"));
    write_sse_data(writer, &finish).await?;
    writer.write_all(b"data: [DONE]\n\n").await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Bits Code turn handling
// ---------------------------------------------------------------------------

/// Sends `message` as a follow-up to `session_id`, or creates a new session.
/// Returns the session ID.
#[cfg(not(target_arch = "wasm32"))]
async fn start_turn(backend: &Backend, session_id: Option<&str>, message: &str) -> Result<String> {
    match session_id {
        Some(chat_id) => {
            codegen_api::send_message(&backend.cfg, chat_id, message).await?;
            Ok(chat_id.to_string())
        }
        None => codegen_api::create_chat(&backend.cfg, message, backend.repo.as_deref()).await,
    }
}

/// Polls the session until the turn finishes, forwarding new reply text to
/// `sink`. Returns the full reply.
#[cfg(not(target_arch = "wasm32"))]
async fn drive_turn(backend: &Backend, chat_id: &str, sink: &mut Sink<'_>) -> Result<String> {
    let mut watcher = TurnWatcher::default();
    let deadline = tokio::time::Instant::now() + backend.poll.timeout;
    loop {
        let chat = codegen_api::get_chat(&backend.cfg, chat_id).await?;
        match watcher.observe(&chat)? {
            TurnUpdate::Done { deltas, text } => {
                for delta in &deltas {
                    sink.delta(delta).await?;
                }
                return Ok(text);
            }
            TurnUpdate::Pending { deltas } if deltas.is_empty() => sink.keepalive().await?,
            TurnUpdate::Pending { deltas } => {
                for delta in &deltas {
                    sink.delta(delta).await?;
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "timed out after {}s waiting for Bits Code session {chat_id}; it may still be running in Datadog",
                backend.poll.timeout.as_secs()
            );
        }
        tokio::time::sleep(backend.poll.interval).await;
    }
}

/// Where new reply text goes while a turn runs.
#[cfg(not(target_arch = "wasm32"))]
enum Sink<'a> {
    /// Sync responses: text is only returned at the end.
    Silent,
    /// ACP streaming run.
    Acp {
        writer: &'a mut OwnedWriteHalf,
        run_id: String,
        message_started: bool,
    },
    /// OpenAI-compatible streaming completion.
    OpenAi {
        writer: &'a mut OwnedWriteHalf,
        chunk: OpenAiChunk,
    },
}

#[cfg(not(target_arch = "wasm32"))]
impl Sink<'_> {
    async fn delta(&mut self, text: &str) -> Result<()> {
        match self {
            Sink::Silent => Ok(()),
            Sink::Acp {
                writer,
                run_id,
                message_started,
            } => {
                if !*message_started {
                    *message_started = true;
                    write_sse_event(
                        writer,
                        "message_created",
                        &serde_json::json!({"type": "message_created", "run_id": run_id, "role": "assistant"}),
                    )
                    .await?;
                }
                write_sse_event(
                    writer,
                    "message_chunk",
                    &serde_json::json!({
                        "type": "message_chunk",
                        "run_id": run_id,
                        "delta": {"role": "assistant", "content": [{"type": "text", "text": text}]}
                    }),
                )
                .await
            }
            Sink::OpenAi { writer, chunk } => {
                let data = chunk.with_delta(serde_json::json!({"content": text}), None);
                write_sse_data(writer, &data).await
            }
        }
    }

    /// Keeps a streaming client's connection open while the session works.
    async fn keepalive(&mut self) -> Result<()> {
        match self {
            Sink::Silent => Ok(()),
            Sink::Acp { writer, .. } | Sink::OpenAi { writer, .. } => {
                writer.write_all(b": keepalive\n\n").await?;
                Ok(())
            }
        }
    }
}

/// Fields shared by every chunk of one OpenAI streaming completion.
#[cfg(not(target_arch = "wasm32"))]
struct OpenAiChunk {
    id: String,
    created: u64,
    model: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl OpenAiChunk {
    fn with_delta(
        &self,
        delta: serde_json::Value,
        finish_reason: Option<&str>,
    ) -> serde_json::Value {
        serde_json::json!({
            "id": &self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": &self.model,
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}]
        })
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// ACP output array holding one assistant text message.
#[cfg(not(target_arch = "wasm32"))]
fn acp_output(text: &str) -> serde_json::Value {
    serde_json::json!([{"role": "assistant", "content": [{"type": "text", "text": text}]}])
}

/// OpenAI-style error body.
#[cfg(not(target_arch = "wasm32"))]
fn openai_error(message: &str, kind: &str) -> serde_json::Value {
    serde_json::json!({"error": {"message": message, "type": kind}})
}

/// HTTP status to return locally for an upstream failure: the upstream error
/// status when there is one, otherwise 502.
#[cfg(not(target_arch = "wasm32"))]
fn upstream_status(err: &anyhow::Error) -> u16 {
    err.downcast_ref::<crate::raw_client::HttpError>()
        .map(|e| e.status)
        .filter(|status| (400..600).contains(status))
        .unwrap_or(502)
}

#[cfg(not(target_arch = "wasm32"))]
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Extracts the first user text message from an ACP input array.
fn extract_acp_message(req: &serde_json::Value) -> Option<String> {
    let input = req.get("input")?.as_array()?;
    for msg in input {
        if msg.get("role").and_then(|r| r.as_str()) != Some("user") {
            continue;
        }
        if let Some(content) = msg.get("content") {
            if let Some(s) = content.as_str() {
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            } else if let Some(blocks) = content.as_array() {
                for block in blocks {
                    if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                        if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                            if !text.is_empty() {
                                return Some(text.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// Extracts the last user message text from an OpenAI messages array.
fn extract_openai_message(req: &serde_json::Value) -> Option<String> {
    let messages = req.get("messages")?.as_array()?;
    // Walk in reverse to find the last user message
    for msg in messages.iter().rev() {
        if msg.get("role").and_then(|r| r.as_str()) != Some("user") {
            continue;
        }
        if let Some(content) = msg.get("content") {
            if let Some(s) = content.as_str() {
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            } else if let Some(blocks) = content.as_array() {
                let text: String = blocks
                    .iter()
                    .filter(|b| b.get("type").and_then(|t| t.as_str()) == Some("text"))
                    .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join("");
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// HTTP helpers
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
async fn write_json_response(
    writer: &mut OwnedWriteHalf,
    status: u16,
    body: serde_json::Value,
) -> Result<()> {
    let body_bytes = body.to_string();
    let reason = http_reason(status);
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Access-Control-Allow-Origin: *\r\n\
         \r\n\
         {body_bytes}",
        body_bytes.len()
    );
    writer.write_all(response.as_bytes()).await?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
async fn write_sse_headers(writer: &mut OwnedWriteHalf) -> Result<()> {
    writer
        .write_all(
            b"HTTP/1.1 200 OK\r\n\
              Content-Type: text/event-stream\r\n\
              Cache-Control: no-cache\r\n\
              X-Accel-Buffering: no\r\n\
              Access-Control-Allow-Origin: *\r\n\
              \r\n",
        )
        .await?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
async fn write_sse_event(
    writer: &mut OwnedWriteHalf,
    event_type: &str,
    data: &serde_json::Value,
) -> Result<()> {
    let data_str = data.to_string();
    let event = format!("event: {event_type}\ndata: {data_str}\n\n");
    writer.write_all(event.as_bytes()).await?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
async fn write_sse_data(writer: &mut OwnedWriteHalf, data: &serde_json::Value) -> Result<()> {
    writer
        .write_all(format!("data: {data}\n\n").as_bytes())
        .await?;
    Ok(())
}

fn http_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        429 => "Too Many Requests",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Internal Server Error",
    }
}

// ---------------------------------------------------------------------------
// WASM stub
// ---------------------------------------------------------------------------

#[cfg(target_arch = "wasm32")]
pub async fn serve(
    _cfg: &Config,
    _port: u16,
    _host: &str,
    _agent_id: Option<String>,
    _auto_create: bool,
    _repo: Option<String>,
) -> Result<()> {
    anyhow::bail!("acp serve is not supported in WASM")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    use std::sync::Arc;
    use std::time::Duration;

    const CHAT: &str = "550e8400-e29b-41d4-a716-446655440000";

    #[test]
    fn test_extract_acp_message_text_block() {
        let req = serde_json::json!({
            "input": [{"role": "user", "content": [{"type": "text", "text": "hello world"}]}]
        });
        assert_eq!(extract_acp_message(&req), Some("hello world".to_string()));
    }

    #[test]
    fn test_extract_acp_message_string_content() {
        let req = serde_json::json!({
            "input": [{"role": "user", "content": "simple string message"}]
        });
        assert_eq!(
            extract_acp_message(&req),
            Some("simple string message".to_string())
        );
    }

    #[test]
    fn test_extract_acp_message_skips_non_user() {
        let req = serde_json::json!({
            "input": [
                {"role": "system", "content": [{"type": "text", "text": "system"}]},
                {"role": "user", "content": [{"type": "text", "text": "user msg"}]}
            ]
        });
        assert_eq!(extract_acp_message(&req), Some("user msg".to_string()));
    }

    #[test]
    fn test_extract_acp_message_missing_input() {
        let req = serde_json::json!({"agent_id": "bits-ai"});
        assert_eq!(extract_acp_message(&req), None);
    }

    #[test]
    fn test_extract_openai_message_last_user_and_blocks() {
        let req = serde_json::json!({"messages": [
            {"role": "user", "content": "first"},
            {"role": "assistant", "content": "reply"},
            {"role": "user", "content": [{"type": "text", "text": "sec"}, {"type": "text", "text": "ond"}]}
        ]});
        assert_eq!(extract_openai_message(&req), Some("second".to_string()));
        assert_eq!(extract_openai_message(&serde_json::json!({})), None);
    }

    #[test]
    fn test_http_reason() {
        assert_eq!(http_reason(200), "OK");
        assert_eq!(http_reason(400), "Bad Request");
        assert_eq!(http_reason(404), "Not Found");
        assert_eq!(http_reason(401), "Unauthorized");
        assert_eq!(http_reason(403), "Forbidden");
        assert_eq!(http_reason(502), "Bad Gateway");
        assert_eq!(http_reason(418), "Internal Server Error");
    }

    #[test]
    fn test_upstream_status() {
        let http = crate::raw_client::HttpError {
            status: 403,
            method: "POST".into(),
            url: "u".into(),
            body: String::new(),
            rate_limit: None,
        };
        assert_eq!(upstream_status(&anyhow::Error::new(http)), 403);
        assert_eq!(upstream_status(&anyhow::anyhow!("network down")), 502);
    }

    // ---- End-to-end tests: local ACP server in front of a mock Datadog API ----

    struct TestServer {
        url: String,
        task: tokio::task::JoinHandle<Result<()>>,
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn start_server(cfg: Config, repo: Option<&str>, timeout: Duration) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let backend = Backend {
            cfg,
            repo: repo.map(str::to_string),
            poll: PollConfig {
                interval: Duration::from_millis(5),
                timeout,
            },
        };
        let task = tokio::spawn(accept_loop(listener, Arc::new(backend)));
        TestServer { url, task }
    }

    fn completed_chat() -> String {
        serde_json::json!({
            "id": CHAT,
            "status": "completed",
            "conversation": [
                {"id": "u1", "role": "user", "content": "q"},
                {"id": "a1", "role": "assistant", "content": "3 monitors are alerting."}
            ]
        })
        .to_string()
    }

    async fn mock_create(server: &mut mockito::Server, repo: Option<&str>) -> mockito::Mock {
        server
            .mock("POST", codegen_api::CHAT_PATH)
            .match_body(mockito::Matcher::Json(codegen_api::create_chat_body(
                "how many monitors alert?",
                repo,
            )))
            .with_status(200)
            .with_body(format!(r#"{{"id":"{CHAT}","status":"queued"}}"#))
            .create_async()
            .await
    }

    async fn mock_get(server: &mut mockito::Server, body: String) -> mockito::Mock {
        server
            .mock(
                "GET",
                format!("{}/{CHAT}", codegen_api::CHAT_V3_PATH).as_str(),
            )
            .with_status(200)
            .with_body(body)
            .create_async()
            .await
    }

    fn acp_request(session_id: Option<&str>) -> serde_json::Value {
        let mut req = serde_json::json!({
            "input": [{"role": "user", "content": [{"type": "text", "text": "how many monitors alert?"}]}]
        });
        if let Some(id) = session_id {
            req["session_id"] = serde_json::json!(id);
        }
        req
    }

    #[tokio::test]
    async fn test_acp_sync_run_creates_session_and_returns_reply() {
        let _lock = lock_env().await;
        let mut upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let create = mock_create(&mut upstream, Some("github.com/o/r")).await;
        let get = mock_get(&mut upstream, completed_chat()).await;
        let server = start_server(cfg, Some("github.com/o/r"), Duration::from_secs(5)).await;

        let resp = reqwest::Client::new()
            .post(format!("{}/runs", server.url))
            .json(&acp_request(None))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(body["status"], "completed");
        assert_eq!(body["session_id"], CHAT);
        assert_eq!(body["agent_id"], AGENT_NAME);
        assert_eq!(
            body["output"][0]["content"][0]["text"],
            "3 monitors are alerting."
        );
        create.assert_async().await;
        get.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_acp_session_id_sends_follow_up() {
        let _lock = lock_env().await;
        let mut upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let follow_up = upstream
            .mock("POST", codegen_api::MESSAGE_PATH)
            .match_body(mockito::Matcher::Json(codegen_api::message_body(
                CHAT,
                "how many monitors alert?",
            )))
            .with_status(200)
            .with_body(r#"{"disposition":"started"}"#)
            .create_async()
            .await;
        let _get = mock_get(&mut upstream, completed_chat()).await;
        let server = start_server(cfg, None, Duration::from_secs(5)).await;

        let resp = reqwest::Client::new()
            .post(format!("{}/runs", server.url))
            .json(&acp_request(Some(CHAT)))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        follow_up.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_acp_stream_run_emits_events() {
        let _lock = lock_env().await;
        let mut upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let _create = mock_create(&mut upstream, None).await;
        let _get = mock_get(&mut upstream, completed_chat()).await;
        let server = start_server(cfg, None, Duration::from_secs(5)).await;

        let text = reqwest::Client::new()
            .post(format!("{}/runs/stream", server.url))
            .json(&acp_request(None))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let events: Vec<&str> = text
            .lines()
            .filter_map(|l| l.strip_prefix("event: "))
            .collect();
        assert_eq!(
            events,
            vec![
                "run_created",
                "message_created",
                "message_chunk",
                "message_completed",
                "run_completed"
            ]
        );
        assert!(text.contains("3 monitors are alerting."));
        assert!(text.contains(r#""status":"completed""#));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_acp_stream_reports_session_error_and_keeps_alive() {
        let _lock = lock_env().await;
        let mut upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let _create = mock_create(&mut upstream, None).await;
        let _get = mock_get(
            &mut upstream,
            r#"{"status":"running","conversation":[{"id":"u1","role":"user","content":"q"}]}"#
                .to_string(),
        )
        .await;
        let server = start_server(cfg, None, Duration::from_millis(30)).await;

        let text = reqwest::Client::new()
            .post(format!("{}/runs/stream", server.url))
            .json(&acp_request(None))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(text.contains(": keepalive"), "{text}");
        assert!(text.contains(r#""status":"error""#), "{text}");
        assert!(text.contains("timed out"), "{text}");
        cleanup_env();
    }

    #[tokio::test]
    async fn test_acp_sync_run_session_failure_returns_502() {
        let _lock = lock_env().await;
        let mut upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let _create = mock_create(&mut upstream, None).await;
        let _get = mock_get(
            &mut upstream,
            r#"{"status":"error","error":{"type":"org_disabled","user_message":"AI is disabled"}}"#
                .to_string(),
        )
        .await;
        let server = start_server(cfg, None, Duration::from_secs(5)).await;

        let resp = reqwest::Client::new()
            .post(format!("{}/runs", server.url))
            .json(&acp_request(None))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 502);
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(body["status"], "error");
        assert!(body["error"].as_str().unwrap().contains("AI is disabled"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_acp_rejects_bad_requests_and_forwards_upstream_status() {
        let _lock = lock_env().await;
        let mut upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let _create = upstream
            .mock("POST", codegen_api::CHAT_PATH)
            .with_status(403)
            .with_body("Forbidden")
            .create_async()
            .await;
        let server = start_server(cfg, None, Duration::from_secs(5)).await;
        let client = reqwest::Client::new();
        let runs = format!("{}/runs", server.url);

        let resp = client.post(&runs).body("not json").send().await.unwrap();
        assert_eq!(resp.status(), 400);
        let resp = client
            .post(&runs)
            .json(&serde_json::json!({"input": []}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400);
        let resp = client
            .post(&runs)
            .json(&acp_request(Some("../x")))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400);

        let resp = client
            .post(&runs)
            .json(&acp_request(None))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403);
        let body: serde_json::Value = resp.json().await.unwrap();
        assert!(body["error"].as_str().unwrap().contains("bits_dev_write"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_openai_sync_and_stream_completions() {
        let _lock = lock_env().await;
        let mut upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let _create = mock_create(&mut upstream, None).await;
        let _get = mock_get(&mut upstream, completed_chat()).await;
        let server = start_server(cfg, None, Duration::from_secs(5)).await;
        let client = reqwest::Client::new();
        let url = format!("{}/v1/chat/completions", server.url);
        let messages = serde_json::json!([{"role": "user", "content": "how many monitors alert?"}]);

        let body: serde_json::Value = client
            .post(&url)
            .json(&serde_json::json!({"model": "m", "messages": messages}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(body["object"], "chat.completion");
        assert_eq!(body["model"], "m");
        assert_eq!(
            body["choices"][0]["message"]["content"],
            "3 monitors are alerting."
        );

        let text = client
            .post(&url)
            .json(&serde_json::json!({"stream": true, "messages": messages}))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(text.contains(r#""role":"assistant""#));
        assert!(text.contains(r#""content":"3 monitors are alerting.""#));
        assert!(text.contains(r#""finish_reason":"stop""#));
        assert!(text.trim_end().ends_with("data: [DONE]"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_openai_stream_sends_summary_when_session_has_no_reply() {
        let _lock = lock_env().await;
        let mut upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let _create = mock_create(&mut upstream, None).await;
        let summary_only = serde_json::json!({
            "id": CHAT,
            "status": "completed",
            "summary": "No monitors are alerting.",
            "conversation": [{"id": "u1", "role": "user", "content": "q"}]
        });
        let _get = mock_get(&mut upstream, summary_only.to_string()).await;
        let server = start_server(cfg, None, Duration::from_secs(5)).await;

        let text = reqwest::Client::new()
            .post(format!("{}/v1/chat/completions", server.url))
            .json(&serde_json::json!({
                "stream": true,
                "messages": [{"role": "user", "content": "how many monitors alert?"}]
            }))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(
            text.contains(r#""content":"No monitors are alerting.""#),
            "{text}"
        );
        assert!(!text.contains("api_error"), "{text}");
        assert!(text.trim_end().ends_with("data: [DONE]"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_openai_errors() {
        let _lock = lock_env().await;
        let mut upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let _create = mock_create(&mut upstream, None).await;
        let _get = mock_get(
            &mut upstream,
            r#"{"status":"error","error":{"type":"max_turns"}}"#.to_string(),
        )
        .await;
        let server = start_server(cfg, None, Duration::from_secs(5)).await;
        let client = reqwest::Client::new();
        let url = format!("{}/chat/completions", server.url);
        let messages = serde_json::json!([{"role": "user", "content": "how many monitors alert?"}]);

        assert_eq!(
            client.post(&url).body("{").send().await.unwrap().status(),
            400
        );
        let no_user = serde_json::json!({"messages": [{"role": "system", "content": "x"}]});
        assert_eq!(
            client
                .post(&url)
                .json(&no_user)
                .send()
                .await
                .unwrap()
                .status(),
            400
        );

        let resp = client
            .post(&url)
            .json(&serde_json::json!({"messages": messages}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 502);

        let text = client
            .post(&url)
            .json(&serde_json::json!({"stream": true, "messages": messages}))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(text.contains("max_turns"), "{text}");
        assert!(text.trim_end().ends_with("data: [DONE]"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_static_routes() {
        let _lock = lock_env().await;
        let upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let server = start_server(cfg, None, Duration::from_secs(5)).await;
        let client = reqwest::Client::new();

        let card: serde_json::Value = client
            .get(format!("{}/agent.json", server.url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(card["metadata"]["backend"], "datadog-bits-code");
        assert_eq!(card["metadata"]["endpoint"], codegen_api::CHAT_PATH);

        let models: serde_json::Value = client
            .get(format!("{}/v1/models", server.url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(models["data"][0]["id"], "datadog-ai");

        let resp = client
            .request(reqwest::Method::OPTIONS, format!("{}/runs", server.url))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 204);
        let resp = client
            .get(format!("{}/nope", server.url))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 404);
        cleanup_env();
    }

    #[tokio::test]
    async fn test_serve_requires_auth() {
        let _lock = lock_env().await;
        let mut cfg = default_test_config();
        cfg.api_key = None;
        cfg.app_key = None;
        let err = serve(&cfg, 0, "127.0.0.1", None, false, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("authentication"), "{err}");
    }

    #[tokio::test]
    async fn test_serve_reports_bind_failure() {
        let _lock = lock_env().await;
        let upstream = mockito::Server::new_async().await;
        let cfg = test_config(&upstream.url());
        let err = serve(&cfg, 1, "256.0.0.1", Some("old".into()), true, None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Failed to bind"), "{err}");
        cleanup_env();
    }
}
