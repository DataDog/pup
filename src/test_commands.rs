//! Cross-cutting CLI integration tests that don't belong to a single command
//! module: read-only guard detection, top-level CLI shape, and multi-domain
//! clap parsing checks.
//!
//! Most per-command tests have been colocated with their modules in
//! `#[cfg(test)] mod tests { ... }` blocks. Shared helpers live in
//! `crate::test_support`.

use clap::CommandFactory;
use clap::Parser;

// Tag cfgs register handwritten merge hosts; gate this test by operation.
#[test]
#[cfg(generated_op = "actions.execution-policies.list")]
fn test_generated_actions_command_group() {
    for (arguments, writes) in [
        (
            vec!["pup", "actions", "app-key-registrations", "list"],
            false,
        ),
        (vec!["pup", "actions", "execution-policies", "list"], false),
        (
            vec![
                "pup",
                "actions",
                "execution-policies",
                "create",
                "--file",
                "policy.json",
            ],
            true,
        ),
    ] {
        assert!(
            crate::Cli::try_parse_from(&arguments).is_ok(),
            "{arguments:?}"
        );
        let matches = crate::Cli::command()
            .try_get_matches_from(&arguments)
            .unwrap();
        let command = crate::get_leaf_subcommand_name(&matches).unwrap();
        assert_eq!(
            crate::is_write_command_name(&command),
            writes,
            "{arguments:?}"
        );
    }
    for arguments in [
        ["pup", "action", "execution-policies", "list"],
        ["pup", "actions", "execution-policies", "unknown"],
    ] {
        assert!(
            crate::Cli::try_parse_from(arguments).is_err(),
            "{arguments:?}"
        );
    }
}

#[test]
fn test_traces_get_parses_id_and_is_read_only() {
    use clap::Parser;
    let cli = crate::Cli::try_parse_from([
        "pup",
        "--read-only",
        "traces",
        "get",
        "14401469471269993012",
    ])
    .unwrap();
    let crate::Commands::Traces {
        action: crate::TracesActions::Get {
            trace_id, pruned, ..
        },
    } = cli.command
    else {
        panic!("expected traces get");
    };
    assert_eq!(trace_id, "14401469471269993012");
    assert!(!pruned);
    let matches = crate::Cli::command()
        .try_get_matches_from(["pup", "traces", "get", "14401469471269993012"])
        .unwrap();
    assert!(!crate::is_write_command_name(
        &crate::get_leaf_subcommand_name(&matches).unwrap()
    ));
    assert!(crate::Cli::try_parse_from(["pup", "traces", "get"]).is_err());
}

#[test]
fn test_traces_get_pruned_parses_flags() {
    use clap::Parser;
    let cli = crate::Cli::try_parse_from([
        "pup",
        "--read-only",
        "traces",
        "get",
        "14401469471269993012",
        "--pruned",
        "--expand-span-id=17158905238077369281",
        "--time-hint=1700000000",
        "--include-path=service:api",
        "--include-path=env:prod",
        "--tag-exclude=^_dd",
        "--only-service-entry-spans",
    ])
    .unwrap();
    let crate::Commands::Traces {
        action:
            crate::TracesActions::Get {
                trace_id,
                pruned,
                expand_span_id,
                time_hint,
                force_source,
                include_path,
                tag_include,
                tag_exclude,
                only_service_entry_spans,
            },
    } = cli.command
    else {
        panic!("expected traces get");
    };
    assert_eq!(trace_id, "14401469471269993012");
    assert!(pruned);
    assert_eq!(expand_span_id, Some(17158905238077369281));
    assert_eq!(time_hint, Some(1700000000));
    assert_eq!(force_source, None);
    assert_eq!(include_path, ["service:api", "env:prod"]);
    assert!(tag_include.is_empty());
    assert_eq!(tag_exclude, ["^_dd"]);
    assert!(only_service_entry_spans);
    assert!(crate::Cli::try_parse_from([
        "pup",
        "traces",
        "get",
        "14401469471269993012",
        "--pruned",
        "--expand-span-id=-1",
    ])
    .is_err());
}

#[test]
fn test_traces_get_pruning_flags_require_pruned() {
    use clap::Parser;
    for flag in [
        "--expand-span-id=1",
        "--time-hint=1700000000",
        "--force-source=hot",
        "--include-path=service:api",
        "--tag-include=^http",
        "--tag-exclude=^_dd",
        "--only-service-entry-spans",
    ] {
        assert!(
            crate::Cli::try_parse_from(["pup", "traces", "get", "14401469471269993012", flag])
                .is_err(),
            "accepted {flag} without --pruned"
        );
    }
}

// -------------------------------------------------------------------------
// Notebook commands
// -------------------------------------------------------------------------

#[test]
fn test_notebooks_search_accepts_discovery_options_and_list_is_an_alias() {
    use clap::Parser;

    for command in ["search", "list"] {
        let cli = crate::Cli::try_parse_from([
            "pup",
            "notebooks",
            command,
            "--query",
            "deployment rollback",
            "--filter",
            "tags:production",
            "--sort",
            "-modified_at",
            "--limit",
            "50",
        ])
        .unwrap();
        let crate::Commands::Notebooks { action } = cli.command else {
            panic!("expected notebooks command");
        };
        assert!(matches!(action, crate::NotebookActions::Search(_)));
    }

    let root = crate::Cli::command();
    let notebooks = root.find_subcommand("notebooks").unwrap();
    let command_names = notebooks
        .get_subcommands()
        .map(|command| command.get_name())
        .collect::<Vec<_>>();
    assert!(command_names.contains(&"search"));
    assert!(!command_names.contains(&"list"));
    assert!(notebooks
        .find_subcommand("search")
        .unwrap()
        .get_visible_aliases()
        .any(|alias| alias == "list"));
}

#[test]
fn test_notebooks_annotations_alias_parses() {
    use clap::Parser;

    assert!(crate::Cli::try_parse_from([
        "pup",
        "notebooks",
        "annotations",
        "list",
        "--page-id",
        "notebook:123",
        "--start",
        "0",
        "--end",
        "3600",
    ])
    .is_ok());
}

#[test]
fn test_notebooks_document_cutover_commands() {
    use clap::Parser;

    for args in [
        vec!["pup", "notebooks", "append", "123", "--", "# More"],
        vec![
            "pup",
            "notebooks",
            "replace",
            "123",
            "--file",
            "notebook.md",
        ],
        vec!["pup", "notebooks", "update", "123", "--title", "Resolved"],
    ] {
        assert!(crate::Cli::try_parse_from(args.clone()).is_ok(), "{args:?}");
    }
    for args in [
        vec!["pup", "notebooks", "edit", "123", "--replace", "teh", "the"],
        vec![
            "pup",
            "notebooks",
            "append",
            "123",
            "# Inline",
            "--file",
            "more.md",
        ],
        vec!["pup", "notebooks", "update", "123", "# Content"],
    ] {
        assert!(
            crate::Cli::try_parse_from(args.clone()).is_err(),
            "{args:?}"
        );
    }
}

// -------------------------------------------------------------------------
// Read-only mode
// -------------------------------------------------------------------------

#[test]
fn test_is_write_command_name_writes() {
    assert!(crate::is_write_command_name("delete"));
    assert!(crate::is_write_command_name("create"));
    assert!(crate::is_write_command_name("clone"));
    assert!(crate::is_write_command_name("update"));
    assert!(crate::is_write_command_name("uncheck"));
    assert!(crate::is_write_command_name("cancel"));
    assert!(crate::is_write_command_name("trigger"));
    assert!(crate::is_write_command_name("submit"));
    assert!(crate::is_write_command_name("send"));
    assert!(crate::is_write_command_name("move"));
    assert!(crate::is_write_command_name("link"));
    assert!(crate::is_write_command_name("unlink"));
    assert!(crate::is_write_command_name("configure"));
    assert!(crate::is_write_command_name("upgrade"));
    assert!(crate::is_write_command_name("update-status"));
    assert!(crate::is_write_command_name("create-page"));
    assert!(crate::is_write_command_name("patch"));
    assert!(crate::is_write_command_name("patch-deployment"));
    // Mutation verbs added to fix issue #528
    assert!(crate::is_write_command_name("run"));
    assert!(crate::is_write_command_name("call"));
    assert!(crate::is_write_command_name("enable"));
    assert!(crate::is_write_command_name("disable"));
    assert!(crate::is_write_command_name("edit"));
    assert!(crate::is_write_command_name("upsert"));
    assert!(crate::is_write_command_name("upload"));
    assert!(crate::is_write_command_name("publish"));
    assert!(crate::is_write_command_name("unpublish"));
    assert!(crate::is_write_command_name("comment"));
    assert!(crate::is_write_command_name("start"));
    assert!(crate::is_write_command_name("stop"));
    assert!(crate::is_write_command_name("pause"));
    assert!(crate::is_write_command_name("resume"));
    assert!(crate::is_write_command_name("generate"));
    assert!(crate::is_write_command_name("unassign"));
    assert!(crate::is_write_command_name("batch-create"));
}

#[test]
fn test_is_write_command_name_reads() {
    assert!(!crate::is_write_command_name("list"));
    assert!(!crate::is_write_command_name("get"));
    assert!(!crate::is_write_command_name("search"));
    assert!(!crate::is_write_command_name("query"));
    assert!(!crate::is_write_command_name("aggregate"));
    assert!(!crate::is_write_command_name("status"));
    assert!(!crate::is_write_command_name("dispatch"));
    assert!(!crate::is_write_command_name("check"));
}

#[test]
fn test_notebook_task_check_is_scoped_as_a_write() {
    assert!(crate::is_write_command("notebooks tasks check", "check"));
    assert!(!crate::is_write_command(
        "apm adaptive-sampling check",
        "check"
    ));
}

