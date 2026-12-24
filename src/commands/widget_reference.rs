#[cfg(any(not(target_arch = "wasm32"), feature = "browser"))]
use std::time::Duration;

use anyhow::Result;
#[cfg(not(target_arch = "wasm32"))]
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[cfg(not(target_arch = "wasm32"))]
use sha2::{Digest, Sha256};

use crate::commands::dashboards;
use crate::commands::notebooks;
use crate::config::Config;
use crate::formatter::{self, Metadata};
#[cfg(any(not(target_arch = "wasm32"), feature = "browser"))]
use crate::raw_client;
use crate::raw_client::HttpError;

#[cfg(any(not(target_arch = "wasm32"), feature = "browser"))]
const WIDGET_REFERENCE_PATH: &str = "/api/unstable/graphing/get_widget_reference";
#[cfg(any(not(target_arch = "wasm32"), feature = "browser"))]
const LIVE_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(not(target_arch = "wasm32"))]
const CACHE_SUBDIR: &str = "widget-reference";
#[cfg(not(target_arch = "wasm32"))]
const CACHE_VERSION: u8 = 1;
#[cfg(not(target_arch = "wasm32"))]
const CACHE_TTL_SECONDS: u64 = 24 * 60 * 60;

#[derive(Debug)]
struct RequestTimedOut;

impl std::fmt::Display for RequestTimedOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "request timed out")
    }
}

impl std::error::Error for RequestTimedOut {}

#[derive(Debug)]
struct WasiLiveFetchUnsupported;

impl std::fmt::Display for WasiLiveFetchUnsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "live widget reference lookup is not supported on WASI builds"
        )
    }
}

impl std::error::Error for WasiLiveFetchUnsupported {}

pub(crate) const DASHBOARD_ONLY_WIDGET_TYPES: &[&str] = &[
    "event_stream",
    "event_timeline",
    "free_text",
    "group",
    "note",
    "powerpack",
    "servicemap",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Resource {
    Dashboard,
    Notebook,
}

impl Resource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::Notebook => "notebook",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct SchemaOptions {
    pub offline: bool,
    pub refresh: bool,
    pub no_instructions: bool,
}

#[derive(Debug)]
struct BundledDefinition {
    description: &'static str,
    schema: Value,
    template: Value,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Serialize, Deserialize)]
struct CacheEntry {
    version: u8,
    fetched_at: u64,
    content: String,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Eq, PartialEq)]
enum CachedReference {
    Fresh(String),
    Stale(String),
}

#[derive(Debug, Eq, PartialEq)]
enum FetchFailureKind {
    Unauthorized,
    BadRequest,
    Degradable,
    Fatal,
}

