//! Client side of the Datadog credential helper protocol (`credentials.datadoghq.com/v1alpha1`).

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::storage::SessionEntry;

pub const API_VERSION: &str = "credentials.datadoghq.com/v1alpha1";
const KIND_REQUEST: &str = "CredentialRequest";
const KIND_CREDENTIAL: &str = "Credential";
pub const HELPER_PREFIX: &str = "datadog-credential-";
const HELPER_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_STDERR: usize = 1024;
const EXIT_BAD_REQUEST: i32 = 2;

pub struct Request<'a> {
    pub site: &'a str,
    pub org: Option<&'a str>,
    pub org_uuid: Option<&'a str>,
}

pub struct Credential {
    pub token: String,
    pub org_uuid: String,
}

impl<'a> Request<'a> {
    /// Later requests for a helper session send only the org UUID pinned at login.
    pub fn for_session(session: &'a SessionEntry) -> Result<Self> {
        let Some(org_uuid) = session.org_uuid.as_deref() else {
            bail!("credential helper session has no org UUID; run 'pup auth login --credential-helper' again");
        };
        Ok(Request {
            site: &session.site,
            org: None,
            org_uuid: Some(org_uuid),
        })
    }

    fn to_json(&self) -> Vec<u8> {
        let mut spec = serde_json::json!({ "site": self.site });
        if let Some(org) = self.org {
            spec["org"] = serde_json::json!(org);
        }
        if let Some(uuid) = self.org_uuid {
            spec["orgUUID"] = serde_json::json!(uuid);
        }
        serde_json::to_vec(&serde_json::json!({
            "apiVersion": API_VERSION,
            "kind": KIND_REQUEST,
            "spec": spec,
        }))
        .unwrap_or_default()
    }
}

pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() || name.contains(['/', '\\']) {
        bail!(
            "invalid credential helper name {name:?}: it must be non-empty and contain no / or \\"
        );
    }
    Ok(())
}

pub fn get(name: &str, req: &Request) -> Result<Credential> {
    get_in(name, req, std::env::var_os("PATH"), HELPER_TIMEOUT)
}

pub fn erase(name: &str, req: &Request) -> Result<()> {
    let program = find_helper(name, std::env::var_os("PATH"))?;
    run_helper(&program, "erase", req.to_json(), HELPER_TIMEOUT).map(|_| ())
}

