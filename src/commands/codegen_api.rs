//! Client for the Bits Code (codegen) API, used by `pup acp serve`.
//!
//! This is the session API the Bits desktop app uses. Unlike the Bits Chat
//! stream, a Bits Code session runs asynchronously: pup creates a session (or
//! sends a follow-up to one), then polls it until the agent's turn finishes.
//!
//! Wire format:
//! - `POST /api/unstable/codegen/ai/v2/chat` with `{user_message, source_context,
//!   repos?}` creates a session and returns `{id, status, ...}`.
//! - `POST /api/unstable/codegen/ai/v2/chat/message` with `{chat_id, user_message}`
//!   sends a follow-up (200 started, or 202 steered/queued).
//! - `GET /api/unstable/codegen/ai/v3/chat/{chat_id}` returns `status`
//!   (`queued`, `running`, `completed`, `error`, `archived`), `conversation`
//!   (`[{id, role, content, is_queued}]`), `summary` and `error.user_message`.
//!
//! Every route requires the `bits_dev_write` permission.
//!
//! Keep all wire-format details in this module so they can change in one place.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;

use crate::config::Config;
use crate::raw_client;

/// Creates a session.
pub const CHAT_PATH: &str = "/api/unstable/codegen/ai/v2/chat";
/// Sends a follow-up message to a session.
pub const MESSAGE_PATH: &str = "/api/unstable/codegen/ai/v2/chat/message";
/// Reads a session (append `/{chat_id}`).
pub const CHAT_V3_PATH: &str = "/api/unstable/codegen/ai/v3/chat";

/// Source type of interactive sessions, as sent by the Bits desktop app.
const SOURCE_TYPE: &str = "chat";

/// How often and how long to poll a running session.
#[derive(Debug, Clone, Copy)]
pub struct PollConfig {
    pub interval: Duration,
    pub timeout: Duration,
}

impl Default for PollConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(3),
            timeout: Duration::from_secs(30 * 60),
        }
    }
}

/// Validates a session ID before it is placed in a URL path or request body.
pub fn validate_chat_id(id: &str) -> Result<()> {
    uuid::Uuid::parse_str(id)
        .map(|_| ())
        .map_err(|_| anyhow::anyhow!("invalid Bits Code session ID {id:?}: expected a UUID"))
}

/// Builds the request body that creates a session for `message`.
pub fn create_chat_body(message: &str, repo: Option<&str>) -> serde_json::Value {
    let mut body = serde_json::json!({
        "user_message": message,
        "source_context": {"type": SOURCE_TYPE},
    });
    if let Some(repo) = repo.filter(|r| !r.is_empty()) {
        body["repos"] = serde_json::json!([{ "repo_url": repo }]);
    }
    body
}

/// Builds the request body that sends a follow-up `message` to a session.
pub fn message_body(chat_id: &str, message: &str) -> serde_json::Value {
    serde_json::json!({"chat_id": chat_id, "user_message": message})
}

/// Creates a session and returns its ID.
pub async fn create_chat(cfg: &Config, message: &str, repo: Option<&str>) -> Result<String> {
    let resp = raw_client::raw_post(cfg, CHAT_PATH, create_chat_body(message, repo))
        .await
        .map_err(with_access_hint)?;
    let id = resp
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Bits Code create-session response is missing 'id'"))?;
    validate_chat_id(id)?;
    Ok(id.to_string())
}

/// Sends a follow-up message to an existing session.
pub async fn send_message(cfg: &Config, chat_id: &str, message: &str) -> Result<()> {
    validate_chat_id(chat_id)?;
    raw_client::raw_post(cfg, MESSAGE_PATH, message_body(chat_id, message))
        .await
        .map_err(with_access_hint)?;
    Ok(())
}

/// Reads a session, including its conversation.
pub async fn get_chat(cfg: &Config, chat_id: &str) -> Result<serde_json::Value> {
    validate_chat_id(chat_id)?;
    let path = format!("{CHAT_V3_PATH}/{chat_id}");
    raw_client::raw_get(cfg, &path, &[])
        .await
        .map_err(with_access_hint)
}

/// What one poll of a session revealed about the current turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnUpdate {
    /// The turn is still running; `deltas` is new reply text since the last poll.
    Pending { deltas: Vec<String> },
    /// The turn finished; `text` is the full reply for the turn.
    Done { deltas: Vec<String>, text: String },
}

/// Polls at least this many times, counted from when the message stopped being
/// queued, before trusting a terminal status that shows no reply to it yet (a
/// follow-up may not have started).
const MIN_POLLS_BEFORE_EMPTY_DONE: u32 = 3;