pub(crate) async fn fetch_and_print(
    cfg: &Config,
    resource: Resource,
    type_str: &str,
    opts: SchemaOptions,
) -> Result<()> {
    validate_requested_type(resource, type_str)?;

    if opts.offline {
        let bundled = bundled_definition(resource, type_str)
            .ok_or_else(|| unknown_type_error(resource, type_str))?;
        return print_bundled(cfg, type_str, &bundled, None);
    }

    if !cfg.has_auth() {
        if cfg.has_expired_session() || opts.refresh {
            cfg.validate_auth()?;
        }
        let warning =
            "No Datadog credentials configured; returning bundled offline widget schema. \
                       Run 'pup auth login' (or set DD_API_KEY and DD_APP_KEY) for live schemas, \
                       or pass --offline to skip live lookup."
                .to_string();
        let bundled = bundled_definition(resource, type_str).ok_or_else(|| {
            anyhow::anyhow!("{warning} Widget type {type_str:?} has no bundled fallback schema.")
        })?;
        return print_bundled(cfg, type_str, &bundled, Some(warning));
    }

    #[cfg(not(target_arch = "wasm32"))]
    let cache_key = cache_key_hash(cfg, resource, type_str, opts.no_instructions);

    #[cfg(not(target_arch = "wasm32"))]
    let stale_content: Option<String> = if !opts.refresh {
        match read_cache(&cache_key, current_unix_secs()) {
            Some(CachedReference::Fresh(content)) => {
                return print_live_or_cached(cfg, resource, type_str, "cache", &content, None);
            }
            Some(CachedReference::Stale(content)) => Some(content),
            None => None,
        }
    } else {
        None
    };
    #[cfg(target_arch = "wasm32")]
    let stale_content: Option<String> = None;

    match fetch_live_reference(cfg, resource, type_str, opts.no_instructions).await {
        Ok(content) => {
            #[cfg(not(target_arch = "wasm32"))]
            write_cache_best_effort(&cache_key, &content, current_unix_secs());
            print_live_or_cached(cfg, resource, type_str, "live", &content, None)
        }
        Err(err) => {
            let kind = classify_fetch_error(&err);
            if opts.refresh || kind != FetchFailureKind::Degradable {
                return Err(format_fatal_fetch_error(kind, resource, type_str, err));
            }
            if let Some(content) = stale_content {
                let warning = format!(
                    "Live widget reference request failed ({}); returning cached schema older than 24h. \
                     Retry with --refresh once available or pass --offline for the bundled schema.",
                    short_error_summary(&err)
                );
                return print_live_or_cached(
                    cfg,
                    resource,
                    type_str,
                    "stale_cache",
                    &content,
                    Some(warning),
                );
            }
            if let Some(bundled) = bundled_definition(resource, type_str) {
                let warning = format!(
                    "Live widget reference request failed ({}); returning bundled offline widget schema. \
                     Retry with --refresh once available or pass --offline to skip live lookup.",
                    short_error_summary(&err)
                );
                return print_bundled(cfg, type_str, &bundled, Some(warning));
            }
            Err(anyhow::anyhow!(
                "live widget reference request failed ({}) and no bundled fallback exists for {type_str:?}",
                short_error_summary(&err)
            ))
        }
    }
}

fn validate_requested_type(resource: Resource, type_str: &str) -> Result<()> {
    if type_str.is_empty() || type_str.chars().any(char::is_whitespace) || type_str.contains(',') {
        return Err(unknown_type_error(resource, type_str));
    }
    if resource == Resource::Notebook && DASHBOARD_ONLY_WIDGET_TYPES.contains(&type_str) {
        return Err(unknown_type_error(resource, type_str));
    }
    Ok(())
}

fn unknown_type_error(resource: Resource, type_str: &str) -> anyhow::Error {
    match resource {
        Resource::Dashboard => anyhow::anyhow!(
            "unknown widget type {type_str:?}; \
             run `pup dashboards widgets types` to see supported types"
        ),
        Resource::Notebook => anyhow::anyhow!(
            "unknown or unavailable notebook widget type {type_str:?}; \
             run `pup notebooks widgets types` to see types with bundled schemas"
        ),
    }
}

fn bundled_definition(resource: Resource, type_str: &str) -> Option<BundledDefinition> {
    match resource {
        Resource::Dashboard => {
            let description = dashboards::widget_definition_description(type_str)?;
            let schema = dashboards::widget_json_schema(type_str)?;
            let template = dashboards::widget_template(type_str)?;
            Some(BundledDefinition {
                description,
                schema,
                template,
            })
        }
        Resource::Notebook => {
            let description = notebooks::notebook_widget_description(type_str)?;
            let schema = dashboards::widget_definition_schema(type_str)?;
            let template = dashboards::widget_definition_template(type_str)?;
            Some(BundledDefinition {
                description,
                schema,
                template,
            })
        }
    }
}

fn live_template(resource: Resource, type_str: &str) -> Value {
    match resource {
        Resource::Dashboard => dashboards::widget_template(type_str)
            .unwrap_or_else(|| json!({"definition": {"type": type_str}})),
        Resource::Notebook => dashboards::widget_definition_template(type_str)
            .unwrap_or_else(|| json!({"type": type_str})),
    }
}

fn live_description(type_str: &str) -> String {
    dashboards::widget_definition_description(type_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("Live widget reference for {type_str}."))
}

