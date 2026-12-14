//! Datadog `X-RateLimit-*` response header capture and readable 429 reporting,
//! plus readable 403 reporting for endpoints gated per organization.
//!
//! Typed SDK commands discard response headers; middleware in `sdk_client.rs` captures
//! rate-limit metadata so 429 errors can name the throttling rule.

use std::cell::Cell;
use std::sync::Mutex;

use anyhow::Result;
use reqwest::header::HeaderMap;

use crate::config::OutputFormat;
use crate::output;

thread_local! {
    static VERBOSE_ENABLED: Cell<bool> = const { Cell::new(false) };
}

/// Process exit code for HTTP 429 rate-limit failures.
///
/// On Unix the value is truncated to eight bits (`429 % 256 == 173`); check stderr
/// for the HTTP status and rate-limit rule when scripting.
pub const EXIT_RATE_LIMITED: i32 = 429;

/// Process exit code for HTTP 403 org-gating failures: the endpoint exists but
/// the caller's organization is not enrolled for it (see [`is_org_gated`]).
///
/// On Unix the value is truncated to eight bits (`403 % 256 == 147`); check
/// stderr for the HTTP status and hint when scripting.
pub const EXIT_FORBIDDEN: i32 = 403;

static LAST_CAPTURED: Mutex<Option<RateLimitInfo>> = Mutex::new(None);

/// Enable or disable verbose rate-limit reporting for the current thread.
pub fn set_verbose(enabled: bool) {
    VERBOSE_ENABLED.with(|v| v.set(enabled));
}

/// Returns true when `--verbose` was passed for this invocation.
pub fn verbose_enabled() -> bool {
    VERBOSE_ENABLED.with(|v| v.get())
}

/// Parsed Datadog rate-limit response headers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RateLimitInfo {
    pub name: Option<String>,
    pub limit: Option<String>,
    pub remaining: Option<String>,
    pub reset: Option<String>,
    pub period: Option<String>,
}

impl RateLimitInfo {
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.limit.is_none()
            && self.remaining.is_none()
            && self.reset.is_none()
            && self.period.is_none()
    }

    /// Human-readable, indented detail lines for stderr.
    pub fn format_lines(&self) -> String {
        let mut lines = vec!["Rate limit details:".to_string()];
        if let Some(name) = &self.name {
            lines.push(format!("  rule: {name}"));
        }
        if let Some(limit) = &self.limit {
            lines.push(format!("  limit: {limit}"));
        }
        if let Some(remaining) = &self.remaining {
            lines.push(format!("  remaining: {remaining}"));
        }
        if let Some(period) = &self.period {
            lines.push(format!("  period: {period}"));
        }
        if let Some(reset) = &self.reset {
            lines.push(format!("  reset: {reset}"));
        }
        lines.join("\n")
    }

    pub fn to_json_value(&self) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        if let Some(name) = &self.name {
            map.insert("name".into(), name.clone().into());
        }
        if let Some(limit) = &self.limit {
            map.insert("limit".into(), limit.clone().into());
        }
        if let Some(remaining) = &self.remaining {
            map.insert("remaining".into(), remaining.clone().into());
        }
        if let Some(period) = &self.period {
            map.insert("period".into(), period.clone().into());
        }
        if let Some(reset) = &self.reset {
            map.insert("reset".into(), reset.clone().into());
        }
        serde_json::Value::Object(map)
    }
}

/// Extract Datadog `X-RateLimit-*` headers from an HTTP response.
pub fn extract_from_headers(headers: &HeaderMap) -> Option<RateLimitInfo> {
    let mut info = RateLimitInfo::default();
    for (name, value) in headers {
        let name_lc = name.as_str().to_ascii_lowercase();
        if !name_lc.starts_with("x-ratelimit-") {
            continue;
        }
        let Ok(v) = value.to_str() else {
            continue;
        };
        match name_lc.as_str() {
            "x-ratelimit-name" => info.name = Some(v.to_string()),
            "x-ratelimit-limit" => info.limit = Some(v.to_string()),
            "x-ratelimit-remaining" => info.remaining = Some(v.to_string()),
            "x-ratelimit-reset" => info.reset = Some(v.to_string()),
            "x-ratelimit-period" => info.period = Some(v.to_string()),
            _ => {}
        }
    }
    if info.is_empty() {
        None
    } else {
        Some(info)
    }
}