#[test]
fn test_read_only_guard_blocks_write() {
    let matches = crate::Cli::command()
        .try_get_matches_from(["pup", "monitors", "delete", "12345"])
        .unwrap();
    let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
    assert!(crate::is_write_command_name(&leaf));
}

#[test]
fn test_read_only_guard_allows_read() {
    let matches = crate::Cli::command()
        .try_get_matches_from(["pup", "monitors", "list"])
        .unwrap();
    let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
    assert!(!crate::is_write_command_name(&leaf));
}

#[test]
fn test_read_only_guard_nested_read() {
    let matches = crate::Cli::command()
        .try_get_matches_from(["pup", "rum", "apps", "list"])
        .unwrap();
    let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
    assert!(!crate::is_write_command_name(&leaf));
}

#[test]
fn test_read_only_guard_on_call_pages_list() {
    let matches = crate::Cli::command()
        .try_get_matches_from([
            "pup",
            "on-call",
            "pages",
            "list",
            "--team",
            "core-platform",
            "--responder",
            "user-1",
            "--sort",
            "-created_at",
        ])
        .unwrap();
    let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
    assert_eq!(leaf, "list");
    assert!(!crate::is_write_command_name(&leaf));
}

#[test]
fn test_on_call_pages_list_rejects_invalid_page_size() {
    let result = crate::Cli::command().try_get_matches_from([
        "pup",
        "on-call",
        "pages",
        "list",
        "--page-size",
        "0",
    ]);
    assert!(result.is_err());
}

#[test]
fn test_on_call_pages_list_accepts_page_zero() {
    let result = crate::Cli::command()
        .try_get_matches_from(["pup", "on-call", "pages", "list", "--page", "0"]);
    assert!(result.is_ok());
}

#[test]
fn test_on_call_pages_list_rejects_invalid_sort() {
    let result = crate::Cli::command().try_get_matches_from([
        "pup",
        "on-call",
        "pages",
        "list",
        "--sort",
        "started_at",
    ]);
    assert!(result.is_err());
}

#[test]
fn test_read_only_guard_nested_write() {
    let matches = crate::Cli::command()
        .try_get_matches_from([
            "pup",
            "cases",
            "jira",
            "create-issue",
            "123",
            "--file",
            "f.json",
        ])
        .unwrap();
    let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
    assert!(crate::is_write_command_name(&leaf));
}

#[test]
fn test_read_only_guard_exempts_alias() {
    let matches = crate::Cli::command()
        .try_get_matches_from(["pup", "alias", "set", "foo", "logs search *"])
        .unwrap();
    let top = crate::get_top_level_subcommand_name(&matches);
    assert_eq!(top.as_deref(), Some("alias"));
}

#[test]
fn test_read_only_guard_exempts_auth() {
    let matches = crate::Cli::command()
        .try_get_matches_from(["pup", "auth", "login"])
        .unwrap();
    let top = crate::get_top_level_subcommand_name(&matches);
    assert_eq!(top.as_deref(), Some("auth"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_read_only_exempts_local_skills_install() {
    // `skills install` writes local files only — must stay exempt from the guard.
    let matches = crate::Cli::command()
        .try_get_matches_from(["pup", "skills", "install", "claude"])
        .unwrap();
    assert!(crate::is_read_only_exempt(&matches));
}

// -------------------------------------------------------------------------
// Auth status --site flag
// -------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_auth_token_parses_and_appears_in_human_help() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "auth", "token"])
        .expect("auth token should parse in native builds");
    assert!(matches!(
        cli.command,
        crate::Commands::Auth {
            action: crate::AuthActions::Token
        }
    ));

    let help = crate::Cli::command()
        .find_subcommand("auth")
        .expect("auth command should exist")
        .clone()
        .render_long_help()
        .to_string();
    assert!(
        help.lines()
            .any(|line| line.split_whitespace().next() == Some("token")),
        "auth token missing from help: {help}"
    );
}

#[test]
fn test_auth_status_accepts_site_flag() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "auth", "status", "--site", "datadoghq.eu"])
        .expect("auth status --site should parse");

    match cli.command {
        crate::Commands::Auth { action } => match action {
            crate::AuthActions::Status { site } => {
                assert_eq!(site, Some("datadoghq.eu".to_string()));
            }
            _ => panic!("expected AuthActions::Status"),
        },
        _ => panic!("expected Commands::Auth"),
    }
}

#[test]
fn test_auth_status_site_flag_is_optional() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "auth", "status"])
        .expect("auth status without --site should parse");

    match cli.command {
        crate::Commands::Auth { action } => match action {
            crate::AuthActions::Status { site } => {
                assert_eq!(site, None);
            }
            _ => panic!("expected AuthActions::Status"),
        },
        _ => panic!("expected Commands::Auth"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_extension_install_accepts_remote_extension_selector() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "extension",
        "install",
        "owner/repo",
        "--extension",
        "foo",
    ])
    .expect("extension install --extension should parse");

    match cli.command {
        crate::Commands::Extension { action } => match action {
            crate::ExtensionActions::Install {
                source, extension, ..
            } => {
                assert_eq!(source, "owner/repo");
                assert_eq!(extension.as_deref(), Some("foo"));
            }
            _ => panic!("expected ExtensionActions::Install"),
        },
        _ => panic!("expected Commands::Extension"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_extension_install_accepts_all_remote_extensions() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "extension", "install", "owner/repo", "--all"])
        .expect("extension install --all should parse");

    match cli.command {
        crate::Commands::Extension { action } => match action {
            crate::ExtensionActions::Install { all, .. } => {
                assert!(all);
            }
            _ => panic!("expected ExtensionActions::Install"),
        },
        _ => panic!("expected Commands::Extension"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_extension_install_rejects_remote_extension_with_name_override() {
    use clap::Parser;

    let result = crate::Cli::try_parse_from([
        "pup",
        "extension",
        "install",
        "owner/repo",
        "--extension",
        "foo",
        "--name",
        "bar",
    ]);

    assert!(result.is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_extension_install_rejects_all_with_description() {
    use clap::Parser;

    let result = crate::Cli::try_parse_from([
        "pup",
        "extension",
        "install",
        "owner/repo",
        "--all",
        "--description",
        "example",
    ]);

    assert!(result.is_err());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_extension_list_remote_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "extension",
        "list-remote",
        "owner/repo",
        "--extension",
        "foo",
    ])
    .expect("extension list-remote should parse");

    match cli.command {
        crate::Commands::Extension { action } => match action {
            crate::ExtensionActions::ListRemote { source, extension } => {
                assert_eq!(source, "owner/repo");
                assert_eq!(extension.as_deref(), Some("foo"));
            }
            _ => panic!("expected ExtensionActions::ListRemote"),
        },
        _ => panic!("expected Commands::Extension"),
    }
}

fn visible_top_level_command_names(app: &clap::Command) -> Vec<String> {
    app.get_subcommands()
        .filter(|command| command.get_name() != "help" && !command.is_hide_set())
        .map(|command| command.get_name().to_string())
        .collect()
}

fn rendered_top_level_command_names(app: &mut clap::Command) -> Vec<String> {
    let visible_names = visible_top_level_command_names(app);
    let help = app.render_help().to_string();

    help.lines()
        .skip_while(|line| line.trim() != "Commands:")
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .filter_map(|line| line.strip_prefix("  "))
        .filter(|line| !line.starts_with(' '))
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| visible_names.iter().any(|visible| visible == name))
        .map(str::to_string)
        .collect()
}

#[test]
fn test_top_level_commands_sorted_alphabetically() {
    let mut app = crate::cli_command();
    let mut expected = visible_top_level_command_names(&app);
    expected.sort_unstable();
    let names = rendered_top_level_command_names(&mut app);

    assert_eq!(
        names, expected,
        "top-level commands in help must be in alphabetical order.\nActual:   {names:?}\nExpected: {expected:?}"
    );
}

#[test]
fn test_top_level_commands_share_display_order() {
    assert!(
        crate::cli_command()
            .get_subcommands()
            .all(|command| command.get_display_order() == 0),
        "top-level commands must share a display order so clap sorts them by name"
    );
}

#[test]
fn test_top_level_command_names_and_aliases_are_unique() {
    let app = crate::Cli::command();
    let mut names = std::collections::HashMap::new();

    for command in app.get_subcommands() {
        for name in std::iter::once(command.get_name()).chain(command.get_all_aliases()) {
            if let Some(existing) = names.insert(name, command.get_name()) {
                panic!(
                    "top-level command name or alias `{name}` for `{}` conflicts with `{existing}`",
                    command.get_name()
                );
            }
        }
    }
}

#[test]
fn test_shared_display_order_sorts_appended_subcommand_in_help() {
    let mut app =
        crate::cli_command().subcommand(clap::Command::new("downtime-z-test").display_order(0));
    let names: Vec<String> = rendered_top_level_command_names(&mut app)
        .into_iter()
        .filter(|name| {
            matches!(
                name.as_str(),
                "downtime" | "downtime-z-test" | "error-tracking"
            )
        })
        .collect();

    assert_eq!(
        names,
        ["downtime", "downtime-z-test", "error-tracking"],
        "display order did not interleave the appended command"
    );
}

#[test]
fn test_shared_display_order_sorts_flattened_nested_subcommands_in_help() {
    #[derive(clap::Subcommand)]
    enum GeneratedActions {
        List,
        Mute,
    }

    #[derive(clap::Subcommand)]
    enum MergedActions {
        Get,
        Silence,
        #[command(flatten)]
        Generated(GeneratedActions),
    }

    #[derive(clap::Parser)]
    #[command(name = "merge-host")]
    struct MergeHostCli {
        #[command(subcommand)]
        action: MergedActions,
    }

    let unsorted = MergeHostCli::command();
    let declaration_order = visible_top_level_command_names(&unsorted);
    let mut alphabetical_order = declaration_order.clone();
    alphabetical_order.sort_unstable();

    assert_eq!(declaration_order, ["get", "silence", "list", "mute"]);
    assert_ne!(
        declaration_order, alphabetical_order,
        "fixture declaration order must not already be alphabetical"
    );

    let mut app = crate::sort_subcommands_by_name(unsorted);
    assert_eq!(
        rendered_top_level_command_names(&mut app),
        ["get", "list", "mute", "silence"],
        "shared display order did not interleave flattened subcommands"
    );
}

// -------------------------------------------------------------------------
// Generated surface reachability
// -------------------------------------------------------------------------

// Reuse build.rs's line parser so surface.txt has exactly one authority for
// what counts as a path entry, rather than a second parser that happens to
// agree with it today.
#[path = "../build/surface.rs"]
mod surface;

/// Parse `src/generated/surface.txt` into CLI path segments. Missing file means
/// no paths, matching `build/surface.rs`'s behavior for an ungenerated checkout.
fn generated_surface_paths() -> Vec<Vec<String>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/generated/surface.txt");
    surface::generated_cfgs(path)
        .into_iter()
        .map(|(_, line)| surface_segments(&line))
        .collect()
}

