//! Raw/generic Datadog HTTP client support: request routing for endpoints not
//! covered by the typed SDK (the `pup api` passthrough and several hand-written
//! commands), plus the OAuth-exclusion fallback table shared with the typed path.

use crate::config::Config;
use crate::useragent;

/// HTTP error with the status code preserved for programmatic matching.
#[derive(Debug)]
pub struct HttpError {
    pub status: u16,
    pub method: String,
    pub url: String,
    pub body: String,
    pub rate_limit: Option<crate::rate_limit::RateLimitInfo>,
}

/// Build an [`HttpError`] from a non-success response, capturing rate-limit headers.
pub fn http_error(
    status: u16,
    method: impl Into<String>,
    url: impl Into<String>,
    body: impl Into<String>,
    headers: &reqwest::header::HeaderMap,
) -> HttpError {
    HttpError {
        status,
        method: method.into(),
        url: url.into(),
        body: body.into(),
        rate_limit: crate::rate_limit::extract_from_headers(headers),
    }
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} failed (HTTP {}): {}",
            self.method, self.url, self.status, self.body
        )?;
        if let Some(ref info) = self.rate_limit {
            if !info.is_empty() {
                write!(f, "\n{}", info.format_lines())?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for HttpError {}

// ---------------------------------------------------------------------------
// Auth type detection
// ---------------------------------------------------------------------------

// Parse a reqwest response body as JSON without serde_json's default 128-level
// recursion cap. Some Datadog endpoints (e.g. /profiling/api/v1/aggregate)
// return deeply-nested flame-graph trees that exceed it. serde_stacker grows
// the thread stack on demand so disabling the limit can't blow it.
async fn parse_response_json(resp: reqwest::Response) -> anyhow::Result<serde_json::Value> {
    parse_response_bytes(&resp.bytes().await?)
}

/// Decode raw JSON with the same empty-body and recursion handling as the JSON helpers.
pub(crate) fn parse_response_bytes(bytes: &[u8]) -> anyhow::Result<serde_json::Value> {
    use serde::Deserialize;
    // Some endpoints return a success status (e.g. 200) with an empty body, such
    // as GET /api/v2/on-call/pages/{id} which responds with content-length: 0.
    // Treat an empty or whitespace-only body as JSON null rather than failing
    // with "EOF while parsing value at line 1 column 0".
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(serde_json::Value::Null);
    }
    let mut de = serde_json::Deserializer::from_slice(bytes);
    de.disable_recursion_limit();
    let de = serde_stacker::Deserializer::new(&mut de);
    Ok(serde_json::Value::deserialize(de)?)
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthType {
    None,
    OAuth,
    ApiKeys,
    #[cfg(feature = "browser")]
    BrowserSession,
}

impl std::fmt::Display for AuthType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthType::None => write!(f, "None"),
            AuthType::OAuth => write!(f, "OAuth2 Bearer Token"),
            AuthType::ApiKeys => write!(f, "API Keys (DD_API_KEY + DD_APP_KEY)"),
            #[cfg(feature = "browser")]
            AuthType::BrowserSession => write!(f, "Browser Session Cookie"),
        }
    }
}

#[allow(dead_code)]
pub fn get_auth_type(cfg: &Config) -> AuthType {
    if cfg.has_bearer_token() {
        AuthType::OAuth
    } else if cfg.has_api_keys() {
        AuthType::ApiKeys
    } else {
        #[cfg(feature = "browser")]
        if cfg.has_browser_session() {
            return AuthType::BrowserSession;
        }
        AuthType::None
    }
}

// ---------------------------------------------------------------------------
// OAuth-excluded endpoint validation
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct EndpointRequirement {
    path: &'static str,
    method: &'static str,
}

/// Returns true if the endpoint doesn't support OAuth and requires API key fallback.
#[allow(dead_code)]
pub fn requires_api_key_fallback(method: &str, path: &str) -> bool {
    find_endpoint_requirement(method, path).is_some()
}

/// Returns true if the endpoint accepts an API key without an application key.
pub(crate) fn requires_api_key_only(method: &str, path: &str) -> bool {
    method == "POST" && path == "/api/v1/events"
}

fn find_endpoint_requirement(method: &str, path: &str) -> Option<&'static EndpointRequirement> {
    OAUTH_EXCLUDED_ENDPOINTS
        .iter()
        .find(|req| req.method == method && req.path == path)
}

// ---------------------------------------------------------------------------
// Static tables
// ---------------------------------------------------------------------------