/// Remember rate-limit headers from the most recent SDK HTTP response.
pub fn store_last(info: Option<RateLimitInfo>) {
    if let Ok(mut guard) = LAST_CAPTURED.lock() {
        *guard = info;
    }
}

/// Take rate-limit headers captured by SDK middleware (clears the store).
pub fn take_last_captured() -> Option<RateLimitInfo> {
    LAST_CAPTURED.lock().ok().and_then(|mut guard| guard.take())
}

/// Peek at captured rate-limit headers without clearing the store.
pub fn peek_last_captured() -> Option<RateLimitInfo> {
    LAST_CAPTURED.lock().ok().and_then(|guard| guard.clone())
}

/// When `--verbose` is set, print captured rate-limit headers to stderr using
/// the same output format as the command payload.
pub fn eprint_verbose_response(format: &OutputFormat) -> Result<()> {
    let Some(info) = peek_last_captured() else {
        return Ok(());
    };
    if info.is_empty() {
        return Ok(());
    }
    output::eprint_formatted(&info.to_json_value(), format)
}

/// Returns true when `err` represents an HTTP 429 rate-limit failure.
pub fn is_rate_limited(err: &anyhow::Error) -> bool {
    if let Some(http_err) = err.downcast_ref::<crate::raw_client::HttpError>() {
        return http_err.status == 429;
    }

    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("429")
        && (msg.contains("too many requests")
            || msg.contains("rate limit")
            || msg.contains("status code 429"))
}

/// Serialized `errors[].code` member the prof-gateway org gate puts in 403
/// bodies when the caller's organization is not enrolled for an org-gated
/// endpoint (first seen on the pup profiling API, restricted to
/// design-partner organizations). Matched as the compact member string —
/// the exact form the gate pins in its own tests — so a bare
/// "org_not_enrolled" token in unrelated body text is not treated as
/// gating, and the human-readable `detail` text may change freely.
const ORG_GATE_CODE_MEMBER: &str = r#""code":"org_not_enrolled""#;

/// Hint appended to org-gate 403 failures so callers understand the failure is
/// an enrollment gate, not an auth or permissions problem.
const ORG_GATE_HINT: &str = "Hint: this API is enabled only for design-partner organizations (Datadog-side enrollment). Your authentication and permissions are fine; your organization is not enrolled. Contact Datadog support or your account team to request access.";

/// Returns true when `err` represents an HTTP 403 org-gating failure: the
/// endpoint exists, but the caller's organization is not enrolled for it.
/// Detected by substring-matching the serialized `errors[].code` member
/// ([`ORG_GATE_CODE_MEMBER`]) — the machine-readable contract the gate pins
/// in its own tests — not the 403 detail text.
pub fn is_org_gated(err: &anyhow::Error) -> bool {
    if let Some(http_err) = err.downcast_ref::<crate::raw_client::HttpError>() {
        return http_err.status == 403
            && http_err
                .body
                .to_ascii_lowercase()
                .contains(ORG_GATE_CODE_MEMBER);
    }

    // Fallback for errors that lost their typed form (same reason as the
    // string path in `is_rate_limited`): match the status and code member
    // on the full error chain. "http 403" is the shape HttpError's Display
    // emits ("failed (HTTP 403)"); a bare "403" could appear in an ID.
    let msg = format!("{err:#}").to_ascii_lowercase();
    msg.contains("http 403") && msg.contains(ORG_GATE_CODE_MEMBER)
}