/// Split a surface line into per-depth clap subcommand names: ops are
/// dot-joined (`tag.op`) and subtags are slash-joined (`tag/subtag`).
fn surface_segments(line: &str) -> Vec<String> {
    line.split(['.', '/']).map(str::to_owned).collect()
}

/// Assert every path resolves as a chain of subcommands under `top`. Returns
/// the first unreachable path's error message instead of panicking, so the
/// walk itself can be unit-tested against a synthetic clap tree independently
/// of whether a real `surface.txt` exists.
fn reachable_surface_paths(paths: &[Vec<String>], top: &clap::Command) -> Result<(), String> {
    for segments in paths {
        let mut command = top;
        let mut resolved: Vec<&str> = Vec::new();

        for segment in segments {
            command = command.find_subcommand(segment).ok_or_else(|| {
                format!(
                    "generated surface entry `{}` is unreachable: no subcommand `{segment}` under `{}` \
                     (a cleanup PR likely deleted a hand-written merge host without re-rendering the \
                     generated registry)",
                    segments.join("."),
                    if resolved.is_empty() {
                        "pup".to_owned()
                    } else {
                        resolved.join(" ")
                    }
                )
            })?;
            resolved.push(segment);
        }
    }
    Ok(())
}

#[test]
fn test_reachable_surface_paths_flags_missing_top_level_tag() {
    let top = clap::Command::new("pup").subcommand(clap::Command::new("domain-allowlist"));
    let paths = vec![vec!["nonexistent-tag".to_owned()]];

    let error = reachable_surface_paths(&paths, &top).expect_err("missing top-level tag must fail");
    assert!(error.contains("generated surface entry `nonexistent-tag` is unreachable"));
    assert!(error.contains("no subcommand `nonexistent-tag` under `pup`"));
}

#[test]
fn test_reachable_surface_paths_flags_missing_nested_op() {
    let top = clap::Command::new("pup")
        .subcommand(clap::Command::new("domain-allowlist").subcommand(clap::Command::new("get")));
    let paths = vec![vec![
        "domain-allowlist".to_owned(),
        "nonexistent-op".to_owned(),
    ]];

    let error = reachable_surface_paths(&paths, &top).expect_err("missing nested op must fail");
    assert!(
        error.contains("generated surface entry `domain-allowlist.nonexistent-op` is unreachable")
    );
    assert!(error.contains("no subcommand `nonexistent-op` under `domain-allowlist`"));
}

#[test]
fn test_reachable_surface_paths_accepts_top_level_tag() {
    let top = clap::Command::new("pup").subcommand(clap::Command::new("domain-allowlist"));
    let paths = vec![vec!["domain-allowlist".to_owned()]];

    assert_eq!(reachable_surface_paths(&paths, &top), Ok(()));
}

#[test]
fn test_reachable_surface_paths_accepts_nested_op_chain() {
    let top = clap::Command::new("pup")
        .subcommand(clap::Command::new("domain-allowlist").subcommand(clap::Command::new("get")));
    let paths = vec![vec!["domain-allowlist".to_owned(), "get".to_owned()]];

    assert_eq!(reachable_surface_paths(&paths, &top), Ok(()));
}

#[test]
fn test_surface_cfg_key_maps_line_shapes() {
    assert_eq!(surface::cfg_key("users"), "generated_tag");
    assert_eq!(surface::cfg_key("users.list"), "generated_op");
    assert_eq!(surface::cfg_key("users/accounts"), "generated_subtag");
}

#[test]
fn test_reachable_surface_paths_checks_subtag_line() {
    let top = clap::Command::new("pup")
        .subcommand(clap::Command::new("users").subcommand(clap::Command::new("accounts")));

    let reachable = vec![surface_segments("users/accounts")];
    assert_eq!(reachable_surface_paths(&reachable, &top), Ok(()));

    let unreachable = vec![surface_segments("users/teams")];
    let error = reachable_surface_paths(&unreachable, &top).expect_err("missing subtag must fail");
    assert!(
        error.contains("no subcommand `teams` under `users`"),
        "unexpected error: {error}"
    );
}

#[test]
fn test_generated_surface_is_reachable() {
    let paths = generated_surface_paths();
    let top = crate::Cli::command();

    if let Err(message) = reachable_surface_paths(&paths, &top) {
        panic!("{message}");
    }
}

#[test]
fn test_dbm_samples_search_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "dbm",
        "samples",
        "search",
        "--query",
        "service:db",
        "--from",
        "1h",
        "--limit",
        "10",
        "--sort",
        "asc",
    ])
    .expect("dbm samples search should parse");

    match cli.command {
        crate::Commands::Dbm { action } => match action {
            crate::DbmActions::Samples { action } => match action {
                crate::DbmSamplesActions::Search {
                    query,
                    from,
                    to,
                    limit,
                    sort,
                } => {
                    assert_eq!(query, "service:db");
                    assert_eq!(from, "1h");
                    assert_eq!(to, "now");
                    assert_eq!(limit, 10);
                    assert_eq!(sort, "asc");
                }
            },
        },
        _ => panic!("expected Commands::Dbm"),
    }
}

#[test]
fn test_ddsql_table_query_accepts_leading_comment() {
    use clap::Parser;

    let query = "-- owner breakdown\nSELECT 1";
    let cli = crate::Cli::try_parse_from(["pup", "ddsql", "table", "--query", query])
        .expect("ddsql table with leading SQL comment should parse");

    match cli.command {
        crate::Commands::Ddsql { action } => match action {
            crate::DdsqlActions::Table { query: parsed, .. } => {
                assert_eq!(parsed, query);
            }
            _ => panic!("expected DdsqlActions::Table"),
        },
        _ => panic!("expected Commands::Ddsql"),
    }
}

#[test]
fn test_ddsql_table_query_accepts_explicit_stdin_marker() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "ddsql", "table", "--query", "-"])
        .expect("ddsql table --query - should parse");

    match cli.command {
        crate::Commands::Ddsql { action } => match action {
            crate::DdsqlActions::Table { query, .. } => {
                assert_eq!(query, "-");
            }
            _ => panic!("expected DdsqlActions::Table"),
        },
        _ => panic!("expected Commands::Ddsql"),
    }
}

#[test]
fn test_ddsql_table_uses_api_row_limit_default() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "ddsql", "table", "--query", "SELECT 1"])
        .expect("ddsql table should parse");

    match cli.command {
        crate::Commands::Ddsql { action } => match action {
            crate::DdsqlActions::Table { limit, .. } => assert_eq!(limit, 5000),
            _ => panic!("expected DdsqlActions::Table"),
        },
        _ => panic!("expected Commands::Ddsql"),
    }
}

#[test]
fn test_ddsql_table_accepts_limit_override() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup", "ddsql", "table", "--query", "SELECT 1", "--limit", "10000",
    ])
    .expect("ddsql table should accept a row limit override");

    match cli.command {
        crate::Commands::Ddsql { action } => match action {
            crate::DdsqlActions::Table { limit, .. } => assert_eq!(limit, 10000),
            _ => panic!("expected DdsqlActions::Table"),
        },
        _ => panic!("expected Commands::Ddsql"),
    }
}

#[test]
fn test_ddsql_table_query_requires_explicit_value() {
    let result = crate::Cli::command().try_get_matches_from(["pup", "ddsql", "table", "--query"]);
    assert!(
        result.is_err(),
        "expected ddsql table --query to require a value"
    );
}

#[test]
fn test_ddsql_time_help_documents_supported_formats() {
    let root = crate::Cli::command();
    let table_help = root
        .find_subcommand("ddsql")
        .unwrap()
        .find_subcommand("table")
        .unwrap()
        .clone()
        .render_long_help()
        .to_string();
    let security_help = root
        .find_subcommand("security")
        .unwrap()
        .find_subcommand("findings")
        .unwrap()
        .find_subcommand("analyze")
        .unwrap()
        .clone()
        .render_long_help()
        .to_string();

    for (command, help) in [
        ("ddsql table", table_help),
        ("security findings analyze", security_help),
    ] {
        for expected in [
            "now-<duration>",
            "now-24h",
            "relative duration",
            "RFC 3339 timestamp",
            "Unix seconds",
            "Unix milliseconds",
        ] {
            assert!(
                help.contains(expected),
                "{command} help is missing {expected:?}: {help}"
            );
        }
    }
}

// -------------------------------------------------------------------------
// --sort with hyphen-prefixed values (e.g. -failure_rate, -timestamp)
// -------------------------------------------------------------------------