/// Endpoints that don't support OAuth.
///
/// General policy: any endpoint that accepts API + App Key auth should also
/// accept OAuth bearer tokens; these are the current exceptions. Before
/// adding an entry, check whether the route is actually missing
/// `ValidOAuthAccessToken` server-side and prefer landing OAuth support
/// there over widening this table.
static OAUTH_EXCLUDED_ENDPOINTS: &[EndpointRequirement] = &[
    // Validate API/App key pair (1)
    // Indefinitely exempt from OAuth server-side: it exists to validate the
    // exact API + App key pair the caller already holds, so bearer auth would
    // defeat its purpose.
    EndpointRequirement {
        path: "/api/v2/validate_keys",
        method: "GET",
    },
    // Events intake (1)
    // Posting an event uses the V1 intake endpoint, which authenticates with the
    // API key and does not accept OAuth2 bearer tokens. Listing/getting events
    // (GET) is fine over OAuth, so only POST is excluded.
    EndpointRequirement {
        path: "/api/v1/events",
        method: "POST",
    },
];

// ---------------------------------------------------------------------------
// Raw HTTP helpers
// ---------------------------------------------------------------------------

/// Raw HTTP response returned by [`raw_request`].
#[derive(Debug)]
pub struct HttpResponse {
    /// The `Content-Type` header value from the response, or an empty string if absent.
    pub content_type: String,
    /// The raw response body bytes.
    pub bytes: Vec<u8>,
}

/// Makes an authenticated request with any HTTP method via reqwest.
///
/// - `query` — key/value pairs appended as URL query parameters (reqwest handles percent-encoding).
///   Pass `&[]` when no query parameters are needed.
/// - `body` — raw bytes to send; `content_type` sets the `Content-Type` header when present.
/// - `accept` — value for the `Accept` header (e.g. `"application/json"`, `"*/*"`).
/// - `extra_headers` — additional headers applied after auth and before the body.
/// - Returns an [`HttpResponse`] with the raw bytes and response `Content-Type`.
///   Callers are responsible for decoding the bytes.
#[allow(clippy::too_many_arguments)]
pub async fn raw_request(
    cfg: &Config,
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
    accept: &str,
    extra_headers: &[(&str, &str)],
) -> anyhow::Result<HttpResponse> {
    raw_request_with_client(
        cfg,
        method,
        path,
        query,
        body,
        content_type,
        accept,
        extra_headers,
        reqwest::Client::new(),
    )
    .await
}

/// Fail before any request on targets where redirect-following cannot be disabled.
pub(crate) fn ensure_no_redirect_support() -> anyhow::Result<()> {
    if cfg!(target_arch = "wasm32") {
        anyhow::bail!("This write is not supported in the WASM build because redirect-following cannot be disabled; no request was sent");
    }
    Ok(())
}

/// Like [`raw_request`], but return the original redirect as an HTTP error, without following it.
/// WASM builds fail before sending because their Fetch backend cannot disable redirects.
#[allow(clippy::too_many_arguments)]
pub async fn raw_request_no_redirect(
    cfg: &Config,
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
    accept: &str,
    extra_headers: &[(&str, &str)],
) -> anyhow::Result<HttpResponse> {
    ensure_no_redirect_support()?;
    let builder = reqwest::Client::builder();
    #[cfg(not(target_arch = "wasm32"))]
    let builder = builder.redirect(reqwest::redirect::Policy::none());
    raw_request_with_client(
        cfg,
        method,
        path,
        query,
        body,
        content_type,
        accept,
        extra_headers,
        builder.build()?,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn raw_request_with_client(
    cfg: &Config,
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
    accept: &str,
    extra_headers: &[(&str, &str)],
    client: reqwest::Client,
) -> anyhow::Result<HttpResponse> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    let method_name = method.to_uppercase();
    let method = reqwest::Method::from_bytes(method_name.as_bytes())
        .map_err(|_| anyhow::anyhow!("unsupported HTTP method: {method_name}"))?;
    let mut req = client.request(method, &url);
    if !query.is_empty() {
        req = req.query(query);
    }

    req = apply_auth(req, cfg, &method_name, path)?;

    req = req
        .header("Accept", accept)
        .header("User-Agent", useragent::get());

    for (k, v) in extra_headers {
        req = req.header(*k, *v);
    }

    if let Some(b) = body {
        if let Some(ct) = content_type {
            req = req.header("Content-Type", ct);
        }
        req = req.body(b);
    }

    let resp = req.send().await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let headers = resp.headers().clone();
        let text = resp.text().await.unwrap_or_default();
        return Err(http_error(status.as_u16(), method_name, url, text, &headers).into());
    }

    let resp_ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if resp.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(HttpResponse {
            content_type: resp_ct,
            bytes: vec![],
        });
    }

    let bytes = resp.bytes().await?.to_vec();
    Ok(HttpResponse {
        content_type: resp_ct,
        bytes,
    })
}

