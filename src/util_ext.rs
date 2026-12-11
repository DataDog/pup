//! Hand-written pup command utilities: JSON file loading, time/duration parsing,
//! the JSON diff helpers, compute-string parsing, and percent-encoding.
//! `crate::util` re-exports `read_json_file` and the JSON body-overlay helpers
//! as the narrow generator-owned contract; everything here is hand-maintained
//! code the generator never touches.

#[cfg(not(feature = "browser"))]
use std::io::IsTerminal;
use std::io::{BufRead, Read, Write};

use anyhow::{bail, Result};
use chrono::{NaiveDate, NaiveDateTime, Utc};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::formatter;

/// Confirm a destructive action, unless --yes or agent auto-approval is active.
pub fn confirm_destructive(cfg: &crate::config::Config, prompt: &str) -> Result<bool> {
    if cfg.auto_approve {
        return Ok(true);
    }
    #[cfg(feature = "browser")]
    let confirmed = confirm_from(crate::browser_io::stdin_cursor(), prompt)?;
    #[cfg(not(feature = "browser"))]
    let confirmed = confirm_from(std::io::stdin().lock(), prompt)?;
    if !confirmed {
        println!("Operation cancelled.");
    }
    Ok(confirmed)
}

fn confirm_from(mut reader: impl BufRead, prompt: &str) -> Result<bool> {
    eprint!("{prompt} Type 'yes' to confirm: ");
    std::io::stderr().flush()?;
    let mut input = String::new();
    reader.read_line(&mut input)?;
    Ok(input.trim() == "yes")
}

/// Confirm a remote mutation using Pup's resolved approval and read-only state.
///
/// Native builds refuse to consume piped stdin as a confirmation response. Browser
/// builds use the host-provided virtual stdin. Commands that read
/// their payload from stdin must be invoked with `--yes` or another approval
/// source resolved by the top-level configuration loader.
pub fn confirm_mutation(
    cfg: &crate::config::Config,
    action: &str,
    payload_from_stdin: bool,
) -> Result<bool> {
    if cfg.read_only {
        bail!("write operation is blocked in read-only mode");
    }
    if cfg.auto_approve {
        return Ok(true);
    }
    let requires_yes = cfg!(feature = "browser") && payload_from_stdin;
    #[cfg(not(feature = "browser"))]
    let requires_yes = requires_yes || !std::io::stdin().is_terminal();
    if requires_yes {
        bail!("a piped mutation requires --yes");
    }
    let prompt = format!("{action}?");
    #[cfg(feature = "browser")]
    let confirmed = confirm_from(crate::browser_io::stdin_cursor(), &prompt)?;
    #[cfg(not(feature = "browser"))]
    let confirmed = confirm_from(std::io::stdin().lock(), &prompt)?;
    if !confirmed {
        eprintln!("Operation cancelled.");
    }
    Ok(confirmed)
}

fn parse_relative_duration_millis(input: &str) -> Result<i64> {
    let stripped = input.trim_start_matches('-').trim();

    let re = Regex::new(
        r"(?i)^(\d+)\s*(s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days|w|week|weeks)$",
    )
    .unwrap();

    if let Some(caps) = re.captures(stripped) {
        let num: i64 = caps[1].parse()?;
        let unit = caps[2].to_lowercase();
        let seconds = match unit.as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => num,
            "m" | "min" | "mins" | "minute" | "minutes" => num * 60,
            "h" | "hr" | "hrs" | "hour" | "hours" => num * 3600,
            "d" | "day" | "days" => num * 86400,
            "w" | "week" | "weeks" => num * 7 * 86400,
            _ => bail!("unknown time unit: {}", unit),
        };
        return Ok(seconds * 1000);
    }

    bail!("unable to parse duration: {input:?}")
}

/// Parses a time string into Unix milliseconds.
///
/// Supported formats:
///   - "now" (case-insensitive)
///   - MCP-compatible relative: "now-1h", "now-30m", "now-7d"
///   - Relative short: "1h", "30m", "7d", "5s", "1w"
///   - Relative long: "5min", "5mins", "5minute", "5minutes", "2hr", "2hours", "3days", "1week"
///   - With spaces: "5 minutes", "2 hours"
///   - With leading minus: "-5m", "-2h"
///   - Unix timestamp in seconds (10 digits or fewer) or milliseconds
///   - Calendar month: "2024-01"
///   - Calendar date: "2024-01-01"
///   - Calendar hour: "2024-01-01T12"
///   - RFC3339: "2024-01-01T00:00:00Z"
///
/// All relative times are interpreted as "ago from now".
/// Returns second-aligned milliseconds (Unix seconds * 1000) to match Go behavior.
pub fn parse_time_to_unix_millis(input: &str) -> Result<i64> {
    let input = input.trim();
    let time_parse_error = || {
        anyhow::anyhow!(
            "unable to parse time: {input:?}\n\
             Expected: now, now-1h, 1h, 30m, 7d, 5minutes, YYYY-MM, YYYY-MM-DD, YYYY-MM-DDThh, RFC3339, or Unix timestamp"
        )
    };

    if input.eq_ignore_ascii_case("now") {
        return Ok(now_millis());
    }

    if input
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("now-"))
    {
        let duration = &input[4..];
        if duration.starts_with('-') {
            return Err(time_parse_error());
        }
        let millis = parse_relative_duration_millis(duration).map_err(|_| time_parse_error())?;
        return Ok(now_millis() - millis);
    }

    // Unix timestamp (all digits). Treat 10-digit values as seconds to match
    // CLI examples and common shell usage like `date +%s`; preserve longer
    // values as milliseconds.
    if !input.is_empty() && input.chars().all(|c| c.is_ascii_digit()) {
        let ts: i64 = input.parse()?;
        return if input.len() <= 10 {
            Ok(ts * 1000)
        } else {
            Ok(ts)
        };
    }

    let calendar_date = match input.len() {
        7 => Some(NaiveDate::parse_from_str(
            &format!("{input}-01"),
            "%Y-%m-%d",
        )),
        10 => Some(NaiveDate::parse_from_str(input, "%Y-%m-%d")),
        _ => None,
    };
    if let Some(calendar_date) = calendar_date {
        let date = calendar_date.map_err(|_| time_parse_error())?;
        let midnight = date
            .and_hms_opt(0, 0, 0)
            .expect("midnight is a valid time for every date");
        return Ok(midnight.and_utc().timestamp_millis());
    }

    // Calendar hour ("2024-01-01T12"), the format of the usage-metering APIs'
    // hourly parameters. Fall through on failure: other 13-char inputs, such as
    // "12345 minutes", are valid relative times.
    if input.len() == 13 {
        let hour = NaiveDateTime::parse_from_str(&format!("{input}:00"), "%Y-%m-%dT%H:%M");
        if let Ok(hour) = hour {
            return Ok(hour.and_utc().timestamp_millis());
        }
    }

    // RFC3339 timestamp
    if input.contains('T') {
        let dt = chrono::DateTime::parse_from_rfc3339(input).map_err(|_| time_parse_error())?;
        return Ok(dt.timestamp() * 1000);
    }

    // Relative time
    let millis = parse_relative_duration_millis(input).map_err(|_| time_parse_error())?;
    Ok(now_millis() - millis)
}

/// Convenience: parse to Unix seconds.
pub fn parse_time_to_unix(input: &str) -> Result<i64> {
    Ok(parse_time_to_unix_millis(input)? / 1000)
}

/// Parses a time string into a `chrono::DateTime<Utc>`.
///
/// Returns an `anyhow` error if the input cannot be parsed or if the resulting
/// timestamp falls outside chrono's representable range.
pub fn parse_time_to_datetime(input: &str) -> Result<chrono::DateTime<Utc>> {
    let ms = parse_time_to_unix_millis(input)?;
    chrono::DateTime::from_timestamp_millis(ms)
        .ok_or_else(|| anyhow::anyhow!("timestamp out of valid range: {input:?}"))
}

/// Parses a human-readable duration string into milliseconds.
///
/// Unlike `parse_time_to_unix_millis`, this does **not** subtract from the
/// current time — it returns the raw duration value in milliseconds.
///
/// Supported formats:
///   - "now" → 0
///   - Short: "30s", "10m", "1h", "7d", "1w"
///   - Long: "5min", "5minutes", "2hours", "3days", "1week"
///   - With spaces: "5 minutes", "2 hours"
///   - With leading minus (stripped): "-5m" → same as "5m"
pub fn parse_duration_to_millis(input: &str) -> Result<i64> {
    let input = input.trim();

    if input.eq_ignore_ascii_case("now") {
        return Ok(0);
    }

    parse_relative_duration_millis(input).map_err(|_| {
        anyhow::anyhow!(
            "unable to parse duration: {input:?}\n\
             Expected: now, 1h, 30m, 7d, 5minutes, etc."
        )
    })
}

pub fn now_millis() -> i64 {
    Utc::now().timestamp() * 1000
}

/// Read an entire reader into a `String`, attaching `err_context` on I/O failure.
///
/// Shared by commands that accept stdin input (e.g. `format::read_input` and
/// `events::resolve_message`) so the read-and-contextualize pattern lives in one
/// place instead of being duplicated per command.
pub fn read_to_string(mut reader: impl Read, err_context: &str) -> Result<String> {
    let mut buf = String::new();
    reader
        .read_to_string(&mut buf)
        .map_err(|e| anyhow::anyhow!("{err_context}: {e}"))?;
    Ok(buf)
}