#[test]
fn test_cicd_flaky_tests_search_sort_accepts_hyphen_value() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "cicd",
        "flaky-tests",
        "search",
        "--query",
        "*",
        "--sort",
        "-failure_rate",
    ])
    .expect("cicd flaky-tests search --sort -failure_rate should parse");

    match cli.command {
        crate::Commands::Cicd { action } => match action {
            crate::CicdActions::FlakyTests { action } => match action {
                crate::CicdFlakyTestActions::Search { sort, .. } => {
                    assert_eq!(sort.as_deref(), Some("-failure_rate"));
                }
                _ => panic!("expected CicdFlakyTestActions::Search"),
            },
            _ => panic!("expected CicdActions::FlakyTests"),
        },
        _ => panic!("expected Commands::Cicd"),
    }
}

#[test]
fn test_cicd_flaky_tests_search_sort_accepts_positive_value() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "cicd", "flaky-tests", "search", "--sort", "fqn"])
        .expect("cicd flaky-tests search --sort fqn should parse");

    match cli.command {
        crate::Commands::Cicd { action } => match action {
            crate::CicdActions::FlakyTests { action } => match action {
                crate::CicdFlakyTestActions::Search { sort, .. } => {
                    assert_eq!(sort.as_deref(), Some("fqn"));
                }
                _ => panic!("expected CicdFlakyTestActions::Search"),
            },
            _ => panic!("expected CicdActions::FlakyTests"),
        },
        _ => panic!("expected Commands::Cicd"),
    }
}

#[test]
fn test_logs_list_sort_accepts_hyphen_timestamp() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "logs", "list", "--sort", "-timestamp"])
        .expect("logs list --sort -timestamp should parse");

    match cli.command {
        crate::Commands::Logs { action } => match action {
            crate::LogActions::List { sort, .. } => {
                assert_eq!(sort, "-timestamp");
            }
            _ => panic!("expected LogActions::List"),
        },
        _ => panic!("expected Commands::Logs"),
    }
}

#[test]
fn test_logs_patterns_parses_and_is_read_only() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "logs",
        "patterns",
        "--query",
        "status:error",
        "--pattern-field",
        "message",
        "--index",
        "main,security",
        "--group-by",
        "service,status",
    ])
    .expect("logs patterns should parse");

    match cli.command {
        crate::Commands::Logs {
            action:
                crate::LogActions::Patterns {
                    pattern_field,
                    sample_limit,
                    event_limit,
                    index,
                    group_by,
                    ..
                },
        } => {
            assert_eq!(pattern_field, "message");
            assert_eq!(sample_limit, 50);
            assert_eq!(event_limit, 10_000);
            assert_eq!(index, vec!["main", "security"]);
            assert_eq!(group_by, vec!["service", "status"]);
        }
        _ => panic!("expected LogActions::Patterns"),
    }

    let command = crate::Cli::command();
    let schema = crate::build_agent_schema(&command);
    let logs = schema["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["name"] == "logs")
        .expect("logs must be present in the agent schema");
    let patterns = logs["subcommands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["name"] == "patterns")
        .expect("logs patterns must be present in the agent schema");
    assert_eq!(patterns["read_only"], true);
}

#[test]
fn test_idp_entity_graph_commands_parse() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "query",
        "kind:service AND owner:payments",
        "--field",
        "name,owner",
        "--include",
        "owner_teams",
        "--order-by",
        "name:desc",
        "--limit",
        "50",
        "--cursor",
        "next-page",
        "--free-text-match",
        "fuzzy",
        "--include-total-count",
        "--timeseries-interval",
        "24h",
        "--relation-limit",
        "10",
        "--raw",
    ])
    .expect("IDP entity query should parse");

    match cli.command {
        crate::Commands::Idp {
            action: crate::IdpActions::Entities { action },
        } => match *action {
            crate::IdpEntitiesActions::Query { query, options } => {
                assert_eq!(query, "kind:service AND owner:payments");
                assert_eq!(options.field, vec!["name", "owner"]);
                assert_eq!(options.include, vec!["owner_teams"]);
                assert_eq!(options.order_by, vec!["name:desc"]);
                assert_eq!(options.limit, 50);
                assert_eq!(options.cursor.as_deref(), Some("next-page"));
                assert_eq!(options.free_text_match.as_deref(), Some("fuzzy"));
                assert!(options.include_total_count);
                assert_eq!(serde_json::json!(options.timeseries_interval), "24h");
                assert_eq!(options.relation_limit, 10);
                assert!(options.raw);
            }
            _ => panic!("expected IdpEntitiesActions::Query"),
        },
        _ => panic!("expected IdpEntitiesActions::Query"),
    }

    let kinds = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "kinds",
        "list",
        "--all",
        "--include-custom",
        "--include-low-level",
        "--exclude-integrations",
        "--experimental",
    ])
    .expect("IDP kinds list should parse");
    match kinds.command {
        crate::Commands::Idp {
            action:
                crate::IdpActions::Kinds {
                    action:
                        crate::IdpKindsActions::List {
                            all,
                            include_custom,
                            include_low_level,
                            exclude_integrations,
                            experimental,
                        },
                },
        } => {
            assert!(all);
            assert!(include_custom);
            assert!(include_low_level);
            assert!(exclude_integrations);
            assert!(experimental);
        }
        _ => panic!("expected IdpKindsActions::List"),
    }

    let find = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "find",
        "catalog",
        "--limit",
        "5",
        "--cursor",
        "next-page",
    ])
    .expect("IDP find should parse pagination options");
    match find.command {
        crate::Commands::Idp {
            action:
                crate::IdpActions::Find {
                    query,
                    limit,
                    cursor,
                },
        } => {
            assert_eq!(query, "catalog");
            assert_eq!(limit, 5);
            assert_eq!(cursor.as_deref(), Some("next-page"));
        }
        _ => panic!("expected IdpActions::Find"),
    }
}

#[test]
fn test_idp_experimental_and_integration_flags_parse() {
    use clap::Parser;

    // The pre-rename flag stays accepted for existing scripts.
    let legacy =
        crate::Cli::try_parse_from(["pup", "idp", "kinds", "list", "--exclude-experimental"])
            .expect("the legacy --exclude-experimental alias should parse");
    match legacy.command {
        crate::Commands::Idp {
            action:
                crate::IdpActions::Kinds {
                    action:
                        crate::IdpKindsActions::List {
                            exclude_integrations,
                            experimental,
                            ..
                        },
                },
        } => {
            assert!(exclude_integrations);
            assert!(!experimental);
        }
        _ => panic!("expected IdpKindsActions::List"),
    }

    // The curated index is local, so the experimental opt-in needs the live list.
    let error = crate::Cli::try_parse_from(["pup", "idp", "kinds", "list", "--experimental"])
        .err()
        .expect("--experimental without --all should be rejected");
    assert!(error.to_string().contains("--all"), "{error}");

    let describe = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "kinds",
        "describe",
        "code_violation",
        "--experimental",
    ])
    .expect("IDP kinds describe should accept --experimental");
    assert!(matches!(
        describe.command,
        crate::Commands::Idp {
            action: crate::IdpActions::Kinds {
                action: crate::IdpKindsActions::Describe {
                    experimental: true,
                    ..
                },
            },
        }
    ));

    for args in [
        &[
            "pup",
            "idp",
            "entities",
            "query",
            "kind:code_violation",
            "--experimental",
        ][..],
        &[
            "pup",
            "idp",
            "entities",
            "list",
            "--filter-kind",
            "code_violation",
            "--experimental",
        ],
        &[
            "pup",
            "idp",
            "entities",
            "facets",
            "kind:code_violation",
            "--facet",
            "status",
            "--experimental",
        ],
        &[
            "pup",
            "idp",
            "entities",
            "aggregate",
            "kind:code_violation",
            "--group-by",
            "status",
            "--experimental",
        ],
        &[
            "pup",
            "idp",
            "entities",
            "count",
            "--kind",
            "code_violation",
            "--experimental",
        ],
    ] {
        let cli = crate::Cli::try_parse_from(args).expect("entity command should parse");
        let experimental = match cli.command {
            crate::Commands::Idp {
                action: crate::IdpActions::Entities { action },
            } => match *action {
                crate::IdpEntitiesActions::Query { options, .. }
                | crate::IdpEntitiesActions::List { options, .. }
                | crate::IdpEntitiesActions::Search { options, .. } => options.experimental,
                crate::IdpEntitiesActions::Facets { experimental, .. }
                | crate::IdpEntitiesActions::Aggregate { experimental, .. }
                | crate::IdpEntitiesActions::Count { experimental, .. } => experimental,
            },
            _ => panic!("expected an IDP entities command"),
        };
        assert!(experimental, "{args:?}");
    }
}

#[test]
fn test_idp_entity_scoped_commands_parse() {
    use clap::Parser;

    let list = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "list",
        "--filter-kind",
        "integration.github.pull_request",
        "--field",
        "title,state",
        "--order-by",
        "updated_at:desc",
        "--limit",
        "10",
    ])
    .expect("IDP scoped entity list should parse");
    match list.command {
        crate::Commands::Idp {
            action: crate::IdpActions::Entities { action },
        } => match *action {
            crate::IdpEntitiesActions::List {
                filter_kind,
                options,
            } => {
                assert_eq!(filter_kind, "integration.github.pull_request");
                assert_eq!(options.field, vec!["title", "state"]);
                assert_eq!(options.order_by, vec!["updated_at:desc"]);
                assert_eq!(options.limit, 10);
            }
            _ => panic!("expected IdpEntitiesActions::List"),
        },
        _ => panic!("expected IdpEntitiesActions::List"),
    }

    let search = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "search",
        "--filter-kind",
        "service",
        "--query",
        "owner:idp OR team:idp",
        "--cursor",
        "next-page",
    ])
    .expect("IDP scoped entity search should parse");
    match search.command {
        crate::Commands::Idp {
            action: crate::IdpActions::Entities { action },
        } => match *action {
            crate::IdpEntitiesActions::Search {
                filter_kind,
                query,
                options,
            } => {
                assert_eq!(filter_kind, "service");
                assert_eq!(query, "owner:idp OR team:idp");
                assert_eq!(options.cursor.as_deref(), Some("next-page"));
            }
            _ => panic!("expected IdpEntitiesActions::Search"),
        },
        _ => panic!("expected IdpEntitiesActions::Search"),
    }

    assert!(crate::Cli::try_parse_from(["pup", "idp", "entities", "list"]).is_err());
    assert!(crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "search",
        "--filter-kind",
        "service"
    ])
    .is_err());
}

