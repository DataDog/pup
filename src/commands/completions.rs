use anyhow::{Context, Result};
use clap_complete::env::{CompleteEnv, Shells};
use clap_complete::Shell;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use crate::cli_command;

/// Environment variable the registration scripts set when asking pup to complete.
const COMPLETE_VAR: &str = "COMPLETE";

/// Shim so that zsh can load the script either from `fpath` (autoloaded as
/// `_pup`) or via `source`, and so that existing loaders that call `_pup "$@"`
/// after sourcing the cache keep working.
const ZSH_SHIM: &str = r#"
_pup() { _clap_dynamic_completer_pup "$@" }
if [ "$funcstack[1]" = "_pup" ]; then
    _pup "$@"
else
    compdef _pup pup
fi
"#;

/// Answer a completion request and exit if `COMPLETE` is set; no-op otherwise.
///
/// Must run before anything else writes to stdout.
pub fn complete_from_env() {
    CompleteEnv::with_factory(cli_command)
        .var(COMPLETE_VAR)
        .bin("pup")
        .completer("pup")
        .complete();
}

/// Write the shell registration script to stdout.
///
/// The script is a small stub that calls back into `pup` on each TAB press, so
/// candidates are computed from the in-memory clap tree instead of the shell
/// having to load a multi-megabyte static script (which took zsh over a
/// minute on the first TAB).
pub fn generate(shell: Shell) -> Result<()> {
    let mut out = std::io::stdout().lock();
    write_registration(shell, &mut out)?;
    out.flush()?;
    Ok(())
}

fn write_registration(shell: Shell, buf: &mut dyn Write) -> Result<()> {
    let name = shell.to_string();
    let shells = Shells::builtins();
    let completer = shells
        .completer(&name)
        .ok_or_else(|| anyhow::anyhow!("unsupported shell: {name}"))?;
    completer.write_registration(COMPLETE_VAR, "pup", "pup", "pup", buf)?;
    if shell == Shell::Zsh {
        buf.write_all(ZSH_SHIM.as_bytes())?;
    }
    Ok(())
}

/// Install a loader script for the given shell.
///
/// The loader evaluates `pup completions <shell>` when the shell loads it, so
/// the registration stub always matches the installed pup. Users never need
/// to re-run `--install` after upgrading pup.
pub fn install(shell: Shell) -> Result<()> {
    let (loader_path, loader_content, post_install_msg) = loader_for(shell)?;

    if let Some(parent) = loader_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory: {}", parent.display()))?;
    }

    fs::write(&loader_path, loader_content)
        .with_context(|| format!("failed to write: {}", loader_path.display()))?;

    println!("Installed {} loader to: {}", shell, loader_path.display());
    println!("{post_install_msg}");

    Ok(())
}

/// Header shared by every loader script.
const LOADER_HEADER: &str =
    "# pup shell completions — managed by 'pup completions <shell> --install'\n\
                             # Loads the registration stub from the installed pup. Do not edit.\n";

/// Returns (loader_path, loader_script, post_install_instructions).
///
/// Every loader just evaluates `pup completions <shell>`: the stub is ~1 KB
/// and calls back into pup on each TAB, so there is nothing worth caching.
fn loader_for(shell: Shell) -> Result<(PathBuf, String, String)> {
    let (loader_path, body, msg) = match shell {
        Shell::Bash => {
            let path = bash_completion_dir()?.join("pup");
            let msg = format!(
                "Add the following to your ~/.bashrc (if not already present):\n  source \"{}\"",
                path.display()
            );
            (path, "eval \"$(pup completions bash 2>/dev/null)\"\n", msg)
        }
        Shell::Zsh => {
            // Autoloaded by zsh as `_pup`. The stub redefines `_pup` (inside
            // `eval`, `$funcstack[1]` is `(eval)`, so it only registers), then
            // the new `_pup` completes this first TAB.
            let dir = zsh_completion_dir();
            let msg = format!(
                "Add the following to your ~/.zshrc (if not already present):\n  fpath=(\"{dir}\" $fpath)\n  autoload -Uz compinit && compinit",
                dir = dir.display()
            );
            (
                dir.join("_pup"),
                "local stub; stub=\"$(pup completions zsh 2>/dev/null)\" || return 1\neval \"$stub\"\n_pup \"$@\"\n",
                msg,
            )
        }
        Shell::Fish => {
            // Fish auto-loads from its completions dir; no extra config needed.
            let msg = "Fish completions are active immediately — no further configuration needed."
                .to_string();
            (
                fish_completion_dir()?.join("pup.fish"),
                "pup completions fish 2>/dev/null | source\n",
                msg,
            )
        }
        Shell::PowerShell => {
            let path = powershell_loader_path()?;
            let msg = format!(
                "Add the following to your PowerShell profile ($PROFILE):\n  . \"{}\"",
                path.display()
            );
            (
                path,
                "pup completions powershell 2>$null | Out-String | Invoke-Expression\n",
                msg,
            )
        }
        Shell::Elvish => {
            let dir = elvish_completion_dir()?;
            let msg = format!(
                "Add the following to your ~/.elvish/rc.elv:\n  use \"{}/pup\"",
                dir.display()
            );
            (
                dir.join("pup.elv"),
                "eval (pup completions elvish 2>/dev/null | slurp)\n",
                msg,
            )
        }
        _ => anyhow::bail!("unsupported shell: {shell}"),
    };
    let header = if shell == Shell::Zsh {
        format!("#compdef pup\n{LOADER_HEADER}")
    } else {
        LOADER_HEADER.to_string()
    };
    Ok((loader_path, format!("{header}{body}"), msg))
}

