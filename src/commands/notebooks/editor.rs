use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::json;

use super::{
    content_operation, document_resource_id, notebook_path, notebook_warnings, raw_client,
    util_ext, App, Config, EditorArgs, Outcome, JSON_MEDIA_TYPE, MARKDOWN_MEDIA_TYPE,
};

const POLL_INTERVAL: Duration = Duration::from_millis(100);
const SAVE_DELAY: Duration = Duration::from_millis(300);
const RETRY_DELAY: Duration = Duration::from_secs(2);
const SAVE_TIMEOUT: Duration = Duration::from_secs(30);

impl App<'_> {
    pub(super) async fn edit_in_editor(&self, args: EditorArgs) -> Result<Outcome> {
        self.ensure_direct_output("editor sessions")?;
        let default_editor = if cfg!(windows) { "notepad" } else { "vi" };
        let editor = std::env::var("EDITOR").unwrap_or_else(|_| default_editor.to_string());
        let mut command = editor_command(&editor)?;
        if !util_ext::confirm_mutation(self.cfg, "Edit notebook in $EDITOR", false)? {
            return Ok(Outcome::Success);
        }

        let mut cfg = self.cfg.clone();
        let stored_oauth =
            cfg.has_bearer_token() && Config::without_credentials()?.access_token.is_none();
        let markdown = self
            .get_markdown(&args.notebook_id, args.section.as_deref())
            .await?;
        let directory = std::env::temp_dir().join(format!("pup-edit-{}", uuid::Uuid::new_v4()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&directory)
            .context("could not create editor directory")?;
        let path = directory.join("notebook.md");
        let result = async {
            std::fs::write(&path, &markdown).context("could not write editor file")?;
            #[cfg(windows)]
            command.env("PUP_EDITOR_FILE", &path);
            #[cfg(not(windows))]
            command.arg(&path);
            let mut child = command
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .kill_on_drop(true)
                .spawn()
                .with_context(|| format!("could not start $EDITOR ({editor})"))?;
            let mut saved = Some(markdown.clone());
            let mut observed = markdown;
            let mut save_at: Option<Instant> = None;
            let mut poll = tokio::time::interval(POLL_INTERVAL);
            poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                let exited = tokio::select! {
                    status = child.wait() => Some(status.context("could not wait for $EDITOR")?),
                    _ = poll.tick() => None,
                };
                // Read by path rather than watching the original inode: editors often
                // save by renaming a new file over the old one.
                let current = match std::fs::read_to_string(&path) {
                    Ok(current) => current,
                    Err(_) if exited.is_none() => {
                        // A save may briefly remove the path or leave incomplete UTF-8.
                        save_at = save_at.map(|deadline| deadline.max(Instant::now() + SAVE_DELAY));
                        continue;
                    }
                    Err(error) => return Err(error).context("could not read final editor file"),
                };
                if current != observed {
                    observed = current;
                    save_at = Some(Instant::now() + SAVE_DELAY);
                }
                let settled = save_at.is_some_and(|deadline| Instant::now() >= deadline);
                if saved.as_deref() != Some(observed.as_str()) && (exited.is_some() || settled) {
                    // Only one write can be in flight. Re-read after it finishes so
                    // saves made during a request, including the final save, are sent next.
                    let save_result = tokio::time::timeout(SAVE_TIMEOUT, async {
                        let result = App { cfg: &cfg, ..*self }
                            .save_editor_markdown(&args, &observed)
                            .await;
                        if stored_oauth
                            && result.as_ref().err().is_some_and(|error| {
                                error
                                    .downcast_ref::<raw_client::HttpError>()
                                    .is_some_and(|error| error.status == 401)
                            })
                        {
                            cfg.access_token = Some(reload_editor_access_token(&cfg).await?);
                            return App { cfg: &cfg, ..*self }
                                .save_editor_markdown(&args, &observed)
                                .await;
                        }
                        result
                    })
                    .await
                    .context("notebook save timed out after 30 seconds")
                    .and_then(|result| result);
                    match save_result {
                        Ok(()) => {
                            saved = Some(observed.clone());
                            save_at = None;
                        }
                        Err(error) if exited.is_none() => {
                            // The server may have applied a write whose acknowledgment
                            // failed. Even reverting to the old text now needs a write.
                            saved = None;
                            eprintln!("warning: notebook sync failed: {error:#}");
                            // Rejected content waits for another edit or the final flush.
                            let retryable =
                                error.downcast_ref::<raw_client::HttpError>().is_some_and(
                                    |error| matches!(error.status, 408 | 429 | 500..=599),
                                ) || error.downcast_ref::<reqwest::Error>().is_some_and(|error| {
                                    error.is_timeout()
                                        || error.is_connect()
                                        || error.is_body()
                                        || error.is_request()
                                }) || error.is::<tokio::time::error::Elapsed>();
                            save_at = retryable.then(|| Instant::now() + RETRY_DELAY);
                        }
                        Err(error) => {
                            return Err(error).context("could not sync final editor changes")
                        }
                    }
                }
                if let Some(status) = exited {
                    if !status.success() {
                        bail!("$EDITOR exited with {status}; pending changes were synced");
                    }
                    return Ok(Outcome::Success);
                }
            }
        }
        .await;

        match result {
            Ok(outcome) => {
                let _ = std::fs::remove_dir_all(&directory);
                Ok(outcome)
            }
            Err(error) => Err(error).with_context(|| {
                format!(
                    "editor session failed; local Markdown retained at {}",
                    path.display()
                )
            }),
        }
    }

    async fn save_editor_markdown(&self, args: &EditorArgs, markdown: &str) -> Result<()> {
        let (method, path, content_type, body) = if let Some(section) = &args.section {
            (
                "POST",
                format!("{}/content", notebook_path(&args.notebook_id)),
                JSON_MEDIA_TYPE,
                serde_json::to_vec(&json!({"operations": [content_operation(
                    "replace", Some(json!({"markdown": markdown})), Some(section)
                )]}))?,
            )
        } else {
            (
                "PATCH",
                notebook_path(&args.notebook_id),
                MARKDOWN_MEDIA_TYPE,
                markdown.as_bytes().to_vec(),
            )
        };
        // The document endpoint accepts the complete exported Markdown, including
        // editable metadata; section writes use the content operation contract.
        let response = self
            .jsonapi_request(method, &path, Some(body), Some(content_type), "notebooks")
            .await?
            .context("the server returned an empty notebook response")?;
        if document_resource_id(&response)? != args.notebook_id {
            bail!("notebook sync response did not match the requested notebook");
        }
        for warning in notebook_warnings(&response) {
            eprintln!("warning: {warning}");
        }
        Ok(())
    }
}