fn print_bundled(
    cfg: &Config,
    type_str: &str,
    bundled: &BundledDefinition,
    warning: Option<String>,
) -> Result<()> {
    let payload = json!({
        "type": type_str,
        "description": bundled.description,
        "source": "bundled",
        "schema": bundled.schema,
        "template": bundled.template,
    });
    output_payload(cfg, &payload, warning)
}

fn print_live_or_cached(
    cfg: &Config,
    resource: Resource,
    type_str: &str,
    source: &str,
    reference: &str,
    warning: Option<String>,
) -> Result<()> {
    let payload = json!({
        "type": type_str,
        "description": live_description(type_str),
        "source": source,
        "reference": reference,
        "template": live_template(resource, type_str),
    });
    output_payload(cfg, &payload, warning)
}

fn output_payload(cfg: &Config, payload: &Value, warning: Option<String>) -> Result<()> {
    if let Some(warning) = warning {
        let meta = Metadata {
            warnings: vec![warning],
            ..Default::default()
        };
        formatter::output_with_meta(cfg, payload, &meta)
    } else {
        formatter::output(cfg, payload)
    }
}

// WASI builds have no WASI HTTP transport and reqwest's wasm-bindgen Fetch stubs panic at runtime.
#[cfg(all(target_arch = "wasm32", not(feature = "browser")))]
async fn fetch_live_reference(
    _cfg: &Config,
    _resource: Resource,
    _type_str: &str,
    _no_instructions: bool,
) -> Result<String> {
    Err(anyhow::Error::new(WasiLiveFetchUnsupported))
}

#[cfg(any(not(target_arch = "wasm32"), feature = "browser"))]
async fn fetch_live_reference(
    cfg: &Config,
    resource: Resource,
    type_str: &str,
    no_instructions: bool,
) -> Result<String> {
    fetch_live_reference_with_timeout(
        cfg,
        resource,
        type_str,
        no_instructions,
        LIVE_REQUEST_TIMEOUT,
    )
    .await
}

#[cfg(any(not(target_arch = "wasm32"), feature = "browser"))]
async fn fetch_live_reference_with_timeout(
    cfg: &Config,
    resource: Resource,
    type_str: &str,
    no_instructions: bool,
    timeout: Duration,
) -> Result<String> {
    let url = format!("{}{}", cfg.api_base_url(), WIDGET_REFERENCE_PATH);
    let exclude_instructions = if no_instructions { "true" } else { "false" };
    let query = [
        ("widget_types", type_str),
        ("resource", resource.as_str()),
        ("exclude_instructions", exclude_instructions),
    ];

    let builder = reqwest::Client::builder();
    #[cfg(not(target_arch = "wasm32"))]
    let builder = builder
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout);
    let client = builder.build()?;

    let mut req = client.get(&url);
    req = raw_client::apply_auth(req, cfg, "GET", WIDGET_REFERENCE_PATH)?;
    req = req
        .query(&query)
        .header("Accept", "application/json")
        .header("User-Agent", crate::useragent::get());

    let mut error_response = None;
    let result = {
        let fetch = async {
            let resp = req.send().await?;
            crate::rate_limit::store_last(crate::rate_limit::extract_from_headers(resp.headers()));
            if !resp.status().is_success() {
                let status = resp.status().as_u16();
                let (_, headers) = error_response.insert((status, resp.headers().clone()));
                let body = resp.text().await.unwrap_or_default();
                return Err(
                    raw_client::http_error(status, "GET", url.as_str(), body, headers).into(),
                );
            }
            let bytes = resp.bytes().await?;
            // Validate the entire JSON document so trailing malformed bytes are rejected.
            let parsed: Value = serde_json::from_slice(&bytes)?;
            let content = parsed
                .get("content")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("widget reference response was missing non-empty content")
                })?;
            Ok(content.to_string())
        };

        #[cfg(not(feature = "browser"))]
        {
            tokio::time::timeout(timeout, fetch).await.ok()
        }
        #[cfg(feature = "browser")]
        {
            let fetch = std::pin::pin!(fetch);
            let timer = std::pin::pin!(crate::browser_io::sleep(timeout));
            match futures_util::future::select(fetch, timer).await {
                futures_util::future::Either::Left((result, _)) => Some(result),
                futures_util::future::Either::Right(((), _)) => None,
            }
        }
    };

    result.unwrap_or_else(|| {
        if let Some((status, headers)) = error_response {
            Err(raw_client::http_error(status, "GET", url, "", &headers).into())
        } else {
            Err(anyhow::Error::new(RequestTimedOut))
        }
    })
}