/// Text Datadog puts in 403 bodies when the credentials are valid but lack the
/// permission the endpoint requires (an application key scope or a role
/// permission). Matched instead of the bare status because other 403s (org
/// gating, invalid keys) need different advice.
const PERMISSION_DENIED_TEXT: &str = "failed permission authorization checks";

/// Hint appended to permission 403 failures. Without it the failure looks like
/// an authentication problem, while `pup auth status` reports valid credentials.
const PERMISSION_DENIED_HINT: &str = "Hint: authentication succeeded, but these credentials lack the permission this API requires. With DD_API_KEY + DD_APP_KEY, add the required scope to the application key (keeping its other scope restrictions) and check that the key owner's role has the permission. With OAuth, ask for the permission on your role and log in again requesting the scope: 'pup auth login --extra-scopes <scope>'.";

/// Status shapes an HTTP 403 takes in the error text: the SDK
/// `ResponseError` Debug output and `HttpError`'s Display. A bare "403" is not
/// enough, because non-HTTP errors (e.g. a file path) may contain it.
const HTTP_403_TEXT_SHAPES: [&str; 2] = ["status: 403, content:", "(http 403)"];

/// Returns true when `err` is an HTTP 403 caused by missing permissions.
/// SDK-backed commands surface `ResponseError` whose typed form is lost by the
/// time it reaches here, so the full error chain is matched as text.
pub fn is_permission_denied(err: &anyhow::Error) -> bool {
    if let Some(http_err) = err.downcast_ref::<crate::raw_client::HttpError>() {
        return http_err.status == 403
            && http_err
                .body
                .to_ascii_lowercase()
                .contains(PERMISSION_DENIED_TEXT);
    }

    let msg = format!("{err:#}").to_ascii_lowercase();
    HTTP_403_TEXT_SHAPES.iter().any(|shape| msg.contains(shape))
        && msg.contains(PERMISSION_DENIED_TEXT)
}