#[test]
fn test_idp_entity_count_and_formula_commands_parse() {
    use clap::Parser;

    let count = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "count",
        "lifecycle:production",
        "--kind",
        "service,datastore",
        "--kind",
        "team",
        "--distinct",
        "owner,tier",
        "--timeseries-interval",
        "24h",
        "--experimental",
        "--raw",
    ])
    .expect("IDP entity count should parse");
    match count.command {
        crate::Commands::Idp {
            action: crate::IdpActions::Entities { action },
        } => match *action {
            crate::IdpEntitiesActions::Count {
                filter,
                kind,
                distinct,
                timeseries_interval,
                from,
                to,
                experimental,
                raw,
            } => {
                assert_eq!(filter.as_deref(), Some("lifecycle:production"));
                assert_eq!(kind, vec!["service", "datastore", "team"]);
                assert_eq!(distinct, vec!["owner", "tier"]);
                assert_eq!(timeseries_interval.as_deref(), Some("24h"));
                assert!(from.is_none() && to.is_none());
                assert!(experimental && raw);
            }
            _ => panic!("expected IdpEntitiesActions::Count"),
        },
        _ => panic!("expected IdpEntitiesActions::Count"),
    }

    let aggregate = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "aggregate",
        "kind:service",
        "--group-by",
        "team",
        "--count",
        "unowned=_missing_:owner",
        "--formula",
        "unowned_pct=unowned * 100 / count",
        "--formula",
        "owned=count - unowned",
    ])
    .expect("IDP entity aggregate formulas should parse");
    match aggregate.command {
        crate::Commands::Idp {
            action: crate::IdpActions::Entities { action },
        } => match *action {
            crate::IdpEntitiesActions::Aggregate { formula, .. } => assert_eq!(
                formula,
                vec!["unowned_pct=unowned * 100 / count", "owned=count - unowned"]
            ),
            _ => panic!("expected IdpEntitiesActions::Aggregate"),
        },
        _ => panic!("expected IdpEntitiesActions::Aggregate"),
    }

    for args in [
        vec!["pup", "idp", "entities", "count"],
        vec![
            "pup", "idp", "entities", "count", "--kind", "service", "--from", "2h",
        ],
        vec![
            "pup",
            "idp",
            "entities",
            "count",
            "--kind",
            "service",
            "--timeseries-interval",
            "1h",
            "--from",
            "2h",
            "--to",
            "now",
        ],
    ] {
        assert!(
            crate::Cli::try_parse_from(&args).is_err(),
            "{args:?} should fail to parse"
        );
    }
}

#[test]
fn test_idp_convenience_help_routes_connected_context_to_entity_graph() {
    let idp = crate::Cli::command()
        .find_subcommand("idp")
        .expect("idp command should exist")
        .clone();
    let assist_help = idp
        .find_subcommand("assist")
        .expect("idp assist command should exist")
        .clone()
        .render_long_help()
        .to_string();
    let deps_help = idp
        .find_subcommand("deps")
        .expect("idp deps command should exist")
        .clone()
        .render_long_help()
        .to_string();
    let find_help = idp
        .find_subcommand("find")
        .expect("idp find command should exist")
        .clone()
        .render_long_help()
        .to_string();
    let deps_help = deps_help.split_whitespace().collect::<Vec<_>>().join(" ");
    let find_help = find_help.split_whitespace().collect::<Vec<_>>().join(" ");

    assert!(assist_help.contains("idp entities query"));
    assert!(!assist_help.contains("flagship"));
    assert!(deps_help.contains("runtime-observed"));
    assert!(deps_help.contains("past hour"));
    assert!(deps_help.contains("broader unified graph"));
    assert!(!deps_help.contains("env=prod"));
    assert!(find_help.contains("service-name lookup"));
    assert!(find_help.contains("supported for compatibility"));
    assert!(find_help.contains("idp entities query"));
}

#[test]
fn test_idp_entity_query_rejects_unknown_free_text_match_mode() {
    use clap::Parser;

    let result = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "query",
        "kind:service",
        "--free-text-match",
        "exact",
    ]);
    let Err(error) = result else {
        panic!("unsupported matching modes should fail during CLI parsing");
    };

    let message = error.to_string();
    assert!(message.contains("invalid value 'exact'"));
    assert!(message.contains("partial"));
    assert!(message.contains("fuzzy"));
    assert!(message.contains("semantic"));
}

#[test]
fn test_idp_entity_query_options_parse() {
    use clap::Parser;

    let list = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "list",
        "--filter-kind",
        "ai_skill",
        "--free-text-match",
        "semantic",
        "--timestamp-format",
        "iso",
        "--owned-by-my-teams",
    ])
    .expect("IDP entity query options should parse");
    match list.command {
        crate::Commands::Idp {
            action: crate::IdpActions::Entities { action },
        } => match *action {
            crate::IdpEntitiesActions::List { options, .. } => {
                assert_eq!(options.free_text_match.as_deref(), Some("semantic"));
                assert_eq!(options.timestamp_format.as_deref(), Some("iso"));
                assert!(options.owned_by_my_teams);
            }
            _ => panic!("expected IdpEntitiesActions::List"),
        },
        _ => panic!("expected IdpEntitiesActions::List"),
    }

    let Err(error) = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "query",
        "kind:service",
        "--timestamp-format",
        "rfc3339",
    ]) else {
        panic!("unsupported timestamp formats should fail during CLI parsing");
    };
    let message = error.to_string();
    assert!(
        message.contains("millis") && message.contains("iso"),
        "{message}"
    );

    let facets = crate::Cli::try_parse_from([
        "pup",
        "idp",
        "entities",
        "facets",
        "kind:service",
        "--facet",
        "requests_per_second",
        "--timeseries-interval",
        "24h",
    ])
    .expect("IDP facets should accept a measurement window");
    match facets.command {
        crate::Commands::Idp {
            action: crate::IdpActions::Entities { action },
        } => match *action {
            crate::IdpEntitiesActions::Facets {
                timeseries_interval,
                from,
                to,
                ..
            } => {
                assert_eq!(timeseries_interval.as_deref(), Some("24h"));
                assert!(from.is_none() && to.is_none());
            }
            _ => panic!("expected IdpEntitiesActions::Facets"),
        },
        _ => panic!("expected IdpEntitiesActions::Facets"),
    }
    let facet_args = [
        "pup",
        "idp",
        "entities",
        "facets",
        "kind:service",
        "--facet",
        "owner",
    ];
    for window in [
        &["--from", "2h"][..],
        &["--from", "2h", "--to", "1h", "--timeseries-interval", "24h"][..],
    ] {
        assert!(
            crate::Cli::try_parse_from([&facet_args[..], window].concat()).is_err(),
            "{window:?}"
        );
    }
}