/// Read raw bytes from a file path (or the virtual file map in `browser` WASM builds).
pub fn read_file_bytes(path: &str) -> std::io::Result<Vec<u8>> {
    #[cfg(feature = "browser")]
    {
        crate::browser_io::read_file_bytes(path)
    }
    #[cfg(not(feature = "browser"))]
    {
        std::fs::read(path)
    }
}

/// Read a UTF-8 string from a file path (or the virtual file map in `browser` WASM builds).
pub fn read_file_to_string(path: &str) -> std::io::Result<String> {
    #[cfg(feature = "browser")]
    {
        crate::browser_io::read_file_string(path)
    }
    #[cfg(not(feature = "browser"))]
    {
        std::fs::read_to_string(path)
    }
}

/// Read a JSON file and deserialize into the specified type.
/// Used by create/update commands that accept `--file` input.
pub fn read_json_file<T: serde::de::DeserializeOwned>(path: &str) -> Result<T> {
    let contents = read_file_to_string(path)
        .map_err(|e| anyhow::anyhow!("failed to read file {path:?}: {e}"))?;
    serde_json::from_str(&contents)
        .map_err(|e| anyhow::anyhow!("failed to parse JSON from {path:?}: {e}"))
}

#[allow(dead_code)]
fn descend_object_mut<'a>(
    root: &'a mut serde_json::Value,
    parents: &[&str],
    full_path: &[&str],
    replace_null_parents: bool,
) -> Result<&'a mut serde_json::Map<String, serde_json::Value>> {
    let mut current = root;
    for &segment in parents {
        if replace_null_parents && current.is_null() {
            *current = serde_json::Value::Object(serde_json::Map::new());
        }
        let obj = current.as_object_mut().ok_or_else(|| {
            anyhow::anyhow!(
                "expected JSON object while setting path '{}'",
                full_path.join(".")
            )
        })?;
        current = obj
            .entry(segment.to_string())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    }
    if replace_null_parents && current.is_null() {
        *current = serde_json::Value::Object(serde_json::Map::new());
    }
    current.as_object_mut().ok_or_else(|| {
        anyhow::anyhow!(
            "expected JSON object while setting path '{}'",
            full_path.join(".")
        )
    })
}

/// Set a JSON value at a nested object path, creating intermediate objects as needed
/// (and replacing any `null` intermediate parent with `{}`).
/// Overwrites any existing value at the leaf so CLI flags overlay `--file` input.
#[allow(dead_code)]
pub fn set_json_path(
    root: &mut serde_json::Value,
    path: &[&str],
    value: serde_json::Value,
) -> Result<()> {
    let Some((last, parents)) = path.split_last() else {
        *root = value;
        return Ok(());
    };
    let obj = descend_object_mut(root, parents, path, true)?;
    obj.insert((*last).to_string(), value);
    Ok(())
}

/// Set a JSON value at a nested object path only if no value is already present there.
/// Used for auto-filled constants (such as `data.type`) and path-matched `data.id`
/// so an explicit value from `--file` is preserved.
#[allow(dead_code)]
pub fn set_json_path_default(
    root: &mut serde_json::Value,
    path: &[&str],
    value: serde_json::Value,
) -> Result<()> {
    let Some((last, parents)) = path.split_last() else {
        if root.is_null() {
            *root = value;
        }
        return Ok(());
    };
    let obj = descend_object_mut(root, parents, path, false)?;
    obj.entry((*last).to_string()).or_insert(value);
    Ok(())
}

/// Like `set_json_path_default`, but preserves an explicit `null` on any ancestor
/// along `path` (used for required constants inside `nullable: true` containers).
#[allow(dead_code)]
pub fn set_json_path_default_unless_null(
    root: &mut serde_json::Value,
    path: &[&str],
    value: serde_json::Value,
) -> Result<()> {
    let Some((last, parents)) = path.split_last() else {
        if root.is_null() {
            *root = value;
        }
        return Ok(());
    };
    let mut current = root;
    for &segment in parents {
        if current.is_null() {
            return Ok(());
        }
        let obj = current.as_object_mut().ok_or_else(|| {
            anyhow::anyhow!(
                "expected JSON object while setting path '{}'",
                path.join(".")
            )
        })?;
        current = obj
            .entry(segment.to_string())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    }
    if current.is_null() {
        return Ok(());
    }
    let obj = current.as_object_mut().ok_or_else(|| {
        anyhow::anyhow!(
            "expected JSON object while setting path '{}'",
            path.join(".")
        )
    })?;
    obj.entry((*last).to_string()).or_insert(value);
    Ok(())
}

/// Ensure every segment along `path` exists as a JSON object (creating `{}` if absent).
/// Used for schema-required container objects (such as `data.attributes`) whose fields are
/// all optional so updates without attribute flags still deserialize cleanly.
#[allow(dead_code)]
pub fn ensure_json_object(root: &mut serde_json::Value, path: &[&str]) -> Result<()> {
    let mut current = root;
    for &segment in path {
        let obj = current.as_object_mut().ok_or_else(|| {
            anyhow::anyhow!(
                "expected JSON object while ensuring path '{}'",
                path.join(".")
            )
        })?;
        current = obj
            .entry(segment.to_string())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    }
    if !current.is_object() {
        anyhow::bail!("expected JSON object at path '{}'", path.join("."));
    }
    Ok(())
}

/// Like `ensure_json_object`, but preserves an explicit `null` at `path` (or any
/// nullable ancestor along `path`) when the schema declares `nullable: true`.
#[allow(dead_code)]
pub fn ensure_json_object_or_null(root: &mut serde_json::Value, path: &[&str]) -> Result<()> {
    let Some((last, parents)) = path.split_last() else {
        if !root.is_object() && !root.is_null() {
            anyhow::bail!("expected JSON object or null at root");
        }
        return Ok(());
    };
    let mut current = root;
    for &segment in parents {
        if current.is_null() {
            return Ok(());
        }
        let obj = current.as_object_mut().ok_or_else(|| {
            anyhow::anyhow!(
                "expected JSON object while ensuring path '{}'",
                path.join(".")
            )
        })?;
        current = obj
            .entry(segment.to_string())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    }
    if current.is_null() {
        return Ok(());
    }
    let obj = current.as_object_mut().ok_or_else(|| {
        anyhow::anyhow!(
            "expected JSON object while ensuring path '{}'",
            path.join(".")
        )
    })?;
    let entry = obj
        .entry((*last).to_string())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !entry.is_object() && !entry.is_null() {
        anyhow::bail!("expected JSON object or null at path '{}'", path.join("."));
    }
    Ok(())
}

/// One step along a mixed object-key / array-index JSON path.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub enum PathSegment<'a> {
    Key(&'a str),
    Index(usize),
}

