use anyhow::{bail, Result};

use crate::auth::storage;
use crate::config::Config;

/// Helper to run a closure with the storage lock held (non-async to avoid holding lock across await).
#[cfg(not(target_arch = "wasm32"))]
fn with_storage<F, R>(f: F) -> Result<R>
where
    F: FnOnce(&mut dyn storage::Storage) -> Result<R> + Send,
    R: Send,
{
    // Keep keyring I/O off tokio runtime threads so the keyring crate's
    // sync wrappers can safely drive async secret-service internals.
    std::thread::scope(|scope| {
        let handle = scope.spawn(|| {
            let guard = storage::get_storage()?;
            let mut lock = guard.lock().unwrap();
            let store = lock.as_mut().unwrap();
            f(&mut **store)
        });
        handle
            .join()
            .map_err(|_| anyhow::anyhow!("storage worker thread panicked"))?
    })
}

#[cfg(target_arch = "wasm32")]
fn with_storage<F, R>(f: F) -> Result<R>
where
    F: FnOnce(&mut dyn storage::Storage) -> Result<R>,
{
    let guard = storage::get_storage()?;
    let mut lock = guard.lock().unwrap();
    let store = lock.as_mut().unwrap();
    f(&mut **store)
}

/// Parse a token's space-delimited scope claim and return scopes sorted
/// alphabetically. The OAuth issuer returns scopes in non-deterministic
/// order; sorting makes `pup auth list`/`pup auth status` output stable
/// and easier to scan or diff between invocations.
fn sorted_scopes(scope_claim: &str) -> Vec<&str> {
    let mut scopes: Vec<&str> = scope_claim.split_whitespace().collect();
    scopes.sort();
    scopes
}