/// Tracks the agent's replies to the latest user message across polls and
/// reports only new text, so callers can stream it.
#[derive(Debug, Default)]
pub struct TurnWatcher {
    emitted: HashMap<String, usize>,
    saw_running: bool,
    polls: u32,
}

impl TurnWatcher {
    /// Interprets one `GET .../ai/v3/chat/{chat_id}` response.
    pub fn observe(&mut self, chat: &serde_json::Value) -> Result<TurnUpdate> {
        let status = chat.get("status").and_then(|v| v.as_str()).unwrap_or("");
        if status == "error" {
            anyhow::bail!("Bits Code session failed: {}", error_message(chat));
        }
        if latest_user_message_is_queued(chat) {
            // The message waits for an earlier run, so its turn has not
            // started; what the session reports now belongs to that run.
            self.saw_running = false;
            self.polls = 0;
            return Ok(TurnUpdate::Pending { deltas: Vec::new() });
        }

        self.polls += 1;
        let replies = turn_replies(chat);
        let mut deltas = self.new_text(&replies);
        match status {
            "completed" | "archived" => {
                let has_reply = replies.iter().any(|(_, text)| !text.trim().is_empty());
                if has_reply || self.saw_running || self.polls >= MIN_POLLS_BEFORE_EMPTY_DONE {
                    let text = final_text(chat, &replies);
                    if self.emitted.is_empty() && !text.is_empty() {
                        // No reply text was reported, so `text` is the summary
                        // fallback; report it too so streaming callers get it.
                        deltas.push(text.clone());
                    }
                    return Ok(TurnUpdate::Done { deltas, text });
                }
                Ok(TurnUpdate::Pending { deltas })
            }
            _ => {
                self.saw_running = true;
                Ok(TurnUpdate::Pending { deltas })
            }
        }
    }

    /// Returns reply text not reported yet. A reply whose content grew since
    /// the last poll reports only the appended part; a new reply after earlier
    /// text starts with a blank line, matching [`final_text`].
    fn new_text(&mut self, replies: &[(String, String)]) -> Vec<String> {
        let mut deltas = Vec::new();
        for (id, text) in replies {
            let sent = self.emitted.get(id).copied().unwrap_or(0);
            if sent == 0 && text.trim().is_empty() {
                continue;
            }
            if text.len() > sent && text.is_char_boundary(sent) {
                let separator = if sent == 0 && !self.emitted.is_empty() {
                    "\n\n"
                } else {
                    ""
                };
                deltas.push(format!("{separator}{}", &text[sent..]));
                self.emitted.insert(id.clone(), text.len());
            }
        }
        deltas
    }
}