#[allow(dead_code)]
fn format_segments(path: &[PathSegment<'_>]) -> String {
    path.iter()
        .map(|seg| match seg {
            PathSegment::Key(k) => (*k).to_string(),
            PathSegment::Index(i) => i.to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

#[allow(dead_code)]
fn default_container_for(next: PathSegment<'_>) -> serde_json::Value {
    match next {
        PathSegment::Key(_) => serde_json::Value::Object(serde_json::Map::new()),
        PathSegment::Index(_) => serde_json::Value::Array(Vec::new()),
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
enum NullParent {
    /// Explicit CLI flag: replace a `null` intermediate parent with `{}` or `[]`.
    Replace,
    /// Non-nullable default: fail if an intermediate parent is `null`, leaving it untouched.
    Error,
    /// Nullable default (`*_unless_null`): return `Ok(None)` on any `null` ancestor.
    Preserve,
}

#[allow(dead_code)]
fn descend_segments_mut<'a>(
    root: &'a mut serde_json::Value,
    parents: &[PathSegment<'_>],
    leaf: PathSegment<'_>,
    full_path: &[PathSegment<'_>],
    null_parent: NullParent,
) -> Result<Option<&'a mut serde_json::Value>> {
    let mut current = root;
    for (idx, &seg) in parents.iter().enumerate() {
        if current.is_null() {
            match null_parent {
                NullParent::Replace => *current = default_container_for(seg),
                NullParent::Preserve => return Ok(None),
                NullParent::Error => {}
            }
        }
        let next = parents.get(idx + 1).copied().unwrap_or(leaf);
        match seg {
            PathSegment::Key(key) => {
                let obj = current.as_object_mut().ok_or_else(|| {
                    anyhow::anyhow!(
                        "expected JSON object while setting path '{}'",
                        format_segments(full_path)
                    )
                })?;
                current = obj
                    .entry(key.to_string())
                    .or_insert_with(|| default_container_for(next));
            }
            PathSegment::Index(i) => {
                let arr = current.as_array_mut().ok_or_else(|| {
                    anyhow::anyhow!(
                        "expected JSON array while setting path '{}'",
                        format_segments(full_path)
                    )
                })?;
                if arr.len() <= i {
                    arr.resize(i + 1, serde_json::Value::Null);
                    arr[i] = default_container_for(next);
                } else if arr[i].is_null() {
                    if matches!(null_parent, NullParent::Preserve) {
                        return Ok(None);
                    }
                    arr[i] = default_container_for(next);
                }
                current = &mut arr[i];
            }
        }
    }
    if current.is_null() {
        match null_parent {
            NullParent::Replace => *current = default_container_for(leaf),
            NullParent::Preserve => return Ok(None),
            NullParent::Error => {}
        }
    }
    Ok(Some(current))
}

/// Set a JSON value at a mixed object-key / array-index path, creating intermediate
/// objects and growing arrays as needed (and replacing any `null` intermediate parent
/// with `{}` or `[]`). Overwrites any existing value at the leaf so CLI flags overlay
/// `--file` input.
#[allow(dead_code)]
pub fn set_json_path_segments(
    root: &mut serde_json::Value,
    path: &[PathSegment<'_>],
    value: serde_json::Value,
) -> Result<()> {
    let Some((&leaf, parents)) = path.split_last() else {
        *root = value;
        return Ok(());
    };
    let Some(parent) = descend_segments_mut(root, parents, leaf, path, NullParent::Replace)? else {
        return Ok(());
    };
    match leaf {
        PathSegment::Key(key) => {
            let obj = parent.as_object_mut().ok_or_else(|| {
                anyhow::anyhow!(
                    "expected JSON object while setting path '{}'",
                    format_segments(path)
                )
            })?;
            obj.insert(key.to_string(), value);
        }
        PathSegment::Index(i) => {
            let arr = parent.as_array_mut().ok_or_else(|| {
                anyhow::anyhow!(
                    "expected JSON array while setting path '{}'",
                    format_segments(path)
                )
            })?;
            if arr.len() <= i {
                arr.resize(i + 1, serde_json::Value::Null);
            }
            arr[i] = value;
        }
    }
    Ok(())
}

/// Set a JSON value at a mixed object-key / array-index path only if no value is
/// already present there (preserving explicit values from `--file`).
#[allow(dead_code)]
pub fn set_json_path_default_segments(
    root: &mut serde_json::Value,
    path: &[PathSegment<'_>],
    value: serde_json::Value,
) -> Result<()> {
    set_json_path_default_segments_inner(root, path, value, false)
}

/// Like `set_json_path_default_segments`, but preserves an explicit `null` on
/// any ancestor along `path`.
#[allow(dead_code)]
pub fn set_json_path_default_segments_unless_null(
    root: &mut serde_json::Value,
    path: &[PathSegment<'_>],
    value: serde_json::Value,
) -> Result<()> {
    set_json_path_default_segments_inner(root, path, value, true)
}

#[allow(dead_code)]
fn set_json_path_default_segments_inner(
    root: &mut serde_json::Value,
    path: &[PathSegment<'_>],
    value: serde_json::Value,
    preserve_null: bool,
) -> Result<()> {
    let Some((&leaf, parents)) = path.split_last() else {
        if root.is_null() {
            *root = value;
        }
        return Ok(());
    };
    let null_parent = if preserve_null {
        NullParent::Preserve
    } else {
        NullParent::Error
    };
    let Some(parent) = descend_segments_mut(root, parents, leaf, path, null_parent)? else {
        return Ok(());
    };
    match leaf {
        PathSegment::Key(key) => {
            let obj = parent.as_object_mut().ok_or_else(|| {
                anyhow::anyhow!(
                    "expected JSON object while setting path '{}'",
                    format_segments(path)
                )
            })?;
            obj.entry(key.to_string()).or_insert(value);
        }
        PathSegment::Index(i) => {
            let arr = parent.as_array_mut().ok_or_else(|| {
                anyhow::anyhow!(
                    "expected JSON array while setting path '{}'",
                    format_segments(path)
                )
            })?;
            if arr.len() <= i {
                arr.resize(i + 1, serde_json::Value::Null);
                arr[i] = value;
            } else if arr[i].is_null() && !preserve_null {
                arr[i] = value;
            }
        }
    }
    Ok(())
}

/// Read all bytes from stdin (or the virtual stdin buffer in `browser` WASM builds).
pub fn read_stdin_bytes() -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    #[cfg(feature = "browser")]
    crate::browser_io::stdin_cursor().read_to_end(&mut buf)?;
    #[cfg(not(feature = "browser"))]
    std::io::stdin().read_to_end(&mut buf)?;
    Ok(buf)
}

/// Read a UTF-8 string from stdin (or the virtual stdin buffer in `browser` WASM builds).
pub fn read_stdin_to_string(err_context: &str) -> Result<String> {
    #[cfg(feature = "browser")]
    {
        read_to_string(crate::browser_io::stdin_cursor(), err_context)
    }
    #[cfg(not(feature = "browser"))]
    {
        read_to_string(std::io::stdin().lock(), err_context)
    }
}

/// Cross-target async sleep (`tokio::time::sleep` on native/WASI, JS `setTimeout` in browser WASM).
pub async fn sleep(duration: std::time::Duration) {
    #[cfg(feature = "browser")]
    {
        crate::browser_io::sleep(duration).await;
    }
    #[cfg(not(feature = "browser"))]
    {
        tokio::time::sleep(duration).await;
    }
}

/// Cross-target monotonic elapsed timer (`std::time::Instant` on native/WASI,
/// `performance.now()` / `Date.now()` in browser WASM where `Instant::now()` traps).
#[derive(Clone, Copy, Debug)]
pub struct ElapsedTimer {
    #[cfg(not(feature = "browser"))]
    started: std::time::Instant,
    #[cfg(feature = "browser")]
    started_ms: f64,
}

impl ElapsedTimer {
    pub fn start() -> Self {
        Self {
            #[cfg(not(feature = "browser"))]
            started: std::time::Instant::now(),
            #[cfg(feature = "browser")]
            started_ms: crate::browser_io::monotonic_now_ms(),
        }
    }

    pub fn elapsed(&self) -> std::time::Duration {
        #[cfg(not(feature = "browser"))]
        {
            self.started.elapsed()
        }
        #[cfg(feature = "browser")]
        {
            let delta_ms = (crate::browser_io::monotonic_now_ms() - self.started_ms).max(0.0);
            std::time::Duration::from_millis(delta_ms as u64)
        }
    }
}

// ---- JSON diff helpers ----

/// Read-only server-managed fields that are stripped before diffing a monitor.
pub const READONLY_MONITOR_FIELDS: &[&str] = &[
    "id",
    "created",
    "created_at",
    "modified",
    "deleted",
    "overall_state",
    "overall_state_modified",
    "creator",
    "org_id",
    "matching_downtimes",
];

/// The type of change in a [`DiffEntry`].
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ChangeKind {
    /// Field is present in the candidate but not in the live monitor.
    Added,
    /// Field is present in the live monitor but not in the candidate.
    Removed,
    /// Field is present in both but with different values.
    Modified,
}

/// A single change record produced by [`diff_json`].
#[derive(Debug, Serialize, PartialEq)]
pub struct DiffEntry {
    /// Dot-notation path to the changed field (e.g. `"options.thresholds.critical"`).
    pub path: String,
    /// Type of change.
    pub change: ChangeKind,
    /// Value in `before` (live). `None` for [`ChangeKind::Added`] entries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    /// Value in `after` (candidate). `None` for [`ChangeKind::Removed`] entries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
}

/// Read-only server-managed fields that are stripped before diffing a workflow.
pub const READONLY_WORKFLOW_FIELDS: &[&str] = &[
    "data.id",
    "data.type",
    "data.attributes.action_id",
    "data.attributes.actionId",
    "data.attributes.created_at",
    "data.attributes.createdAt",
    "data.attributes.created_by",
    "data.attributes.createdBy",
    "data.attributes.modified_at",
    "data.attributes.modifiedAt",
    "data.attributes.updated_at",
    "data.attributes.updatedAt",
    "data.attributes.updated_by",
    "data.attributes.updatedBy",
];

/// Read-only server-managed fields that are stripped before diffing a dashboard.
pub const READONLY_DASHBOARD_FIELDS: &[&str] = &[
    "id",
    "url",
    "author_handle",
    "author_name",
    "created_at",
    "modified_at",
    "deleted",
];

/// Read-only server-managed fields that are stripped before diffing an SLO.
pub const READONLY_SLO_FIELDS: &[&str] = &[
    "id",
    "created_at",
    "modified_at",
    "creator",
    "overall_status",
    "overall_status_modified",
];

/// Read-only server-managed fields that are stripped before diffing an observability pipeline.
pub const READONLY_OBS_PIPELINE_FIELDS: &[&str] = &[
    "data.id",
    "data.type",
    "data.attributes.created_at",
    "data.attributes.createdAt",
    "data.attributes.created_by",
    "data.attributes.createdBy",
    "data.attributes.modified_at",
    "data.attributes.modifiedAt",
    "data.attributes.updated_at",
    "data.attributes.updatedAt",
    "data.attributes.updated_by",
    "data.attributes.updatedBy",
];

/// Options for diffing a live resource against a candidate JSON value.
pub struct ResourceDiffOptions<'a> {
    pub update_command: &'a str,
    pub resource_kind: &'a str,
    pub resource_id: &'a str,
    pub readonly_paths: &'a [&'a str],
    pub only: &'a [String],
    pub ignore: &'a [String],
    pub live_root: Option<&'a str>,
    pub candidate_root: Option<&'a str>,
    pub removed_entries_next_action: Option<&'a str>,
    pub no_changes_message: Option<String>,
}

impl<'a> ResourceDiffOptions<'a> {
    pub fn new(update_command: &'a str, resource_kind: &'a str, resource_id: &'a str) -> Self {
        Self {
            update_command,
            resource_kind,
            resource_id,
            readonly_paths: &[],
            only: &[],
            ignore: &[],
            live_root: None,
            candidate_root: None,
            removed_entries_next_action: None,
            no_changes_message: None,
        }
    }
}

/// Remove `readonly` keys at dotted paths and recursively drop `null`-valued
/// keys so that absent fields and explicit `null`s compare equal.
pub fn normalize_for_diff(v: &mut Value, readonly: &[&str]) {
    for key in readonly {
        remove_path(v, key);
    }
    drop_null_object_fields(v);
}

fn remove_path(v: &mut Value, path: &str) {
    let parts: Vec<&str> = path.split('.').filter(|part| !part.is_empty()).collect();
    remove_path_parts(v, &parts);
}

fn remove_path_parts(v: &mut Value, parts: &[&str]) {
    if parts.is_empty() {
        return;
    }

    if let Value::Object(map) = v {
        if parts.len() == 1 {
            map.remove(parts[0]);
        } else if let Some(child) = map.get_mut(parts[0]) {
            remove_path_parts(child, &parts[1..]);
        }
    }
}

fn drop_null_object_fields(v: &mut Value) {
    if let Value::Object(map) = v {
        let keys: Vec<String> = map.keys().cloned().collect();
        for key in keys {
            if map[&key].is_null() {
                map.remove(&key);
            } else {
                drop_null_object_fields(map.get_mut(&key).unwrap());
            }
        }
    }
}

/// Diff a live resource and candidate using common pup resource-diff rules.
pub fn diff_resource_values(
    live: &Value,
    candidate: &Value,
    options: &ResourceDiffOptions<'_>,
) -> Result<Vec<DiffEntry>> {
    let mut live = select_diff_root(live, options.live_root, "live")?;
    let mut candidate = select_diff_root(candidate, options.candidate_root, "candidate")?;
    normalize_for_diff(&mut live, options.readonly_paths);
    normalize_for_diff(&mut candidate, options.readonly_paths);
    Ok(scope_diff(
        diff_json(&live, &candidate),
        options.only,
        options.ignore,
    ))
}

fn select_diff_root(value: &Value, root: Option<&str>, label: &str) -> Result<Value> {
    let Some(path) = root else {
        return Ok(value.clone());
    };

    let mut current = value;
    for part in path.split('.').filter(|part| !part.is_empty()) {
        current = current
            .get(part)
            .ok_or_else(|| anyhow::anyhow!("{label} JSON does not contain diff root '{path}'"))?;
    }
    Ok(current.clone())
}

/// Diff and print a live resource against a candidate JSON value.
pub fn format_resource_diff(
    cfg: &crate::config::Config,
    live: &Value,
    candidate: &Value,
    options: &ResourceDiffOptions<'_>,
) -> Result<()> {
    let entries = diff_resource_values(live, candidate, options)?;
    let hint = diff_hint(&entries, options);
    let meta = formatter::Metadata {
        next_action: (!entries.is_empty()).then(|| hint.clone()),
        ..Default::default()
    };
    formatter::output_with_meta(cfg, &entries, &meta)?;
    // The in-sync message always goes to stderr. Otherwise the next step is
    // already in the metadata (the envelope, or the stderr metadata block for
    // table/CSV/TSV), except with --no-envelope.
    if entries.is_empty() || crate::output::raw_output_enabled() {
        eprintln!("{hint}");
    }
    Ok(())
}

/// Stderr hint printed after a resource diff: the in-sync message when there
/// are no changes, otherwise what to do next.
fn diff_hint(entries: &[DiffEntry], options: &ResourceDiffOptions<'_>) -> String {
    if entries.is_empty() {
        return options.no_changes_message.clone().unwrap_or_else(|| {
            format!(
                "No changes - {} {} is in sync.",
                options.resource_kind, options.resource_id
            )
        });
    }
    let has_removed = entries.iter().any(|e| e.change == ChangeKind::Removed);
    match options.removed_entries_next_action {
        Some(action) if has_removed => action.to_string(),
        _ => format!("review changes, then run `{}`", options.update_command),
    }
}

/// Recursively compare `before` and `after` as `serde_json::Value`s, building
/// dot-notation change records. Objects recurse; scalars and arrays compare as
/// whole values. Returns entries sorted by path for deterministic output.
pub fn diff_json(before: &Value, after: &Value) -> Vec<DiffEntry> {
    let mut entries = Vec::new();
    diff_json_inner(before, after, String::new(), &mut entries);
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    entries
}

fn diff_json_inner(before: &Value, after: &Value, prefix: String, out: &mut Vec<DiffEntry>) {
    match (before, after) {
        (Value::Object(b_map), Value::Object(a_map)) => {
            // Union of all keys across both objects
            let mut keys: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
            for k in b_map.keys() {
                keys.insert(k.as_str());
            }
            for k in a_map.keys() {
                keys.insert(k.as_str());
            }
            for key in keys {
                let child_path = if prefix.is_empty() {
                    key.to_string()
                } else {
                    format!("{prefix}.{key}")
                };
                match (b_map.get(key), a_map.get(key)) {
                    (Some(b_val), Some(a_val)) => {
                        diff_json_inner(b_val, a_val, child_path, out);
                    }
                    (None, Some(a_val)) => out.push(DiffEntry {
                        path: child_path,
                        change: ChangeKind::Added,
                        before: None,
                        after: Some(a_val.clone()),
                    }),
                    (Some(b_val), None) => out.push(DiffEntry {
                        path: child_path,
                        change: ChangeKind::Removed,
                        before: Some(b_val.clone()),
                        after: None,
                    }),
                    (None, None) => unreachable!(),
                }
            }
        }
        _ => {
            if before != after {
                out.push(DiffEntry {
                    path: prefix,
                    change: ChangeKind::Modified,
                    before: Some(before.clone()),
                    after: Some(after.clone()),
                });
            }
        }
    }
}

/// Filter a list of [`DiffEntry`]s by path prefix.
///
/// - If `only` is non-empty, keep only entries whose path equals or starts
///   with one of the `only` values (prefix match: `"options.thresholds"` matches
///   `"options.thresholds"` and `"options.thresholds.critical"`).
/// - Drop entries whose path equals or starts with any value in `ignore`.
/// - Empty slices are no-ops.
pub fn scope_diff(entries: Vec<DiffEntry>, only: &[String], ignore: &[String]) -> Vec<DiffEntry> {
    // Returns true when `path` equals `filter` exactly or is a sub-path of it
    // (i.e. starts with `filter.`). The dot-suffix check prevents "option" from
    // accidentally matching "options.thresholds".
    fn path_matches(path: &str, filter: &str) -> bool {
        path == filter
            || (path.starts_with(filter) && path.as_bytes().get(filter.len()) == Some(&b'.'))
    }

    entries
        .into_iter()
        .filter(|e| {
            if !only.is_empty() && !only.iter().any(|f| path_matches(&e.path, f)) {
                return false;
            }
            if !ignore.is_empty() && ignore.iter().any(|f| path_matches(&e.path, f)) {
                return false;
            }
            true
        })
        .collect()
}

/// Parses a UUID string, returning a descriptive error if invalid.
pub fn parse_uuid(id: &str, label: &str) -> anyhow::Result<uuid::Uuid> {
    uuid::Uuid::parse_str(id).map_err(|e| anyhow::anyhow!("invalid {label} UUID '{id}': {e}"))
}

/// Parse a compute string like "count", "avg(@duration)", "percentile(@duration, 99)"
/// into a (function_name, Option<metric>) pair as raw strings.
pub(crate) fn parse_compute_raw(input: &str) -> Result<(String, Option<String>)> {
    let input = input.trim();
    if input.is_empty() {
        bail!("--compute is required");
    }

    // Simple aggregations without a metric
    if input == "count" {
        return Ok(("count".into(), None));
    }

    // func(@field) pattern
    if let Some(paren) = input.find('(') {
        let func = &input[..paren];
        let rest = input[paren + 1..].trim_end_matches(')').trim();

        // Handle percentile(@field, N)
        if func == "percentile" {
            let parts: Vec<&str> = rest.splitn(2, ',').collect();
            if parts.len() != 2 {
                bail!("percentile requires field and value: percentile(@duration, 99)");
            }
            let metric = parts[0].trim().to_string();
            let pct: u32 = parts[1]
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid percentile value: {}", parts[1].trim()))?;
            let agg_name = match pct {
                75 => "pc75",
                90 => "pc90",
                95 => "pc95",
                98 => "pc98",
                99 => "pc99",
                _ => bail!("unsupported percentile: {pct} (supported: 75, 90, 95, 98, 99)"),
            };
            return Ok((agg_name.into(), Some(metric)));
        }

        let metric = rest.to_string();
        let agg_name = match func {
            "avg" | "sum" | "min" | "max" | "median" | "cardinality" => func.to_string(),
            "count" => bail!("count does not accept a field argument; use just 'count'"),
            _ => bail!("unknown aggregation function: {func}"),
        };
        return Ok((agg_name, Some(metric)));
    }

    bail!(
        "invalid --compute format: {input:?}\n\
         Expected: count, avg(@duration), sum(@duration), percentile(@duration, 99), etc."
    )
}

/// Percent-encode a string for safe use in URL paths and query values.
///
/// Unreserved characters (RFC 3986 §2.3) — `A-Z a-z 0-9 - _ . ~` — are
/// passed through; every other byte is encoded as `%XX`.  Spaces become
/// `%20`, not `+`.
///
/// The implementation is intentionally hand-rolled rather than pulling in the
/// `percent-encoding` crate: that crate is only a transitive dependency (via
/// `url`/`reqwest`) and its `AsciiSet` API requires more boilerplate than this
/// 8-line loop for the single RFC 3986 unreserved-character set we need.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_yes_no_and_eof() {
        for (input, expected) in [
            ("yes\n", true),
            (" yes \n", true),
            ("no\n", false),
            ("YES\n", false),
            ("", false),
        ] {
            assert_eq!(
                confirm_from(std::io::Cursor::new(input), "Delete resource?").unwrap(),
                expected
            );
        }
    }

    #[test]
    fn confirm_read_error() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("read failed"))
            }
        }
        impl BufRead for Broken {
            fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
                Err(std::io::Error::other("read failed"))
            }
            fn consume(&mut self, _: usize) {}
        }
        assert!(confirm_from(Broken, "Delete resource?")
            .unwrap_err()
            .to_string()
            .contains("read failed"));
    }

    #[tokio::test]
    async fn confirm_auto_approve_never_reads_stdin() {
        let _lock = crate::test_support::lock_env().await;
        let mut cfg = crate::test_support::test_config("http://localhost");
        cfg.auto_approve = true;
        assert!(confirm_destructive(&cfg, "Delete resource?").unwrap());
        crate::test_support::cleanup_env();
    }

    #[test]
    fn test_now() {
        let ms = parse_time_to_unix_millis("now").unwrap();
        let diff = (Utc::now().timestamp() * 1000 - ms).abs();
        assert!(diff < 2000, "now should be within 2s: diff={diff}ms");
    }

    #[test]
    fn test_now_case_insensitive() {
        assert!(parse_time_to_unix_millis("NOW").is_ok());
        assert!(parse_time_to_unix_millis("Now").is_ok());
    }

    #[test]
    fn test_mcp_compatible_relative_time() {
        for input in ["now-24h", "NOW-24H"] {
            let ms = parse_time_to_unix_millis(input).unwrap();
            let expected = (Utc::now().timestamp() - 24 * 3600) * 1000;
            assert!((ms - expected).abs() < 2000, "unexpected value for {input}");
        }
    }

    #[test]
    fn test_invalid_mcp_compatible_relative_time() {
        for input in ["now-", "now--1h", "now-yesterday"] {
            let err = parse_time_to_unix_millis(input).unwrap_err();
            assert!(
                err.to_string().contains("unable to parse time"),
                "unexpected error for {input}: {err}"
            );
        }
    }

    #[test]
    fn test_relative_short() {
        let ms = parse_time_to_unix_millis("1h").unwrap();
        let expected = (Utc::now().timestamp() - 3600) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_relative_long() {
        let ms = parse_time_to_unix_millis("5minutes").unwrap();
        let expected = (Utc::now().timestamp() - 300) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_relative_with_spaces() {
        let ms = parse_time_to_unix_millis("5 minutes").unwrap();
        let expected = (Utc::now().timestamp() - 300) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_relative_with_minus() {
        let ms = parse_time_to_unix_millis("-30m").unwrap();
        let expected = (Utc::now().timestamp() - 1800) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_unix_timestamp() {
        let ms = parse_time_to_unix_millis("1700000000000").unwrap();
        assert_eq!(ms, 1700000000000);
    }

    #[test]
    fn test_unix_timestamp_seconds_are_expanded_to_millis() {
        let ms = parse_time_to_unix_millis("1707048000").unwrap();
        assert_eq!(ms, 1707048000000);
    }

    #[test]
    fn test_unix_timestamp_milliseconds_are_preserved() {
        let ms = parse_time_to_unix_millis("1707048000000").unwrap();
        assert_eq!(ms, 1707048000000);
    }

    #[test]
    fn test_rfc3339() {
        let ms = parse_time_to_unix_millis("2024-01-01T00:00:00Z").unwrap();
        assert_eq!(ms, 1704067200000);
    }

    #[test]
    fn test_calendar_month() {
        let ms = parse_time_to_unix_millis("2024-01").unwrap();
        assert_eq!(ms, 1704067200000);
    }

    #[test]
    fn test_calendar_date() {
        let ms = parse_time_to_unix_millis("2024-01-31").unwrap();
        assert_eq!(ms, 1706659200000);
    }

    #[test]
    fn test_calendar_hour() {
        let ms = parse_time_to_unix_millis("2024-01-31T12").unwrap();
        assert_eq!(ms, 1706702400000);
    }

    #[test]
    fn test_calendar_hour_invalid() {
        for input in [
            "2024-01-31T24",
            "2024-01-31T1",
            "2024-02-30T12",
            "2024-01-31Txx",
        ] {
            let err = parse_time_to_unix_millis(input).unwrap_err().to_string();
            assert!(
                err.contains("unable to parse time") && err.contains("YYYY-MM-DDThh"),
                "unexpected error for {input}: {err}"
            );
        }
    }

    #[test]
    fn test_thirteen_char_relative_time_still_parses() {
        let ms = parse_time_to_unix_millis("12345 minutes").unwrap();
        let expected = (Utc::now().timestamp() - 12345 * 60) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_invalid() {
        assert!(parse_time_to_unix_millis("invalid").is_err());
        assert!(parse_time_to_unix_millis("").is_err());
    }

    #[test]
    fn test_parse_time_to_datetime_relative() {
        let dt = parse_time_to_datetime("1h").unwrap();
        let expected = Utc::now().timestamp() - 3600;
        assert!((dt.timestamp() - expected).abs() < 2);
    }

    #[test]
    fn test_parse_time_to_datetime_long_form() {
        let dt = parse_time_to_datetime("2hours").unwrap();
        let expected = Utc::now().timestamp() - 7200;
        assert!((dt.timestamp() - expected).abs() < 2);
    }

    #[test]
    fn test_parse_time_to_datetime_unix_millis() {
        let dt = parse_time_to_datetime("1700000000000").unwrap();
        assert_eq!(dt.timestamp_millis(), 1700000000000);
    }

    #[test]
    fn test_parse_time_to_datetime_rfc3339() {
        let dt = parse_time_to_datetime("2024-01-01T00:00:00Z").unwrap();
        assert_eq!(dt.timestamp_millis(), 1704067200000);
    }

    #[test]
    fn test_parse_time_to_datetime_calendar_date() {
        let dt = parse_time_to_datetime("2024-01-01").unwrap();
        assert_eq!(dt.timestamp_millis(), 1704067200000);
    }

    #[test]
    fn test_parse_time_to_datetime_calendar_hour() {
        let dt = parse_time_to_datetime("2026-11-01T12").unwrap();
        assert_eq!(dt.to_rfc3339(), "2026-11-01T12:00:00+00:00");
    }

    #[test]
    fn test_parse_time_to_unix_calendar_hour() {
        let secs = parse_time_to_unix("2026-11-01T12").unwrap();
        assert_eq!(secs, 1793534400);
    }

    #[test]
    fn test_parse_time_to_datetime_invalid_calendar_date() {
        let err = parse_time_to_datetime("2024-02-30").unwrap_err();
        assert!(err.to_string().contains("unable to parse time"));
    }

    #[test]
    fn test_parse_time_to_datetime_invalid_input() {
        let err = parse_time_to_datetime("not-a-time").unwrap_err();
        assert!(err.to_string().contains("unable to parse time"));
    }

    #[test]
    fn test_parse_time_to_datetime_empty() {
        assert!(parse_time_to_datetime("").is_err());
    }

    #[test]
    fn test_parse_time_to_unix_returns_seconds() {
        let secs = parse_time_to_unix("1700000000000").unwrap();
        assert_eq!(secs, 1700000000);
    }

    #[test]
    fn test_parse_time_to_unix_now() {
        let secs = parse_time_to_unix("now").unwrap();
        let expected = Utc::now().timestamp();
        assert!((secs - expected).abs() < 2);
    }

    #[test]
    fn test_relative_days() {
        let ms = parse_time_to_unix_millis("7d").unwrap();
        let expected = (Utc::now().timestamp() - 7 * 86400) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_relative_weeks() {
        let ms = parse_time_to_unix_millis("1w").unwrap();
        let expected = (Utc::now().timestamp() - 7 * 86400) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_relative_seconds() {
        let ms = parse_time_to_unix_millis("30s").unwrap();
        let expected = (Utc::now().timestamp() - 30) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_relative_long_hours() {
        let ms = parse_time_to_unix_millis("2hours").unwrap();
        let expected = (Utc::now().timestamp() - 7200) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_relative_long_days() {
        let ms = parse_time_to_unix_millis("3days").unwrap();
        let expected = (Utc::now().timestamp() - 3 * 86400) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_relative_long_weeks() {
        let ms = parse_time_to_unix_millis("1week").unwrap();
        let expected = (Utc::now().timestamp() - 7 * 86400) * 1000;
        assert!((ms - expected).abs() < 2000);
    }

    #[test]
    fn test_percent_encode_unreserved_passthrough() {
        // RFC 3986 §2.3 unreserved characters must not be encoded.
        assert_eq!(percent_encode("abc"), "abc");
        assert_eq!(percent_encode("foo.bar"), "foo.bar");
        assert_eq!(percent_encode("foo-bar_baz"), "foo-bar_baz");
        assert_eq!(percent_encode("UPPER"), "UPPER");
        assert_eq!(percent_encode("123"), "123");
        assert_eq!(percent_encode("foo~bar"), "foo~bar"); // tilde is unreserved
    }

    #[test]
    fn test_percent_encode_special_chars() {
        assert_eq!(percent_encode("env:prod"), "env%3Aprod");
        assert_eq!(percent_encode("k8s cluster"), "k8s%20cluster");
        assert_eq!(percent_encode("a&b=c"), "a%26b%3Dc");
        assert_eq!(percent_encode("path/value"), "path%2Fvalue");
    }

    #[test]
    fn test_percent_encode_empty() {
        assert_eq!(percent_encode(""), "");
    }

    #[test]
    fn test_percent_encode_multibyte_utf8() {
        // Multi-byte UTF-8 characters must be encoded byte-by-byte per RFC 3986.
        // "é" is 0xC3 0xA9 in UTF-8.
        assert_eq!(percent_encode("café"), "caf%C3%A9");
    }

    #[test]
    fn test_duration_10m() {
        assert_eq!(parse_duration_to_millis("10m").unwrap(), 600_000);
    }

    #[test]
    fn test_duration_1h() {
        assert_eq!(parse_duration_to_millis("1h").unwrap(), 3_600_000);
    }

    #[test]
    fn test_duration_30s() {
        assert_eq!(parse_duration_to_millis("30s").unwrap(), 30_000);
    }

    #[test]
    fn test_duration_7d() {
        assert_eq!(parse_duration_to_millis("7d").unwrap(), 604_800_000);
    }

    #[test]
    fn test_duration_5minutes() {
        assert_eq!(parse_duration_to_millis("5minutes").unwrap(), 300_000);
    }

    #[test]
    fn test_duration_now() {
        assert_eq!(parse_duration_to_millis("now").unwrap(), 0);
    }

    #[test]
    fn test_parse_compute_count() {
        let (aggregation, metric) = parse_compute_raw("count").unwrap();
        assert_eq!(aggregation, "count");
        assert!(metric.is_none());
    }

    #[test]
    fn test_parse_compute_avg() {
        let (aggregation, metric) = parse_compute_raw("avg(@duration)").unwrap();
        assert_eq!(aggregation, "avg");
        assert_eq!(metric.unwrap(), "@duration");
    }

    #[test]
    fn test_parse_compute_sum() {
        let (aggregation, metric) = parse_compute_raw("sum(@duration)").unwrap();
        assert_eq!(aggregation, "sum");
        assert_eq!(metric.unwrap(), "@duration");
    }

    #[test]
    fn test_parse_compute_min() {
        let (aggregation, metric) = parse_compute_raw("min(@duration)").unwrap();
        assert_eq!(aggregation, "min");
        assert_eq!(metric.unwrap(), "@duration");
    }

    #[test]
    fn test_parse_compute_max() {
        let (aggregation, metric) = parse_compute_raw("max(@duration)").unwrap();
        assert_eq!(aggregation, "max");
        assert_eq!(metric.unwrap(), "@duration");
    }

    #[test]
    fn test_parse_compute_median() {
        let (aggregation, metric) = parse_compute_raw("median(@duration)").unwrap();
        assert_eq!(aggregation, "median");
        assert_eq!(metric.unwrap(), "@duration");
    }

    #[test]
    fn test_parse_compute_cardinality() {
        let (aggregation, metric) = parse_compute_raw("cardinality(@usr.id)").unwrap();
        assert_eq!(aggregation, "cardinality");
        assert_eq!(metric.unwrap(), "@usr.id");
    }

    #[test]
    fn test_parse_compute_percentile_99() {
        let (aggregation, metric) = parse_compute_raw("percentile(@duration, 99)").unwrap();
        assert_eq!(aggregation, "pc99");
        assert_eq!(metric.unwrap(), "@duration");
    }

    #[test]
    fn test_parse_compute_percentile_95() {
        let (aggregation, metric) = parse_compute_raw("percentile(@duration, 95)").unwrap();
        assert_eq!(aggregation, "pc95");
        assert_eq!(metric.unwrap(), "@duration");
    }

    #[test]
    fn test_parse_compute_percentile_90() {
        let (aggregation, metric) = parse_compute_raw("percentile(@duration, 90)").unwrap();
        assert_eq!(aggregation, "pc90");
        assert_eq!(metric.unwrap(), "@duration");
    }

    #[test]
    fn test_parse_compute_empty() {
        assert!(parse_compute_raw("").is_err());
    }

    #[test]
    fn test_parse_compute_invalid() {
        assert!(parse_compute_raw("invalid").is_err());
    }

    #[test]
    fn test_parse_compute_unknown_function() {
        assert!(parse_compute_raw("foo(@bar)").is_err());
    }

    #[test]
    fn test_parse_compute_unsupported_percentile() {
        assert!(parse_compute_raw("percentile(@duration, 42)").is_err());
    }

    #[test]
    fn test_parse_compute_percentile_missing_value() {
        assert!(parse_compute_raw("percentile(@duration)").is_err());
    }

    #[test]
    fn test_parse_compute_rejects_invalid_count_metric() {
        let err = parse_compute_raw("count(@duration)").unwrap_err();
        assert!(err.to_string().contains("does not accept a field"));
    }

    // ---- diff_json ----

    #[test]
    fn test_diff_hint_in_sync_uses_default_or_custom_message() {
        let mut options = ResourceDiffOptions::new("pup x update", "monitor", "42");
        assert_eq!(
            diff_hint(&[], &options),
            "No changes - monitor 42 is in sync."
        );
        options.no_changes_message = Some("custom".into());
        assert_eq!(diff_hint(&[], &options), "custom");
    }

    #[test]
    fn test_diff_hint_points_at_update_command() {
        let mut options = ResourceDiffOptions::new("pup x update", "monitor", "42");
        options.removed_entries_next_action = Some("removed entries are not deleted");
        let entries = diff_json(&serde_json::json!({"a": 1}), &serde_json::json!({"a": 2}));
        assert_eq!(
            diff_hint(&entries, &options),
            "review changes, then run `pup x update`"
        );
    }

    #[test]
    fn test_diff_hint_warns_when_entries_are_removed() {
        let mut options = ResourceDiffOptions::new("pup x update", "monitor", "42");
        let entries = diff_json(&serde_json::json!({"a": 1}), &serde_json::json!({}));
        assert_eq!(
            diff_hint(&entries, &options),
            "review changes, then run `pup x update`"
        );
        options.removed_entries_next_action = Some("removed entries are not deleted");
        assert_eq!(
            diff_hint(&entries, &options),
            "removed entries are not deleted"
        );
    }

    #[test]
    fn test_diff_json_identical() {
        let v: Value = serde_json::json!({"name": "cpu", "query": "avg:system.cpu.user{*} > 90"});
        assert!(diff_json(&v, &v).is_empty());
    }

    #[test]
    fn test_diff_json_modified_scalar() {
        let before = serde_json::json!({"options": {"thresholds": {"critical": 90}}});
        let after = serde_json::json!({"options": {"thresholds": {"critical": 95}}});
        let entries = diff_json(&before, &after);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "options.thresholds.critical");
        assert_eq!(entries[0].change, ChangeKind::Modified);
        assert_eq!(entries[0].before, Some(serde_json::json!(90)));
        assert_eq!(entries[0].after, Some(serde_json::json!(95)));
    }

    #[test]
    fn test_diff_json_added_field() {
        let before = serde_json::json!({"name": "cpu"});
        let after = serde_json::json!({"name": "cpu", "message": "alert!"});
        let entries = diff_json(&before, &after);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "message");
        assert_eq!(entries[0].change, ChangeKind::Added);
        assert_eq!(entries[0].before, None);
        assert_eq!(entries[0].after, Some(serde_json::json!("alert!")));
    }

    #[test]
    fn test_diff_json_removed_field() {
        let before = serde_json::json!({"name": "cpu", "message": "alert!"});
        let after = serde_json::json!({"name": "cpu"});
        let entries = diff_json(&before, &after);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "message");
        assert_eq!(entries[0].change, ChangeKind::Removed);
        assert_eq!(entries[0].before, Some(serde_json::json!("alert!")));
        assert_eq!(entries[0].after, None);
    }

    #[test]
    fn test_diff_json_sorted_paths() {
        let before = serde_json::json!({"z": 1, "a": 1, "m": 1});
        let after = serde_json::json!({"z": 2, "a": 2, "m": 2});
        let entries = diff_json(&before, &after);
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["a", "m", "z"]);
    }

    #[test]
    fn test_diff_json_array_compared_whole() {
        let before = serde_json::json!({"tags": ["env:prod", "team:backend"]});
        let after = serde_json::json!({"tags": ["team:backend", "env:prod"]});
        let entries = diff_json(&before, &after);
        // Arrays are compared as whole values; reordered tags → modified
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "tags");
        assert_eq!(entries[0].change, ChangeKind::Modified);
    }

    // ---- normalize_for_diff ----

    #[test]
    fn test_normalize_strips_readonly_fields() {
        let mut v = serde_json::json!({
            "id": 12345,
            "name": "cpu",
            "created": "2024-01-01",
            "overall_state": "OK",
            "org_id": 999,
        });
        normalize_for_diff(&mut v, READONLY_MONITOR_FIELDS);
        let obj = v.as_object().unwrap();
        assert!(!obj.contains_key("id"));
        assert!(!obj.contains_key("created"));
        assert!(!obj.contains_key("overall_state"));
        assert!(!obj.contains_key("org_id"));
        assert!(obj.contains_key("name"));
    }

    #[test]
    fn test_normalize_strips_nested_readonly_fields() {
        let mut v = serde_json::json!({
            "data": {
                "id": "wf-1",
                "type": "workflows",
                "attributes": {
                    "action_id": "wf-1",
                    "name": "Deploy",
                    "updatedAt": "2024-01-02T00:00:00Z"
                }
            }
        });
        normalize_for_diff(&mut v, READONLY_WORKFLOW_FIELDS);
        assert!(v.pointer("/data/id").is_none());
        assert!(v.pointer("/data/type").is_none());
        assert!(v.pointer("/data/attributes/action_id").is_none());
        assert!(v.pointer("/data/attributes/updatedAt").is_none());
        assert_eq!(
            v.pointer("/data/attributes/name"),
            Some(&serde_json::json!("Deploy"))
        );
    }

    #[test]
    fn test_normalize_drops_null_values() {
        let mut v = serde_json::json!({"name": "cpu", "message": null, "priority": null});
        normalize_for_diff(&mut v, &[]);
        let obj = v.as_object().unwrap();
        assert!(!obj.contains_key("message"));
        assert!(!obj.contains_key("priority"));
        assert!(obj.contains_key("name"));
    }

    #[test]
    fn test_normalize_absent_and_null_compare_equal() {
        // After normalizing, absent and null fields are both gone → no diff entry
        let mut live = serde_json::json!({"name": "cpu", "priority": null});
        let mut candidate = serde_json::json!({"name": "cpu"});
        normalize_for_diff(&mut live, &[]);
        normalize_for_diff(&mut candidate, &[]);
        assert!(diff_json(&live, &candidate).is_empty());
    }

    #[test]
    fn test_diff_resource_values_uses_roots_and_filters() {
        let live = serde_json::json!({
            "data": {
                "attributes": {
                    "name": "Old",
                    "spec": {"threshold": 1},
                    "updatedAt": "2024-01-01T00:00:00Z"
                }
            }
        });
        let candidate = serde_json::json!({
            "data": {
                "attributes": {
                    "name": "New",
                    "spec": {"threshold": 2}
                }
            }
        });
        let only = vec!["spec".to_string()];
        let readonly = ["updatedAt"];
        let mut options = ResourceDiffOptions::new("test update", "thing", "id");
        options.readonly_paths = &readonly;
        options.only = &only;
        options.live_root = Some("data.attributes");
        options.candidate_root = Some("data.attributes");

        let entries = diff_resource_values(&live, &candidate, &options).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "spec.threshold");
        assert_eq!(entries[0].change, ChangeKind::Modified);
    }

    // ---- scope_diff ----

    // Shorthand for building a Modified DiffEntry in scope_diff tests.
    fn modified(path: &str) -> DiffEntry {
        DiffEntry {
            path: path.into(),
            change: ChangeKind::Modified,
            before: Some(serde_json::json!("a")),
            after: Some(serde_json::json!("b")),
        }
    }

    #[test]
    fn test_scope_diff_empty_filters_noop() {
        let entries = vec![modified("name"), modified("options.thresholds.critical")];
        assert_eq!(scope_diff(entries, &[], &[]).len(), 2);
    }

    #[test]
    fn test_scope_diff_only_prefix() {
        let entries = vec![
            modified("name"),
            modified("options.thresholds.critical"),
            modified("options.thresholds.warning"),
        ];
        let only = vec!["options.thresholds".to_string()];
        let result = scope_diff(entries, &only, &[]);
        assert_eq!(result.len(), 2);
        assert!(result
            .iter()
            .all(|e| e.path.starts_with("options.thresholds")));
    }

    #[test]
    fn test_scope_diff_only_exact_match() {
        let entries = vec![modified("options"), modified("name")];
        let only = vec!["options".to_string()];
        let result = scope_diff(entries, &only, &[]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].path, "options");
    }

    #[test]
    fn test_scope_diff_only_partial_prefix_does_not_match() {
        // "option" (no trailing dot) must NOT match "options.thresholds.critical".
        // The path_matches helper uses a dot-boundary check to prevent this.
        let entries = vec![modified("options.thresholds.critical")];
        let only = vec!["option".to_string()];
        assert!(scope_diff(entries, &only, &[]).is_empty());
    }

    #[test]
    fn test_scope_diff_ignore() {
        let entries = vec![modified("message"), modified("name")];
        let ignore = vec!["message".to_string()];
        let result = scope_diff(entries, &[], &ignore);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].path, "name");
    }

    #[test]
    fn test_scope_diff_ignore_prefix() {
        let entries = vec![modified("options.thresholds.critical"), modified("name")];
        let ignore = vec!["options".to_string()];
        let result = scope_diff(entries, &[], &ignore);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].path, "name");
    }

    #[test]
    fn test_scope_diff_only_and_ignore_combined() {
        let entries = vec![
            modified("options.thresholds.critical"),
            modified("options.thresholds.warning"),
            modified("name"),
        ];
        let only = vec!["options.thresholds".to_string()];
        let ignore = vec!["options.thresholds.warning".to_string()];
        let result = scope_diff(entries, &only, &ignore);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].path, "options.thresholds.critical");
    }

    #[test]
    fn test_read_file_helpers_round_trip_and_missing_error() {
        let dir = crate::test_support::TempDir::new("util_ext_read");
        let file = dir.path().join("sample.json");
        std::fs::write(&file, "{\"ok\":true}").unwrap();
        let path = file.to_str().unwrap();
        assert_eq!(read_file_to_string(path).unwrap(), "{\"ok\":true}");
        assert_eq!(read_file_bytes(path).unwrap(), b"{\"ok\":true}");

        let missing = format!("{path}.does-not-exist");
        assert!(read_file_to_string(&missing).is_err());
        assert!(read_file_bytes(&missing).is_err());
    }

    #[tokio::test]
    async fn test_elapsed_timer_and_sleep_advance() {
        let timer = ElapsedTimer::start();
        sleep(std::time::Duration::from_millis(10)).await;
        assert!(timer.elapsed() >= std::time::Duration::from_millis(5));
    }

    #[test]
    fn test_read_json_file_missing() {
        let result: Result<serde_json::Value> = read_json_file("/tmp/__pup_nonexistent__.json");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("failed to read"));
    }

    #[test]
    fn test_read_json_file_invalid_json() {
        let path = std::env::temp_dir().join("__pup_test_invalid__.json");
        std::fs::write(&path, "not json").unwrap();
        let result: Result<serde_json::Value> = read_json_file(path.to_str().unwrap());
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("failed to parse"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn test_read_json_file_valid() {
        let path = std::env::temp_dir().join("__pup_test_valid__.json");
        std::fs::write(&path, r#"{"name": "test"}"#).unwrap();
        let result: Result<serde_json::Value> = read_json_file(path.to_str().unwrap());
        assert!(result.is_ok());
        assert_eq!(result.unwrap()["name"], "test");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn test_set_json_path_creates_and_overrides() {
        let mut raw = serde_json::json!({"data": {"attributes": {"title": "from-file"}}});
        set_json_path(
            &mut raw,
            &["data", "attributes", "title"],
            serde_json::json!("from-flag"),
        )
        .unwrap();
        set_json_path(
            &mut raw,
            &["data", "filter", "query"],
            serde_json::json!("service:web"),
        )
        .unwrap();
        assert_eq!(raw["data"]["attributes"]["title"], "from-flag");
        assert_eq!(raw["data"]["filter"]["query"], "service:web");
    }

    #[test]
    fn test_set_json_path_default_preserves_existing() {
        let mut raw = serde_json::json!({"data": {"type": "custom"}});
        set_json_path_default(&mut raw, &["data", "type"], serde_json::json!("default")).unwrap();
        set_json_path_default(&mut raw, &["data", "id"], serde_json::json!("abc")).unwrap();
        assert_eq!(raw["data"]["type"], "custom");
        assert_eq!(raw["data"]["id"], "abc");
    }

    #[test]
    fn test_ensure_json_object_creates_and_validates() {
        let mut raw = serde_json::json!({"data": {"id": "123"}});
        ensure_json_object(&mut raw, &["data", "attributes"]).unwrap();
        assert_eq!(raw["data"]["attributes"], serde_json::json!({}));

        let mut bad = serde_json::json!({"data": {"attributes": "not-an-object"}});
        let err = ensure_json_object(&mut bad, &["data", "attributes"]).unwrap_err();
        assert!(err.to_string().contains("data.attributes"));
    }

    #[test]
    fn test_ensure_json_object_or_null_preserves_null_and_creates_missing() {
        let mut with_null = serde_json::json!({"data": {"attributes": null}});
        ensure_json_object_or_null(&mut with_null, &["data", "attributes"]).unwrap();
        assert!(with_null["data"]["attributes"].is_null());

        let mut missing = serde_json::json!({"data": {"id": "123"}});
        ensure_json_object_or_null(&mut missing, &["data", "attributes"]).unwrap();
        assert_eq!(missing["data"]["attributes"], serde_json::json!({}));

        let mut bad = serde_json::json!({"data": {"attributes": "not-an-object"}});
        let err = ensure_json_object_or_null(&mut bad, &["data", "attributes"]).unwrap_err();
        assert!(err.to_string().contains("data.attributes"));
    }

    #[test]
    fn test_set_json_path_default_unless_null_populates_object_and_preserves_null() {
        let mut empty = serde_json::json!({});
        set_json_path_default_unless_null(
            &mut empty,
            &["data", "attributes", "kind"],
            serde_json::json!("custom"),
        )
        .unwrap();
        assert_eq!(empty["data"]["attributes"]["kind"], "custom");

        let mut with_null = serde_json::json!({"data": {"attributes": null}});
        set_json_path_default_unless_null(
            &mut with_null,
            &["data", "attributes", "kind"],
            serde_json::json!("custom"),
        )
        .unwrap();
        assert!(with_null["data"]["attributes"].is_null());

        let mut nested_null = serde_json::json!({"data": {"attributes": null}});
        set_json_path_default_unless_null(
            &mut nested_null,
            &["data", "attributes", "meta", "version"],
            serde_json::json!("v1"),
        )
        .unwrap();
        assert!(nested_null["data"]["attributes"].is_null());

        let mut existing = serde_json::json!({"data": {"attributes": {"kind": "from-file"}}});
        set_json_path_default_unless_null(
            &mut existing,
            &["data", "attributes", "kind"],
            serde_json::json!("custom"),
        )
        .unwrap();
        assert_eq!(existing["data"]["attributes"]["kind"], "from-file");

        let mut null_data = serde_json::json!({"data": null});
        set_json_path_default_unless_null(
            &mut null_data,
            &["data", "type"],
            serde_json::json!("widget"),
        )
        .unwrap();
        set_json_path_default_unless_null(
            &mut null_data,
            &["data", "id"],
            serde_json::json!("w-1"),
        )
        .unwrap();
        assert!(null_data["data"].is_null());

        let mut no_file = serde_json::json!({});
        set_json_path_default_unless_null(
            &mut no_file,
            &["data", "type"],
            serde_json::json!("widget"),
        )
        .unwrap();
        set_json_path_default_unless_null(&mut no_file, &["data", "id"], serde_json::json!("w-1"))
            .unwrap();
        assert_eq!(no_file["data"]["type"], "widget");
        assert_eq!(no_file["data"]["id"], "w-1");
    }

    #[test]
    fn test_set_json_path_replaces_null_intermediate_parent() {
        let mut raw = serde_json::json!({"data": {"attributes": {"filter": null, "other": 1}}});
        set_json_path(
            &mut raw,
            &["data", "attributes", "filter", "query"],
            serde_json::json!("x"),
        )
        .unwrap();
        assert_eq!(
            raw["data"]["attributes"]["filter"],
            serde_json::json!({"query": "x"})
        );
        assert_eq!(raw["data"]["attributes"]["other"], 1);
    }

    #[test]
    fn test_set_json_path_default_variants_do_not_replace_null_parent() {
        let mut raw_default = serde_json::json!({"data": {"attributes": {"filter": null}}});
        let err = set_json_path_default(
            &mut raw_default,
            &["data", "attributes", "filter", "query"],
            serde_json::json!("x"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("data.attributes.filter.query"));
        assert!(raw_default["data"]["attributes"]["filter"].is_null());

        let mut raw_unless_null = serde_json::json!({"data": {"attributes": {"filter": null}}});
        set_json_path_default_unless_null(
            &mut raw_unless_null,
            &["data", "attributes", "filter", "query"],
            serde_json::json!("x"),
        )
        .unwrap();
        assert!(raw_unless_null["data"]["attributes"]["filter"].is_null());
    }

    #[test]
    fn test_set_json_path_non_object_errors() {
        let mut raw = serde_json::json!({"data": "scalar"});
        let err = set_json_path(
            &mut raw,
            &["data", "attributes", "title"],
            serde_json::json!("x"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("data.attributes.title"));
    }

    #[test]
    fn test_set_json_path_segments_creates_and_overlays_arrays() {
        let mut raw = serde_json::json!({"group_by": [{"facet": "@env", "limit": 5}]});
        let path = [
            PathSegment::Key("group_by"),
            PathSegment::Index(0),
            PathSegment::Key("limit"),
        ];
        set_json_path_segments(&mut raw, &path, serde_json::json!(20)).unwrap();
        assert_eq!(raw["group_by"][0]["facet"], "@env");
        assert_eq!(raw["group_by"][0]["limit"], 20);

        let mut empty = serde_json::json!({});
        let const_path = [
            PathSegment::Key("data"),
            PathSegment::Key("group_by"),
            PathSegment::Index(0),
            PathSegment::Key("type"),
        ];
        let limit_path = [
            PathSegment::Key("data"),
            PathSegment::Key("group_by"),
            PathSegment::Index(0),
            PathSegment::Key("limit"),
        ];
        set_json_path_default_segments(&mut empty, &const_path, serde_json::json!("facet"))
            .unwrap();
        set_json_path_segments(&mut empty, &limit_path, serde_json::json!(10)).unwrap();
        assert_eq!(
            empty,
            serde_json::json!({"data": {"group_by": [{"type": "facet", "limit": 10}]}})
        );
    }

    #[test]
    fn test_set_json_path_default_segments_preserves_existing_and_null() {
        let mut existing = serde_json::json!({"group_by": [{"type": "custom"}]});
        let path = [
            PathSegment::Key("group_by"),
            PathSegment::Index(0),
            PathSegment::Key("type"),
        ];
        set_json_path_default_segments(&mut existing, &path, serde_json::json!("facet")).unwrap();
        assert_eq!(existing["group_by"][0]["type"], "custom");

        let mut with_null = serde_json::json!({"data": null});
        let nested_path = [
            PathSegment::Key("data"),
            PathSegment::Key("group_by"),
            PathSegment::Index(0),
            PathSegment::Key("type"),
        ];
        set_json_path_default_segments_unless_null(
            &mut with_null,
            &nested_path,
            serde_json::json!("facet"),
        )
        .unwrap();
        assert!(with_null["data"].is_null());

        let mut bad = serde_json::json!({"group_by": "not-an-array"});
        let err = set_json_path_segments(&mut bad, &path, serde_json::json!("facet")).unwrap_err();
        assert!(err.to_string().contains("group_by.0.type"));
    }

    #[test]
    fn test_set_json_path_segments_replaces_null_intermediate_parents() {
        let mut null_obj = serde_json::json!({"data": null, "other": 1});
        let indexed_path = [
            PathSegment::Key("data"),
            PathSegment::Key("group_by"),
            PathSegment::Index(0),
            PathSegment::Key("limit"),
        ];
        set_json_path_segments(&mut null_obj, &indexed_path, serde_json::json!(20)).unwrap();
        assert_eq!(
            null_obj,
            serde_json::json!({"data": {"group_by": [{"limit": 20}]}, "other": 1})
        );

        let mut null_arr = serde_json::json!({"data": {"group_by": null, "other": 2}});
        set_json_path_segments(&mut null_arr, &indexed_path, serde_json::json!(15)).unwrap();
        assert_eq!(
            null_arr,
            serde_json::json!({"data": {"group_by": [{"limit": 15}], "other": 2}})
        );

        let mut null_leaf_parent = serde_json::json!({"tags": null});
        let arr_leaf_path = [PathSegment::Key("tags"), PathSegment::Index(0)];
        set_json_path_segments(
            &mut null_leaf_parent,
            &arr_leaf_path,
            serde_json::json!("prod"),
        )
        .unwrap();
        assert_eq!(null_leaf_parent, serde_json::json!({"tags": ["prod"]}));

        let mut null_filter = serde_json::json!({"data": {"filter": null, "other": 3}});
        let obj_path = [
            PathSegment::Key("data"),
            PathSegment::Key("filter"),
            PathSegment::Key("query"),
        ];
        set_json_path_segments(&mut null_filter, &obj_path, serde_json::json!("env:prod")).unwrap();
        assert_eq!(
            null_filter,
            serde_json::json!({"data": {"filter": {"query": "env:prod"}, "other": 3}})
        );
    }

    #[test]
    fn test_set_json_path_default_segments_variants_do_not_replace_null_parent() {
        let indexed_path = [
            PathSegment::Key("data"),
            PathSegment::Key("group_by"),
            PathSegment::Index(0),
            PathSegment::Key("limit"),
        ];

        let mut raw_null_obj = serde_json::json!({"data": null});
        let err =
            set_json_path_default_segments(&mut raw_null_obj, &indexed_path, serde_json::json!(10))
                .unwrap_err();
        assert!(err.to_string().contains("data.group_by.0.limit"));
        assert!(raw_null_obj["data"].is_null());

        let mut raw_null_arr = serde_json::json!({"data": {"group_by": null}});
        let err =
            set_json_path_default_segments(&mut raw_null_arr, &indexed_path, serde_json::json!(10))
                .unwrap_err();
        assert!(err.to_string().contains("data.group_by.0.limit"));
        assert!(raw_null_arr["data"]["group_by"].is_null());

        let mut raw_unless_null = serde_json::json!({"data": {"group_by": null}});
        set_json_path_default_segments_unless_null(
            &mut raw_unless_null,
            &indexed_path,
            serde_json::json!(10),
        )
        .unwrap();
        assert!(raw_unless_null["data"]["group_by"].is_null());
    }
}