fn bash_completion_dir() -> Result<PathBuf> {
    dirs::home_dir()
        .map(|h| {
            h.join(".local")
                .join("share")
                .join("bash-completion")
                .join("completions")
        })
        .ok_or_else(|| anyhow::anyhow!("could not determine home directory"))
}

fn zsh_completion_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("~"))
        .join(".zfunc")
}

fn fish_completion_dir() -> Result<PathBuf> {
    let base = dirs::config_dir().unwrap_or_else(|| {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("~"))
            .join(".config")
    });
    Ok(base.join("fish").join("completions"))
}

fn powershell_loader_path() -> Result<PathBuf> {
    let docs = dirs::document_dir().unwrap_or_else(|| {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("~"))
            .join("Documents")
    });
    Ok(docs.join("PowerShell").join("pup_completions_loader.ps1"))
}

fn elvish_completion_dir() -> Result<PathBuf> {
    dirs::home_dir()
        .map(|h| h.join(".elvish").join("completions"))
        .ok_or_else(|| anyhow::anyhow!("could not determine home directory"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTION_PLATFORM_GROUP: &str = if cfg!(generated_op = "actions.app-key-registrations.list")
    {
        "actions"
    } else {
        "action"
    };

    fn registration(shell: Shell) -> String {
        let mut buf = Vec::new();
        write_registration(shell, &mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn complete(line: &[&str]) -> Vec<String> {
        let mut cmd = cli_command();
        cmd.build();
        let args: Vec<std::ffi::OsString> = line.iter().map(Into::into).collect();
        let index = args.len() - 1;
        clap_complete::engine::complete(&mut cmd, args, index, None)
            .unwrap()
            .into_iter()
            .map(|c| c.get_value().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn registration_is_small_dynamic_stub_for_every_shell() {
        for shell in [
            Shell::Bash,
            Shell::Zsh,
            Shell::Fish,
            Shell::PowerShell,
            Shell::Elvish,
        ] {
            let script = registration(shell);
            assert!(script.contains("COMPLETE"), "{shell}: {script}");
            // The static scripts were multiple MB; the stub must stay tiny.
            assert!(script.len() < 8 * 1024, "{shell}: {} bytes", script.len());
        }
    }

    #[test]
    fn zsh_registration_defines_pup_for_autoload_and_legacy_loader() {
        let script = registration(Shell::Zsh);
        assert!(script.starts_with("#compdef pup"));
        assert!(script.contains("_pup() { _clap_dynamic_completer_pup \"$@\" }"));
        assert!(script.contains("compdef _pup pup"));
    }

    #[test]
    fn completes_nested_subcommand_prefix() {
        let got = complete(&["pup", ACTION_PLATFORM_GROUP, "app-"]);
        assert_eq!(got, vec!["app-key-registrations".to_string()]);
    }

    #[test]
    fn completes_top_level_and_flags() {
        let got = complete(&["pup", "monit"]);
        assert!(got.contains(&"monitors".to_string()), "{got:?}");
        let got = complete(&["pup", "monitors", "list", "--ta"]);
        assert!(got.contains(&"--tags".to_string()), "{got:?}");
    }

    #[test]
    fn every_loader_evaluates_the_registration_stub() {
        for shell in [
            Shell::Bash,
            Shell::Zsh,
            Shell::Fish,
            Shell::PowerShell,
            Shell::Elvish,
        ] {
            let (_, script, _) = loader_for(shell).unwrap();
            assert!(
                script.contains(&format!("pup completions {shell}")),
                "{shell}: {script}"
            );
            // No version stamp or cache: the stub always comes from the installed pup.
            assert!(!script.contains("--version"), "{shell}: {script}");
            assert!(!script.contains("cache"), "{shell}: {script}");
        }
    }

    #[test]
    fn only_zsh_loader_has_compdef_header() {
        let (path, script, _) = loader_for(Shell::Zsh).unwrap();
        assert!(path.ends_with("_pup"));
        assert!(script.starts_with("#compdef pup\n"));
        // Completes the first TAB, but only once the stub was fetched (no recursion).
        assert!(script.contains("|| return 1\neval \"$stub\"\n_pup \"$@\"\n"));
        let (_, script, _) = loader_for(Shell::Bash).unwrap();
        assert!(!script.contains("#compdef"));
    }

    #[test]
    fn unknown_prefix_yields_no_candidates() {
        assert!(complete(&["pup", ACTION_PLATFORM_GROUP, "zzz-nope"]).is_empty());
    }
}