async fn reload_editor_access_token(cfg: &Config) -> Result<String> {
    let load = || {
        crate::commands::auth::with_storage(|store| {
            store.reload_tokens(&cfg.site, cfg.org.as_deref())
        })
    };
    let newer_token = || -> Result<Option<String>> {
        Ok(load()?
            .filter(|tokens| {
                !tokens.is_expired() && Some(&tokens.access_token) != cfg.access_token.as_ref()
            })
            .map(|tokens| tokens.access_token))
    };
    if let Some(token) = newer_token()? {
        return Ok(token);
    }
    if let Err(error) = crate::commands::auth::refresh(cfg).await {
        // Another process may have rotated the refresh token while we waited.
        return newer_token()?.ok_or(error);
    }
    load()?
        .filter(|tokens| !tokens.is_expired())
        .map(|tokens| tokens.access_token)
        .context("no valid stored OAuth token after refresh; run 'pup auth login'")
}

fn editor_command(editor: &str) -> Result<tokio::process::Command> {
    if editor.trim().is_empty() {
        bail!("$EDITOR must not be empty");
    }
    #[cfg(windows)]
    {
        // cmd supports .cmd launchers and Windows quoting/backslashes. Pass the
        // temporary path via the environment rather than interpolating it as code.
        let mut command = tokio::process::Command::new("cmd.exe");
        command
            .args(["/D", "/V:OFF", "/S", "/C"])
            .raw_arg(format!("\"{editor} \"%PUP_EDITOR_FILE%\"\""));
        Ok(command)
    }
    #[cfg(not(windows))]
    {
        let words = shell_words::split(editor).context("invalid $EDITOR command")?;
        let (program, arguments) = words.split_first().context("$EDITOR must not be empty")?;
        let mut command = tokio::process::Command::new(program);
        command.args(arguments);
        Ok(command)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn windows_editor_supports_cmd_launchers_and_spaced_paths() {
        let directory = crate::test_support::TempDir::new("pup editor Windows");
        let script = directory.path().join("pup-editor-fixture.cmd");
        let file = directory.path().join("notebook with spaces.md");
        std::fs::write(
            &script,
            "@echo off\r\nif not \"%~1\"==\"--wait\" exit /b 9\r\n> \"%~2\" echo edited\r\n",
        )
        .unwrap();
        for editor in [
            format!("\"{}\" --wait", script.display()),
            "pup-editor-fixture --wait".to_string(),
        ] {
            let status = editor_command(&editor)
                .unwrap()
                .env("PATH", directory.path())
                .env("PATHEXT", ".EXE;.BAT;.CMD")
                .env("PUP_EDITOR_FILE", &file)
                .status()
                .await
                .unwrap();
            assert!(status.success());
            assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "edited");
            std::fs::remove_file(&file).unwrap();
        }
    }
}