fn find_http_error(err: &anyhow::Error) -> Option<&HttpError> {
    err.chain()
        .find_map(|cause| cause.downcast_ref::<HttpError>())
}

fn is_timeout_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause.downcast_ref::<RequestTimedOut>().is_some()
            || cause
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)
    })
}

fn is_network_error(err: &anyhow::Error) -> bool {
    is_timeout_error(err)
        || err
            .chain()
            .filter_map(|cause| cause.downcast_ref::<reqwest::Error>())
            .any(|err| !err.is_builder())
}

fn classify_fetch_error(err: &anyhow::Error) -> FetchFailureKind {
    if let Some(http_err) = find_http_error(err) {
        return match http_err.status {
            401 => FetchFailureKind::Unauthorized,
            400 => FetchFailureKind::BadRequest,
            403 | 404 | 429 | 500..=599 => FetchFailureKind::Degradable,
            _ => FetchFailureKind::Fatal,
        };
    }
    if is_network_error(err)
        || err
            .chain()
            .any(|cause| cause.downcast_ref::<WasiLiveFetchUnsupported>().is_some())
        || err
            .chain()
            .any(|cause| cause.downcast_ref::<serde_json::Error>().is_some())
        || err
            .to_string()
            .contains("widget reference response was missing non-empty content")
    {
        return FetchFailureKind::Degradable;
    }
    FetchFailureKind::Fatal
}

fn format_fatal_fetch_error(
    kind: FetchFailureKind,
    resource: Resource,
    type_str: &str,
    err: anyhow::Error,
) -> anyhow::Error {
    match kind {
        FetchFailureKind::Unauthorized => anyhow::anyhow!(
            "authentication failed while fetching live widget reference (HTTP 401): {err}. \
             Run 'pup auth refresh' (or 'pup auth login') or verify DD_API_KEY and DD_APP_KEY."
        ),
        FetchFailureKind::BadRequest => {
            if let Some(http_err) = find_http_error(&err) {
                if let Some(msg) = extract_error_message(&http_err.body) {
                    return anyhow::anyhow!("{msg}");
                }
            }
            anyhow::anyhow!(
                "invalid {} widget type {type_str:?}: {err}",
                resource.as_str()
            )
        }
        FetchFailureKind::Degradable | FetchFailureKind::Fatal => err,
    }
}

fn extract_error_message(body: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    if let Some(msg) = parsed.get("error").and_then(Value::as_str) {
        if !msg.trim().is_empty() {
            return Some(msg.to_string());
        }
    }
    if let Some(errors) = parsed.get("errors").and_then(Value::as_array) {
        let joined: Vec<&str> = errors.iter().filter_map(Value::as_str).collect();
        if !joined.is_empty() {
            return Some(joined.join("; "));
        }
    }
    None
}

fn short_error_summary(err: &anyhow::Error) -> String {
    if let Some(http_err) = find_http_error(err) {
        return format!("HTTP {}", http_err.status);
    }
    if is_timeout_error(err) {
        return "request timed out".to_string();
    }
    if is_network_error(err) {
        return "network unavailable".to_string();
    }
    err.to_string()
}

#[cfg(not(target_arch = "wasm32"))]
fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn canonicalize_scopes(raw: &str) -> String {
    let scopes: std::collections::BTreeSet<&str> = raw.split_ascii_whitespace().collect();
    scopes.into_iter().collect::<Vec<_>>().join(" ")
}

