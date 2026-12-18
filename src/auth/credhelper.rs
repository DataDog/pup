//! Client side of the Datadog credential helper protocol (`credentials.datadoghq.com/v1alpha1`).

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const API_VERSION: &str = "credentials.datadoghq.com/v1alpha1";
const KIND_REQUEST: &str = "CredentialRequest";
const KIND_CREDENTIAL: &str = "Credential";
const HELPER_PREFIX: &str = "datadog-credential-";
const HELPER_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_STDERR: usize = 1024;

const ENV_CONFIG: &str = "DD_CREDENTIAL_CONFIG";
const ENV_HELPER: &str = "DD_CREDENTIAL_HELPER";

pub type Getenv<'a> = &'a dyn Fn(&str) -> Option<String>;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct HelperConfig {
    default: Option<String>,
    #[serde(rename = "credsStore")]
    creds_store: Option<String>,
    #[serde(default)]
    sites: BTreeMap<String, SiteConfig>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct SiteConfig {
    helper: Option<String>,
    #[serde(default)]
    options: BTreeMap<String, String>,
    #[serde(default)]
    orgs: BTreeMap<String, OrgConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OrgConfig {
    #[serde(rename = "orgUUID")]
    org_uuid: String,
    audience: Option<String>,
    helper: Option<String>,
    #[serde(default)]
    options: BTreeMap<String, String>,
    #[serde(default)]
    aliases: Vec<String>,
}

#[derive(Default, Clone)]
pub struct Selector {
    pub site: Option<String>,
    pub org: Option<String>,
    pub org_uuid: Option<String>,
}

#[derive(Debug, PartialEq)]
pub struct Resolved {
    pub site: String,
    pub org_id: Option<String>,
    pub org_uuid: String,
    pub audience: String,
    pub helper: String,
    pub options: BTreeMap<String, String>,
}

pub struct HelperToken {
    pub token: String,
    pub site: String,
}

// No allowlist: ensure_site_trusted decides whether credentials may go to a non-Datadog host.
fn is_site(site: &str) -> bool {
    crate::settings::validate_site(site).is_ok() && crate::settings::normalize_site(site) == site
}

fn is_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    parts.len() == 5
        && parts
            .iter()
            .zip(lens)
            .all(|(p, n)| p.len() == n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

fn is_org_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

fn valid_helper_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\'])
}

pub fn config_path(getenv: Getenv, windows: bool) -> Option<PathBuf> {
    if let Some(p) = getenv(ENV_CONFIG) {
        return Some(PathBuf::from(p));
    }
    if windows {
        return getenv("APPDATA").map(|d| Path::new(&d).join("datadog").join("credentials.json"));
    }
    if let Some(xdg) = getenv("XDG_CONFIG_HOME") {
        return Some(Path::new(&xdg).join("datadog").join("credentials.json"));
    }
    getenv("HOME").map(|h| {
        Path::new(&h)
            .join(".config")
            .join("datadog")
            .join("credentials.json")
    })
}

/// Missing file is `None` unless `DD_CREDENTIAL_CONFIG` named it; a malformed file is an error.
pub fn load(getenv: Getenv) -> Result<Option<HelperConfig>> {
    let Some(path) = config_path(getenv, cfg!(windows)) else {
        return Ok(None);
    };
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && getenv(ENV_CONFIG).is_none() => {
            return Ok(None)
        }
        Err(e) => {
            return Err(e).with_context(|| format!("credential helper config {}", path.display()))
        }
    };
    let cfg: HelperConfig = serde_json::from_slice(&bytes)
        .with_context(|| format!("credential helper config {}", path.display()))?;
    cfg.validate()
        .with_context(|| format!("credential helper config {}", path.display()))?;
    Ok(Some(cfg))
}

/// True when a helper is configured, or when the config can't be read, so the error surfaces.
pub fn configured(getenv: Getenv) -> bool {
    match load(getenv) {
        Ok(cfg) => is_configured(cfg.as_ref(), getenv),
        Err(_) => true,
    }
}

fn is_configured(cfg: Option<&HelperConfig>, getenv: Getenv) -> bool {
    getenv(ENV_HELPER).is_some()
        || cfg.is_some_and(|c| c.creds_store.is_some() || !c.sites.is_empty())
}

impl HelperConfig {
    fn validate(&self) -> Result<()> {
        let mut aliases: BTreeMap<&str, String> = BTreeMap::new();
        for helper in self.creds_store.iter() {
            if !valid_helper_name(helper) {
                bail!("invalid credential helper name {helper:?}");
            }
        }
        for (site, sc) in &self.sites {
            if !is_site(site) {
                bail!(
                    "sites[{site:?}] must be a bare site host such as {:?}",
                    crate::settings::normalize_site(site)
                );
            }
            if let Some(h) = &sc.helper {
                if !valid_helper_name(h) {
                    bail!("sites[{site:?}]: invalid credential helper name {h:?}");
                }
            }
            for (id, org) in &sc.orgs {
                if !is_org_id(id) {
                    bail!("sites[{site:?}].orgs[{id:?}]: org keys must be numeric org IDs");
                }
                if !is_uuid(&org.org_uuid) {
                    bail!("sites[{site:?}].orgs[{id:?}]: orgUUID is required and must be a UUID");
                }
                if let Some(h) = &org.helper {
                    if !valid_helper_name(h) {
                        bail!("sites[{site:?}].orgs[{id:?}]: invalid credential helper name {h:?}");
                    }
                }
                for alias in &org.aliases {
                    if alias.is_empty() || is_org_id(alias) || alias.contains('/') {
                        bail!("sites[{site:?}].orgs[{id:?}]: alias {alias:?} must be non-numeric and contain no /");
                    }
                    if let Some(prev) = aliases.insert(alias, format!("{site}/{id}")) {
                        bail!("alias {alias:?} is used by both {prev} and {site}/{id}");
                    }
                }
            }
        }
        Ok(())
    }

    fn by_alias(&self, alias: &str) -> Option<(&str, &str, &OrgConfig)> {
        self.sites.iter().find_map(|(site, sc)| {
            sc.orgs
                .iter()
                .find(|(_, org)| org.aliases.iter().any(|a| a == alias))
                .map(|(id, org)| (site.as_str(), id.as_str(), org))
        })
    }

    fn hits(
        &self,
        site: Option<&str>,
        matches: impl Fn(&str, &OrgConfig) -> bool,
    ) -> Vec<(&str, &str, &OrgConfig)> {
        self.sites
            .iter()
            .filter(|(s, _)| site.is_none_or(|want| want == s.as_str()))
            .flat_map(|(s, sc)| {
                sc.orgs
                    .iter()
                    .map(move |(id, org)| (s.as_str(), id.as_str(), org))
            })
            .filter(|(_, id, org)| matches(id, org))
            .collect()
    }

    fn apply_default(&self, sel: &mut Selector) -> Result<()> {
        let Some(default) = self.default.as_deref() else {
            return Ok(());
        };
        let (site, org) = match default.split_once('/') {
            Some((site, id)) => (site.to_string(), id.to_string()),
            None => match self.by_alias(default) {
                Some((site, _, _)) => (site.to_string(), default.to_string()),
                None => bail!("default {default:?} is not an alias in the config (use an alias or site/orgID)"),
            },
        };
        if sel.site.as_deref().is_none_or(|s| s == site) {
            sel.site = Some(site);
            sel.org = Some(org);
        }
        Ok(())
    }

    pub fn resolve(&self, mut sel: Selector, getenv: Getenv) -> Result<Resolved> {
        if let Some(site) = sel.site.as_deref() {
            if !is_site(site) {
                bail!("site {site:?} is not a valid site host");
            }
        }
        if let Some(org) = sel.org.take() {
            if is_uuid(&org) {
                sel.org_uuid.get_or_insert(org);
            } else {
                sel.org = Some(org);
            }
        }
        if sel.org.is_none() && sel.org_uuid.is_none() {
            self.apply_default(&mut sel)?;
        }

        let (site, org_id, entry, org_uuid) = if let Some(org) = sel.org.as_deref() {
            let (site, id, entry) = self.find_org(org, sel.site.as_deref())?;
            (
                site.to_string(),
                Some(id.to_string()),
                Some(entry),
                entry.org_uuid.clone(),
            )
        } else if let Some(uuid) = sel.org_uuid.as_deref() {
            let found = self.hits(sel.site.as_deref(), |_, o| {
                o.org_uuid.eq_ignore_ascii_case(uuid)
            });
            match (found.as_slice(), sel.site.as_deref()) {
                ([(site, id, entry)], _) => (
                    site.to_string(),
                    Some(id.to_string()),
                    Some(*entry),
                    entry.org_uuid.clone(),
                ),
                ([], Some(site)) => (site.to_string(), None, None, uuid.to_string()),
                ([], None) => {
                    bail!("org UUID {uuid} is not configured; pass a site to use it anyway")
                }
                _ => bail!("org UUID {uuid} is configured under more than one site; pass a site"),
            }
        } else {
            bail!("no Datadog org selected for the credential helper: pass --org, set DD_ORG or DD_ORG_UUID, or set default in the config");
        };

        let site_cfg = self.sites.get(&site);
        let helper = getenv(ENV_HELPER)
            .or_else(|| entry.and_then(|o| o.helper.clone()))
            .or_else(|| site_cfg.and_then(|s| s.helper.clone()))
            .or_else(|| self.creds_store.clone());
        let Some(helper) = helper else {
            bail!("no credential helper for {site}: set a helper or credsStore in the config, or {ENV_HELPER}");
        };
        if !valid_helper_name(&helper) {
            bail!("invalid credential helper name {helper:?}");
        }
        let mut options = site_cfg.map(|s| s.options.clone()).unwrap_or_default();
        if let Some(o) = entry {
            options.extend(o.options.clone());
        }
        let audience = entry
            .and_then(|o| o.audience.clone())
            .unwrap_or_else(|| format!("datadog/{org_uuid}"));
        Ok(Resolved {
            site,
            org_id,
            org_uuid,
            audience,
            helper,
            options,
        })
    }

    fn find_org(&self, org: &str, site: Option<&str>) -> Result<(&str, &str, &OrgConfig)> {
        if !is_org_id(org) {
            return match self.by_alias(org) {
                Some((s, _, _)) if site.is_some_and(|want| want != s) => {
                    bail!(
                        "org alias {org:?} is on site {s}, not {}",
                        site.unwrap_or_default()
                    )
                }
                Some(hit) => Ok(hit),
                None => bail!(
                    "org {org:?} is not an org ID, UUID or alias in the credential helper config"
                ),
            };
        }
        if let Some(site) = site {
            return self
                .sites
                .get_key_value(site)
                .and_then(|(s, sc)| {
                    sc.orgs
                        .get_key_value(org)
                        .map(|(id, o)| (s.as_str(), id.as_str(), o))
                })
                .with_context(|| format!("org {org} is not configured under {site}"));
        }
        match self.hits(None, |id, _| id == org).as_slice() {
            [hit] => Ok(*hit),
            [] => bail!("org {org} is not configured in the credential helper config"),
            _ => bail!("org {org} is configured under more than one site; pass a site"),
        }
    }
}

fn request_json(r: &Resolved) -> Vec<u8> {
    let mut spec = serde_json::json!({
        "site": r.site,
        "orgUUID": r.org_uuid,
        "audience": r.audience,
    });
    if let Some(id) = &r.org_id {
        spec["orgID"] = serde_json::json!(id);
    }
    if !r.options.is_empty() {
        spec["options"] = serde_json::json!(r.options);
    }
    serde_json::to_vec(&serde_json::json!({
        "apiVersion": API_VERSION,
        "kind": KIND_REQUEST,
        "spec": spec,
    }))
    .unwrap_or_default()
}

#[derive(Deserialize)]
struct CredentialDoc {
    #[serde(rename = "apiVersion", default)]
    api_version: String,
    #[serde(default)]
    kind: String,
    status: CredentialStatus,
}

#[derive(Deserialize)]
struct CredentialStatus {
    #[serde(default)]
    token: String,
    #[serde(rename = "tokenType", default)]
    token_type: String,
    #[serde(rename = "expirationTimestamp")]
    expiration_timestamp: Option<String>,
    #[serde(default)]
    site: String,
    #[serde(rename = "orgUUID", default)]
    org_uuid: String,
}

fn check_credential(
    bin: &str,
    stdout: &[u8],
    r: &Resolved,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<String> {
    // serde errors can quote values, and the output may hold a token, so never surface them.
    let Ok(doc) = serde_json::from_slice::<CredentialDoc>(stdout) else {
        bail!("{bin} printed an invalid credential");
    };
    if doc.api_version != API_VERSION || doc.kind != KIND_CREDENTIAL {
        bail!(
            "{bin} returned apiVersion {:?} kind {:?}, want {API_VERSION:?} {KIND_CREDENTIAL:?}",
            doc.api_version,
            doc.kind
        );
    }
    let s = doc.status;
    if s.token.is_empty() {
        bail!("{bin} returned an empty token");
    }
    if s.token_type != "Bearer" {
        bail!("{bin} returned unsupported tokenType {:?}", s.token_type);
    }
    if s.site != r.site {
        bail!(
            "{bin} returned a credential for site {:?}, but {} was requested",
            s.site,
            r.site
        );
    }
    if !s.org_uuid.eq_ignore_ascii_case(&r.org_uuid) {
        bail!("{bin} returned a credential for a different org than the one requested");
    }
    if let Some(exp) = s.expiration_timestamp.as_deref() {
        let exp = chrono::DateTime::parse_from_rfc3339(exp)
            .map_err(|_| anyhow::anyhow!("{bin} returned an invalid expirationTimestamp"))?;
        if exp <= now {
            bail!("{bin} returned a credential that expired at {exp}");
        }
    }
    Ok(s.token)
}

fn find_helper(name: &str, getenv: Getenv) -> Result<PathBuf> {
    let bin = format!("{HELPER_PREFIX}{name}");
    let path = getenv("PATH").unwrap_or_default();
    let mut names = vec![bin.clone()];
    if cfg!(windows) {
        let exts = getenv("PATHEXT").unwrap_or_else(|| ".EXE;.CMD;.BAT".into());
        names.extend(
            exts.split(';')
                .filter(|e| !e.is_empty())
                .map(|e| format!("{bin}{e}")),
        );
    }
    for dir in std::env::split_paths(&path) {
        for n in &names {
            let candidate = dir.join(n);
            if is_executable(&candidate) {
                return Ok(candidate);
            }
        }
    }
    bail!("credential helper {bin} not found on PATH")
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

fn truncate_reason(stderr: &[u8]) -> String {
    let msg = String::from_utf8_lossy(stderr).trim().to_string();
    if msg.len() <= MAX_STDERR {
        return msg;
    }
    let mut end = MAX_STDERR;
    while !msg.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &msg[..end])
}

fn run_helper(program: &Path, verb: &str, request: Vec<u8>, timeout: Duration) -> Result<Vec<u8>> {
    let bin = program
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut child = Command::new(program)
        .arg(verb)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting credential helper {bin}"))?;
    let mut stdin = child.stdin.take();
    let writer = std::thread::spawn(move || {
        if let Some(mut s) = stdin.take() {
            let _ = s.write_all(&request);
        }
    });
    let mut out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_end(&mut buf);
        }
        buf
    });
    let mut err = child.stderr.take();
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(e) = err.as_mut() {
            let _ = e.take(64 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "credential helper {bin} {verb} did not finish within {}s",
                timeout.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = writer.join();
    let stdout = reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    if !status.success() {
        let reason = truncate_reason(&stderr);
        if reason.is_empty() {
            bail!("credential helper {bin} {verb} failed: {status}");
        }
        bail!("credential helper {bin} {verb} failed: {status}: {reason}");
    }
    Ok(stdout)
}

/// Returns `Ok(None)` when no helper is configured; a configured helper that fails is an error.
pub fn token(sel: Selector, getenv: Getenv) -> Result<Option<HelperToken>> {
    let cfg = load(getenv)?;
    if !is_configured(cfg.as_ref(), getenv) {
        return Ok(None);
    }
    let resolved = cfg.unwrap_or_default().resolve(sel, getenv)?;
    let program = find_helper(&resolved.helper, getenv)?;
    let bin = format!("{HELPER_PREFIX}{}", resolved.helper);
    let stdout = run_helper(&program, "get", request_json(&resolved), HELPER_TIMEOUT)?;
    let token = check_credential(&bin, &stdout, &resolved, chrono::Utc::now())?;
    Ok(Some(HelperToken {
        token,
        site: resolved.site,
    }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    const UUID: &str = "3f1c7e2a-5b8d-4e6f-9a01-2b3c4d5e6f70";
    const OTHER_UUID: &str = "9e8d7c6b-5a49-4382-a716-0f1e2d3c4b5a";
    const SECRET: &str = "eyJsecret-helper-token";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "pup-credhelper-{label}-{}-{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn env(vars: &[(&str, String)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    fn config_json() -> String {
        format!(
            r#"{{
              "default": "prod",
              "sites": {{
                "datadoghq.com": {{
                  "helper": "fake",
                  "options": {{"datacenter": "us1.prod.dog", "profile": "site"}},
                  "orgs": {{"1234567": {{"orgUUID": "{UUID}", "aliases": ["prod"], "options": {{"profile": "prod"}}}}}}
                }},
                "datadoghq.eu": {{
                  "orgs": {{"7654321": {{"orgUUID": "{OTHER_UUID}", "aliases": ["eu"], "helper": "eu"}}}}
                }}
              }}
            }}"#
        )
    }

    // A fake helper that answers with $FAKE_SITE/$FAKE_ORG, or fails with $FAKE_FAIL on stderr.
    fn write_helper(dir: &Path, name: &str, body: &str) {
        let path = dir.join(format!("{HELPER_PREFIX}{name}"));
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn credential(site: &str, org: &str, exp: &str) -> String {
        format!(
            r#"{{"apiVersion":"{API_VERSION}","kind":"Credential","status":{{"token":"{SECRET}","tokenType":"Bearer","expirationTimestamp":"{exp}","site":"{site}","orgUUID":"{org}"}}}}"#
        )
    }

    struct Fixture {
        dir: TempDir,
        vars: Vec<(&'static str, String)>,
    }

    fn fixture(config: Option<&str>) -> Fixture {
        let dir = TempDir::new("fx");
        let mut vars = vec![
            ("PATH", dir.0.display().to_string()),
            ("HOME", dir.0.display().to_string()),
        ];
        if let Some(c) = config {
            let path = dir.0.join("credentials.json");
            std::fs::write(&path, c).unwrap();
            vars.push(("DD_CREDENTIAL_CONFIG", path.display().to_string()));
        }
        Fixture { dir, vars }
    }

    fn sel(site: Option<&str>, org: Option<&str>) -> Selector {
        Selector {
            site: site.map(Into::into),
            org: org.map(Into::into),
            org_uuid: None,
        }
    }

    #[test]
    fn no_config_is_not_configured() {
        let fx = fixture(None);
        let getenv = env(&fx.vars);
        assert!(!configured(&getenv));
        assert!(token(sel(None, None), &getenv).unwrap().is_none());
    }

    #[test]
    fn explicit_config_path_must_exist() {
        let fx = fixture(None);
        let mut vars = fx.vars.clone();
        vars.push((
            "DD_CREDENTIAL_CONFIG",
            fx.dir.0.join("missing.json").display().to_string(),
        ));
        let getenv = env(&vars);
        assert!(configured(&getenv));
        assert!(token(sel(None, None), &getenv).is_err());
    }

    #[test]
    fn malformed_config_is_an_error() {
        for bad in [
            r#"{"unknown": 1}"#.to_string(),
            r#"{"sites": {"evil.com/x.datadoghq.com": {}}}"#.to_string(),
            r#"{"sites": {"app.datadoghq.com": {}}}"#.to_string(),
            r#"{"sites": {"datadoghq.com": {"orgs": {"1": {"orgUUID": "nope"}}}}}"#.to_string(),
            format!(
                r#"{{"sites": {{"datadoghq.com": {{"orgs": {{"1": {{"orgUUID": "{UUID}", "aliases": ["123"]}}}}}}}}}}"#
            ),
            format!(
                r#"{{"credsStore": "../x", "sites": {{"datadoghq.com": {{"orgs": {{"1": {{"orgUUID": "{UUID}"}}}}}}}}}}"#
            ),
        ] {
            let fx = fixture(Some(&bad));
            let getenv = env(&fx.vars);
            assert!(token(sel(None, None), &getenv).is_err(), "{bad}");
        }
    }

    #[test]
    fn resolves_default_alias_id_and_uuid() {
        let cfg: HelperConfig = serde_json::from_str(&config_json()).unwrap();
        cfg.validate().unwrap();
        let getenv = env(&[]);
        let by_default = cfg.resolve(sel(None, None), &getenv).unwrap();
        assert_eq!(by_default.site, "datadoghq.com");
        assert_eq!(by_default.org_id.as_deref(), Some("1234567"));
        assert_eq!(by_default.helper, "fake");
        assert_eq!(by_default.audience, format!("datadog/{UUID}"));
        assert_eq!(
            by_default.options.get("profile").map(String::as_str),
            Some("prod")
        );
        assert_eq!(
            by_default.options.get("datacenter").map(String::as_str),
            Some("us1.prod.dog")
        );

        assert_eq!(
            cfg.resolve(sel(None, Some("1234567")), &getenv).unwrap(),
            by_default
        );
        assert_eq!(
            cfg.resolve(sel(None, Some(UUID)), &getenv).unwrap(),
            by_default
        );
        let eu = cfg.resolve(sel(None, Some("eu")), &getenv).unwrap();
        assert_eq!(
            (eu.site.as_str(), eu.helper.as_str()),
            ("datadoghq.eu", "eu")
        );
    }

    #[test]
    fn resolution_errors() {
        let cfg: HelperConfig = serde_json::from_str(&config_json()).unwrap();
        let getenv = env(&[]);
        assert!(
            cfg.resolve(sel(Some("datadoghq.eu"), Some("prod")), &getenv)
                .is_err(),
            "alias on another site"
        );
        assert!(
            cfg.resolve(sel(None, Some("999")), &getenv).is_err(),
            "unknown org ID"
        );
        assert!(
            cfg.resolve(sel(Some("evil.com/x"), Some("prod")), &getenv)
                .is_err(),
            "invalid site"
        );
        assert!(cfg
            .resolve(
                sel(None, Some("11111111-1111-4111-8111-111111111111")),
                &getenv
            )
            .is_err());
        let site_only = cfg
            .resolve(
                sel(
                    Some("datadoghq.com"),
                    Some("11111111-1111-4111-8111-111111111111"),
                ),
                &getenv,
            )
            .unwrap();
        assert_eq!(site_only.org_id, None);
    }

    #[test]
    fn custom_domains_and_shared_org_ids() {
        let cfg: HelperConfig = serde_json::from_str(&format!(
            r#"{{"credsStore": "fake", "sites": {{
              "acme.datadoghq.com": {{"orgs": {{"42": {{"orgUUID": "{UUID}"}}}}}},
              "gw.example.com:8443": {{"orgs": {{"42": {{"orgUUID": "{OTHER_UUID}"}}}}}}
            }}}}"#
        ))
        .unwrap();
        cfg.validate().unwrap();
        let getenv = env(&[]);
        assert!(
            cfg.resolve(sel(None, Some("42")), &getenv).is_err(),
            "org ID under two sites needs a site"
        );
        let gw = cfg
            .resolve(sel(Some("gw.example.com:8443"), Some("42")), &getenv)
            .unwrap();
        assert_eq!(
            (gw.site.as_str(), gw.org_uuid.as_str()),
            ("gw.example.com:8443", OTHER_UUID)
        );
        let acme = cfg.resolve(sel(None, Some(UUID)), &getenv).unwrap();
        assert_eq!(acme.site, "acme.datadoghq.com");
    }

    #[test]
    fn env_helper_overrides_config() {
        let cfg: HelperConfig = serde_json::from_str(&config_json()).unwrap();
        let getenv = env(&[("DD_CREDENTIAL_HELPER", "other".into())]);
        assert_eq!(
            cfg.resolve(sel(None, None), &getenv).unwrap().helper,
            "other"
        );
    }

    #[test]
    fn helper_token_is_returned_and_request_is_sent() {
        let fx = fixture(Some(&config_json()));
        let req_file = fx.dir.0.join("request.json");
        write_helper(
            &fx.dir.0,
            "fake",
            &format!(
                "[ \"$1\" = get ] || exit 2\ncat > '{}'\necho '{}'",
                req_file.display(),
                credential("datadoghq.com", UUID, "2999-01-01T00:00:00Z")
            ),
        );
        let getenv = env(&fx.vars);
        assert!(configured(&getenv));
        let tok = token(sel(None, Some("prod")), &getenv).unwrap().unwrap();
        assert_eq!(tok.token, SECRET);
        assert_eq!(tok.site, "datadoghq.com");

        let req: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&req_file).unwrap()).unwrap();
        assert_eq!(req["apiVersion"], API_VERSION);
        assert_eq!(req["kind"], "CredentialRequest");
        assert_eq!(req["spec"]["site"], "datadoghq.com");
        assert_eq!(req["spec"]["orgID"], "1234567");
        assert_eq!(req["spec"]["orgUUID"], UUID);
        assert_eq!(req["spec"]["options"]["profile"], "prod");
    }

    #[test]
    fn mismatched_or_bad_credentials_are_rejected_without_quoting_the_token() {
        let cases = [
            (
                "site",
                credential("datadoghq.eu", UUID, "2999-01-01T00:00:00Z"),
            ),
            (
                "org",
                credential("datadoghq.com", OTHER_UUID, "2999-01-01T00:00:00Z"),
            ),
            (
                "expired",
                credential("datadoghq.com", UUID, "2000-01-01T00:00:00Z"),
            ),
            ("not json", format!("{SECRET} is not json")),
            (
                "token type",
                credential("datadoghq.com", UUID, "2999-01-01T00:00:00Z")
                    .replace("Bearer", "Basic"),
            ),
            (
                "api version",
                credential("datadoghq.com", UUID, "2999-01-01T00:00:00Z").replace("v1alpha1", "v9"),
            ),
            (
                "token is a number",
                format!(
                    r#"{{"apiVersion":"{API_VERSION}","kind":"Credential","status":{{"token":{}}}}}"#,
                    424242
                ),
            ),
        ];
        for (name, output) in cases {
            let fx = fixture(Some(&config_json()));
            write_helper(
                &fx.dir.0,
                "fake",
                &format!("cat >/dev/null\necho '{output}'"),
            );
            let getenv = env(&fx.vars);
            let err = format!(
                "{:#}",
                token(sel(None, Some("prod")), &getenv).err().expect(name)
            );
            assert!(!err.contains(SECRET), "{name}: {err}");
            assert!(!err.contains("424242"), "{name}: {err}");
            assert!(!err.contains(OTHER_UUID), "{name}: {err}");
        }
    }

    #[test]
    fn helper_failure_surfaces_stderr_reason_but_not_stdout() {
        let fx = fixture(Some(&config_json()));
        write_helper(
            &fx.dir.0,
            "fake",
            &format!("cat >/dev/null\necho '{SECRET}'\necho 'no session; run the helper login command' >&2\nexit 1"),
        );
        let getenv = env(&fx.vars);
        let err = format!(
            "{:#}",
            token(sel(None, Some("prod")), &getenv).err().unwrap()
        );
        assert!(err.contains("no session"), "{err}");
        assert!(!err.contains(SECRET), "{err}");
    }

    #[test]
    fn missing_helper_is_an_error() {
        let fx = fixture(Some(&config_json()));
        let getenv = env(&fx.vars);
        let err = format!(
            "{:#}",
            token(sel(None, Some("prod")), &getenv).err().unwrap()
        );
        assert!(
            err.contains("datadog-credential-fake not found on PATH"),
            "{err}"
        );
    }

    #[test]
    fn stderr_is_truncated() {
        let long = "x".repeat(4000);
        let reason = truncate_reason(long.as_bytes());
        assert_eq!(reason.len(), MAX_STDERR + 3);
    }

    #[test]
    fn slow_helper_times_out() {
        let fx = fixture(None);
        write_helper(&fx.dir.0, "slow", "exec sleep 5");
        let program = fx.dir.0.join(format!("{HELPER_PREFIX}slow"));
        let err = run_helper(&program, "get", Vec::new(), Duration::from_millis(200))
            .err()
            .unwrap();
        assert!(err.to_string().contains("did not finish"), "{err}");
    }
}