/// Format the trailing " (org: <name>)" segment used in user-facing log lines.
/// Returns an empty string when there's no org so the surrounding messages stay
/// clean for the default-org case.
fn org_suffix(org: Option<&str>) -> String {
    org.map(|o| format!(" (org: {o})")).unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn login(
    cfg: &Config,
    scopes: Vec<String>,
    callback_port: Option<u16>,
    org_uuid: Option<&str>,
) -> Result<storage::SessionEntry> {
    use crate::auth::{dcr, pkce};

    let site = &cfg.site;
    let org = cfg.org.as_deref();

    // Resolve effective org_uuid: CLI flag wins; otherwise recall the UUID
    // stored on the matching org session so re-auth keeps emitting
    // `dd_oid` without re-passing the flag.
    let stored_session = storage::find_session(org);
    let effective_org_uuid: Option<String> = org_uuid
        .map(String::from)
        .or_else(|| stored_session.as_ref().and_then(|s| s.org_uuid.clone()));

    // 1. Start callback server. `callback_port` (from --callback-port or
    //    PUP_OAUTH_CALLBACK_PORT) pins the port deterministically for SSH
    //    port-forwarded workflows; otherwise we scan the DCR allowlist.
    let mut server = crate::auth::callback::CallbackServer::new(callback_port).await?;
    let redirect_uri = server.redirect_uri();
    let org_label = org_suffix(org);
    let auth_host = cfg.auth_host();
    eprintln!("\n🔐 Starting OAuth2 login for site: {site} (auth host: {auth_host}){org_label}\n");
    eprintln!("📡 Callback server started on: {redirect_uri}");

    let scope_strs: Vec<&str> = scopes.iter().map(String::as_str).collect();
    if scopes.len() > 10 {
        eprintln!(
            "🔑 Requesting {} scope(s) (use --scopes to customize)",
            scopes.len()
        );
    } else {
        let mut display_scopes = scopes.clone();
        display_scopes.sort();
        eprintln!(
            "🔑 Requesting {} scope(s): {}",
            scopes.len(),
            display_scopes.join(", ")
        );
    }

    // 2. Load existing client credentials (lock released before any await)
    // Client credentials are site-scoped (DCR is per-site, shared across orgs)
    let existing_creds = with_storage(|store| store.load_client_credentials(site))?;

    let creds = match existing_creds {
        Some(creds) if creds.client_name == dcr::DCR_CLIENT_NAME => {
            eprintln!("✓ Using existing client registration");
            creds
        }
        other => {
            if other.is_some() {
                eprintln!("📝 Re-registering OAuth2 client (name changed)...");
                with_storage(|store| store.delete_client_credentials(site))?;
            } else {
                eprintln!("📝 Registering new OAuth2 client...");
            }
            let dcr_client = dcr::DcrClient::new(site);
            let creds = dcr_client.register(&redirect_uri, &scope_strs).await?;
            with_storage(|store| store.save_client_credentials(site, &creds))?;
            eprintln!("✓ Registered client: {}", creds.client_id);
            creds
        }
    };

    // 3. Generate PKCE challenge + state
    let challenge = pkce::generate_pkce_challenge()?;
    let state = pkce::generate_state()?;

    // 4. Build authorization URL
    let dcr_client = dcr::DcrClient::new(site);
    let auth_url = dcr_client.build_authorization_url(
        &creds.client_id,
        &redirect_uri,
        &state,
        &challenge,
        &scope_strs,
        effective_org_uuid.as_deref(),
    );
    if let Some(uuid) = effective_org_uuid.as_deref() {
        eprintln!("🎯 Hinting org UUID (dd_oid): {uuid}");
    }

    // 5. Open browser
    eprintln!("\n🌐 Opening browser for authentication...");
    eprintln!("If the browser doesn't open, visit: {auth_url}");
    let browser_opened = open::that(&auth_url).is_ok();
    if !browser_opened {
        eprintln!(
            "\nNo local browser detected (remote/SSH session?). To complete login:\n  \
             1. Open the URL above on a machine with a browser and authorize.\n  \
             2. Your browser will redirect to {redirect_uri}?... and fail to load\n     \
             (expected). Copy that full URL from the address bar.\n  \
             3. Paste it below, then press Enter.\n     \
             Example: {redirect_uri}?code=...&state=..."
        );
    }

    // 6. Wait for callback. The happy path waits on the HTTP listener only,
    // exactly as before this change. When the browser failed to open, also
    // race a stdin paste path so users on remote machines can manually relay
    // the redirect URL. The stdin path is only enabled in the headless branch
    // so legitimate non-interactive launches (closed stdin, piped /dev/null)
    // can't short-circuit a working browser flow.
    eprintln!("\n⏳ Waiting for authorization...");
    let result = if browser_opened {
        server
            .wait_for_callback(std::time::Duration::from_secs(300))
            .await?
    } else {
        use std::io::Write;
        eprint!("> ");
        let _ = std::io::stderr().flush();
        tokio::select! {
            r = server.wait_for_callback(std::time::Duration::from_secs(300)) => r?,
            r = crate::auth::callback::read_callback_url_from_stdin() => r?,
        }
    };

    if let Some(err) = &result.error {
        let desc = result.error_description.as_deref().unwrap_or("");
        bail!("OAuth error: {err}: {desc}");
    }

    if result.state != state {
        bail!("OAuth state mismatch (possible CSRF attack)");
    }

    // 7. Exchange code for tokens.
    let effective_site = resolve_effective_site(site, result.domain.as_deref());
    eprintln!("🔄 Exchanging authorization code for tokens...");
    let tokens = dcr::DcrClient::new(effective_site)
        .exchange_code(&result.code, &redirect_uri, &challenge.verifier, &creds)
        .await?;

    // 8. Resolve the save target — relabel under the actual returned org on
    // dd_oid mismatch. The OAuth code is single-use, so refusing to save
    // would throw away the user's click.
    //
    // Filter callback `dd_oid` through a shape check so a tampered URL
    // pasted into the stdin fallback path can't seed an arbitrary string
    // into the session registry.
    let validated_dd_oid = result.dd_oid.as_deref().filter(|u| looks_like_uuid(u));
    let saved_org_owned: Option<String> = match resolve_save_target(
        org,
        effective_org_uuid.as_deref(),
        validated_dd_oid,
        result.dd_org_name.as_deref(),
    ) {
        SaveTarget::Requested(label) => label,
        SaveTarget::Reassigned {
            label,
            requested_uuid,
            actual_uuid,
            actual_name,
        } => {
            let actual_name_suffix = actual_name
                .as_deref()
                .map(|n| format!(" ({n})"))
                .unwrap_or_default();
            let cleanup_hint = match org {
                Some(o) => format!(
                    "\n   Your existing '{o}' session is unchanged. \
                     Run `pup auth logout --org {o}` to clear it if it's stale."
                ),
                None => String::new(),
            };
            eprintln!(
                "⚠️  Requested org UUID {requested_uuid} but OAuth returned \
                 {actual_uuid}{actual_name_suffix}. Saving token under \
                 \"{label}\" instead of the requested label.{cleanup_hint}"
            );
            Some(label)
        }
    };
    let saved_org = saved_org_owned.as_deref();
    let saved_org_label = org_suffix(saved_org);

    let location = with_storage(|store| {
        store.save_tokens(effective_site, saved_org, &tokens)?;
        Ok(store.storage_location())
    })?;

    // Persist the callback's confirmed `dd_oid` if we have one. Otherwise
    // fall back only to the user's explicit `--org-uuid` flag — never to a
    // previously-recalled hint, since carrying that forward unconfirmed
    // would let a stale UUID survive a login that actually landed in a
    // different org. Users who want to re-establish a hint can pass the
    // flag again on the next login.
    let saved_org_uuid = validated_dd_oid
        .map(String::from)
        .or_else(|| org_uuid.map(String::from));
    let session = storage::SessionEntry {
        site: effective_site.to_string(),
        org: saved_org.map(String::from),
        org_uuid: saved_org_uuid,
        credential_helper: None,
    };
    storage::save_session(&session)?;

    // Enforce the single-slot invariant: a bare login (no org) replaces any
    // previous no-org session on a different site so that
    // find_default_session_site() always sees at most one entry.
    if saved_org.is_none() {
        storage::prune_other_default_sessions(effective_site)?;
    }

    let expires_at = chrono::DateTime::from_timestamp(tokens.issued_at + tokens.expires_in, 0)
        .map(|dt| dt.with_timezone(&chrono::Local).to_rfc3339())
        .unwrap_or_else(|| format!("in {} hours", tokens.expires_in / 3600));

    eprintln!("\n✅ Login successful{saved_org_label}!");
    eprintln!("   Access token expires: {expires_at}");
    eprintln!("   Token stored in: {location}");

    Ok(session)
}

/// Pick the site to key the exchanged token, session, and DCR credential under.
///
/// For a canonical Datadog site, prefer the actual region reported by the OAuth
/// callback (e.g. logging into `datadoghq.com` but the org lives in
/// `us3.datadoghq.com`) so everything targets the right region. For a host
/// addressed verbatim (vanity domain / custom gateway / oncall) the user pinned
/// the exact host via `--site`/`DD_SITE`: the callback's `domain` names the
/// Datadog region *behind* it, but every request and the stored credentials
/// must stay keyed to that single host — so the user's site wins and the
/// callback domain is ignored. Gated on the same predicate as `api_host_for`
/// so the exchange host can't diverge from the API host. `auth_host_for`
/// derives from that same site and adds `app.` only for bare UI sites.
///
/// The callback `domain` is attacker-influenceable (a tampered URL pasted into
/// the stdin fallback path), so even on the canonical branch it is adopted only
/// when it is a Datadog-owned host (see [`is_datadog_owned_host`]). A foreign or
/// malformed value is dropped in favor of the user's already-validated pinned
/// site rather than becoming the token-exchange host — which would leak the
/// PKCE verifier and DCR client credentials to that host. A plain syntactic
/// check is not enough here: a well-formed `evil.com` would pass it, so the gate
/// is an ownership allowlist, mirroring the shape check applied to `dd_oid`.
#[cfg(not(target_arch = "wasm32"))]
fn resolve_effective_site<'a>(site: &'a str, callback_domain: Option<&'a str>) -> &'a str {
    if crate::settings::uses_datadog_subdomains(site) {
        callback_domain
            .filter(|d| crate::settings::is_datadog_owned_host(d))
            .unwrap_or(site)
    } else {
        site
    }
}

/// Loose UUID shape check (8-4-4-4-12 hex with dashes, ASCII only). The
/// callback's `dd_oid` is unsigned metadata — in the stdin-paste fallback
/// path a tampered URL could carry an arbitrary string. Rejecting anything
/// that doesn't look like a UUID keeps such values from being persisted into
/// `sessions.json` or rendered as a future hint.
#[cfg(not(target_arch = "wasm32"))]
fn looks_like_uuid(s: &str) -> bool {
    s.len() == 36
        && s.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// What `resolve_save_target` decided about where to save the new token.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
enum SaveTarget {
    /// dd_oid hint matched, no hint was sent, or there's no `--org` to
    /// relabel away from — save under the requested label (or the default
    /// session when `--org` was unset).
    Requested(Option<String>),
    /// dd_oid mismatch on a named-org login — save under `label` and warn
    /// the user. Carries the requested vs actual UUIDs so the caller can
    /// render a useful warning.
    Reassigned {
        label: String,
        requested_uuid: String,
        actual_uuid: String,
        actual_name: Option<String>,
    },
}

/// Pure: pick the `(site, org)` save target for a finished login. Mismatch
/// detection compares hinted vs callback UUIDs case-insensitively (UUIDs are
/// hex). Relabel only triggers for named-org logins — when `--org` is unset
/// the default session is the source of truth and gets overwritten with the
/// new UUID directly, so plain `pup auth login` stays idempotent.
///
/// On relabel, the new label always embeds an 8-char UUID prefix so the
/// stored entry is unambiguous even if the issuer's display name collides
/// with another existing session on the same site.
#[cfg(not(target_arch = "wasm32"))]
fn resolve_save_target(
    requested_org: Option<&str>,
    requested_uuid: Option<&str>,
    actual_uuid: Option<&str>,
    actual_org_name: Option<&str>,
) -> SaveTarget {
    match (requested_org, requested_uuid, actual_uuid) {
        (Some(_), Some(req), Some(actual)) if !req.eq_ignore_ascii_case(actual) => {
            let prefix: String = actual.chars().take(8).collect();
            let label = match actual_org_name {
                Some(name) if !name.is_empty() => format!("{name} [{prefix}]"),
                _ => prefix,
            };
            SaveTarget::Reassigned {
                label,
                requested_uuid: req.to_string(),
                actual_uuid: actual.to_string(),
                actual_name: actual_org_name.filter(|n| !n.is_empty()).map(String::from),
            }
        }
        _ => SaveTarget::Requested(requested_org.map(String::from)),
    }
}

#[cfg(all(not(feature = "browser"), not(target_arch = "wasm32")))]
pub fn login_with_credential_helper(
    cfg: &Config,
    name: &str,
    org_uuid: Option<&str>,
) -> Result<storage::SessionEntry> {
    use crate::auth::credhelper;

    credhelper::validate_name(name)?;
    let site = &cfg.site;
    let org = cfg.org.as_deref();
    if org.is_none() && org_uuid.is_none() {
        bail!("--credential-helper needs --org or --org-uuid to name the org to get tokens for");
    }
    let request = credhelper::Request {
        site,
        org,
        org_uuid,
    };
    let credential = credhelper::get(name, &request)?;

    let session = storage::SessionEntry {
        site: site.clone(),
        org: org.map(String::from),
        org_uuid: Some(credential.org_uuid),
        credential_helper: Some(name.to_string()),
    };
    storage::save_session(&session)?;
    // Drop any OAuth tokens left from an earlier login so they can't shadow the helper.
    let _ = with_storage(|store| store.delete_tokens(site, org));
    if org.is_none() {
        storage::prune_other_default_sessions(site)?;
    }

    let org_label = org_suffix(org);
    eprintln!(
        "✅ Logged in to {site}{org_label} with credential helper {}{name}",
        credhelper::HELPER_PREFIX
    );
    Ok(session)
}

#[cfg(any(feature = "browser", target_arch = "wasm32"))]
pub fn login_with_credential_helper(
    _cfg: &Config,
    _name: &str,
    _org_uuid: Option<&str>,
) -> Result<()> {
    bail!("Credential helpers are not available in WASM builds.")
}

#[cfg(target_arch = "wasm32")]
pub async fn login(
    _cfg: &Config,
    _scopes: Vec<String>,
    _callback_port: Option<u16>,
    _org_uuid: Option<&str>,
) -> Result<()> {
    bail!(
        "OAuth login is not available in WASM builds.\n\
         Use DD_ACCESS_TOKEN env var for bearer token auth,\n\
         or DD_API_KEY + DD_APP_KEY for API key auth."
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn logout(cfg: &Config) -> Result<()> {
    let org = cfg.org.as_deref();
    // Collect all sessions matching this org name before removing them. Under
    // the one-per-name invariant there is normally only one, but legacy
    // sessions.json files may have two rows for the same org on different sites.
    // Delete tokens for each so none are orphaned in keychain/file storage.
    let sessions_to_remove: Vec<_> = storage::list_sessions()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.org.as_deref() == org)
        .collect();
    #[cfg(not(feature = "browser"))]
    for s in &sessions_to_remove {
        erase_credential_helper(s);
    }
    with_storage(|store| {
        for s in &sessions_to_remove {
            store.delete_tokens(&s.site, org)?;
            // Client credentials are site-scoped and shared across orgs; only
            // delete them when logging out the default (no-org) session.
            if org.is_none() {
                store.delete_client_credentials(&s.site)?;
            }
        }
        Ok(())
    })?;
    storage::remove_session(&cfg.site, org)?;
    let site = sessions_to_remove
        .first()
        .map(|s| s.site.as_str())
        .unwrap_or(&cfg.site);
    let org_label = org_suffix(org);
    eprintln!("Logged out from {site}{org_label}. Tokens removed.");
    Ok(())
}

#[cfg(all(not(feature = "browser"), not(target_arch = "wasm32")))]
fn erase_credential_helper(session: &storage::SessionEntry) {
    use crate::auth::credhelper;

    let Some(name) = session.credential_helper.as_deref() else {
        return;
    };
    let result = credhelper::Request::for_session(session)
        .and_then(|request| credhelper::erase(name, &request));
    if let Err(e) = result {
        eprintln!("⚠️  {e:#}");
    }
}

#[cfg(target_arch = "wasm32")]
pub async fn logout(_cfg: &Config) -> Result<()> {
    bail!(
        "OAuth logout is not available in WASM builds.\n\
         Token storage is not available — credentials are read from environment variables."
    )
}

pub fn status(cfg: &Config) -> Result<()> {
    let site = &cfg.site;
    let org = cfg.org.as_deref();

    #[cfg(all(not(feature = "browser"), not(target_arch = "wasm32")))]
    if cfg.access_token.is_none() {
        if let Some(session) = crate::settings::credential_helper_session(site, org) {
            let json = credential_helper_status_json(&session);
            println!("{}", serde_json::to_string_pretty(&json).unwrap());
            return Ok(());
        }
    }

    // In WASM, just report env var status
    with_storage(|store| {
        let json = match store.load_tokens(site, org)? {
            Some(tokens) => {
                let creds = store.load_client_credentials(site)?;
                oauth_status_json(site, org, &tokens, creds.as_ref())
            }
            None => build_non_oauth_status(cfg),
        };
        println!("{}", serde_json::to_string_pretty(&json).unwrap());
        Ok(())
    })
}

/// Runs the helper so the status reflects whether it can currently supply a token.
#[cfg(all(not(feature = "browser"), not(target_arch = "wasm32")))]
fn credential_helper_status_json(session: &storage::SessionEntry) -> serde_json::Value {
    use crate::auth::credhelper;

    let name = session.credential_helper.as_deref().unwrap_or_default();
    let bin = format!("{}{name}", credhelper::HELPER_PREFIX);
    let site = &session.site;
    let org = session.org.as_deref();
    let org_label = org_suffix(org);
    let result = credhelper::Request::for_session(session)
        .and_then(|request| credhelper::get(name, &request));
    let (authenticated, status, status_message) = match result {
        Ok(_) => (
            true,
            "valid",
            format!("✅ Authenticated for site: {site}{org_label} (credential helper {bin})"),
        ),
        Err(e) => (
            false,
            "error",
            format!("❌ Credential helper failed for site: {site}{org_label}: {e:#}"),
        ),
    };
    serde_json::json!({
        "authenticated": authenticated,
        "auth_method": "credential_helper",
        "credential_helper": name,
        "org": org,
        "site": site,
        "status": status,
        "status_message": status_message,
    })
}

/// JSON payload for `auth status` when OAuth2 tokens are stored.
///
/// The human-readable line lives in `status_message`, immediately after
/// `status`, so stdout is a single JSON document that formatters can color.
fn oauth_status_json(
    site: &str,
    org: Option<&str>,
    tokens: &crate::auth::types::TokenSet,
    creds: Option<&crate::auth::types::ClientCredentials>,
) -> serde_json::Value {
    let expires_at_ts = tokens.issued_at + tokens.expires_in;
    let org_label = org_suffix(org);
    let (status, status_message) = if tokens.is_expired() {
        (
            "expired",
            format!("⚠️  Token expired for site: {site}{org_label}"),
        )
    } else {
        let remaining_secs = expires_at_ts - chrono::Utc::now().timestamp();
        let mins = remaining_secs / 60;
        let secs = remaining_secs % 60;
        (
            "valid",
            format!(
                "✅ Authenticated for site: {site}{org_label}. Token expires in: {mins}m{secs}s"
            ),
        )
    };

    let legacy_warning = creds.and_then(|c| tokens.legacy_client_warning(c, org));
    let status_message = match &legacy_warning {
        Some(warning) => format!("{status_message}. {warning}"),
        None => status_message,
    };

    let expires_at = chrono::DateTime::from_timestamp(expires_at_ts, 0)
        .map(|dt| dt.with_timezone(&chrono::Local).to_rfc3339())
        .unwrap_or_default();

    serde_json::json!({
        "authenticated": true,
        "expires_at": expires_at,
        "has_refresh": !tokens.refresh_token.is_empty(),
        "legacy_client": legacy_warning.is_some(),
        "org": org,
        "scopes": sorted_scopes(&tokens.scope),
        "site": site,
        "status": status,
        "status_message": status_message,
        "token_type": tokens.token_type,
    })
}

/// Build the JSON payload for `auth status` when no OAuth2 tokens are stored.
/// API-key and bearer-token credentials are surfaced as authenticated so
/// agents that wrap pup don't conclude auth is broken when API keys are
/// working fine. Auth-type precedence is delegated to
/// `raw_client::get_auth_type` so this command can never disagree with the
/// auth headers the client actually sends. The human-readable line is
/// `status_message`, placed immediately after `status`.
fn build_non_oauth_status(cfg: &Config) -> serde_json::Value {
    use crate::raw_client::{get_auth_type, AuthType};

    let site = &cfg.site;
    let org = cfg.org.as_deref();
    let org_label = org_suffix(org);

    match get_auth_type(cfg) {
        AuthType::OAuth => {
            serde_json::json!({
                "authenticated": true,
                "auth_method": "bearer_token",
                "org": org,
                "site": site,
                "status": "valid",
                "status_message": format!("✅ Authenticated for site: {site}{org_label} (bearer token)"),
            })
        }
        AuthType::ApiKeys => {
            serde_json::json!({
                "authenticated": true,
                "auth_method": "api_keys",
                "org": org,
                "site": site,
                "status": "valid",
                "status_message": format!("✅ Authenticated for site: {site}{org_label} (DD_API_KEY + DD_APP_KEY)"),
            })
        }
        #[cfg(feature = "browser")]
        AuthType::BrowserSession => {
            serde_json::json!({
                "authenticated": true,
                "auth_method": "browser_session",
                "org": org,
                "site": site,
                "status": "valid",
                "status_message": format!("✅ Authenticated for site: {site}{org_label} (browser session)"),
            })
        }
        AuthType::None => {
            serde_json::json!({
                "authenticated": false,
                "org": org,
                "site": site,
                "status": "no token",
                "status_message": format!("❌ Not authenticated for site: {site}{org_label}"),
            })
        }
    }
}

/// Print only the current OAuth access token for an explicit credential-command
/// integration. Config loading has already applied environment/session precedence
/// and refreshed an expired stored token when possible.
#[cfg(not(target_arch = "wasm32"))]
pub fn token(cfg: &Config) -> Result<()> {
    if let Some(token) = &cfg.access_token {
        println!("{token}");
        return Ok(());
    }

    let site = &cfg.site;
    let org = cfg.org.as_deref();
    with_storage(|store| match store.load_tokens(site, org)? {
        Some(tokens) => {
            if tokens.is_expired() {
                bail!("token is expired — run 'pup auth login' to refresh");
            }
            println!("{}", tokens.access_token);
            Ok(())
        }
        None => bail!("no token available — run 'pup auth login' or set DD_ACCESS_TOKEN"),
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn refresh(cfg: &Config) -> Result<()> {
    use crate::auth::dcr;

    let site = &cfg.site;
    let org = cfg.org.as_deref();

    #[cfg(not(feature = "browser"))]
    if let Some(session) = crate::settings::credential_helper_session(site, org) {
        return refresh_credential_helper(&session);
    }

    let tokens = with_storage(|store| store.load_tokens(site, org))?.ok_or_else(|| {
        anyhow::anyhow!("no tokens found for site {site} — run 'pup auth login' first")
    })?;

    if tokens.refresh_token.is_empty() {
        bail!("no refresh token available — run 'pup auth login' to re-authenticate");
    }

    let creds = with_storage(|store| store.load_client_credentials(site))?.ok_or_else(|| {
        anyhow::anyhow!("no client credentials found for site {site} — run 'pup auth login' first")
    })?;

    let org_label = org_suffix(org);
    eprintln!("🔄 Refreshing access token for site: {site}{org_label}...");

    let dcr_client = dcr::DcrClient::new(site);
    let new_tokens = dcr_client
        .refresh_token(&tokens.refresh_token, &tokens.refresh_credentials(&creds))
        .await?;

    let location = with_storage(|store| {
        store.save_tokens(site, org, &new_tokens)?;
        Ok(store.storage_location())
    })?;

    let expires_at =
        chrono::DateTime::from_timestamp(new_tokens.issued_at + new_tokens.expires_in, 0)
            .map(|dt| dt.with_timezone(&chrono::Local).to_rfc3339())
            .unwrap_or_else(|| format!("in {} hours", new_tokens.expires_in / 3600));

    eprintln!("✅ Token refreshed successfully!");
    eprintln!("   Access token expires: {expires_at}");
    eprintln!("   Token stored in: {location}");
    if let Some(warning) = tokens.legacy_client_warning(&creds, org) {
        eprintln!("{warning}");
    }

    Ok(())
}

#[cfg(all(not(feature = "browser"), not(target_arch = "wasm32")))]
fn refresh_credential_helper(session: &storage::SessionEntry) -> Result<()> {
    use crate::auth::credhelper;

    let name = session.credential_helper.as_deref().unwrap_or_default();
    let request = credhelper::Request::for_session(session)?;
    credhelper::erase(name, &request)?;
    credhelper::get(name, &request)?;
    let org_label = org_suffix(session.org.as_deref());
    eprintln!(
        "✅ Refreshed credential for site: {}{org_label} with credential helper {}{name}",
        session.site,
        credhelper::HELPER_PREFIX
    );
    Ok(())
}

#[cfg(target_arch = "wasm32")]
pub async fn refresh(_cfg: &Config) -> Result<()> {
    bail!("OAuth token refresh is not available in WASM builds.")
}

/// List all stored org sessions from the session registry, enriched with token status.
#[cfg(not(target_arch = "wasm32"))]
pub fn list(cfg: &Config) -> Result<()> {
    let sessions = storage::list_sessions()?;

    let enriched: Vec<serde_json::Value> = sessions
        .into_iter()
        .map(|s| {
            if let Some(helper) = &s.credential_helper {
                return serde_json::json!({
                    "credential_helper": helper,
                    "expires_at": null,
                    "has_refresh": false,
                    "org": s.org,
                    "org_uuid": s.org_uuid,
                    "scopes": [],
                    "site": s.site,
                    "status": "credential_helper",
                });
            }
            let tokens = with_storage(|store| store.load_tokens(&s.site, s.org.as_deref()))
                .ok()
                .flatten();

            match tokens {
                Some(t) => {
                    let expires_at_ts = t.issued_at + t.expires_in;
                    let is_expired = t.is_expired();
                    let status = if is_expired { "expired" } else { "valid" };
                    let expires_at = chrono::DateTime::from_timestamp(expires_at_ts, 0)
                        .map(|dt| dt.with_timezone(&chrono::Local).to_rfc3339())
                        .unwrap_or_default();
                    serde_json::json!({
                        "expires_at": expires_at,
                        "has_refresh": !t.refresh_token.is_empty(),
                        "org": s.org,
                        "org_uuid": s.org_uuid,
                        "scopes": sorted_scopes(&t.scope),
                        "site": s.site,
                        "status": status,
                    })
                }
                None => serde_json::json!({
                    "expires_at": null,
                    "has_refresh": false,
                    "org": s.org,
                    "org_uuid": s.org_uuid,
                    "scopes": [],
                    "site": s.site,
                    "status": "no token",
                }),
            }
        })
        .collect();

    crate::formatter::output(cfg, &enriched)
}

#[cfg(target_arch = "wasm32")]
pub fn list(_cfg: &Config) -> Result<()> {
    bail!("Session listing is not available in WASM builds.")
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::auth::storage::SessionEntry;
    use crate::config::{Config, OutputFormat};

    /// Temporary directory that removes itself on drop. Mirrors the helper
    /// used in src/auth/storage.rs tests so we don't depend on an external
    /// tempdir crate.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!("pup_auth_cmd_test_{label}_{nanos}"));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn path(&self) -> &std::path::PathBuf {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn base_config() -> Config {
        Config {
            api_key: None,
            app_key: None,
            access_token: None,
            site: "datadoghq.com".into(),
            site_explicit: false,
            org: None,
            output_format: OutputFormat::Json,
            auto_approve: false,
            read_only: false,
            enable_pii_redaction: false,
            jq: None,
        }
    }

    // ------------------------------------------------------------------
    // sorted_scopes — pure helper, no env / storage state.
    // ------------------------------------------------------------------

    #[test]
    fn sorted_scopes_alphabetises_the_claim() {
        let got = sorted_scopes("monitors_read apm_read dashboards_read");
        assert_eq!(got, vec!["apm_read", "dashboards_read", "monitors_read"]);
    }

    #[test]
    fn sorted_scopes_handles_empty_and_whitespace_input() {
        assert!(sorted_scopes("").is_empty());
        assert!(sorted_scopes("   ").is_empty());
    }

    // ------------------------------------------------------------------
    // token() — the one function with an access_token bypass that never
    // touches the global STORAGE singleton. Hermetic.
    // ------------------------------------------------------------------

    #[test]
    fn test_token_prints_access_token_from_config() {
        let mut cfg = base_config();
        cfg.access_token = Some("oauth-access-token-from-cfg".into());
        // Positive path: cfg.access_token is Some → returns Ok without
        // touching storage. We only assert the Result; capturing stdout
        // would require redirecting std::io::stdout and is not necessary
        // to verify the bypass branch runs.
        assert!(token(&cfg).is_ok());
    }

    #[test]
    fn test_token_empty_string_still_bypasses_storage() {
        // An empty-string access_token is still Some(_) — the guard uses
        // `if let Some(token)` and does not check for empty. Pin this
        // behaviour so future refactors are intentional.
        let mut cfg = base_config();
        cfg.access_token = Some(String::new());
        assert!(token(&cfg).is_ok());
    }

    // ------------------------------------------------------------------
    // list() — empty session registry path is hermetic: when there are
    // no sessions on disk, the .map() closure that calls with_storage
    // never runs, so the global STORAGE singleton is not touched.
    //
    // All tests below use the tokio-based lock from test_support so that
    // both sync and async tests in this module serialize against a single
    // mutex and don't race each other for PUP_CONFIG_DIR / DD_TOKEN_STORAGE.
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn test_list_empty_session_registry_returns_ok() {
        let _lock = crate::test_support::lock_env().await;
        let tmp = TempDir::new("list_empty");
        std::env::set_var("PUP_CONFIG_DIR", tmp.path());

        let cfg = base_config();
        let result = list(&cfg);

        std::env::remove_var("PUP_CONFIG_DIR");
        assert!(
            result.is_ok(),
            "list with empty session registry should be Ok"
        );
    }

    #[tokio::test]
    async fn test_list_with_saved_sessions_returns_ok() {
        // After save_session, the sessions.json file is present but we
        // haven't stored any tokens. The storage backend is exercised but
        // returns None → list() enriches each session with "no token"
        // status and returns Ok. This covers the populated branch of
        // list() without requiring real credentials.
        let _lock = crate::test_support::lock_env().await;
        let tmp = TempDir::new("list_populated");
        std::env::set_var("PUP_CONFIG_DIR", tmp.path());
        std::env::set_var("DD_TOKEN_STORAGE", "file");

        storage::save_session(&SessionEntry {
            site: "datadoghq.com".into(),
            org: None,
            org_uuid: None,
            credential_helper: None,
        })
        .unwrap();
        storage::save_session(&SessionEntry {
            site: "datadoghq.com".into(),
            org: Some("prod-child".into()),
            org_uuid: None,
            credential_helper: None,
        })
        .unwrap();

        let cfg = base_config();
        let result = list(&cfg);

        std::env::remove_var("DD_TOKEN_STORAGE");
        std::env::remove_var("PUP_CONFIG_DIR");
        assert!(
            result.is_ok(),
            "list with saved sessions should be Ok even when no tokens stored"
        );
    }

    // ------------------------------------------------------------------
    // status() — reads tokens via the global STORAGE singleton. We can
    // assert the return is Ok on the unauthenticated branch (no tokens
    // in whatever dir STORAGE was bound to), and cannot cleanly test
    // the authenticated branch from here without writing to STORAGE's
    // captured base_dir (which the singleton freezes at first init and
    // we cannot observe from outside auth/storage.rs).
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn test_status_returns_ok_for_unauthenticated() {
        let _lock = crate::test_support::lock_env().await;
        let tmp = TempDir::new("status_unauth");
        std::env::set_var("PUP_CONFIG_DIR", tmp.path());
        std::env::set_var("DD_TOKEN_STORAGE", "file");

        let mut cfg = base_config();
        cfg.site = "unauth-site.example.invalid".into();
        let result = status(&cfg);

        std::env::remove_var("DD_TOKEN_STORAGE");
        std::env::remove_var("PUP_CONFIG_DIR");
        // status() always returns Ok; it reports authentication state
        // via printed JSON, not via the Result.
        assert!(result.is_ok());
    }

    // ------------------------------------------------------------------
    // build_non_oauth_status — pure helper that drives the JSON payload
    // for the no-OAuth-tokens branch. Tested directly so the API-key and
    // bearer-token paths are covered without touching storage.
    // ------------------------------------------------------------------

    fn status_message(json: &serde_json::Value) -> &str {
        json["status_message"]
            .as_str()
            .expect("status_message should be a string")
    }

    /// `status_message` must sit immediately after `status` so the field
    /// order in the pretty-printed document stays stable for formatters.
    fn assert_status_message_follows_status(json: &serde_json::Value) {
        let rendered = serde_json::to_string_pretty(json).unwrap();
        let status_at = rendered.find("\"status\":").expect("status field missing");
        let message_at = rendered
            .find("\"status_message\":")
            .expect("status_message field missing");
        assert!(
            message_at > status_at,
            "status_message should follow status: {rendered}"
        );
        let between = &rendered[status_at..message_at];
        assert!(
            !between.contains("\"token_type\"") && !between.contains("\"auth_method\""),
            "no other field should sit between status and status_message: {rendered}"
        );
    }

    #[test]
    fn test_build_non_oauth_status_unauthenticated() {
        let cfg = base_config();
        let json = build_non_oauth_status(&cfg);
        let msg = status_message(&json);

        assert!(msg.contains("❌ Not authenticated"));
        assert!(msg.contains("datadoghq.com"));
        assert_eq!(json["authenticated"], serde_json::json!(false));
        assert_eq!(json["status"], serde_json::json!("no token"));
        assert!(json.get("auth_method").is_none());
        assert_status_message_follows_status(&json);
    }

    #[test]
    fn test_build_non_oauth_status_with_api_keys() {
        let mut cfg = base_config();
        cfg.api_key = Some("api".into());
        cfg.app_key = Some("app".into());
        let json = build_non_oauth_status(&cfg);
        let msg = status_message(&json);

        assert!(msg.contains("✅ Authenticated"));
        assert!(msg.contains("DD_API_KEY"));
        assert_eq!(json["authenticated"], serde_json::json!(true));
        assert_eq!(json["auth_method"], serde_json::json!("api_keys"));
        assert_eq!(json["status"], serde_json::json!("valid"));
        assert_status_message_follows_status(&json);
    }

    #[test]
    fn test_build_non_oauth_status_with_bearer_token() {
        let mut cfg = base_config();
        cfg.access_token = Some("bearer".into());
        let json = build_non_oauth_status(&cfg);
        let msg = status_message(&json);

        assert!(msg.contains("✅ Authenticated"));
        assert!(msg.contains("bearer token"));
        assert_eq!(json["authenticated"], serde_json::json!(true));
        assert_eq!(json["auth_method"], serde_json::json!("bearer_token"));
        assert_eq!(json["status"], serde_json::json!("valid"));
        assert_status_message_follows_status(&json);
    }

    #[test]
    fn test_build_non_oauth_status_bearer_takes_precedence_over_api_keys() {
        // When DD_ACCESS_TOKEN and DD_API_KEY/DD_APP_KEY are both set, the
        // client uses the bearer token (see raw_client::get_auth_type). Status
        // should reflect the same precedence so the reported auth method
        // matches what's actually being sent on the wire.
        let mut cfg = base_config();
        cfg.access_token = Some("bearer".into());
        cfg.api_key = Some("api".into());
        cfg.app_key = Some("app".into());
        let json = build_non_oauth_status(&cfg);

        assert_eq!(json["auth_method"], serde_json::json!("bearer_token"));
        assert!(status_message(&json).contains("bearer token"));
    }

    #[test]
    fn test_build_non_oauth_status_partial_api_keys_treated_as_unauth() {
        // has_api_keys() requires BOTH keys. A lone DD_API_KEY without
        // DD_APP_KEY is not usable — fall through to the unauth branch
        // rather than misreporting as authenticated.
        let mut cfg = base_config();
        cfg.api_key = Some("api".into());
        let json = build_non_oauth_status(&cfg);

        assert!(status_message(&json).contains("❌ Not authenticated"));
        assert_eq!(json["authenticated"], serde_json::json!(false));
    }

    #[test]
    fn test_build_non_oauth_status_includes_org_label() {
        let mut cfg = base_config();
        cfg.api_key = Some("api".into());
        cfg.app_key = Some("app".into());
        cfg.org = Some("prod-child".into());
        let json = build_non_oauth_status(&cfg);

        assert!(status_message(&json).contains("(org: prod-child)"));
        assert_eq!(json["org"], serde_json::json!("prod-child"));
    }

    fn token_set(
        issued_at: i64,
        expires_in: i64,
        refresh_token: &str,
    ) -> crate::auth::types::TokenSet {
        crate::auth::types::TokenSet {
            access_token: "access".into(),
            refresh_token: refresh_token.into(),
            token_type: "Bearer".into(),
            expires_in,
            issued_at,
            scope: "monitors_read apm_read".into(),
            client_id: "client".into(),
        }
    }

    #[test]
    fn test_oauth_status_json_expired_puts_warning_in_status_message() {
        let now = chrono::Utc::now().timestamp();
        let tokens = token_set(now - 7200, 3600, "refresh");
        let json = oauth_status_json("datadoghq.com", None, &tokens, None);

        assert_eq!(json["authenticated"], serde_json::json!(true));
        assert_eq!(json["status"], serde_json::json!("expired"));
        assert_eq!(json["has_refresh"], serde_json::json!(true));
        assert_eq!(json["token_type"], serde_json::json!("Bearer"));
        assert_eq!(
            json["status_message"],
            serde_json::json!("⚠️  Token expired for site: datadoghq.com")
        );
        assert_eq!(
            json["scopes"],
            serde_json::json!(["apm_read", "monitors_read"])
        );
        assert_status_message_follows_status(&json);
    }

    #[test]
    fn test_oauth_status_json_valid_includes_remaining_time() {
        let now = chrono::Utc::now().timestamp();
        let tokens = token_set(now, 3600, "refresh");
        let json = oauth_status_json("datadoghq.com", Some("prod-child"), &tokens, None);
        let msg = status_message(&json);

        assert_eq!(json["status"], serde_json::json!("valid"));
        assert_eq!(json["org"], serde_json::json!("prod-child"));
        assert!(msg.starts_with("✅ Authenticated for site: datadoghq.com (org: prod-child)"));
        assert!(msg.contains("Token expires in:"));
        assert_status_message_follows_status(&json);
    }

    fn site_creds(client_name: &str) -> crate::auth::types::ClientCredentials {
        crate::auth::types::ClientCredentials {
            client_id: "client".into(),
            client_name: client_name.into(),
            redirect_uris: vec![],
            registered_at: 0,
            site: "datadoghq.com".into(),
        }
    }

    #[test]
    fn test_oauth_status_json_legacy_client_appends_hint() {
        let now = chrono::Utc::now().timestamp();
        let tokens = token_set(now, 3600, "refresh");
        let creds = site_creds("datadog-api-claude-plugin");
        let json = oauth_status_json("datadoghq.com", Some("prod-child"), &tokens, Some(&creds));

        assert_eq!(json["legacy_client"], serde_json::json!(true));
        assert!(status_message(&json).ends_with("Run 'pup auth login --org prod-child' to switch."));
        assert_status_message_follows_status(&json);
    }

    #[test]
    fn test_oauth_status_json_current_client_not_legacy() {
        let now = chrono::Utc::now().timestamp();
        let tokens = token_set(now, 3600, "refresh");
        let creds = site_creds(crate::auth::dcr::DCR_CLIENT_NAME);
        let json = oauth_status_json("datadoghq.com", None, &tokens, Some(&creds));

        assert_eq!(json["legacy_client"], serde_json::json!(false));
        assert!(!status_message(&json).contains("legacy"));
    }

    #[test]
    fn test_oauth_status_json_empty_refresh_token_reports_has_refresh_false() {
        let now = chrono::Utc::now().timestamp();
        let tokens = token_set(now - 7200, 3600, "");
        let json = oauth_status_json("datadoghq.com", None, &tokens, None);

        assert_eq!(json["status"], serde_json::json!("expired"));
        assert_eq!(json["has_refresh"], serde_json::json!(false));
        assert!(status_message(&json).contains("Token expired"));
    }

    #[tokio::test]
    async fn test_status_returns_ok_with_api_keys_set() {
        // Wiring test: when storage has no OAuth tokens but DD_API_KEY +
        // DD_APP_KEY are configured, status() must print the helper's JSON
        // (including status_message) and return Ok. Catches regressions in
        // the `None =>` arm of status().
        let _lock = crate::test_support::lock_env().await;
        let tmp = TempDir::new("status_apikeys");
        std::env::set_var("PUP_CONFIG_DIR", tmp.path());
        std::env::set_var("DD_TOKEN_STORAGE", "file");

        let mut cfg = base_config();
        cfg.site = "apikeys-site.example.invalid".into();
        cfg.api_key = Some("api".into());
        cfg.app_key = Some("app".into());
        let result = status(&cfg);

        std::env::remove_var("DD_TOKEN_STORAGE");
        std::env::remove_var("PUP_CONFIG_DIR");
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_status_returns_ok_with_bearer_token_set() {
        let _lock = crate::test_support::lock_env().await;
        let tmp = TempDir::new("status_bearer");
        std::env::set_var("PUP_CONFIG_DIR", tmp.path());
        std::env::set_var("DD_TOKEN_STORAGE", "file");

        let mut cfg = base_config();
        cfg.site = "bearer-site.example.invalid".into();
        cfg.access_token = Some("bearer".into());
        let result = status(&cfg);

        std::env::remove_var("DD_TOKEN_STORAGE");
        std::env::remove_var("PUP_CONFIG_DIR");
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_status_returns_ok_with_org_label() {
        // Same contract as above but with an org set. Covers the
        // org_label = " (org: ...)" branch in the unauthenticated arm.
        let _lock = crate::test_support::lock_env().await;
        let tmp = TempDir::new("status_org");
        std::env::set_var("PUP_CONFIG_DIR", tmp.path());
        std::env::set_var("DD_TOKEN_STORAGE", "file");

        let mut cfg = base_config();
        cfg.site = "unauth-org-site.example.invalid".into();
        cfg.org = Some("test-org-label".into());
        let result = status(&cfg);

        std::env::remove_var("DD_TOKEN_STORAGE");
        std::env::remove_var("PUP_CONFIG_DIR");
        assert!(result.is_ok());
    }

    // ------------------------------------------------------------------
    // logout() — removes tokens / credentials / session entry. All three
    // are idempotent: deleting non-existent items returns Ok. That gives
    // us a clean negative-space test.
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn test_logout_is_idempotent_when_not_logged_in() {
        let _lock = crate::test_support::lock_env().await;
        let tmp = TempDir::new("logout_idempotent");
        std::env::set_var("PUP_CONFIG_DIR", tmp.path());
        std::env::set_var("DD_TOKEN_STORAGE", "file");

        let mut cfg = base_config();
        cfg.site = "logout-clean.example.invalid".into();
        let result = logout(&cfg).await;

        std::env::remove_var("DD_TOKEN_STORAGE");
        std::env::remove_var("PUP_CONFIG_DIR");
        assert!(
            result.is_ok(),
            "logout on an un-logged-in site should be a no-op"
        );
    }

    // ------------------------------------------------------------------
    // resolve_save_target — pure function, no env / storage state.
    // ------------------------------------------------------------------

    #[test]
    fn resolve_save_target_no_hint_keeps_requested_org() {
        let t = resolve_save_target(Some("prod-child"), None, None, None);
        assert!(matches!(t, SaveTarget::Requested(Some(s)) if s == "prod-child"));
    }

    #[test]
    fn resolve_effective_site_canonical_prefers_callback_region() {
        // Canonical login that lands in a specific region: adopt it.
        assert_eq!(
            resolve_effective_site("datadoghq.com", Some("us3.datadoghq.com")),
            "us3.datadoghq.com"
        );
        assert_eq!(
            resolve_effective_site("uk1.datadoghq.com", Some("datadoghq.eu")),
            "datadoghq.eu"
        );
        assert_eq!(
            resolve_effective_site("uk1.datadoghq.com", Some("evil.com")),
            "uk1.datadoghq.com"
        );
    }

    #[test]
    fn resolve_effective_site_canonical_no_domain_keeps_site() {
        // Canonical login with no region reported: keep the requested site.
        assert_eq!(
            resolve_effective_site("datadoghq.com", None),
            "datadoghq.com"
        );
    }

    #[test]
    fn resolve_effective_site_gateway_ignores_callback_domain() {
        // Custom gateway: the callback names the backend region, but the token,
        // session, and DCR credential must stay keyed to the user's --site host.
        assert_eq!(
            resolve_effective_site("mygateway.example.com", Some("us5.datadoghq.com")),
            "mygateway.example.com"
        );
    }

    #[test]
    fn resolve_effective_site_vanity_ignores_callback_domain() {
        assert_eq!(
            resolve_effective_site("mycompany.datadoghq.com", Some("datadoghq.com")),
            "mycompany.datadoghq.com"
        );
    }

    #[test]
    fn resolve_effective_site_canonical_rejects_non_datadog_callback_domain() {
        // A tampered callback domain must not become the exchange host / storage
        // key. This includes a *well-formed* foreign host (evil.com passes a
        // syntactic check), not just URL-smuggling values — drop it and keep the
        // user's pinned site.
        for bad in [
            "evil.com",
            "datadoghq.com.evil.com",
            "evil.com/path",
            "attacker@evil.com",
            // Smuggling payload ending in a real base — resolves to evil.com as
            // a URL host with the rest as path; must still be rejected.
            "evil.com/x.datadoghq.com",
        ] {
            assert_eq!(
                resolve_effective_site("datadoghq.com", Some(bad)),
                "datadoghq.com",
                "{bad:?} must not be adopted as the effective site"
            );
        }
    }

    #[test]
    fn resolve_effective_site_oncall_ignores_callback_domain() {
        // Oncall hosts are addressed verbatim everywhere (api_host_for/auth_host_for),
        // so the exchange/storage host must stay verbatim too — not the callback region.
        assert_eq!(
            resolve_effective_site("navy.oncall.datadoghq.com", Some("us3.datadoghq.com")),
            "navy.oncall.datadoghq.com"
        );
    }

    #[test]
    fn resolve_save_target_hint_matches_keeps_requested_org() {
        let uuid = "00000000-1111-2222-3333-444444444444";
        let t = resolve_save_target(
            Some("prod-child"),
            Some(uuid),
            Some(uuid),
            Some("Mos Eisley Cantina"),
        );
        assert!(matches!(t, SaveTarget::Requested(Some(s)) if s == "prod-child"));
    }

    #[test]
    fn resolve_save_target_hint_matches_case_insensitive() {
        // UUIDs are hex; normalise case so a mismatch in the issuer's
        // canonicalisation doesn't trip the warn-and-relabel path.
        let upper = "AABBCCDD-1111-2222-3333-EEFFAABBCCDD";
        let lower = "aabbccdd-1111-2222-3333-eeffaabbccdd";
        let t = resolve_save_target(Some("prod-child"), Some(upper), Some(lower), None);
        assert!(matches!(t, SaveTarget::Requested(Some(s)) if s == "prod-child"));
    }

    #[test]
    fn resolve_save_target_mismatch_combines_name_and_uuid_prefix() {
        // The relabel embeds the UUID prefix so a save under (site, "Other Org")
        // can never silently overwrite an unrelated existing "Other Org" session
        // on the same site that has a different underlying UUID.
        let req = "00000000-1111-2222-3333-444444444444";
        let act = "11111111-2222-3333-4444-555555555555";
        let t = resolve_save_target(Some("prod-child"), Some(req), Some(act), Some("Other Org"));
        match t {
            SaveTarget::Reassigned {
                label,
                requested_uuid,
                actual_uuid,
                actual_name,
            } => {
                assert_eq!(label, "Other Org [11111111]");
                assert_eq!(requested_uuid, req);
                assert_eq!(actual_uuid, act);
                assert_eq!(actual_name.as_deref(), Some("Other Org"));
            }
            other => panic!("expected Reassigned, got {other:?}"),
        }
    }

    #[test]
    fn resolve_save_target_mismatch_falls_back_to_uuid_prefix_only() {
        // No dd_org_name in the callback (older issuer or unusual flow): the
        // 8-char UUID prefix becomes the entire label so it's still stable
        // and distinguishable.
        let req = "00000000-1111-2222-3333-444444444444";
        let act = "11111111-2222-3333-4444-555555555555";
        let t = resolve_save_target(Some("prod-child"), Some(req), Some(act), None);
        match t {
            SaveTarget::Reassigned {
                label, actual_name, ..
            } => {
                assert_eq!(label, "11111111");
                assert!(actual_name.is_none());
            }
            other => panic!("expected Reassigned, got {other:?}"),
        }
    }

    #[test]
    fn resolve_save_target_mismatch_treats_empty_org_name_as_missing() {
        // An empty `dd_org_name=""` shouldn't produce labels like " [11111111]"
        // with a leading space — fall back to the UUID-only label instead.
        let req = "00000000-1111-2222-3333-444444444444";
        let act = "11111111-2222-3333-4444-555555555555";
        let t = resolve_save_target(Some("prod-child"), Some(req), Some(act), Some(""));
        match t {
            SaveTarget::Reassigned { label, .. } => {
                assert_eq!(label, "11111111");
            }
            other => panic!("expected Reassigned, got {other:?}"),
        }
    }

    #[test]
    fn resolve_save_target_actual_uuid_missing_keeps_requested() {
        // If the issuer didn't echo dd_oid, we have no comparison to make;
        // trust the user's --org label and the in-flight UUID we sent.
        let req = "00000000-1111-2222-3333-444444444444";
        let t = resolve_save_target(Some("prod-child"), Some(req), None, None);
        assert!(matches!(t, SaveTarget::Requested(Some(s)) if s == "prod-child"));
    }

    #[test]
    fn resolve_save_target_default_org_mismatch_stays_default() {
        // Default-org login with a stale stored UUID hint that no longer
        // matches the issuer's response: `pup auth login` is supposed to be
        // idempotent for the default session, so we don't relabel onto a
        // phantom slot. The default session gets refreshed in place; the
        // stored UUID hint is updated by the caller from the callback.
        let req = "00000000-1111-2222-3333-444444444444";
        let act = "11111111-2222-3333-4444-555555555555";
        let t = resolve_save_target(None, Some(req), Some(act), Some("Other Org"));
        assert!(matches!(t, SaveTarget::Requested(None)));
    }

    // looks_like_uuid -----------------------------------------------------------

    #[test]
    fn looks_like_uuid_accepts_canonical_form() {
        assert!(looks_like_uuid("00000000-1111-2222-3333-444444444444"));
        assert!(looks_like_uuid("aabbccdd-1111-2222-3333-eeffaabbccdd"));
        assert!(looks_like_uuid("AABBCCDD-1111-2222-3333-EEFFAABBCCDD"));
    }

    #[test]
    fn looks_like_uuid_rejects_garbage() {
        assert!(!looks_like_uuid(""));
        assert!(!looks_like_uuid("not-a-uuid"));
        // Wrong length
        assert!(!looks_like_uuid("00000000-1111-2222-3333-44444444444"));
        // Non-hex character
        assert!(!looks_like_uuid("0000000g-1111-2222-3333-444444444444"));
        // Missing dash positions
        assert!(!looks_like_uuid("000000001111-2222-3333-44444444444444"));
        // Hostile injection attempt
        assert!(!looks_like_uuid("<script>alert(1)</script>            "));
    }

    #[tokio::test]
    async fn test_logout_with_org_removes_session_entry() {
        // save a session, then logout should remove just that org's entry
        // from sessions.json. PUP_CONFIG_DIR is read fresh by the session
        // registry helpers (unlike the frozen STORAGE singleton), so this
        // assertion is hermetic.
        let _lock = crate::test_support::lock_env().await;
        let tmp = TempDir::new("logout_session");
        std::env::set_var("PUP_CONFIG_DIR", tmp.path());
        std::env::set_var("DD_TOKEN_STORAGE", "file");

        let site = "logout-session.example.invalid";
        storage::save_session(&SessionEntry {
            site: site.into(),
            org: None,
            org_uuid: None,
            credential_helper: None,
        })
        .unwrap();
        storage::save_session(&SessionEntry {
            site: site.into(),
            org: Some("keep-me".into()),
            org_uuid: None,
            credential_helper: None,
        })
        .unwrap();

        let mut cfg = base_config();
        cfg.site = site.into();
        cfg.org = Some("keep-me".into());
        let result = logout(&cfg).await;

        let remaining = storage::list_sessions().unwrap();
        std::env::remove_var("DD_TOKEN_STORAGE");
        std::env::remove_var("PUP_CONFIG_DIR");

        assert!(result.is_ok());
        // The "keep-me" org entry was removed; the default-org entry for
        // the same site survives.
        assert!(
            remaining.iter().any(|s| s.site == site && s.org.is_none()),
            "default-org session for site should remain after logging out of a different org"
        );
        assert!(
            !remaining
                .iter()
                .any(|s| s.site == site && s.org.as_deref() == Some("keep-me")),
            "logged-out org session should be removed"
        );
    }

    #[cfg(unix)]
    mod credential_helper {
        use super::*;
        use crate::auth::credhelper::tests::{PathHelper, SECRET, UUID};

        const OTHER_UUID: &str = "9e8d7c6b-5a49-4382-a716-0f1e2d3c4b5a";

        struct Env {
            _tmp: TempDir,
        }

        impl Env {
            fn new(label: &str) -> Self {
                let tmp = TempDir::new(label);
                std::env::set_var("PUP_CONFIG_DIR", tmp.path());
                std::env::set_var("DD_TOKEN_STORAGE", "file");
                std::env::remove_var("DD_ACCESS_TOKEN");
                Env { _tmp: tmp }
            }
        }

        impl Drop for Env {
            fn drop(&mut self) {
                std::env::remove_var("DD_TOKEN_STORAGE");
                std::env::remove_var("PUP_CONFIG_DIR");
            }
        }

        fn org_cfg(site: &str, org: &str) -> Config {
            let mut cfg = base_config();
            cfg.site = site.into();
            cfg.org = Some(org.into());
            cfg
        }

        fn login_session(site: &str, org: &str) -> SessionEntry {
            let session = SessionEntry {
                site: site.into(),
                org: Some(org.into()),
                org_uuid: Some(UUID.into()),
                credential_helper: Some("example".into()),
            };
            storage::save_session(&session).unwrap();
            session
        }

        #[tokio::test]
        async fn login_sends_org_and_pins_the_returned_org_uuid() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_login");
            let helper = PathHelper::install("example", "datadoghq.com", UUID);

            let session =
                login_with_credential_helper(&org_cfg("datadoghq.com", "1234567"), "example", None)
                    .unwrap();

            assert_eq!(helper.calls(), "get\n");
            assert_eq!(
                helper.request("get")["spec"],
                serde_json::json!({"site": "datadoghq.com", "org": "1234567"})
            );
            assert_eq!(session.org_uuid.as_deref(), Some(UUID));
            assert_eq!(session.credential_helper.as_deref(), Some("example"));
            assert_eq!(storage::find_session(Some("1234567")), Some(session));
        }

        #[tokio::test]
        async fn login_without_org_or_bad_name_runs_nothing() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_login_noorg");
            let helper = PathHelper::install("example", "datadoghq.com", UUID);

            let mut cfg = base_config();
            let err = login_with_credential_helper(&cfg, "example", None).unwrap_err();
            assert!(err.to_string().contains("--org"), "{err}");
            cfg.org = Some("prod".into());
            assert!(login_with_credential_helper(&cfg, "../example", None).is_err());
            assert_eq!(helper.calls(), "");
            assert!(storage::list_sessions().unwrap().is_empty());
        }

        #[tokio::test]
        async fn login_rejects_a_different_org_than_the_uuid_requested() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_login_mismatch");
            let _helper = PathHelper::install("example", "datadoghq.com", OTHER_UUID);

            let cfg = org_cfg("datadoghq.com", "prod");
            let err = login_with_credential_helper(&cfg, "example", Some(UUID)).unwrap_err();
            let err = format!("{err:#}");
            assert!(err.contains("different org"), "{err}");
            assert!(!err.contains(OTHER_UUID), "{err}");
            assert!(storage::list_sessions().unwrap().is_empty());
        }

        #[tokio::test]
        async fn later_commands_send_the_pinned_org_uuid() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_get");
            let helper = PathHelper::install("example", "datadoghq.com", UUID);
            login_session("datadoghq.com", "prod");

            let mut cfg = org_cfg("datadoghq.com", "prod");
            assert!(crate::settings::uses_credential_helper(&cfg));
            crate::settings::apply_credential_helper(&mut cfg).unwrap();

            assert_eq!(cfg.access_token.as_deref(), Some(SECRET));
            assert_eq!(
                helper.request("get")["spec"],
                serde_json::json!({"site": "datadoghq.com", "orgUUID": UUID})
            );
        }

        #[tokio::test]
        async fn later_commands_reject_an_echo_mismatch() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_get_mismatch");
            login_session("datadoghq.com", "prod");

            for (site, uuid) in [("datadoghq.com", OTHER_UUID), ("datadoghq.eu", UUID)] {
                let _helper = PathHelper::install("example", site, uuid);
                let mut cfg = org_cfg("datadoghq.com", "prod");
                let err = format!(
                    "{:#}",
                    crate::settings::apply_credential_helper(&mut cfg).unwrap_err()
                );
                assert!(err.contains("different"), "{err}");
                assert!(!err.contains(OTHER_UUID), "{err}");
                assert!(!err.contains(SECRET), "{err}");
                assert!(cfg.access_token.is_none());
            }
        }

        #[tokio::test]
        async fn explicit_token_or_other_site_skips_the_helper() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_skip");
            let helper = PathHelper::install("example", "datadoghq.com", UUID);
            login_session("datadoghq.com", "prod");

            let mut cfg = org_cfg("datadoghq.com", "prod");
            cfg.access_token = Some("explicit".into());
            crate::settings::apply_credential_helper(&mut cfg).unwrap();
            assert_eq!(cfg.access_token.as_deref(), Some("explicit"));

            let mut cfg = org_cfg("datadoghq.eu", "prod");
            crate::settings::apply_credential_helper(&mut cfg).unwrap();
            assert!(cfg.access_token.is_none());
            assert_eq!(helper.calls(), "");
        }

        #[tokio::test]
        async fn untrusted_custom_host_is_gated_before_the_helper_runs() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_gate");
            std::env::remove_var("PUP_TRUST_SITE");
            let helper = PathHelper::install("example", "dd.example.com", UUID);
            login_session("dd.example.com", "prod");

            // Loading stored credentials never runs the helper; only apply_credential_helper does.
            assert!(
                crate::settings::load_token_from_storage("dd.example.com", Some("prod")).is_none()
            );
            let cfg = org_cfg("dd.example.com", "prod");
            assert!(crate::settings::uses_credential_helper(&cfg));
            assert!(cfg.ensure_site_trusted(false, false, &[]).is_err());
            assert!(cfg
                .ensure_site_trusted(false, false, &["dd.example.com".into()])
                .is_ok());
            assert_eq!(helper.calls(), "");
        }

        #[tokio::test]
        async fn logout_erases_and_removes_the_session() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_logout");
            let helper = PathHelper::install("example", "datadoghq.com", UUID);
            login_session("datadoghq.com", "prod");

            logout(&org_cfg("datadoghq.com", "prod")).await.unwrap();

            assert_eq!(helper.calls(), "erase\n");
            assert_eq!(
                helper.request("erase")["spec"],
                serde_json::json!({"site": "datadoghq.com", "orgUUID": UUID})
            );
            assert!(storage::find_session(Some("prod")).is_none());
        }

        #[tokio::test]
        async fn logout_removes_the_session_when_erase_fails() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_logout_missing");
            login_session("datadoghq.com", "prod");

            logout(&org_cfg("datadoghq.com", "prod")).await.unwrap();
            assert!(storage::find_session(Some("prod")).is_none());
        }

        #[tokio::test]
        async fn refresh_erases_then_gets() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_refresh");
            let helper = PathHelper::install("example", "datadoghq.com", UUID);
            login_session("datadoghq.com", "prod");

            refresh(&org_cfg("datadoghq.com", "prod")).await.unwrap();
            assert_eq!(helper.calls(), "erase\nget\n");
        }

        #[tokio::test]
        async fn status_names_the_helper_without_the_token() {
            let _lock = crate::test_support::lock_env().await;
            let _env = Env::new("helper_status");
            let _helper = PathHelper::install("example", "datadoghq.com", UUID);
            let session = login_session("datadoghq.com", "prod");

            let json = credential_helper_status_json(&session);
            assert_eq!(json["authenticated"], true);
            assert_eq!(json["auth_method"], "credential_helper");
            assert_eq!(json["credential_helper"], "example");
            assert!(!json.to_string().contains(SECRET), "{json}");
            assert_status_message_follows_status(&json);
        }
    }
}