#[cfg(not(target_arch = "wasm32"))]
fn canonicalize_jwt_scope_value(val: &Value) -> String {
    match val {
        Value::String(s) => canonicalize_scopes(s),
        Value::Array(items) if items.iter().all(Value::is_string) => {
            let scopes: std::collections::BTreeSet<&str> = items
                .iter()
                .filter_map(Value::as_str)
                .flat_map(str::split_ascii_whitespace)
                .collect();
            scopes.into_iter().collect::<Vec<_>>().join(" ")
        }
        other => other.to_string(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn has_non_empty_claim(obj: &serde_json::Map<String, Value>, key: &str) -> bool {
    match obj.get(key) {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Number(_)) => true,
        _ => false,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn jwt_stable_identity_claims(token: &str) -> Option<String> {
    use base64::Engine as _;

    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .ok()?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    let obj = claims.as_object()?;
    // Require a per-user identifier so two different users logging into the same
    // profile and org never share a cache entry across OAuth logins.
    if !["sub", "uid", "user_id"]
        .iter()
        .any(|key| has_non_empty_claim(obj, key))
    {
        return None;
    }
    let mut stable = Vec::new();
    for key in ["sub", "uid", "user_id", "org_id", "oid", "dd_oid"] {
        if let Some(val) = obj.get(key) {
            stable.push(format!("{key}={val}"));
        }
    }
    for key in ["scp", "scope"] {
        if let Some(val) = obj.get(key) {
            stable.push(format!("{key}={}", canonicalize_jwt_scope_value(val)));
        }
    }
    Some(stable.join("&"))
}

#[cfg(not(target_arch = "wasm32"))]
fn stored_oauth_session_identity(cfg: &Config, token: &str) -> Option<String> {
    if std::env::var("DD_ACCESS_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
        .is_some()
    {
        return None;
    }
    let normalized_org = cfg.org.as_deref().filter(|o| !o.is_empty());
    let guard = crate::auth::storage::get_storage().ok()?;
    let lock = guard.lock().ok()?;
    let store = lock.as_ref()?;
    let stored = store.load_tokens(&cfg.site, normalized_org).ok()??;
    if stored.access_token != token {
        return None;
    }
    drop(lock);
    let jwt_claims = jwt_stable_identity_claims(token)?;
    let org_uuid = crate::auth::storage::list_sessions()
        .ok()
        .into_iter()
        .flatten()
        .find(|s| s.site == cfg.site && s.org.as_deref() == normalized_org)
        .and_then(|s| s.org_uuid)
        .unwrap_or_default();
    let canonical_scope = canonicalize_scopes(&stored.scope);
    let mut hasher = Sha256::new();
    for field in [
        cfg.site.as_str(),
        normalized_org.unwrap_or(""),
        org_uuid.as_str(),
        stored.client_id.as_str(),
        canonical_scope.as_str(),
        jwt_claims.as_str(),
    ] {
        hasher.update((field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Some(format!("oauth-session:{hex}"))
}

#[cfg(not(target_arch = "wasm32"))]
fn auth_identity_fingerprint(cfg: &Config) -> String {
    if let Some(token) = cfg.access_token.as_deref() {
        if let Some(session_id) = stored_oauth_session_identity(cfg, token) {
            session_id
        } else {
            format!("bearer:{}", sha256_hex(token))
        }
    } else if let (Some(api_key), Some(app_key)) = (cfg.api_key.as_deref(), cfg.app_key.as_deref())
    {
        format!("apikey:{}:{}", sha256_hex(api_key), sha256_hex(app_key))
    } else if cfg.has_browser_session() {
        "browser".to_string()
    } else {
        "none".to_string()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn cache_key_hash(
    cfg: &Config,
    resource: Resource,
    type_str: &str,
    no_instructions: bool,
) -> String {
    let mut hasher = Sha256::new();
    let api_base_url = cfg.api_base_url();
    let org = cfg.org.as_deref().unwrap_or("");
    let auth_id = auth_identity_fingerprint(cfg);
    let exclude = if no_instructions { "true" } else { "false" };
    for field in [
        api_base_url.as_str(),
        org,
        auth_id.as_str(),
        resource.as_str(),
        type_str,
        exclude,
    ] {
        hasher.update((field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn current_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(not(target_arch = "wasm32"))]
fn cache_dir() -> Option<std::path::PathBuf> {
    crate::settings::config_dir().map(|d| d.join("cache").join(CACHE_SUBDIR))
}

#[cfg(not(target_arch = "wasm32"))]
fn read_cache(key_hash: &str, now: u64) -> Option<CachedReference> {
    let dir = cache_dir()?;
    read_cache_in_dir(&dir, key_hash, now)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_cache_in_dir(dir: &std::path::Path, key_hash: &str, now: u64) -> Option<CachedReference> {
    let path = dir.join(format!("{key_hash}.json"));
    let bytes = std::fs::read(&path).ok()?;
    let entry: CacheEntry = serde_json::from_slice(&bytes).ok()?;
    if entry.version != CACHE_VERSION || entry.content.trim().is_empty() {
        return None;
    }
    if now.saturating_sub(entry.fetched_at) < CACHE_TTL_SECONDS {
        Some(CachedReference::Fresh(entry.content))
    } else {
        Some(CachedReference::Stale(entry.content))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn write_cache_best_effort(key_hash: &str, content: &str, now: u64) {
    if let Some(dir) = cache_dir() {
        let _ = write_cache_atomic(&dir, key_hash, content, now);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn write_cache_atomic(
    dir: &std::path::Path,
    key_hash: &str,
    content: &str,
    now: u64,
) -> std::io::Result<()> {
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }

    let entry = CacheEntry {
        version: CACHE_VERSION,
        fetched_at: now,
        content: content.to_string(),
    };
    let serialized = serde_json::to_vec(&entry)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".tmp-{}-{}-{}.json", std::process::id(), now, seq);
    let tmp_path = dir.join(tmp_name);
    let final_path = dir.join(format!("{key_hash}.json"));

    let mut open_opts = OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }

    let write_result = (|| -> std::io::Result<()> {
        let mut file = open_opts.open(&tmp_path)?;
        file.write_all(&serialized)?;
        file.sync_data()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    match fs::rename(&tmp_path, &final_path) {
        Ok(()) => Ok(()),
        #[cfg(not(unix))]
        Err(_) if final_path.exists() => {
            let _ = fs::remove_file(&final_path);
            let res = fs::rename(&tmp_path, &final_path);
            if res.is_err() {
                let _ = fs::remove_file(&tmp_path);
            }
            res
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::OutputFormat;
    use crate::test_support::TempDir;

    fn sample_cfg() -> Config {
        Config {
            api_key: Some("api-a".into()),
            app_key: Some("app-a".into()),
            access_token: None,
            site: "datadoghq.com".into(),
            site_explicit: false,
            org: Some("org-a".into()),
            output_format: OutputFormat::Json,
            auto_approve: true,
            read_only: false,
            enable_pii_redaction: false,
            jq: None,
        }
    }

    #[test]
    fn cache_key_varies_by_all_isolation_dimensions_and_never_leaks_secrets() {
        let _guard = crate::test_utils::ENV_LOCK.blocking_lock();
        crate::test_support::cleanup_env();
        let base = sample_cfg();
        let k_base = cache_key_hash(&base, Resource::Dashboard, "query_table", false);
        assert_eq!(k_base.len(), 64);
        assert!(!k_base.contains("api-a"));
        assert!(!k_base.contains("app-a"));

        let mut other_org = base.clone();
        other_org.org = Some("org-b".into());
        assert_ne!(
            k_base,
            cache_key_hash(&other_org, Resource::Dashboard, "query_table", false)
        );

        let mut other_key = base.clone();
        other_key.app_key = Some("app-b".into());
        assert_ne!(
            k_base,
            cache_key_hash(&other_key, Resource::Dashboard, "query_table", false)
        );

        let mut bearer = base.clone();
        bearer.access_token = Some("secret-bearer-token".into());
        let k_bearer = cache_key_hash(&bearer, Resource::Dashboard, "query_table", false);
        assert_ne!(k_base, k_bearer);
        assert!(!k_bearer.contains("secret-bearer-token"));

        let mut other_site = base.clone();
        other_site.site = "datadoghq.eu".into();
        assert_ne!(
            k_base,
            cache_key_hash(&other_site, Resource::Dashboard, "query_table", false)
        );

        assert_ne!(
            k_base,
            cache_key_hash(&base, Resource::Notebook, "query_table", false)
        );
        assert_ne!(
            k_base,
            cache_key_hash(&base, Resource::Dashboard, "timeseries", false)
        );
        assert_ne!(
            k_base,
            cache_key_hash(&base, Resource::Dashboard, "query_table", true)
        );
    }

    #[test]
    fn cache_round_trip_ttl_clock_rollback_and_permissions() {
        let tmp = TempDir::new("widget_ref_cache");
        let dir = tmp.path().join("cache").join(CACHE_SUBDIR);
        let key = "a".repeat(64);
        let now = 1_800_000_000;

        assert_eq!(read_cache_in_dir(&dir, &key, now), None);

        write_cache_atomic(&dir, &key, "# SCHEMAS\ninterface Foo {}", now).unwrap();
        assert_eq!(
            read_cache_in_dir(&dir, &key, now),
            Some(CachedReference::Fresh("# SCHEMAS\ninterface Foo {}".into()))
        );
        assert_eq!(
            read_cache_in_dir(&dir, &key, now + CACHE_TTL_SECONDS - 1),
            Some(CachedReference::Fresh("# SCHEMAS\ninterface Foo {}".into()))
        );
        // Clock rollback stays fresh via saturating_sub.
        assert_eq!(
            read_cache_in_dir(&dir, &key, now - 60),
            Some(CachedReference::Fresh("# SCHEMAS\ninterface Foo {}".into()))
        );
        // At 24h boundary it becomes stale.
        assert_eq!(
            read_cache_in_dir(&dir, &key, now + CACHE_TTL_SECONDS),
            Some(CachedReference::Stale("# SCHEMAS\ninterface Foo {}".into()))
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::metadata(dir.join(format!("{key}.json")))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600);
        }

        // Corrupt or wrong-version files are treated as misses.
        std::fs::write(dir.join(format!("{key}.json")), "not-json").unwrap();
        assert_eq!(read_cache_in_dir(&dir, &key, now), None);
        std::fs::write(
            dir.join(format!("{key}.json")),
            r#"{"version":99,"fetched_at":1800000000,"content":"ok"}"#,
        )
        .unwrap();
        assert_eq!(read_cache_in_dir(&dir, &key, now), None);
    }

    #[test]
    fn error_classification_matches_policy() {
        let headers = reqwest::header::HeaderMap::new();
        for (status, expected) in [
            (301, FetchFailureKind::Fatal),
            (302, FetchFailureKind::Fatal),
            (400, FetchFailureKind::BadRequest),
            (401, FetchFailureKind::Unauthorized),
            (403, FetchFailureKind::Degradable),
            (404, FetchFailureKind::Degradable),
            (422, FetchFailureKind::Fatal),
            (429, FetchFailureKind::Degradable),
            (500, FetchFailureKind::Degradable),
            (503, FetchFailureKind::Degradable),
        ] {
            let err: anyhow::Error =
                raw_client::http_error(status, "GET", "https://example", "{}", &headers).into();
            assert_eq!(classify_fetch_error(&err), expected, "status {status}");
        }
        let timeout_err = anyhow::Error::new(RequestTimedOut);
        assert_eq!(
            classify_fetch_error(&timeout_err),
            FetchFailureKind::Degradable
        );
        assert_eq!(short_error_summary(&timeout_err), "request timed out");
        let wasi_err = anyhow::Error::new(WasiLiveFetchUnsupported);
        assert_eq!(
            classify_fetch_error(&wasi_err),
            FetchFailureKind::Degradable
        );
        assert_eq!(
            short_error_summary(&wasi_err),
            "live widget reference lookup is not supported on WASI builds"
        );
    }

    #[test]
    fn jwt_stable_identity_claims_survive_token_rotation() {
        use base64::Engine as _;
        let encode = |v: Value| {
            format!(
                "eyJhbGciOiJFUzI1NiJ9.{}.sig",
                base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode(serde_json::to_vec(&v).unwrap())
            )
        };
        let token_before = encode(
            json!({"sub": "user-1", "dd_oid": "org-1", "scp": "dashboards_read metrics_read", "iat": 100, "exp": 200, "jti": "a"}),
        );
        let token_after = encode(
            json!({"sub": "user-1", "dd_oid": "org-1", "scp": ["metrics_read", "dashboards_read"], "iat": 300, "exp": 400, "jti": "b"}),
        );
        let token_other_user = encode(
            json!({"sub": "user-2", "dd_oid": "org-1", "scp": "dashboards_read metrics_read", "iat": 300, "exp": 400}),
        );
        let token_other_scope = encode(
            json!({"sub": "user-1", "dd_oid": "org-1", "scp": "dashboards_write", "iat": 300, "exp": 400}),
        );
        let token_without_user =
            encode(json!({"dd_oid": "org-1", "scp": "dashboards_read", "iat": 300, "exp": 400}));

        assert_eq!(
            jwt_stable_identity_claims(&token_before),
            jwt_stable_identity_claims(&token_after)
        );
        assert_ne!(
            jwt_stable_identity_claims(&token_before),
            jwt_stable_identity_claims(&token_other_user)
        );
        assert_ne!(
            jwt_stable_identity_claims(&token_before),
            jwt_stable_identity_claims(&token_other_scope)
        );
        assert_eq!(jwt_stable_identity_claims(&token_without_user), None);
        assert_eq!(jwt_stable_identity_claims("opaque-token"), None);
        assert_eq!(
            canonicalize_scopes("metrics_read  dashboards_read metrics_read"),
            "dashboards_read metrics_read"
        );
    }

    #[tokio::test]
    async fn stalled_error_body_preserves_fatal_http_status() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _lock = crate::test_support::lock_env().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 100\r\n\r\npartial")
                    .await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });

        let cfg = crate::test_support::test_config(&format!("http://{addr}"));
        let err = fetch_live_reference_with_timeout(
            &cfg,
            Resource::Dashboard,
            "query_table",
            false,
            Duration::from_millis(150),
        )
        .await
        .unwrap_err();
        crate::test_support::cleanup_env();
        server_task.abort();

        assert_eq!(classify_fetch_error(&err), FetchFailureKind::Unauthorized);
        assert_eq!(short_error_summary(&err), "HTTP 401");
    }

    #[tokio::test]
    async fn stalled_live_lookup_times_out_and_classifies_as_degradable() {
        let _lock = crate::test_support::lock_env().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            if let Ok((_socket, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });

        let cfg = crate::test_support::test_config(&format!("http://{addr}"));
        let err = fetch_live_reference_with_timeout(
            &cfg,
            Resource::Dashboard,
            "query_table",
            false,
            Duration::from_millis(100),
        )
        .await
        .unwrap_err();
        crate::test_support::cleanup_env();
        server_task.abort();

        assert_eq!(classify_fetch_error(&err), FetchFailureKind::Degradable);
        assert_eq!(short_error_summary(&err), "request timed out");
    }

    #[test]
    fn notebook_rejects_dashboard_only_and_multi_value_types() {
        for ty in DASHBOARD_ONLY_WIDGET_TYPES {
            assert!(validate_requested_type(Resource::Notebook, ty).is_err());
            assert!(validate_requested_type(Resource::Dashboard, ty).is_ok());
        }
        assert!(validate_requested_type(Resource::Dashboard, "query_table,timeseries").is_err());
        assert!(validate_requested_type(Resource::Notebook, "").is_err());
        assert!(validate_requested_type(Resource::Notebook, " group ").is_err());
        assert!(validate_requested_type(Resource::Dashboard, "query table").is_err());
        assert!(validate_requested_type(Resource::Notebook, "bar_chart").is_ok());
    }
}