/// Makes an authenticated GET request directly via reqwest.
/// Used for endpoints not covered by the typed DD API client.
/// Pass an empty slice for `query` when no query parameters are needed.
pub async fn raw_get(
    cfg: &Config,
    path: &str,
    query: &[(&str, &str)],
) -> anyhow::Result<serde_json::Value> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    let client = reqwest::Client::new();
    let mut req = client.get(&url);

    req = apply_auth(req, cfg, "GET", path)?;

    if !query.is_empty() {
        req = req.query(query);
    }

    let resp = req
        .header("Accept", "application/json")
        .header("User-Agent", useragent::get())
        .send()
        .await?;
    crate::rate_limit::store_last(crate::rate_limit::extract_from_headers(resp.headers()));
    if !resp.status().is_success() {
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.text().await.unwrap_or_default();
        return Err(http_error(status.as_u16(), "GET", url, body, &headers).into());
    }
    parse_response_json(resp).await
}

/// Makes an authenticated PATCH request directly via reqwest.
/// Used for endpoints not covered by the typed DD API client.
#[allow(dead_code)]
pub async fn raw_patch(
    cfg: &Config,
    path: &str,
    body: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    let client = reqwest::Client::new();
    let mut req = client.patch(&url);

    req = apply_auth(req, cfg, "PATCH", path)?;

    let resp = req
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", useragent::get())
        .json(&body)
        .send()
        .await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.text().await.unwrap_or_default();
        return Err(http_error(status.as_u16(), "PATCH", url, body, &headers).into());
    }
    parse_response_json(resp).await
}

/// Makes an authenticated POST request directly via reqwest.
/// Used for endpoints not covered by the typed DD API client.
pub async fn raw_post(
    cfg: &Config,
    path: &str,
    body: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    raw_post_impl(cfg, path, &url, body, useragent::get(), &[]).await
}

/// Like `raw_post`, but with extra headers applied after auth (e.g. to route
/// to a staging/test-drive deployment ahead of a route's general availability).
pub async fn raw_post_with_headers(
    cfg: &Config,
    path: &str,
    body: serde_json::Value,
    extra_headers: &[(&str, &str)],
) -> anyhow::Result<serde_json::Value> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    raw_post_impl(cfg, path, &url, body, useragent::get(), extra_headers).await
}

/// Like `raw_post_with_headers`, but return the successful response unread so
/// the caller can consume a streamed body (for example `text/event-stream`).
/// Non-success statuses still return an [`HttpError`].
#[cfg(not(target_arch = "wasm32"))]
pub async fn raw_post_stream(
    cfg: &Config,
    path: &str,
    body: serde_json::Value,
    accept: &str,
    extra_headers: &[(&str, &str)],
) -> anyhow::Result<reqwest::Response> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    let client = reqwest::Client::new();
    let mut req = apply_auth(client.post(&url), cfg, "POST", path)?;
    req = req
        .header("Content-Type", "application/json")
        .header("Accept", accept)
        .header("User-Agent", useragent::get());
    for (k, v) in extra_headers {
        req = req.header(*k, *v);
    }

    let resp = req.json(&body).send().await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let headers = resp.headers().clone();
        let text = resp.text().await.unwrap_or_default();
        return Err(http_error(status.as_u16(), "POST", url, text, &headers).into());
    }
    Ok(resp)
}

/// Like `raw_post`, but with a custom User-Agent string for audit log differentiation.
pub async fn raw_post_with_ua(
    cfg: &Config,
    path: &str,
    body: serde_json::Value,
    ua: String,
) -> anyhow::Result<serde_json::Value> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    raw_post_impl(cfg, path, &url, body, ua, &[]).await
}

async fn raw_post_impl(
    cfg: &Config,
    path: &str,
    url: &str,
    body: serde_json::Value,
    ua: String,
    extra_headers: &[(&str, &str)],
) -> anyhow::Result<serde_json::Value> {
    let client = reqwest::Client::new();
    let mut req = client.post(url);

    req = apply_auth(req, cfg, "POST", path)?;

    req = req
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", ua);
    for (k, v) in extra_headers {
        req = req.header(*k, *v);
    }

    let resp = req.json(&body).send().await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.text().await.unwrap_or_default();
        return Err(http_error(status.as_u16(), "POST", url, body, &headers).into());
    }
    parse_response_json(resp).await
}