#[test]
fn test_idp_entity_graph_schema_marks_commands_read_only() {
    use clap::CommandFactory;

    let schema = crate::build_agent_schema(&crate::Cli::command());
    let idp = schema["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["name"] == "idp")
        .unwrap();
    let kinds = idp["subcommands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["name"] == "kinds")
        .unwrap();
    let describe = kinds["subcommands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["name"] == "describe")
        .unwrap();
    assert_eq!(describe["read_only"], true);

    let entities = idp["subcommands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["name"] == "entities")
        .unwrap();
    let query = entities["subcommands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|command| command["name"] == "query")
        .unwrap();
    assert_eq!(query["read_only"], true);
    assert!(query["flags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|flag| flag["name"] == "--relation-limit"));

    for name in ["list", "search"] {
        let command = entities["subcommands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|command| command["name"] == name)
            .unwrap_or_else(|| panic!("idp entities {name} should exist"));
        assert_eq!(command["read_only"], true);
        assert!(command["flags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|flag| flag["name"] == "--filter-kind"));
    }

    for (name, flags) in [
        ("count", ["--kind", "--distinct"]),
        ("aggregate", ["--count", "--formula"]),
    ] {
        let command = entities["subcommands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|command| command["name"] == name)
            .unwrap_or_else(|| panic!("idp entities {name} should exist"));
        assert_eq!(command["read_only"], true);
        for flag_name in flags {
            assert!(
                command["flags"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|flag| flag["name"] == flag_name),
                "idp entities {name} should expose {flag_name}"
            );
        }
    }
}

#[test]
fn test_read_only_guard_allows_idp_entity_graph_commands() {
    use clap::CommandFactory;

    for args in [
        vec!["pup", "idp", "kinds", "list"],
        vec!["pup", "idp", "kinds", "describe", "service"],
        vec!["pup", "idp", "entities", "query", "kind:service"],
        vec!["pup", "idp", "entities", "list", "--filter-kind", "service"],
        vec![
            "pup",
            "idp",
            "entities",
            "search",
            "--filter-kind",
            "service",
            "--query",
            "owner:idp",
        ],
        vec!["pup", "idp", "entities", "count", "--kind", "service,team"],
    ] {
        let matches = crate::Cli::command().try_get_matches_from(args).unwrap();
        let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
        assert!(!crate::is_write_command_name(&leaf));
    }
}

#[test]
fn test_logs_search_and_aggregate_default_to_auto_storage() {
    use clap::Parser;

    let search = crate::Cli::try_parse_from(["pup", "logs", "search", "--query", "*"])
        .expect("logs search should parse");
    let aggregate = crate::Cli::try_parse_from(["pup", "logs", "aggregate"])
        .expect("logs aggregate should parse");

    match search.command {
        crate::Commands::Logs {
            action: crate::LogActions::Search { storage, .. },
        } => assert_eq!(storage.as_deref(), None),
        _ => panic!("expected LogActions::Search"),
    }
    match aggregate.command {
        crate::Commands::Logs {
            action: crate::LogActions::Aggregate { storage, .. },
        } => assert_eq!(storage.as_deref(), None),
        _ => panic!("expected LogActions::Aggregate"),
    }
}

#[test]
fn test_logs_search_and_aggregate_accept_explicit_auto_storage() {
    use clap::Parser;

    let search =
        crate::Cli::try_parse_from(["pup", "logs", "search", "--query", "*", "--storage", "auto"])
            .expect("logs search --storage auto should parse");
    let aggregate = crate::Cli::try_parse_from(["pup", "logs", "aggregate", "--storage", "auto"])
        .expect("logs aggregate --storage auto should parse");

    match search.command {
        crate::Commands::Logs {
            action: crate::LogActions::Search { storage, .. },
        } => assert_eq!(storage.as_deref(), Some("auto")),
        _ => panic!("expected LogActions::Search"),
    }
    match aggregate.command {
        crate::Commands::Logs {
            action: crate::LogActions::Aggregate { storage, .. },
        } => assert_eq!(storage.as_deref(), Some("auto")),
        _ => panic!("expected LogActions::Aggregate"),
    }
}

#[test]
fn test_logs_search_cursor_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "logs",
        "search",
        "--query",
        "*",
        "--cursor",
        "cursor-abc",
    ])
    .expect("logs search --cursor should parse");

    match cli.command {
        crate::Commands::Logs {
            action: crate::LogActions::Search { cursor, .. },
        } => {
            assert_eq!(cursor.as_deref(), Some("cursor-abc"));
        }
        _ => panic!("expected LogActions::Search"),
    }
}

#[test]
fn test_logs_list_and_query_cursor_parse() {
    use clap::Parser;

    let list = crate::Cli::try_parse_from(["pup", "logs", "list", "--cursor", "list-cursor"])
        .expect("logs list --cursor should parse");
    let query = crate::Cli::try_parse_from([
        "pup",
        "logs",
        "query",
        "--query",
        "status:error",
        "--cursor",
        "query-cursor",
    ])
    .expect("logs query --cursor should parse");

    match list.command {
        crate::Commands::Logs {
            action: crate::LogActions::List { cursor, .. },
        } => assert_eq!(cursor.as_deref(), Some("list-cursor")),
        _ => panic!("expected LogActions::List"),
    }
    match query.command {
        crate::Commands::Logs {
            action: crate::LogActions::Query { cursor, .. },
        } => assert_eq!(cursor.as_deref(), Some("query-cursor")),
        _ => panic!("expected LogActions::Query"),
    }
}

#[test]
fn test_logs_search_and_aggregate_storage_overrides_are_preserved() {
    use clap::Parser;

    let search = crate::Cli::try_parse_from([
        "pup",
        "logs",
        "search",
        "--query",
        "*",
        "--storage",
        "indexes",
    ])
    .expect("logs search --storage indexes should parse");
    let aggregate =
        crate::Cli::try_parse_from(["pup", "logs", "aggregate", "--storage", "online-archives"])
            .expect("logs aggregate --storage online-archives should parse");

    match search.command {
        crate::Commands::Logs {
            action: crate::LogActions::Search { storage, .. },
        } => assert_eq!(storage.as_deref(), Some("indexes")),
        _ => panic!("expected LogActions::Search"),
    }
    match aggregate.command {
        crate::Commands::Logs {
            action: crate::LogActions::Aggregate { storage, .. },
        } => assert_eq!(storage.as_deref(), Some("online-archives")),
        _ => panic!("expected LogActions::Aggregate"),
    }
}

#[test]
fn test_logs_saved_views_create_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "logs",
        "saved-views",
        "create",
        "--file",
        "view.json",
    ])
    .expect("logs saved-views create --file should parse");

    match cli.command {
        crate::Commands::Logs { action } => match action {
            crate::LogActions::SavedViews { action } => match action {
                crate::LogSavedViewActions::Create { file } => {
                    assert_eq!(file, "view.json");
                }
                _ => panic!("expected LogSavedViewActions::Create"),
            },
            _ => panic!("expected LogActions::SavedViews"),
        },
        _ => panic!("expected Commands::Logs"),
    }
}

#[test]
fn test_logs_storage_help_mentions_long_lookback_storage() {
    let cmd = crate::Cli::command();
    let logs_cmd = cmd
        .find_subcommand("logs")
        .expect("logs subcommand should exist");

    for subcommand in ["search", "aggregate", "list", "query"] {
        let mut command = logs_cmd
            .find_subcommand(subcommand)
            .unwrap_or_else(|| panic!("logs {subcommand} subcommand should exist"))
            .clone();
        let help = command.render_help().to_string();

        assert!(
            help.contains(
                "Long lookback queries may require flex or online-archives for full retention"
            ),
            "logs {subcommand} help should mention long-lookback storage guidance"
        );
    }
}

#[test]
fn test_traces_search_sort_accepts_hyphen_timestamp() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "traces",
        "search",
        "--query",
        "*",
        "--sort",
        "-timestamp",
    ])
    .expect("traces search --sort -timestamp should parse");

    match cli.command {
        crate::Commands::Traces { action } => match action {
            crate::TracesActions::Search { sort, .. } => {
                assert_eq!(sort, "-timestamp");
            }
            _ => panic!("expected TracesActions::Search"),
        },
        _ => panic!("expected Commands::Traces"),
    }
}

#[test]
fn test_security_rules_list_sort_accepts_hyphen_name() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "security", "rules", "list", "--sort", "-name"])
        .expect("security rules list --sort -name should parse");

    match cli.command {
        crate::Commands::Security { action } => match action {
            crate::SecurityActions::Rules { action } => match action {
                crate::SecurityRuleActions::List { sort, .. } => {
                    assert_eq!(sort.as_deref(), Some("-name"));
                }
                _ => panic!("expected SecurityRuleActions::List"),
            },
            _ => panic!("expected SecurityActions::Rules"),
        },
        _ => panic!("expected Commands::Security"),
    }
}

// -------------------------------------------------------------------------
// SymDB (duplicate of commands::symdb::tests::test_symdb_view_display, kept
// here because colocating would collide with the pre-existing copy).
// -------------------------------------------------------------------------

#[test]
fn test_symdb_view_display() {
    assert_eq!(crate::commands::symdb::SymdbView::Full.to_string(), "full");
    assert_eq!(
        crate::commands::symdb::SymdbView::Names.to_string(),
        "names"
    );
    assert_eq!(
        crate::commands::symdb::SymdbView::ProbeLocations.to_string(),
        "probe-locations"
    );
}

// -------------------------------------------------------------------------
// Audit logs alias: `pup audit` == `pup audit-logs`
// -------------------------------------------------------------------------

#[test]
fn test_audit_alias_search_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "audit",
        "search",
        "--query",
        "@action:deleted",
        "--from",
        "24h",
    ])
    .expect("pup audit search should parse via alias");

    match cli.command {
        crate::Commands::AuditLogs { action } => match action {
            crate::AuditLogActions::Search {
                query,
                from,
                to,
                limit,
            } => {
                assert_eq!(query, "@action:deleted");
                assert_eq!(from, "24h");
                assert_eq!(to, "now");
                assert_eq!(limit, 100);
            }
            _ => panic!("expected AuditLogActions::Search"),
        },
        _ => panic!("expected Commands::AuditLogs"),
    }
}

#[test]
fn test_audit_alias_list_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "audit", "list", "--from", "6h", "--limit", "50"])
        .expect("pup audit list should parse via alias");

    match cli.command {
        crate::Commands::AuditLogs { action } => match action {
            crate::AuditLogActions::List { from, to, limit } => {
                assert_eq!(from, "6h");
                assert_eq!(to, "now");
                assert_eq!(limit, 50);
            }
            _ => panic!("expected AuditLogActions::List"),
        },
        _ => panic!("expected Commands::AuditLogs"),
    }
}

#[test]
fn test_audit_canonical_name_still_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "audit-logs",
        "search",
        "--query",
        "@usr.email:admin@example.com",
    ])
    .expect("pup audit-logs search should still parse");

    match cli.command {
        crate::Commands::AuditLogs { action } => match action {
            crate::AuditLogActions::Search { query, .. } => {
                assert_eq!(query, "@usr.email:admin@example.com");
            }
            _ => panic!("expected AuditLogActions::Search"),
        },
        _ => panic!("expected Commands::AuditLogs"),
    }
}

#[test]
fn test_audit_search_all_flags() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "audit",
        "search",
        "--query",
        "@metadata.api_key.id:KEY123",
        "--from",
        "90d",
        "--to",
        "2026-01-01T00:00:00Z",
        "--limit",
        "200",
    ])
    .expect("pup audit search with all flags should parse");

    match cli.command {
        crate::Commands::AuditLogs { action } => match action {
            crate::AuditLogActions::Search {
                query,
                from,
                to,
                limit,
            } => {
                assert_eq!(query, "@metadata.api_key.id:KEY123");
                assert_eq!(from, "90d");
                assert_eq!(to, "2026-01-01T00:00:00Z");
                assert_eq!(limit, 200);
            }
            _ => panic!("expected AuditLogActions::Search"),
        },
        _ => panic!("expected Commands::AuditLogs"),
    }
}