/// Whether the latest user message is a follow-up still waiting for the
/// session's active run to finish (`is_queued`).
fn latest_user_message_is_queued(chat: &serde_json::Value) -> bool {
    chat.get("conversation")
        .and_then(|v| v.as_array())
        .and_then(|messages| {
            messages
                .iter()
                .rfind(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        })
        .and_then(|m| m.get("is_queued"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Returns `(id, content)` for each assistant message after the latest user
/// message, in order.
fn turn_replies(chat: &serde_json::Value) -> Vec<(String, String)> {
    let Some(conversation) = chat.get("conversation").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let start = conversation
        .iter()
        .rposition(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        .map_or(0, |i| i + 1);
    conversation[start..]
        .iter()
        .enumerate()
        .filter(|(_, m)| m.get("role").and_then(|v| v.as_str()) == Some("assistant"))
        .filter_map(|(i, m)| {
            let content = m.get("content").and_then(|v| v.as_str())?;
            let id = m
                .get("id")
                .and_then(|v| v.as_str())
                .map_or_else(|| format!("#{}", start + i), str::to_string);
            Some((id, content.to_string()))
        })
        .collect()
}

/// Joins the turn's replies, falling back to the session summary.
fn final_text(chat: &serde_json::Value, replies: &[(String, String)]) -> String {
    let parts: Vec<&str> = replies
        .iter()
        .map(|(_, text)| text.as_str())
        .filter(|text| !text.trim().is_empty())
        .collect();
    if !parts.is_empty() {
        return parts.join("\n\n");
    }
    chat.get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn error_message(chat: &serde_json::Value) -> String {
    let error = chat.get("error");
    error
        .and_then(|e| e.get("user_message"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| error.and_then(|e| e.get("type")).and_then(|v| v.as_str()))
        .unwrap_or("unknown error")
        .to_string()
}

/// Hint appended to Bits Code authentication and permission failures.
const ACCESS_HINT: &str = "Bits Code requires the bits_dev_write permission. With OAuth, run 'pup auth login --extra-scopes bits_dev_write'; with DD_API_KEY + DD_APP_KEY, check that the application key and its owner's role allow Bits Code.";

/// Hint appended when the session needs a repository.
const REPO_HINT: &str = "This organization requires a repository for Bits Code sessions; restart with 'pup acp serve --repo <host/org/repo>'.";

/// Hint appended when the API is not served on this site.
const NOT_FOUND_HINT: &str = "Bits Code may not be available on this Datadog site.";

/// Adds an actionable hint to known failure modes, keeping the original error
/// (and its typed [`raw_client::HttpError`]) in the chain.
fn with_access_hint(err: anyhow::Error) -> anyhow::Error {
    let Some(http) = err.downcast_ref::<raw_client::HttpError>() else {
        return err;
    };
    let hint = match http.status {
        401 | 403 => Some(ACCESS_HINT),
        400 if http.body.contains("repo_url is required") => Some(REPO_HINT),
        404 if http.url.ends_with(CHAT_PATH) || http.url.ends_with(MESSAGE_PATH) => {
            Some(NOT_FOUND_HINT)
        }
        _ => None,
    };
    match hint {
        Some(hint) => err.context(hint),
        None => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;

    const CHAT: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn chat(status: &str, conversation: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"id": CHAT, "status": status, "conversation": conversation})
    }

    #[test]
    fn test_request_bodies() {
        let body = create_chat_body("fix it", None);
        assert_eq!(body["user_message"], "fix it");
        assert_eq!(body["source_context"]["type"], "chat");
        assert!(body.get("repos").is_none());
        let body = create_chat_body("fix it", Some("github.com/org/repo"));
        assert_eq!(body["repos"][0]["repo_url"], "github.com/org/repo");
        assert!(create_chat_body("x", Some("")).get("repos").is_none());

        assert_eq!(
            message_body(CHAT, "more"),
            serde_json::json!({"chat_id": CHAT, "user_message": "more"})
        );
    }

    #[test]
    fn test_validate_chat_id() {
        assert!(validate_chat_id(CHAT).is_ok());
        for bad in ["", "nope", "../x", "550e8400/x"] {
            assert!(validate_chat_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_watcher_streams_deltas_and_finishes() {
        let mut w = TurnWatcher::default();
        let queued = chat(
            "queued",
            serde_json::json!([{"id": "u1", "role": "user", "content": "q"}]),
        );
        assert_eq!(
            w.observe(&queued).unwrap(),
            TurnUpdate::Pending { deltas: vec![] }
        );

        let running = chat(
            "running",
            serde_json::json!([
                {"id": "u1", "role": "user", "content": "q"},
                {"id": "a1", "role": "assistant", "content": "Look"}
            ]),
        );
        assert_eq!(
            w.observe(&running).unwrap(),
            TurnUpdate::Pending {
                deltas: vec!["Look".into()]
            }
        );

        let done = chat(
            "completed",
            serde_json::json!([
                {"id": "u1", "role": "user", "content": "q"},
                {"id": "a1", "role": "assistant", "content": "Looking…"},
                {"id": "t1", "role": "tool", "content": "ignored"},
                {"id": "a2", "role": "assistant", "content": "Done."}
            ]),
        );
        assert_eq!(
            w.observe(&done).unwrap(),
            TurnUpdate::Done {
                deltas: vec!["ing…".into(), "\n\nDone.".into()],
                text: "Looking…\n\nDone.".into()
            }
        );
    }

    #[test]
    fn test_watcher_ignores_previous_turn_and_uses_summary() {
        let mut w = TurnWatcher::default();
        // A follow-up: the earlier answer must not be reported again.
        let conv = serde_json::json!([
            {"id": "u1", "role": "user", "content": "first"},
            {"id": "a1", "role": "assistant", "content": "old answer"},
            {"id": "u2", "role": "user", "content": "second", "is_queued": true}
        ]);
        assert_eq!(
            w.observe(&chat("completed", conv)).unwrap(),
            TurnUpdate::Pending { deltas: vec![] }
        );
        let promoted = serde_json::json!([
            {"id": "u1", "role": "user", "content": "first"},
            {"id": "a1", "role": "assistant", "content": "old answer"},
            {"id": "u2", "role": "user", "content": "second"}
        ]);
        assert_eq!(
            w.observe(&chat("running", promoted.clone())).unwrap(),
            TurnUpdate::Pending { deltas: vec![] }
        );
        // No reply text: the summary is the answer, and streaming callers
        // receive it as a delta.
        let mut done = chat("completed", promoted);
        done["summary"] = serde_json::json!("Summary text");
        assert_eq!(
            w.observe(&done).unwrap(),
            TurnUpdate::Done {
                deltas: vec!["Summary text".into()],
                text: "Summary text".into()
            }
        );
    }

    #[test]
    fn test_watcher_does_not_repeat_summary_after_streamed_replies() {
        let mut w = TurnWatcher::default();
        let running = chat(
            "running",
            serde_json::json!([
                {"id": "u1", "role": "user", "content": "q"},
                {"id": "a1", "role": "assistant", "content": "Answer"}
            ]),
        );
        w.observe(&running).unwrap();
        let mut done = running.clone();
        done["status"] = serde_json::json!("completed");
        done["summary"] = serde_json::json!("Summary text");
        assert_eq!(
            w.observe(&done).unwrap(),
            TurnUpdate::Done {
                deltas: vec![],
                text: "Answer".into()
            }
        );
    }

    #[test]
    fn test_watcher_waits_for_queued_follow_up() {
        let mut w = TurnWatcher::default();
        let mut queued = serde_json::json!([
            {"id": "u1", "role": "user", "content": "first"},
            {"id": "a1", "role": "assistant", "content": "old answer"},
            {"id": "u2", "role": "user", "content": "second", "is_queued": true}
        ]);
        let mut earlier_run_done = chat("completed", queued.clone());
        earlier_run_done["summary"] = serde_json::json!("Old summary");

        // The earlier run is still going, then finishes before the follow-up
        // is promoted. Neither may complete the follow-up's turn.
        assert_eq!(
            w.observe(&chat("running", queued.clone())).unwrap(),
            TurnUpdate::Pending { deltas: vec![] }
        );
        for _ in 0..=MIN_POLLS_BEFORE_EMPTY_DONE {
            assert_eq!(
                w.observe(&earlier_run_done).unwrap(),
                TurnUpdate::Pending { deltas: vec![] }
            );
        }

        // Promoted but not started yet: the grace period starts over.
        queued[2]
            .as_object_mut()
            .unwrap()
            .remove("is_queued")
            .unwrap();
        let mut promoted = chat("completed", queued.clone());
        promoted["summary"] = serde_json::json!("Old summary");
        assert_eq!(
            w.observe(&promoted).unwrap(),
            TurnUpdate::Pending { deltas: vec![] }
        );

        queued
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"id": "a2", "role": "assistant", "content": "new answer"}));
        assert_eq!(
            w.observe(&chat("completed", queued)).unwrap(),
            TurnUpdate::Done {
                deltas: vec!["new answer".into()],
                text: "new answer".into()
            }
        );
    }

    #[test]
    fn test_latest_user_message_is_queued() {
        assert!(!latest_user_message_is_queued(&serde_json::json!({})));
        let conv = |messages| chat("completed", messages);
        assert!(!latest_user_message_is_queued(&conv(serde_json::json!([
            {"role": "user", "content": "q", "is_queued": true},
            {"role": "user", "content": "later"}
        ]))));
        assert!(latest_user_message_is_queued(&conv(serde_json::json!([
            {"role": "user", "content": "q"},
            {"role": "assistant", "content": "a"},
            {"role": "user", "content": "next", "is_queued": true}
        ]))));
        // Only `true` counts; other values and non-user messages do not.
        assert!(!latest_user_message_is_queued(&conv(serde_json::json!([
            {"role": "user", "content": "q", "is_queued": "yes"}
        ]))));
        assert!(!latest_user_message_is_queued(&conv(serde_json::json!([
            {"role": "user", "content": "q"},
            {"role": "assistant", "content": "a", "is_queued": true}
        ]))));
    }

    #[test]
    fn test_watcher_accepts_empty_done_after_grace_polls() {
        let mut w = TurnWatcher::default();
        let empty = chat("archived", serde_json::json!([]));
        assert!(matches!(
            w.observe(&empty).unwrap(),
            TurnUpdate::Pending { .. }
        ));
        assert!(matches!(
            w.observe(&empty).unwrap(),
            TurnUpdate::Pending { .. }
        ));
        assert_eq!(
            w.observe(&empty).unwrap(),
            TurnUpdate::Done {
                deltas: vec![],
                text: String::new()
            }
        );
    }

    #[test]
    fn test_watcher_reports_session_error() {
        let mut w = TurnWatcher::default();
        let mut failed = chat("error", serde_json::json!([]));
        failed["error"] = serde_json::json!({"type": "max_turns", "user_message": "Try again"});
        let err = w.observe(&failed).unwrap_err().to_string();
        assert!(err.contains("Try again"), "{err}");

        failed["error"] = serde_json::json!({"type": "max_turns"});
        assert!(w
            .observe(&failed)
            .unwrap_err()
            .to_string()
            .contains("max_turns"));
        failed["error"] = serde_json::Value::Null;
        assert!(w
            .observe(&failed)
            .unwrap_err()
            .to_string()
            .contains("unknown error"));
    }

    #[test]
    fn test_watcher_skips_blank_replies() {
        let mut w = TurnWatcher::default();
        let running = chat(
            "running",
            serde_json::json!([
                {"id": "a0", "role": "assistant", "content": "  "},
                {"id": "a1", "role": "assistant", "content": "Hi"}
            ]),
        );
        assert_eq!(
            w.observe(&running).unwrap(),
            TurnUpdate::Pending {
                deltas: vec!["Hi".into()]
            }
        );
    }

    #[test]
    fn test_turn_replies_handles_missing_fields() {
        assert!(turn_replies(&serde_json::json!({})).is_empty());
        let conv = chat(
            "running",
            serde_json::json!([
                {"role": "assistant", "content": "no id"},
                {"id": "a2", "role": "assistant"}
            ]),
        );
        assert_eq!(
            turn_replies(&conv),
            vec![("#0".to_string(), "no id".to_string())]
        );
    }

    #[tokio::test]
    async fn test_create_chat_returns_id() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock("POST", CHAT_PATH)
            .match_header("DD-API-KEY", "test-api-key")
            .match_body(mockito::Matcher::Json(create_chat_body(
                "hi",
                Some("github.com/o/r"),
            )))
            .with_status(200)
            .with_body(format!(
                r#"{{"id":"{CHAT}","status":"queued","created":true}}"#
            ))
            .create_async()
            .await;
        assert_eq!(
            create_chat(&cfg, "hi", Some("github.com/o/r"))
                .await
                .unwrap(),
            CHAT
        );
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_create_chat_errors() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());

        let m = server
            .mock("POST", CHAT_PATH)
            .with_status(200)
            .with_body(r#"{"status":"queued"}"#)
            .create_async()
            .await;
        assert!(create_chat(&cfg, "hi", None)
            .await
            .unwrap_err()
            .to_string()
            .contains("missing 'id'"));
        m.remove_async().await;

        let m = server
            .mock("POST", CHAT_PATH)
            .with_status(400)
            .with_body(r#"{"error":"repo_url is required"}"#)
            .create_async()
            .await;
        let err = create_chat(&cfg, "hi", None).await.unwrap_err();
        assert!(format!("{err:#}").contains("--repo"));
        m.remove_async().await;

        let m = server
            .mock("POST", CHAT_PATH)
            .with_status(403)
            .with_body("Forbidden")
            .create_async()
            .await;
        let err = create_chat(&cfg, "hi", None).await.unwrap_err();
        assert!(format!("{err:#}").contains("bits_dev_write"));
        assert_eq!(
            err.downcast_ref::<raw_client::HttpError>().unwrap().status,
            403
        );
        m.remove_async().await;

        let _m = server
            .mock("POST", CHAT_PATH)
            .with_status(404)
            .with_body("Not Found")
            .create_async()
            .await;
        let err = create_chat(&cfg, "hi", None).await.unwrap_err();
        assert!(format!("{err:#}").contains("not be available on this Datadog site"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_send_message_and_get_chat() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let send = server
            .mock("POST", MESSAGE_PATH)
            .match_body(mockito::Matcher::Json(message_body(CHAT, "more")))
            .with_status(202)
            .with_body(r#"{"disposition":"queued"}"#)
            .create_async()
            .await;
        send_message(&cfg, CHAT, "more").await.unwrap();
        send.assert_async().await;

        let get = server
            .mock("GET", format!("{CHAT_V3_PATH}/{CHAT}").as_str())
            .with_status(200)
            .with_body(r#"{"status":"running","conversation":[]}"#)
            .create_async()
            .await;
        assert_eq!(get_chat(&cfg, CHAT).await.unwrap()["status"], "running");
        get.assert_async().await;

        assert!(send_message(&cfg, "bad", "x").await.is_err());
        assert!(get_chat(&cfg, "bad").await.is_err());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_get_chat_404_has_no_site_hint() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _m = server
            .mock("GET", format!("{CHAT_V3_PATH}/{CHAT}").as_str())
            .with_status(404)
            .with_body("chat not found")
            .create_async()
            .await;
        let err = get_chat(&cfg, CHAT).await.unwrap_err();
        assert!(!format!("{err:#}").contains("not be available"));
        cleanup_env();
    }
}