/// Apply Datadog authentication headers to a request builder.
///
/// Chooses between OAuth bearer and API-key auth based on `cfg` and the
/// per-endpoint requirements in [`requires_api_key_fallback`]. OAuth-excluded
/// endpoints require both API and application keys except for the V1 event
/// intake endpoint, which requires only the API key. Exposed so the generic
/// `pup api` passthrough reuses the same auth routing as the typed clients.
pub fn apply_auth(
    mut req: reqwest::RequestBuilder,
    cfg: &Config,
    method: &str,
    path: &str,
) -> anyhow::Result<reqwest::RequestBuilder> {
    #[cfg(feature = "browser")]
    if let Some(session) = &cfg.browser_session {
        if let Some(token) = &cfg.access_token {
            return Ok(req
                .fetch_credentials_omit()
                .header("Authorization", format!("Bearer {token}")));
        }
        let req = req.fetch_credentials_same_origin();
        return Ok(match &session.csrf_token {
            Some(token) => req.header("x-csrf-token", token.as_str()),
            None => req,
        });
    }

    // Events post is also in the broader OAuth-excluded table, so handle its
    // API-key-only requirement before the fallback branch that adds both keys.
    if requires_api_key_only(method, path) {
        if let Some(api_key) = &cfg.api_key {
            return Ok(req.header("DD-API-KEY", api_key.as_str()));
        }

        anyhow::bail!(
            "{method} {path} requires DD_API_KEY; OAuth2 bearer tokens are not supported"
        );
    }

    if requires_api_key_fallback(method, path) {
        if let (Some(api_key), Some(app_key)) = (&cfg.api_key, &cfg.app_key) {
            req = req
                .header("DD-API-KEY", api_key.as_str())
                .header("DD-APPLICATION-KEY", app_key.as_str());
            return Ok(req);
        }

        anyhow::bail!(
            "{method} {path} requires DD_API_KEY and DD_APP_KEY; OAuth2 bearer tokens are not supported"
        );
    }

    if let Some(token) = &cfg.access_token {
        req = req.header("Authorization", format!("Bearer {token}"));
        return Ok(req);
    }

    if let (Some(api_key), Some(app_key)) = (&cfg.api_key, &cfg.app_key) {
        req = req
            .header("DD-API-KEY", api_key.as_str())
            .header("DD-APPLICATION-KEY", app_key.as_str());
        return Ok(req);
    }

    anyhow::bail!("no authentication configured")
}

/// POST a JSON:API document. Wraps `attributes` in `{data:{type,attributes}}`
/// and sends with `Content-Type: application/vnd.api+json`. Use for routes
/// whose decoder is configured for JSON:API.
pub async fn raw_post_jsonapi(
    cfg: &Config,
    path: &str,
    resource_type: &str,
    attributes: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    let envelope = serde_json::json!({
        "data": { "type": resource_type, "attributes": attributes },
    });
    let client = reqwest::Client::new();
    let mut req = client.post(&url);
    req = apply_auth(req, cfg, "POST", path)?;
    let resp = req
        .header("Content-Type", "application/vnd.api+json")
        .header("Accept", "application/vnd.api+json")
        .header("User-Agent", useragent::get())
        .json(&envelope)
        .send()
        .await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("POST {url} failed (HTTP {status}): {body}");
    }
    parse_response_json(resp).await
}

pub async fn raw_put(
    cfg: &Config,
    path: &str,
    body: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    let client = reqwest::Client::new();
    let req = client.put(&url);
    let req = apply_auth(req, cfg, "PUT", path)?;
    let resp = req
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", useragent::get())
        .json(&body)
        .send()
        .await?;
    if resp.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(serde_json::Value::Null);
    }
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("PUT {url} failed (HTTP {status}): {body}");
    }
    parse_response_json(resp).await
}

/// Like `raw_post`, but returns the parsed JSON body even on non-2xx responses.
/// Callers are responsible for inspecting the body for errors.
pub async fn raw_post_lenient(
    cfg: &Config,
    path: &str,
    body: serde_json::Value,
) -> anyhow::Result<serde_json::Value> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    let client = reqwest::Client::new();
    let req = client.post(&url);
    let req = apply_auth(req, cfg, "POST", path)?;

    let resp = req
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", useragent::get())
        .json(&body)
        .send()
        .await?;
    parse_response_json(resp).await
}