#[test]
fn test_audit_alias_is_visible() {
    use clap::CommandFactory;

    let app = crate::Cli::command();
    // find_subcommand searches both canonical names and aliases
    let found = app.find_subcommand("audit");
    assert!(
        found.is_some(),
        "`audit` should be findable as a visible alias of audit-logs"
    );
    // confirm it resolves to the audit-logs command, not a different one
    assert_eq!(
        found.unwrap().get_name(),
        "audit-logs",
        "`audit` alias should resolve to the audit-logs command"
    );
}

// -------------------------------------------------------------------------
// Dashboard embedded widgets (pup dashboards widgets *)
// -------------------------------------------------------------------------

#[test]
fn test_dashboards_widgets_add_parses_as_write() {
    let matches = crate::Cli::command()
        .try_get_matches_from([
            "pup",
            "dashboards",
            "widgets",
            "add",
            "abc-123",
            "--file",
            "w.json",
        ])
        .unwrap();
    let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
    assert!(
        crate::is_write_command_name(&leaf),
        "dashboards widgets add must be classified as a write command, got leaf={leaf:?}"
    );
}

#[test]
fn test_dashboards_widgets_remove_parses_as_write() {
    let matches = crate::Cli::command()
        .try_get_matches_from([
            "pup",
            "dashboards",
            "widgets",
            "remove",
            "abc-123",
            "--index",
            "0",
        ])
        .unwrap();
    let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
    assert!(
        crate::is_write_command_name(&leaf),
        "dashboards widgets remove must be classified as a write command, got leaf={leaf:?}"
    );
}

#[test]
fn test_dashboards_widgets_types_parses_as_read() {
    let matches = crate::Cli::command()
        .try_get_matches_from(["pup", "dashboards", "widgets", "types"])
        .unwrap();
    let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
    assert!(
        !crate::is_write_command_name(&leaf),
        "dashboards widgets types must be classified as a read command, got leaf={leaf:?}"
    );
}

#[test]
fn test_dashboards_widgets_schema_parses_as_read() {
    let matches = crate::Cli::command()
        .try_get_matches_from(["pup", "dashboards", "widgets", "schema", "timeseries"])
        .unwrap();
    let leaf = crate::get_leaf_subcommand_name(&matches).unwrap();
    assert!(
        !crate::is_write_command_name(&leaf),
        "dashboards widgets schema must be classified as a read command, got leaf={leaf:?}"
    );
}

#[test]
fn test_dashboards_widgets_add_parses_args() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "dashboards",
        "widgets",
        "add",
        "abc-123",
        "--file",
        "widget.json",
    ])
    .expect("dashboards widgets add should parse");

    match cli.command {
        crate::Commands::Dashboards { action } => {
            let crate::DashboardActions::Widgets { action } = action else {
                panic!("expected DashboardActions::Widgets");
            };
            let crate::DashboardWidgetActions::Add { dash_id, file } = action else {
                panic!("expected DashboardWidgetActions::Add");
            };
            assert_eq!(dash_id, "abc-123");
            assert_eq!(file, "widget.json");
        }
        _ => panic!("expected Commands::Dashboards"),
    }
}

#[test]
fn test_dashboards_widgets_get_by_index_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "dashboards",
        "widgets",
        "get",
        "abc-123",
        "--index",
        "2",
    ])
    .expect("dashboards widgets get --index should parse");

    match cli.command {
        crate::Commands::Dashboards { action } => {
            let crate::DashboardActions::Widgets { action } = action else {
                panic!("expected DashboardActions::Widgets");
            };
            let crate::DashboardWidgetActions::Get {
                dash_id,
                widget_id,
                index,
            } = action
            else {
                panic!("expected DashboardWidgetActions::Get");
            };
            assert_eq!(dash_id, "abc-123");
            assert_eq!(widget_id, None);
            assert_eq!(index, Some(2));
        }
        _ => panic!("expected Commands::Dashboards"),
    }
}

#[test]
fn test_dashboards_widgets_get_requires_selector() {
    // Neither --widget-id nor --index provided — should fail clap validation.
    let result = crate::Cli::command().try_get_matches_from([
        "pup",
        "dashboards",
        "widgets",
        "get",
        "abc-123",
    ]);
    assert!(
        result.is_err(),
        "dashboards widgets get must require --widget-id or --index"
    );
}

#[test]
fn test_dashboards_widgets_get_rejects_both_selectors() {
    // Both --widget-id and --index provided — should fail clap's conflicts_with.
    let result = crate::Cli::command().try_get_matches_from([
        "pup",
        "dashboards",
        "widgets",
        "get",
        "abc-123",
        "--widget-id",
        "1",
        "--index",
        "0",
    ]);
    assert!(
        result.is_err(),
        "dashboards widgets get must reject --widget-id and --index together"
    );
}

#[test]
fn test_dashboards_widgets_schema_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "dashboards", "widgets", "schema", "timeseries"])
        .expect("dashboards widgets schema should parse");

    match cli.command {
        crate::Commands::Dashboards { action } => {
            let crate::DashboardActions::Widgets { action } = action else {
                panic!("expected DashboardActions::Widgets");
            };
            let crate::DashboardWidgetActions::Schema {
                r#type,
                offline,
                refresh,
                no_instructions,
            } = action
            else {
                panic!("expected DashboardWidgetActions::Schema");
            };
            assert_eq!(r#type, "timeseries");
            assert!(!offline);
            assert!(!refresh);
            assert!(!no_instructions);
        }
        _ => panic!("expected Commands::Dashboards"),
    }

    let cli = crate::Cli::try_parse_from([
        "pup",
        "dashboards",
        "widgets",
        "schema",
        "query_table",
        "--refresh",
        "--no-instructions",
    ])
    .expect("dashboards widgets schema flags should parse");
    match cli.command {
        crate::Commands::Dashboards {
            action:
                crate::DashboardActions::Widgets {
                    action:
                        crate::DashboardWidgetActions::Schema {
                            r#type,
                            offline,
                            refresh,
                            no_instructions,
                        },
                },
        } => {
            assert_eq!(r#type, "query_table");
            assert!(!offline);
            assert!(refresh);
            assert!(no_instructions);
        }
        _ => panic!("expected Commands::Dashboards"),
    }

    assert!(
        crate::Cli::try_parse_from([
            "pup",
            "dashboards",
            "widgets",
            "schema",
            "query_table",
            "--offline",
            "--refresh",
        ])
        .is_err(),
        "--offline and --refresh must conflict"
    );
}

// -------------------------------------------------------------------------
// Top-level saved widgets (pup saved-widgets *)
// -------------------------------------------------------------------------

#[test]
fn test_saved_widgets_list_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "saved-widgets",
        "list",
        "logs_reports",
        "--page-size",
        "10",
    ])
    .expect("pup saved-widgets list should parse");

    match cli.command {
        crate::Commands::SavedWidgets { action } => match action {
            crate::WidgetActions::List {
                experience_type,
                page_size,
                ..
            } => {
                assert_eq!(experience_type, "logs_reports");
                assert_eq!(page_size, Some(10));
            }
            _ => panic!("expected WidgetActions::List"),
        },
        _ => panic!("expected Commands::SavedWidgets"),
    }
}

#[test]
fn test_saved_widgets_get_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "saved-widgets",
        "get",
        "ccm_reports",
        "uuid-here-123",
    ])
    .expect("pup saved-widgets get should parse");

    match cli.command {
        crate::Commands::SavedWidgets { action } => match action {
            crate::WidgetActions::Get {
                experience_type,
                widget_id,
            } => {
                assert_eq!(experience_type, "ccm_reports");
                assert_eq!(widget_id, "uuid-here-123");
            }
            _ => panic!("expected WidgetActions::Get"),
        },
        _ => panic!("expected Commands::SavedWidgets"),
    }
}

// -------------------------------------------------------------------------
// Org-wide widget search (pup widgets search)
// -------------------------------------------------------------------------

#[test]
fn test_widgets_search_parses() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from([
        "pup",
        "widgets",
        "search",
        "log",
        "ingestion",
        "--limit",
        "5",
        "--source-type",
        "custom",
        "--parent-type",
        "dashboard",
    ])
    .expect("pup widgets search should parse");

    match cli.command {
        crate::Commands::Widgets { action } => {
            let crate::WidgetSearchActions::Search {
                query,
                limit,
                source_type,
                parent_type,
                widget_type,
                ..
            } = action;
            assert_eq!(query, vec!["log", "ingestion"]);
            assert_eq!(limit, 5);
            assert_eq!(source_type.as_deref(), Some("custom"));
            assert_eq!(parent_type.as_deref(), Some("dashboard"));
            assert_eq!(widget_type, None);
        }
        _ => panic!("expected Commands::Widgets"),
    }
}

#[test]
fn test_widgets_search_default_limit() {
    use clap::Parser;

    let cli = crate::Cli::try_parse_from(["pup", "widgets", "search", "cpu"])
        .expect("pup widgets search should parse");
    match cli.command {
        crate::Commands::Widgets { action } => {
            let crate::WidgetSearchActions::Search { limit, .. } = action;
            assert_eq!(limit, 10);
        }
        _ => panic!("expected Commands::Widgets"),
    }
}

#[test]
fn test_widgets_search_rejects_bad_input() {
    use clap::Parser;

    let cases: [&[&str]; 4] = [
        &["pup", "widgets", "search"],
        &["pup", "widgets", "search", "cpu", "--limit", "0"],
        &["pup", "widgets", "search", "cpu", "--limit", "101"],
        &["pup", "widgets", "search", "cpu", "--source-type", "both"],
    ];
    for args in cases {
        assert!(
            crate::Cli::try_parse_from(args).is_err(),
            "expected parse error for {args:?}"
        );
    }
    assert!(crate::Cli::try_parse_from(["pup", "widgets", "list"]).is_err());
}