fn get_in(
    name: &str,
    req: &Request,
    path: Option<OsString>,
    timeout: Duration,
) -> Result<Credential> {
    if req.org.is_none() && req.org_uuid.is_none() {
        bail!("a credential helper request needs an org or an org UUID");
    }
    let program = find_helper(name, path)?;
    let stdout = run_helper(&program, "get", req.to_json(), timeout)?;
    check_credential(
        &format!("{HELPER_PREFIX}{name}"),
        &stdout,
        req,
        chrono::Utc::now(),
    )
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
    req: &Request,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Credential> {
    // serde errors can quote values, and the output may hold a token, so never surface them.
    let Ok(doc) = serde_json::from_slice::<CredentialDoc>(stdout) else {
        bail!("{bin} printed an invalid credential");
    };
    if doc.api_version != API_VERSION || doc.kind != KIND_CREDENTIAL {
        bail!("{bin} returned an unexpected apiVersion or kind");
    }
    let s = doc.status;
    if s.token.is_empty() {
        bail!("{bin} returned an empty token");
    }
    if s.token_type != "Bearer" {
        bail!("{bin} returned an unsupported tokenType");
    }
    if s.site != req.site {
        bail!("{bin} returned a credential for a different site than the one requested");
    }
    if req
        .org_uuid
        .is_some_and(|want| !s.org_uuid.eq_ignore_ascii_case(want))
    {
        bail!("{bin} returned a credential for a different org than the one requested");
    }
    if !is_uuid(&s.org_uuid) {
        bail!("{bin} returned an invalid orgUUID");
    }
    if let Some(exp) = s.expiration_timestamp.as_deref() {
        let Ok(exp) = chrono::DateTime::parse_from_rfc3339(exp) else {
            bail!("{bin} returned an invalid expirationTimestamp");
        };
        if exp <= now {
            bail!("{bin} returned an expired credential");
        }
    }
    Ok(Credential {
        token: s.token,
        org_uuid: s.org_uuid,
    })
}

fn find_helper(name: &str, path: Option<OsString>) -> Result<PathBuf> {
    validate_name(name)?;
    let bin = format!("{HELPER_PREFIX}{name}");
    let mut names = vec![bin.clone()];
    if cfg!(windows) {
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT".into());
        names.extend(
            exts.split(';')
                .filter(|e| !e.is_empty())
                .map(|e| format!("{bin}{e}")),
        );
    }
    for dir in std::env::split_paths(&path.unwrap_or_default()) {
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
    let msg = String::from_utf8_lossy(stderr);
    let msg = msg.lines().next().unwrap_or_default().trim();
    if msg.len() <= MAX_STDERR {
        return msg.to_string();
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
        let what = if status.code() == Some(EXIT_BAD_REQUEST) {
            "rejected the request".to_string()
        } else {
            format!("failed ({status})")
        };
        let reason = truncate_reason(&stderr);
        if reason.is_empty() {
            bail!("credential helper {bin} {verb} {what}");
        }
        bail!("credential helper {bin} {verb} {what}: {reason}");
    }
    Ok(stdout)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub const UUID: &str = "3f1c7e2a-5b8d-4e6f-9a01-2b3c4d5e6f70";
    const OTHER_UUID: &str = "9e8d7c6b-5a49-4382-a716-0f1e2d3c4b5a";
    pub const SECRET: &str = "eyJsecret-helper-token";

    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(label: &str) -> Self {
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

    pub fn write_helper(dir: &Path, name: &str, body: &str) {
        let path = dir.join(format!("{HELPER_PREFIX}{name}"));
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub fn credential(site: &str, org: &str, exp: &str) -> String {
        format!(
            r#"{{"apiVersion":"{API_VERSION}","kind":"Credential","status":{{"token":"{SECRET}","tokenType":"Bearer","expirationTimestamp":"{exp}","site":"{site}","orgUUID":"{org}"}}}}"#
        )
    }

    /// Fake `datadog-credential-<name>` prepended to PATH; callers must hold `ENV_LOCK`.
    pub struct PathHelper {
        pub dir: TempDir,
        old_path: Option<OsString>,
    }

    impl PathHelper {
        // Logs each verb to `calls`, saves its request to `<verb>.json`, and answers get.
        pub fn install(name: &str, site: &str, org_uuid: &str) -> Self {
            let dir = TempDir::new("path");
            let d = dir.0.display();
            write_helper(
                &dir.0,
                name,
                &format!(
                    "echo \"$1\" >> '{d}/calls'\ncat > \"{d}/$1.json\"\n[ \"$1\" = get ] && echo '{}'\nexit 0",
                    credential(site, org_uuid, "2999-01-01T00:00:00Z")
                ),
            );
            let old_path = std::env::var_os("PATH");
            let mut paths = vec![dir.0.clone()];
            paths.extend(std::env::split_paths(&old_path.clone().unwrap_or_default()));
            std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
            PathHelper { dir, old_path }
        }

        pub fn calls(&self) -> String {
            std::fs::read_to_string(self.dir.0.join("calls")).unwrap_or_default()
        }

        pub fn request(&self, verb: &str) -> serde_json::Value {
            let raw = std::fs::read(self.dir.0.join(format!("{verb}.json"))).unwrap();
            serde_json::from_slice(&raw).unwrap()
        }
    }

    impl Drop for PathHelper {
        fn drop(&mut self) {
            match &self.old_path {
                Some(p) => std::env::set_var("PATH", p),
                None => std::env::remove_var("PATH"),
            }
        }
    }

    fn get_from(dir: &TempDir, name: &str, req: &Request) -> Result<Credential> {
        get_in(name, req, Some(dir.0.clone().into()), HELPER_TIMEOUT)
    }

    const PINNED: Request = Request {
        site: "datadoghq.com",
        org: None,
        org_uuid: Some(UUID),
    };

    #[test]
    fn invalid_names_are_rejected() {
        for bad in ["", "../x", "a/b", "a\\b"] {
            assert!(validate_name(bad).is_err(), "{bad:?}");
        }
        assert!(validate_name("example").is_ok());
    }

    #[test]
    fn request_needs_org_or_org_uuid() {
        let dir = TempDir::new("noorg");
        let req = Request {
            site: "datadoghq.com",
            org: None,
            org_uuid: None,
        };
        assert!(get_from(&dir, "example", &req).is_err());
    }

    #[test]
    fn get_sends_the_request_and_returns_the_resolved_org() {
        let dir = TempDir::new("get");
        let req_file = dir.0.join("request.json");
        write_helper(
            &dir.0,
            "example",
            &format!(
                "[ \"$1\" = get ] || exit 2\ncat > '{}'\necho '{}'",
                req_file.display(),
                credential("datadoghq.com", UUID, "2999-01-01T00:00:00Z")
            ),
        );
        let req = Request {
            site: "datadoghq.com",
            org: Some("1234567"),
            org_uuid: None,
        };
        let cred = get_from(&dir, "example", &req).unwrap();
        assert_eq!(cred.token, SECRET);
        assert_eq!(cred.org_uuid, UUID);

        let sent: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&req_file).unwrap()).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({
                "apiVersion": API_VERSION,
                "kind": "CredentialRequest",
                "spec": {"site": "datadoghq.com", "org": "1234567"},
            })
        );
    }

    #[test]
    fn org_uuid_echo_is_case_insensitive() {
        let dir = TempDir::new("case");
        write_helper(
            &dir.0,
            "example",
            &format!(
                "cat >/dev/null\necho '{}'",
                credential(
                    "datadoghq.com",
                    &UUID.to_uppercase(),
                    "2999-01-01T00:00:00Z"
                )
            ),
        );
        assert!(get_from(&dir, "example", &PINNED).is_ok());
    }

    #[test]
    fn mismatched_or_bad_credentials_are_rejected_without_quoting_values() {
        let good = credential("datadoghq.com", UUID, "2999-01-01T00:00:00Z");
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
            ("invalid credential", format!("{SECRET} is not json")),
            ("tokenType", good.replace("Bearer", "Basic")),
            ("apiVersion", good.replace("v1alpha1", "v9")),
            ("empty token", good.replace(SECRET, "")),
            (
                "invalid credential",
                format!(
                    r#"{{"apiVersion":"{API_VERSION}","kind":"Credential","status":{{"token":424242}}}}"#
                ),
            ),
        ];
        for (kind, output) in cases {
            let dir = TempDir::new("bad");
            write_helper(
                &dir.0,
                "example",
                &format!("cat >/dev/null\necho '{output}'"),
            );
            let err = format!(
                "{:#}",
                get_from(&dir, "example", &PINNED).err().expect(kind)
            );
            assert!(err.contains(kind), "{kind}: {err}");
            assert!(!err.contains(SECRET), "{kind}: {err}");
            assert!(!err.contains("424242"), "{kind}: {err}");
            assert!(!err.contains(OTHER_UUID), "{kind}: {err}");
            assert!(!err.contains("datadoghq.eu"), "{kind}: {err}");
        }
    }

    #[test]
    fn resolved_org_must_be_a_uuid() {
        let dir = TempDir::new("resolved");
        write_helper(
            &dir.0,
            "example",
            &format!(
                "cat >/dev/null\necho '{}'",
                credential("datadoghq.com", "", "2999-01-01T00:00:00Z")
            ),
        );
        let req = Request {
            site: "datadoghq.com",
            org: Some("prod"),
            org_uuid: None,
        };
        let err = format!("{:#}", get_from(&dir, "example", &req).err().unwrap());
        assert!(err.contains("invalid orgUUID"), "{err}");
    }

    #[test]
    fn failure_shows_first_stderr_line_but_not_stdout() {
        let dir = TempDir::new("fail");
        write_helper(
            &dir.0,
            "example",
            &format!("cat >/dev/null\necho '{SECRET}'\necho 'no session; log in to the helper' >&2\necho second >&2\nexit 1"),
        );
        let err = format!("{:#}", get_from(&dir, "example", &PINNED).err().unwrap());
        assert!(err.contains("failed"), "{err}");
        assert!(err.contains("no session"), "{err}");
        assert!(!err.contains("second"), "{err}");
        assert!(!err.contains(SECRET), "{err}");
    }

    #[test]
    fn exit_2_is_reported_as_a_rejected_request() {
        let dir = TempDir::new("exit2");
        write_helper(
            &dir.0,
            "example",
            "cat >/dev/null\necho 'site not served' >&2\nexit 2",
        );
        let err = format!("{:#}", get_from(&dir, "example", &PINNED).err().unwrap());
        assert!(
            err.contains("rejected the request: site not served"),
            "{err}"
        );
    }

    #[test]
    fn missing_helper_is_an_error() {
        let dir = TempDir::new("missing");
        let err = format!("{:#}", get_from(&dir, "example", &PINNED).err().unwrap());
        assert!(
            err.contains("datadog-credential-example not found on PATH"),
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
        let dir = TempDir::new("slow");
        write_helper(&dir.0, "slow", "exec sleep 5");
        let program = dir.0.join(format!("{HELPER_PREFIX}slow"));
        let err = run_helper(&program, "get", Vec::new(), Duration::from_millis(200))
            .err()
            .unwrap();
        assert!(err.to_string().contains("did not finish"), "{err}");
    }
}