/// Makes an authenticated DELETE request directly via reqwest.
/// Used for endpoints not covered by the typed DD API client.
pub async fn raw_delete(cfg: &Config, path: &str) -> anyhow::Result<()> {
    let url = format!("{}{}", cfg.api_base_url(), path);
    let client = reqwest::Client::new();
    let mut req = client.delete(&url);

    req = apply_auth(req, cfg, "DELETE", path)?;

    let resp = req
        .header("Accept", "application/json")
        .header("User-Agent", useragent::get())
        .send()
        .await?;
    if !resp.status().is_success() {
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.text().await.unwrap_or_default();
        return Err(http_error(status.as_u16(), "DELETE", url, body, &headers).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::test_support::*;

    #[test]
    fn test_parse_response_bytes_preserves_empty_deep_and_invalid_json_behavior() {
        for body in [b"".as_slice(), b" \n\t"] {
            assert_eq!(parse_response_bytes(body).unwrap(), serde_json::Value::Null);
        }
        let deep = format!("{}null{}", "[".repeat(256), "]".repeat(256));
        assert!(parse_response_bytes(deep.as_bytes()).unwrap().is_array());
        assert!(parse_response_bytes(b"not JSON").is_err());
    }

    #[cfg(target_arch = "wasm32")]
    #[test]
    fn test_no_redirect_support_fails_closed_on_wasm() {
        let error = ensure_no_redirect_support().unwrap_err().to_string();
        assert!(error.contains("not supported in the WASM build"));
        assert!(error.contains("no request was sent"));
    }

    #[tokio::test]
    async fn test_redirect_policy_is_opt_in() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        for method in ["POST", "PATCH"] {
            let original = server
                .mock(method, "/original")
                .match_header("DD-API-KEY", "test-api-key")
                .match_header("DD-APPLICATION-KEY", "test-app-key")
                .match_header("Content-Type", "application/json")
                .match_header("Accept", "application/json")
                .match_header("x-request-test", "preserved")
                .match_query(mockito::Matcher::UrlEncoded("key".into(), "value".into()))
                .match_body(r#"{"id":"d1"}"#)
                .with_status(307)
                .with_header("location", "/destination")
                .with_body("original redirect")
                .expect(2)
                .create_async()
                .await;
            let destination = server
                .mock(method, "/destination")
                .with_body(r#"{"ok":true}"#)
                .expect(1)
                .create_async()
                .await;
            let response = raw_request(
                &cfg,
                method,
                "/original",
                &[("key", "value")],
                Some(br#"{"id":"d1"}"#.to_vec()),
                Some("application/json"),
                "application/json",
                &[("x-request-test", "preserved")],
            )
            .await
            .unwrap();
            assert_eq!(response.bytes, br#"{"ok":true}"#);
            let error = raw_request_no_redirect(
                &cfg,
                method,
                "/original",
                &[("key", "value")],
                Some(br#"{"id":"d1"}"#.to_vec()),
                Some("application/json"),
                "application/json",
                &[("x-request-test", "preserved")],
            )
            .await
            .unwrap_err();
            let http = error.downcast_ref::<HttpError>().unwrap();
            assert_eq!(http.status, 307);
            assert_eq!(http.method, method);
            assert_eq!(http.body, "original redirect");
            original.assert_async().await;
            destination.assert_async().await;
            original.remove_async().await;
            destination.remove_async().await;
        }
        cleanup_env();
    }

    fn test_cfg() -> Config {
        Config {
            api_key: Some("test".into()),
            app_key: Some("test".into()),
            access_token: None,
            site: "datadoghq.com".into(),
            site_explicit: false,
            org: None,
            output_format: crate::config::OutputFormat::Json,
            auto_approve: false,
            read_only: false,
            enable_pii_redaction: false,
            jq: None,
        }
    }

    #[test]
    fn test_auth_type_api_keys() {
        let cfg = test_cfg();
        assert_eq!(get_auth_type(&cfg), AuthType::ApiKeys);
    }

    #[test]
    fn test_auth_type_bearer() {
        let mut cfg = test_cfg();
        cfg.access_token = Some("token".into());
        assert_eq!(get_auth_type(&cfg), AuthType::OAuth);
    }

    #[test]
    fn test_auth_type_none() {
        let mut cfg = test_cfg();
        cfg.api_key = None;
        cfg.app_key = None;
        assert_eq!(get_auth_type(&cfg), AuthType::None);
    }

    #[test]
    fn test_auth_type_display() {
        assert_eq!(AuthType::OAuth.to_string(), "OAuth2 Bearer Token");
        assert_eq!(
            AuthType::ApiKeys.to_string(),
            "API Keys (DD_API_KEY + DD_APP_KEY)"
        );
        assert_eq!(AuthType::None.to_string(), "None");
    }

    #[test]
    fn test_excluded_table_is_exactly_the_expected_entries() {
        // The general policy is that any endpoint accepting API + App Key
        // auth also accepts OAuth. Any change to the exception list should
        // be a deliberate, reviewed edit here — not an incidental
        // re-addition of a route whose server-side OAuth has since landed.
        assert_eq!(
            OAUTH_EXCLUDED_ENDPOINTS,
            &[
                EndpointRequirement {
                    path: "/api/v2/validate_keys",
                    method: "GET",
                },
                EndpointRequirement {
                    path: "/api/v1/events",
                    method: "POST",
                },
            ]
        );
    }

    #[test]
    fn test_excluded_endpoints_are_exact_matches() {
        // Excluded endpoints are exact path matches; subpaths and
        // same-prefix routes are not excluded.
        assert!(requires_api_key_fallback("GET", "/api/v2/validate_keys"));
        assert!(!requires_api_key_fallback(
            "GET",
            "/api/v2/validate_keys/extra"
        ));
    }

    #[test]
    fn test_fallback_for_events_post() {
        // Posting an event (V1 intake) requires only the API key; reading events
        // does not require API-key fallback.
        assert!(requires_api_key_fallback("POST", "/api/v1/events"));
        assert!(requires_api_key_only("POST", "/api/v1/events"));
        assert!(!requires_api_key_fallback("GET", "/api/v1/events"));
        assert!(!requires_api_key_only("GET", "/api/v1/events"));
        assert!(!requires_api_key_only("POST", "/api/v1/events/12345"));
    }

    #[tokio::test]
    async fn test_raw_get_obs_pipelines_uses_oauth_bearer() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.access_token = Some("token".into());
        let mock = server
            .mock("GET", "/api/v2/obs-pipelines/pipelines/abc-123")
            .match_header("Authorization", "Bearer token")
            .match_header("DD-API-KEY", mockito::Matcher::Missing)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": []}"#)
            .expect(1)
            .create_async()
            .await;

        let result = raw_get(&cfg, "/api/v2/obs-pipelines/pipelines/abc-123", &[]).await;

        assert!(result.is_ok(), "raw get failed: {:?}", result.err());
        mock.assert_async().await;
        cleanup_env();
    }

    // Verify raw_request reaches the auth check (and fails there) for both the
    // empty-query and non-empty-query paths. This ensures the `if !query.is_empty()`
    // branch compiles and runs without panic.
    #[test]
    fn test_raw_request_no_auth_empty_query() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut cfg = test_cfg();
        cfg.api_key = None;
        cfg.app_key = None;
        let err = rt
            .block_on(raw_request(
                &cfg,
                "GET",
                "/api/v2/monitors",
                &[],
                None,
                None,
                "application/json",
                &[],
            ))
            .unwrap_err();
        assert!(
            err.to_string().contains("no authentication configured"),
            "expected auth error, got: {err}"
        );
    }

    #[test]
    fn test_raw_request_no_auth_with_query() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut cfg = test_cfg();
        cfg.api_key = None;
        cfg.app_key = None;
        let err = rt
            .block_on(raw_request(
                &cfg,
                "GET",
                "/api/v2/monitors",
                &[("page", "1"), ("page_size", "10")],
                None,
                None,
                "application/json",
                &[],
            ))
            .unwrap_err();
        assert!(
            err.to_string().contains("no authentication configured"),
            "expected auth error, got: {err}"
        );
    }

    #[tokio::test]
    async fn test_raw_events_post_sends_only_api_key() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock("POST", "/api/v1/events")
            .match_header("DD-API-KEY", "test-api-key")
            .match_header("DD-APPLICATION-KEY", mockito::Matcher::Missing)
            .match_header("Authorization", mockito::Matcher::Missing)
            .with_status(202)
            .with_header("content-type", "application/json")
            .with_body(r#"{"status":"ok"}"#)
            .expect(1)
            .create_async()
            .await;

        let result = raw_request(
            &cfg,
            "POST",
            "/api/v1/events",
            &[],
            Some(br#"{"title":"test","text":"test"}"#.to_vec()),
            Some("application/json"),
            "application/json",
            &[],
        )
        .await;

        assert!(result.is_ok(), "raw event post failed: {:?}", result.err());
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_raw_delete_uses_oauth_bearer() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.access_token = Some("token".into());
        let mock = server
            .mock("DELETE", "/api/v1/logs/views/123")
            .match_header("Authorization", "Bearer token")
            .match_header("DD-API-KEY", mockito::Matcher::Missing)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"deleted_logs_saved_view_id":123}"#)
            .expect(1)
            .create_async()
            .await;

        let result = raw_delete(&cfg, "/api/v1/logs/views/123").await;

        assert!(result.is_ok(), "raw delete failed: {:?}", result.err());
        mock.assert_async().await;
        cleanup_env();
    }

    #[test]
    fn test_other_oauth_excluded_endpoints_still_require_both_keys() {
        // Uses the indefinitely-exempt validate_keys entry as the example.
        let mut cfg = test_cfg();
        cfg.app_key = None;
        let req = reqwest::Client::new().get("https://api.datadoghq.com/api/v2/validate_keys");

        let err = match apply_auth(req, &cfg, "GET", "/api/v2/validate_keys") {
            Ok(_) => panic!("excluded endpoint should require both keys"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("DD_API_KEY and DD_APP_KEY"));
    }

    /// Verifies that raw_request attaches query parameters and returns Ok when the
    /// server responds 200. Exercises the `!query.is_empty()` branch added to the function.
    #[tokio::test]
    async fn test_raw_request_with_query_params_ok() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("GET", "/api/v2/monitors")
            .match_query(mockito::Matcher::Any)
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("[]")
            .create_async()
            .await;
        let resp = super::raw_request(
            &cfg,
            "GET",
            "/api/v2/monitors",
            &[("page", "1"), ("page_size", "10")],
            None,
            None,
            "application/json",
            &[],
        )
        .await;
        assert!(
            resp.is_ok(),
            "raw_request with query failed: {:?}",
            resp.err()
        );
        cleanup_env();
    }

    /// Regression test: a 200 response with an empty body must parse as JSON null
    /// instead of failing with "EOF while parsing value at line 1 column 0".
    #[tokio::test]
    async fn test_raw_get_empty_body_returns_null() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("GET", "/api/v2/on-call/pages/12345")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("")
            .create_async()
            .await;
        let resp = super::raw_get(&cfg, "/api/v2/on-call/pages/12345", &[]).await;
        assert!(
            resp.is_ok(),
            "raw_get with empty body failed: {:?}",
            resp.err()
        );
        assert_eq!(resp.unwrap(), serde_json::Value::Null);
        cleanup_env();
    }

    /// A whitespace-only body is also unparseable JSON and must be treated as null.
    #[tokio::test]
    async fn test_raw_get_whitespace_body_returns_null() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("GET", "/api/v2/on-call/pages/12345")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body("  \n\t ")
            .create_async()
            .await;
        let resp = super::raw_get(&cfg, "/api/v2/on-call/pages/12345", &[]).await;
        assert!(
            resp.is_ok(),
            "raw_get with whitespace body failed: {:?}",
            resp.err()
        );
        assert_eq!(resp.unwrap(), serde_json::Value::Null);
        cleanup_env();
    }

    /// A non-empty JSON body must still parse normally (the empty-body guard must
    /// not shadow the regular parse path).
    #[tokio::test]
    async fn test_raw_get_nonempty_body_parses() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("GET", "/api/v2/on-call/pages/12345")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"data": {"id": "12345"}}"#)
            .create_async()
            .await;
        let resp = super::raw_get(&cfg, "/api/v2/on-call/pages/12345", &[])
            .await
            .expect("raw_get with JSON body should succeed");
        assert_eq!(resp["data"]["id"], "12345");
        cleanup_env();
    }

    #[tokio::test]
    async fn test_raw_get_captures_rate_limit_headers_on_success() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("GET", "/api/v1/rate-limited")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_header("X-RateLimit-Limit", "100")
            .with_header("X-RateLimit-Remaining", "99")
            .with_body(r#"{"ok": true}"#)
            .create_async()
            .await;
        crate::rate_limit::store_last(None);
        super::raw_get(&cfg, "/api/v1/rate-limited", &[])
            .await
            .expect("raw_get should succeed");
        let info = crate::rate_limit::take_last_captured().expect("headers captured");
        assert_eq!(info.limit.as_deref(), Some("100"));
        assert_eq!(info.remaining.as_deref(), Some("99"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_raw_get_captures_rate_limit_headers_on_error() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("GET", "/api/v1/rate-limited")
            .with_status(400)
            .with_header("X-RateLimit-Remaining", "7")
            .with_body(r#"{"errors": ["bad"]}"#)
            .create_async()
            .await;
        crate::rate_limit::store_last(None);
        assert!(super::raw_get(&cfg, "/api/v1/rate-limited", &[])
            .await
            .is_err());
        let info = crate::rate_limit::take_last_captured().expect("headers captured");
        assert_eq!(info.remaining.as_deref(), Some("7"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_raw_get_without_rate_limit_headers_clears_capture() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("GET", "/api/v1/plain")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"ok": true}"#)
            .create_async()
            .await;
        crate::rate_limit::store_last(Some(crate::rate_limit::RateLimitInfo {
            limit: Some("stale".into()),
            ..Default::default()
        }));
        super::raw_get(&cfg, "/api/v1/plain", &[])
            .await
            .expect("raw_get should succeed");
        assert!(crate::rate_limit::take_last_captured().is_none());
        cleanup_env();
    }

    #[tokio::test]
    async fn test_raw_get_rate_limit_includes_headers() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        std::env::set_var("PUP_MOCK_SERVER", server.url());

        let cfg = test_cfg();
        server
            .mock("GET", "/api/v1/monitor")
            .with_status(429)
            .with_header("x-ratelimit-name", "get_all_monitors")
            .with_header("x-ratelimit-limit", "1000")
            .with_header("x-ratelimit-remaining", "0")
            .with_body(r#"{"errors":["Too Many Requests"]}"#)
            .create_async()
            .await;

        let err = super::raw_get(&cfg, "/api/v1/monitor", &[])
            .await
            .expect_err("429 should fail");
        let http_err = err
            .downcast_ref::<super::HttpError>()
            .expect("expected HttpError");
        assert_eq!(http_err.status, 429);
        let info = http_err
            .rate_limit
            .as_ref()
            .expect("expected rate limit headers");
        assert_eq!(info.name.as_deref(), Some("get_all_monitors"));
        assert_eq!(info.limit.as_deref(), Some("1000"));
        assert_eq!(info.remaining.as_deref(), Some("0"));
        let (msg, code) = crate::rate_limit::cli_error(&err);
        assert_eq!(code, crate::rate_limit::EXIT_RATE_LIMITED);
        assert!(msg.contains("rule: get_all_monitors"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_raw_post_stream_returns_unread_body_with_auth_and_headers() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock("POST", "/api/v2/stream")
            .match_header("DD-API-KEY", "test-api-key")
            .match_header("DD-APPLICATION-KEY", "test-app-key")
            .match_header("Accept", "text/event-stream")
            .match_header("Content-Type", "application/json")
            .match_header("x-extra", "yes")
            .match_body(mockito::Matcher::Json(serde_json::json!({"q": 1})))
            .with_status(200)
            .with_header("content-type", "text/event-stream")
            .with_body("frame-1\n\nframe-2\n\n")
            .create_async()
            .await;

        let resp = super::raw_post_stream(
            &cfg,
            "/api/v2/stream",
            serde_json::json!({"q": 1}),
            "text/event-stream",
            &[("x-extra", "yes")],
        )
        .await
        .expect("stream request should succeed");
        assert_eq!(resp.text().await.unwrap(), "frame-1\n\nframe-2\n\n");
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn test_raw_post_stream_maps_non_success_to_http_error() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("POST", "/api/v2/stream")
            .with_status(410)
            .with_body("gone")
            .create_async()
            .await;

        let err = super::raw_post_stream(
            &cfg,
            "/api/v2/stream",
            serde_json::json!({}),
            "text/event-stream",
            &[],
        )
        .await
        .expect_err("410 should fail");
        let http = err.downcast_ref::<super::HttpError>().expect("HttpError");
        assert_eq!(http.status, 410);
        assert_eq!(http.method, "POST");
        assert_eq!(http.body, "gone");

        let mut unauth = cfg.clone();
        unauth.api_key = None;
        unauth.app_key = None;
        let err =
            super::raw_post_stream(&unauth, "/api/v2/stream", serde_json::json!({}), "*/*", &[])
                .await
                .expect_err("unauthenticated request should fail before sending");
        assert!(err.to_string().contains("no authentication configured"));
        cleanup_env();
    }

    #[tokio::test]
    async fn test_raw_post_lenient_returns_error_body_and_checks_auth() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let _mock = server
            .mock("POST", "/api/ui/debugger/parse-template")
            .match_header("dd-api-key", "test-api-key")
            .match_header("dd-application-key", "test-app-key")
            .with_status(400)
            .with_header("content-type", "application/json")
            .with_body(r#"{"errors":[{"title":"bad template"}]}"#)
            .create_async()
            .await;

        let resp = super::raw_post_lenient(
            &cfg,
            "/api/ui/debugger/parse-template",
            serde_json::json!({"data": {}}),
        )
        .await
        .expect("raw_post_lenient should return parsed JSON on 400");
        assert_eq!(resp["errors"][0]["title"], "bad template");

        let mut unauth = cfg.clone();
        unauth.api_key = None;
        unauth.app_key = None;
        let err = super::raw_post_lenient(
            &unauth,
            "/api/ui/debugger/parse-template",
            serde_json::json!({}),
        )
        .await
        .expect_err("unauthenticated raw_post_lenient should fail");
        assert!(err.to_string().contains("no authentication configured"));
        cleanup_env();
    }
}