// -------------------------------------------------------------------------
// Envelope opt-out and legacy agent-mode flags
// -------------------------------------------------------------------------

#[test]
fn test_no_envelope_and_legacy_no_agent_flags_parse() {
    // Scripts written against agent mode pass --no-agent to get the raw body;
    // main_inner requests raw output for either flag (no_envelope || no_agent).
    let cli = crate::Cli::try_parse_from(["pup", "--no-envelope", "monitors", "list"]).unwrap();
    assert!(cli.no_envelope && !cli.no_agent);
    let cli = crate::Cli::try_parse_from(["pup", "--no-agent", "monitors", "list"]).unwrap();
    assert!(cli.no_agent && !cli.no_envelope);
    let cli = crate::Cli::try_parse_from(["pup", "monitors", "list"]).unwrap();
    assert!(
        !cli.no_envelope && !cli.no_agent,
        "the envelope is the default"
    );
}

#[test]
fn test_enable_pii_redaction_flag_parses_globally() {
    let before =
        crate::Cli::try_parse_from(["pup", "--enable-pii-redaction", "monitors", "list"]).unwrap();
    assert!(before.enable_pii_redaction);

    let after =
        crate::Cli::try_parse_from(["pup", "monitors", "list", "--enable-pii-redaction"]).unwrap();
    assert!(after.enable_pii_redaction);

    let default = crate::Cli::try_parse_from(["pup", "monitors", "list"]).unwrap();
    assert!(!default.enable_pii_redaction);

    let help = crate::Cli::command().render_long_help().to_string();
    assert!(
        help.contains("--enable-pii-redaction"),
        "--enable-pii-redaction should be documented in help"
    );
}

#[test]
fn test_only_no_agent_opts_out_of_agent_auto_approve() {
    let _guard = crate::test_utils::ENV_LOCK.blocking_lock();
    crate::useragent::clear_all_agent_vars();
    std::env::set_var("CLAUDECODE", "1");
    let approves = |args: &[&str]| {
        let cli = crate::Cli::try_parse_from(args).unwrap();
        crate::useragent::agent_auto_approves(cli.no_agent)
    };
    let default = approves(&["pup", "monitors", "list"]);
    let no_envelope = approves(&["pup", "--no-envelope", "monitors", "list"]);
    let no_agent = approves(&["pup", "--no-agent", "monitors", "list"]);
    std::env::remove_var("CLAUDECODE");
    assert!(default, "a detected agent auto-approves");
    assert!(no_envelope, "--no-envelope only changes output");
    assert!(!no_agent, "--no-agent opts out of agent auto-approve");
}

#[test]
fn test_legacy_agent_flag_is_a_hidden_no_op() {
    let cli = crate::Cli::try_parse_from(["pup", "--agent", "monitors", "list"]).unwrap();
    assert!(!cli.no_envelope);
    let help = crate::Cli::command().render_long_help().to_string();
    assert!(help.contains("--no-envelope"), "opt-out must be documented");
    assert!(
        !help
            .lines()
            .any(|line| line.trim_start().starts_with("--agent")),
        "--agent should be hidden: {help}"
    );
}

#[test]
fn test_format_metadata_flags_parse() {
    let result = crate::Cli::try_parse_from([
        "pup",
        "format",
        "--count",
        "1",
        "--command",
        "x",
        "--next-action",
        "y",
    ]);
    assert!(result.is_ok(), "{:?}", result.err());
}

#[test]
fn test_unknown_flag_is_still_rejected() {
    assert!(crate::Cli::try_parse_from(["pup", "--agnet", "monitors", "list"]).is_err());
}

// -------------------------------------------------------------------------
// Continuation hints name each command's real cursor flag
// -------------------------------------------------------------------------

#[test]
fn test_continuation_flags_read_each_commands_own_flags() {
    let cmd = crate::cli_command();
    let flags = |path: &str| crate::continuation_flags(&cmd, path);
    assert_eq!(flags("logs search").cursor.as_deref(), Some("--cursor"));
    assert_eq!(
        flags("deployment-gates gates list").cursor.as_deref(),
        Some("--cursor")
    );
    assert_eq!(
        flags("llm-obs patterns points").cursor.as_deref(),
        Some("--page-token")
    );
    let monitors_search = flags("monitors search");
    assert_eq!(monitors_search.page.as_deref(), Some("--page"));
    assert!(monitors_search.cursor.is_none());
    for path in ["users list", "cases search", "ddsql schema columns"] {
        assert_eq!(flags(path).page.as_deref(), Some("--page"), "{path}");
    }
}

fn parses(args: &[&str]) -> Result<clap::ArgMatches, clap::Error> {
    crate::cli_command().try_get_matches_from(std::iter::once("pup").chain(args.iter().copied()))
}

#[test]
fn test_cli_command_debug_assert() {
    crate::cli_command().debug_assert();
}

#[test]
fn test_migrated_commands_accept_new_and_legacy_pagination_flags() {
    let ok: &[&[&str]] = &[
        &[
            "deployment-gates",
            "gates",
            "list",
            "--cursor",
            "c",
            "--page-size",
            "5",
        ],
        &[
            "deployment-gates",
            "gates",
            "list",
            "--page-cursor",
            "c",
            "--limit",
            "5",
        ],
        &[
            "cicd",
            "flaky-tests",
            "search",
            "--page-token",
            "c",
            "--limit",
            "5",
        ],
        &[
            "llm-obs",
            "projects",
            "list",
            "--cursor",
            "c",
            "--page-size",
            "5",
        ],
        &["monitors", "search", "--page", "1", "--page-size", "5"],
        &["monitors", "search", "--per-page", "5"],
        &["users", "list", "--page-number", "1", "--page-size", "5"],
        &["users", "list", "--limit", "5"],
        &["cases", "search", "--page-number", "1", "--per-page", "5"],
        &[
            "ddsql", "schema", "tables", "--offset", "50", "--limit", "25",
        ],
        &[
            "ddsql",
            "schema",
            "columns",
            "--table-id",
            "t",
            "--page",
            "2",
        ],
        &[
            "llm-obs",
            "experiments",
            "events",
            "list",
            "e1",
            "--offset",
            "20",
        ],
    ];
    for args in ok {
        assert!(parses(args).is_ok(), "should parse: {args:?}");
    }
    assert!(parses(&["users", "list", "--page", "1", "--page-number", "1"]).is_err());
    assert!(parses(&["ddsql", "schema", "tables", "--offset", "1", "--page", "1"]).is_err());
}

#[test]
fn test_continuation_flags_are_empty_without_flags_or_command() {
    let cmd = crate::cli_command();
    let none = crate::output::ContinuationFlags::default();
    assert_eq!(crate::continuation_flags(&cmd, "monitors get"), none);
    assert_eq!(crate::continuation_flags(&cmd, "no-such-command"), none);
}

#[test]
fn test_rum_gated_verbs_parse_when_absent_from_generated_surface() {
    for args in [
        &["pup", "rum", "metrics", "list"][..],
        &["pup", "rum", "metrics", "get", "m1"],
        &["pup", "rum", "metrics", "create", "--file", "m.json"],
        &["pup", "rum", "metrics", "update", "m1", "--file", "m.json"],
        &["pup", "rum", "metrics", "delete", "m1"],
        &[
            "pup",
            "rum",
            "retention-filters",
            "list",
            "11111111-2222-3333-4444-555555555555",
        ],
        &[
            "pup",
            "rum",
            "retention-filters",
            "get",
            "11111111-2222-3333-4444-555555555555",
            "rf1",
        ],
        &[
            "pup",
            "rum",
            "retention-filters",
            "create",
            "11111111-2222-3333-4444-555555555555",
            "--file",
            "rf.json",
        ],
        &[
            "pup",
            "rum",
            "retention-filters",
            "update",
            "11111111-2222-3333-4444-555555555555",
            "rf1",
            "--file",
            "rf.json",
        ],
        &[
            "pup",
            "rum",
            "retention-filters",
            "delete",
            "11111111-2222-3333-4444-555555555555",
            "rf1",
        ],
    ] {
        assert!(
            crate::Cli::try_parse_from(args).is_ok(),
            "expected {args:?} to parse"
        );
    }
}

#[test]
fn test_rum_gated_verbs_reject_missing_args_and_unknown_verbs() {
    for args in [
        &["pup", "rum", "metrics", "get"][..],
        &["pup", "rum", "metrics", "update", "m1"],
        &["pup", "rum", "retention-filters", "list"],
        &[
            "pup",
            "rum",
            "retention-filters",
            "delete",
            "11111111-2222-3333-4444-555555555555",
        ],
        &[
            "pup",
            "rum",
            "retention-filters",
            "create",
            "11111111-2222-3333-4444-555555555555",
        ],
        &["pup", "rum", "metrics", "purge"],
    ] {
        assert!(
            crate::Cli::try_parse_from(args).is_err(),
            "expected {args:?} to be rejected"
        );
    }
}

#[test]
fn test_error_tracking_issues_get_parses_whether_hand_written_or_generated() {
    let args = ["pup", "error-tracking", "issues", "get", "issue-id"];
    assert!(
        crate::Cli::try_parse_from(args).is_ok(),
        "expected {args:?} to parse"
    );
}

#[test]
fn test_error_tracking_issues_rejects_missing_id_and_unknown_verbs() {
    for args in [
        &["pup", "error-tracking", "issues", "get"][..],
        &["pup", "error-tracking", "issues", "purge"],
    ] {
        assert!(
            crate::Cli::try_parse_from(args).is_err(),
            "expected {args:?} to be rejected"
        );
    }
}