/// Format a CLI error and choose an exit code (429 for rate limits, 403 for
/// org gating, 1 otherwise).
pub fn cli_error(err: &anyhow::Error) -> (String, i32) {
    let mut msg = format!("{err:#}");

    if let Some(http_err) = err.downcast_ref::<crate::raw_client::HttpError>() {
        if http_err.status == 429 {
            if let Some(ref info) = http_err.rate_limit {
                if !info.is_empty() {
                    msg.push('\n');
                    msg.push_str(&info.format_lines());
                }
            }
            msg.push_str("\nHint: rate limited — wait and retry");
            return (msg, EXIT_RATE_LIMITED);
        }
    }

    if is_org_gated(err) {
        msg.push('\n');
        msg.push_str(ORG_GATE_HINT);
        return (msg, EXIT_FORBIDDEN);
    }

    if is_permission_denied(err) {
        msg.push('\n');
        msg.push_str(PERMISSION_DENIED_HINT);
        return (msg, 1);
    }

    if is_rate_limited(err) {
        if let Some(info) = take_last_captured() {
            if !info.is_empty() {
                msg.push('\n');
                msg.push_str(&info.format_lines());
            }
        }
        msg.push_str("\nHint: rate limited — wait and retry");
        return (msg, EXIT_RATE_LIMITED);
    }

    (msg, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_map(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.insert(
                reqwest::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                reqwest::header::HeaderValue::from_str(v).unwrap(),
            );
        }
        map
    }

    #[test]
    fn test_extract_from_headers_all_fields() {
        let headers = header_map(&[
            ("x-ratelimit-name", "get_all_monitors"),
            ("x-ratelimit-limit", "1000"),
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", "1700000000"),
            ("x-ratelimit-period", "60"),
        ]);
        let info = extract_from_headers(&headers).expect("expected rate limit info");
        assert_eq!(info.name.as_deref(), Some("get_all_monitors"));
        assert_eq!(info.limit.as_deref(), Some("1000"));
        assert_eq!(info.remaining.as_deref(), Some("0"));
        assert_eq!(info.reset.as_deref(), Some("1700000000"));
        assert_eq!(info.period.as_deref(), Some("60"));
    }

    #[test]
    fn test_extract_from_headers_case_insensitive() {
        let headers = header_map(&[
            ("X-RateLimit-Name", "logs_public_search_api"),
            ("X-RateLimit-Limit", "10"),
        ]);
        let info = extract_from_headers(&headers).expect("expected rate limit info");
        assert_eq!(info.name.as_deref(), Some("logs_public_search_api"));
        assert_eq!(info.limit.as_deref(), Some("10"));
    }

    #[test]
    fn test_extract_from_headers_empty_when_absent() {
        assert!(extract_from_headers(&HeaderMap::new()).is_none());
    }

    #[test]
    fn test_format_lines_readable() {
        let info = RateLimitInfo {
            name: Some("get_all_monitors".into()),
            limit: Some("1000".into()),
            remaining: Some("0".into()),
            ..Default::default()
        };
        let text = info.format_lines();
        assert!(text.contains("rule: get_all_monitors"));
        assert!(text.contains("limit: 1000"));
        assert!(text.contains("remaining: 0"));
    }

    #[test]
    fn test_is_rate_limited_sdk_error_string() {
        let err = anyhow::anyhow!(
            "failed to list monitors: error in response: status code 429 Too Many Requests"
        );
        assert!(is_rate_limited(&err));
    }

    #[test]
    fn test_is_rate_limited_http_error() {
        let err = anyhow::Error::from(crate::raw_client::HttpError {
            status: 429,
            method: "GET".into(),
            url: "https://api.datadoghq.com/api/v1/monitor".into(),
            body: "Too Many Requests".into(),
            rate_limit: None,
        });
        assert!(is_rate_limited(&err));
    }

    #[test]
    fn test_is_rate_limited_false_for_other_errors() {
        let err = anyhow::anyhow!("failed to list monitors: status code 403 Forbidden");
        assert!(!is_rate_limited(&err));
    }

    #[test]
    fn test_cli_error_rate_limited_with_captured_headers() {
        store_last(Some(RateLimitInfo {
            name: Some("slo_get_all".into()),
            limit: Some("1000".into()),
            remaining: Some("0".into()),
            ..Default::default()
        }));
        let err = anyhow::anyhow!("failed to list slos: status code 429 Too Many Requests");
        let (msg, code) = cli_error(&err);
        assert_eq!(code, EXIT_RATE_LIMITED);
        assert!(msg.contains("rule: slo_get_all"));
        assert!(msg.contains("Hint: rate limited"));
    }

    #[test]
    fn test_cli_error_non_rate_limit_exits_one() {
        let err = anyhow::anyhow!("failed to get monitor: status code 404 Not Found");
        let (msg, code) = cli_error(&err);
        assert_eq!(code, 1);
        assert!(msg.contains("404"));
    }

    fn org_gate_http_error() -> anyhow::Error {
        anyhow::Error::from(crate::raw_client::HttpError {
            status: 403,
            method: "POST".into(),
            url: "https://api.datadoghq.com/api/unstable/profiling/pup/profiles/list".into(),
            body: r#"{"errors":[{"code":"org_not_enrolled","title":"Forbidden","detail":"The pup API is not enabled for this organization.","status":"403"}]}"#.into(),
            rate_limit: None,
        })
    }

    #[test]
    fn test_is_org_gated_http_error() {
        assert!(is_org_gated(&org_gate_http_error()));
    }

    #[test]
    fn test_is_org_gated_context_wrapped_http_error() {
        // Commands wrap HTTP failures with `.context(...)`, which must not
        // hide the typed HttpError from detection.
        let err = org_gate_http_error().context("failed to list profile events");
        assert!(is_org_gated(&err));
    }

    #[test]
    fn test_is_org_gated_string_fallback() {
        let body = r#"{"errors":[{"code":"org_not_enrolled","title":"Forbidden","detail":"The pup API is not enabled for this organization.","status":"403"}]}"#;
        let err = anyhow::anyhow!(
            "failed to list profile events: POST https://api.datadoghq.com/api/unstable/profiling/pup/profiles/list failed (HTTP 403): {body}"
        );
        assert!(is_org_gated(&err));
    }

    #[test]
    fn test_is_org_gated_false_for_other_403() {
        let err = anyhow::Error::from(crate::raw_client::HttpError {
            status: 403,
            method: "GET".into(),
            url: "https://api.datadoghq.com/api/v1/monitor".into(),
            body: "Forbidden".into(),
            rate_limit: None,
        });
        assert!(!is_org_gated(&err));
    }

    #[test]
    fn test_is_org_gated_false_for_other_status_with_code() {
        // A 500 whose body carries the code is not an org gate.
        let err = anyhow::Error::from(crate::raw_client::HttpError {
            status: 500,
            method: "POST".into(),
            url: "https://api.datadoghq.com/api/unstable/profiling/pup/profiles/list".into(),
            body: r#"{"errors":[{"code":"org_not_enrolled"}]}"#.into(),
            rate_limit: None,
        });
        assert!(!is_org_gated(&err));
    }

    #[test]
    fn test_is_org_gated_false_for_prose_without_code() {
        // Only the serialized `errors[].code` member is the contract: the
        // gate's detail text without the code member is not treated as
        // gating.
        let err = anyhow::Error::from(crate::raw_client::HttpError {
            status: 403,
            method: "POST".into(),
            url: "https://api.datadoghq.com/api/unstable/profiling/pup/profiles/list".into(),
            body: r#"{"errors":["The pup API is not enabled for this organization."]}"#.into(),
            rate_limit: None,
        });
        assert!(!is_org_gated(&err));
    }

    const PERMISSION_DENIED_BODY: &str =
        r#"{"errors":["Forbidden","Failed permission authorization checks"]}"#;

    #[test]
    fn test_is_permission_denied_http_error() {
        let err = anyhow::Error::from(crate::raw_client::HttpError {
            status: 403,
            method: "POST".into(),
            url: "https://api.datadoghq.com/api/v2/rum/events/search".into(),
            body: PERMISSION_DENIED_BODY.into(),
            rate_limit: None,
        })
        .context("failed to search RUM events");
        assert!(is_permission_denied(&err));
    }

    #[test]
    fn test_is_permission_denied_sdk_response_error_text() {
        // Shape of the SDK ResponseError Display that reaches cli_error.
        let err = anyhow::anyhow!(
            "failed to list RUM events: ResponseError(ResponseContent {{ status: 403, content: \"{}\" }})",
            PERMISSION_DENIED_BODY.replace('"', "\\\"")
        );
        assert!(is_permission_denied(&err));
    }

    #[test]
    fn test_is_permission_denied_false_for_other_403() {
        let err = anyhow::Error::from(crate::raw_client::HttpError {
            status: 403,
            method: "GET".into(),
            url: "https://api.datadoghq.com/api/v1/monitor".into(),
            body: "Forbidden".into(),
            rate_limit: None,
        });
        assert!(!is_permission_denied(&err));
        assert!(!is_permission_denied(&org_gate_http_error()));
    }

    #[test]
    fn test_is_permission_denied_false_for_non_http_error_with_same_text() {
        // A local error (e.g. an unreadable file) whose text happens to contain
        // "403" and the phrase was never an HTTP response.
        let err = anyhow::anyhow!(
            "failed to read file 403-Failed permission authorization checks.json: No such file or directory"
        );
        assert!(!is_permission_denied(&err));
    }

    #[test]
    fn test_is_permission_denied_false_for_other_status() {
        let err = anyhow::Error::from(crate::raw_client::HttpError {
            status: 500,
            method: "GET".into(),
            url: "https://api.datadoghq.com/api/v2/rum/events".into(),
            body: PERMISSION_DENIED_BODY.into(),
            rate_limit: None,
        });
        assert!(!is_permission_denied(&err));
    }

    #[test]
    fn test_cli_error_permission_denied_adds_hint() {
        let err = anyhow::anyhow!(
            "failed to list RUM events: ResponseError(ResponseContent {{ status: 403, content: {} }})",
            PERMISSION_DENIED_BODY
        );
        let (msg, code) = cli_error(&err);
        assert_eq!(code, 1);
        assert!(msg.contains("lack the permission"));
        assert!(!msg.contains("design-partner"));
    }

    #[test]
    fn test_cli_error_org_gate_takes_precedence_over_permission_hint() {
        let (msg, code) = cli_error(&org_gate_http_error());
        assert_eq!(code, EXIT_FORBIDDEN);
        assert!(!msg.contains("lack the permission"));
    }

    #[test]
    fn test_is_org_gated_false_for_bare_token_without_member() {
        // A bare "org_not_enrolled" token inside body text (not the
        // serialized member) is not treated as gating.
        let err = anyhow::Error::from(crate::raw_client::HttpError {
            status: 403,
            method: "GET".into(),
            url: "https://api.datadoghq.com/api/v1/monitor".into(),
            body: r#"{"errors":["org_not_enrolled: contact support"]}"#.into(),
            rate_limit: None,
        });
        assert!(!is_org_gated(&err));
    }

    #[test]
    fn test_is_org_gated_string_fallback_requires_http_403_shape() {
        // A "403" inside an ID must not satisfy the status half of the
        // fallback; only HttpError's Display shape ("failed (HTTP 403)")
        // counts. This is a 500 whose URL happens to contain 403.
        let body = r#"{"errors":[{"code":"org_not_enrolled"}]}"#;
        let err = anyhow::anyhow!(
            "failed to list profile events: POST https://api.datadoghq.com/api/profile-403abc failed (HTTP 500): {body}"
        );
        assert!(!is_org_gated(&err));
    }

    #[test]
    fn test_cli_error_org_gated_exits_forbidden_with_hint() {
        let (msg, code) = cli_error(&org_gate_http_error());
        assert_eq!(code, EXIT_FORBIDDEN);
        assert!(msg.contains("design-partner"));
        assert!(msg.contains("org_not_enrolled"));
    }

    #[test]
    fn test_cli_error_other_403_exits_one() {
        let err = anyhow::Error::from(crate::raw_client::HttpError {
            status: 403,
            method: "GET".into(),
            url: "https://api.datadoghq.com/api/v1/monitor".into(),
            body: "Forbidden".into(),
            rate_limit: None,
        });
        let (msg, code) = cli_error(&err);
        assert_eq!(code, 1);
        assert!(!msg.contains("design-partner"));
    }

    #[test]
    fn test_eprint_verbose_response_json() {
        set_verbose(true);
        store_last(Some(RateLimitInfo {
            name: Some("get_all_monitors".into()),
            limit: Some("1000".into()),
            remaining: Some("999".into()),
            ..Default::default()
        }));
        let rendered = output::format_value_to_string(
            &RateLimitInfo {
                name: Some("get_all_monitors".into()),
                limit: Some("1000".into()),
                remaining: Some("999".into()),
                ..Default::default()
            }
            .to_json_value(),
            &OutputFormat::Json,
        )
        .expect("json format");
        assert!(rendered.contains("\"limit\": \"1000\""));
        assert!(rendered.contains("\"name\": \"get_all_monitors\""));
        set_verbose(false);
    }

    #[test]
    fn test_eprint_verbose_response_table() {
        let rendered = output::format_value_to_string(
            &RateLimitInfo {
                name: Some("logs_public_search_api".into()),
                limit: Some("10".into()),
                remaining: Some("7".into()),
                ..Default::default()
            }
            .to_json_value(),
            &OutputFormat::Table,
        )
        .expect("table format");
        assert!(rendered.contains("logs_public_search_api"));
        assert!(rendered.contains("10"));
    }
}
