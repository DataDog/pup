mod document;
#[cfg(not(target_arch = "wasm32"))]
mod editor;

use std::io::Write;

use anyhow::{bail, Context, Result};
use clap::{ArgGroup, Args, Subcommand};
use serde_json::{json, Map, Value};

#[cfg(test)]
use crate::commands::dashboards::{widget_definition_schema, widget_definition_template};
use crate::config::{Config, OutputFormat};
use crate::{formatter, raw_client, util_ext};

const NOTEBOOKS_BASE: &str = "/api/v2/notebooks";
const NOTEBOOKS_SEARCH: &str = "/api/v2/notebooks/search";
const CURRENT_USER: &str = "/api/v2/current_user";
const RESTRICTION_POLICIES_BASE: &str = "/api/v2/restriction_policy";
const JSONAPI_MEDIA_TYPE: &str = "application/vnd.api+json";
const JSON_MEDIA_TYPE: &str = "application/json";
const MARKDOWN_MEDIA_TYPE: &str = "text/markdown";
const MAX_NOTEBOOK_RESULTS: usize = 1000;

/// Work with Datadog notebooks, sections, tasks, and widgets.
#[derive(Subcommand, Debug)]
pub(crate) enum NotebookActions {
    /// Search notebook names and contents
    #[command(visible_alias = "list")]
    Search(NotebookDiscoveryArgs),
    /// Create a notebook
    ///
    /// Reads Markdown after --, from --file, or stdin. Supply a leading H1 title,
    /// --title, or a legacy frontmatter title. --file-json accepts a JSON:API resource.
    /// --title without an explicit Markdown source creates an empty notebook;
    /// use --file - to combine a title with piped Markdown. Use --private to
    /// restrict the new notebook to the current user. Writes the created notebook.
    #[command(
        verbatim_doc_comment,
        override_usage = "pup notebooks create [OPTIONS] [-- <MARKDOWN>]\n       \
                          pup notebooks create [OPTIONS] --file <PATH>\n       \
                          pup notebooks create [OPTIONS] --file-json <PATH>"
    )]
    Create(DocumentCreateArgs),
    /// Get a notebook or section
    ///
    /// Returns the JSON:API resource in Pup's default envelope. Use --output markdown
    /// for a Markdown document; --section selects a heading and its descendants.
    #[command(verbatim_doc_comment)]
    Get(GetArgs),
    /// Open a notebook in your default browser
    Open(NotebookArg),
    /// Open a notebook in $EDITOR and sync saves
    ///
    /// Opens the fetched Markdown in $EDITOR (default: vi; notepad on Windows). File saves sync while
    /// the editor runs; exiting the editor flushes pending changes. Use a waiting
    /// command, such as EDITOR="code --wait", for GUI editors. --section selects
    /// a section and its descendants. Writes no stdout. Failed sessions retain
    /// the local Markdown file for recovery. Requires the native Pup CLI.
    #[command(verbatim_doc_comment)]
    Editor(EditorArgs),
    /// Update notebook metadata without replacing content
    ///
    /// Use --title or a JSON:API notebook resource in --file. Content changes
    /// belong in replace or append. Legacy cell JSON is not accepted.
    #[command(verbatim_doc_comment)]
    Update(MetadataUpdateArgs),
    /// Replace notebook or section content
    ///
    /// Reads Markdown after --, from --file, or stdin. --file-json accepts a JSON
    /// operations request containing one replace operation with a data.markdown string.
    /// A full-document leading H1 updates the title; section headings remain section content.
    /// With --section, nonempty replacement content must begin with a heading.
    /// Other metadata is preserved unless --title selects a combined document write.
    /// Returns the full updated notebook, including after a section is removed.
    /// Empty content must be explicitly supplied to clear a document or remove a section.
    #[command(verbatim_doc_comment)]
    Replace(DocumentTargetArgs),
    /// Replace exact prose with match-count checks
    ///
    /// Supply OLD and NEW text after --, or a JSON operations request through --file-json.
    /// JSON example: {"operations":[{"op":"edit","data":{"old_text":"before","new_text":"after"}}]}
    /// JSON accepts 1–100 operations, all with op "edit", applied in order.
    /// Each edit sees earlier results. The API rejects the whole batch if a section
    /// is missing or a match count differs (default: 1). --expect sets the inline count.
    /// --section scopes inline edits. Leniency affects widget validation only.
    /// --base FILE and --revision UUID supply advisory context, not concurrency guards.
    /// Returns the full updated notebook.
    #[command(verbatim_doc_comment)]
    Edit(EditArgs),
    /// Append Markdown content to a notebook or section
    ///
    /// Reads Markdown after --, from --file, or stdin. --section appends at the end
    /// of a section and its descendants. --file-json accepts a JSON operations
    /// request containing one append operation with an optional scope and
    /// data.markdown string.
    /// Returns the full updated notebook.
    #[command(verbatim_doc_comment)]
    Append(AppendArgs),
    /// Clear notebook content or remove a section and its descendants
    ///
    /// Preserves the notebook and its metadata. --file-json accepts a JSON
    /// operations request containing one remove operation. Returns the full
    /// updated notebook, including when no content remains. Use delete to
    /// delete the notebook itself.
    #[command(verbatim_doc_comment)]
    Remove(RemoveArgs),
    /// Compare supplied Markdown with the current notebook or section
    ///
    /// Writes a unified diff and exits 1 when different; writes nothing and exits
    /// 0 when equal, or 2 on error. By default, volatile read-only frontmatter is ignored.
    #[command(verbatim_doc_comment)]
    Diff(DiffArgs),
    /// Delete a notebook
    Delete(NotebookArg),
    /// Manage annotations on notebook pages
    Annotations {
        #[command(subcommand)]
        action: crate::AnnotationsActions,
    },
    /// Manage notebook folders
    Folders {
        #[command(subcommand)]
        action: crate::commands::notebook_folders::FolderActions,
    },
    /// Upload and download images embedded in notebook content
    Images {
        #[command(subcommand)]
        action: NotebookImagesActions,
    },
    /// List and inspect notebook sections
    ///
    /// A notebook ID directly after `sections` defaults to list:
    ///   pup notebooks sections 123
    ///   pup notebooks sections list 123
    #[command(verbatim_doc_comment)]
    Sections(SectionsArgs),
    /// Read and mutate notebook tasks
    ///
    /// A notebook ID directly after `tasks` defaults to list and accepts filters:
    ///   pup notebooks tasks 123 --unchecked
    /// Writes print the returned task, or null for an empty acknowledgment.
    #[command(verbatim_doc_comment)]
    Tasks(TasksArgs),
    /// Read and mutate notebook widgets
    ///
    /// A notebook ID directly after `widgets` defaults to list:
    ///   pup notebooks widgets 123
    ///   pup notebooks widgets list 123
    #[command(verbatim_doc_comment)]
    Widgets(WidgetsArgs),
}

impl NotebookActions {
    pub(crate) fn is_local_discovery(&self) -> bool {
        matches!(
            self,
            Self::Open(_)
                | Self::Widgets(WidgetsArgs {
                    command: Some(
                        WidgetCommands::Types | WidgetCommands::Schema { offline: true, .. }
                    ),
                    ..
                })
        )
    }

    pub(crate) fn defers_auth_validation(&self) -> bool {
        matches!(
            self,
            Self::Widgets(WidgetsArgs {
                command: Some(WidgetCommands::Schema { .. }),
                ..
            })
        )
    }

    #[cfg(not(feature = "browser"))]
    pub(crate) fn is_auto_widget_schema(&self) -> bool {
        matches!(
            self,
            Self::Widgets(WidgetsArgs {
                command: Some(WidgetCommands::Schema {
                    offline: false,
                    refresh: false,
                    ..
                }),
                ..
            })
        )
    }
}

#[derive(Subcommand, Debug)]
pub(crate) enum NotebookImagesActions {
    /// Upload a local image and return its notebook content URL
    Upload {
        /// Path to the local image file
        file: String,
        /// Image format; inferred from the file extension when omitted
        #[arg(long)]
        format: Option<String>,
    },
    /// Download a notebook image
    Download {
        /// Image UUID, content URL path, or full URL
        image_ref: String,
        /// Local destination path
        #[arg(long)]
        out: String,
    },
}

#[derive(Args, Debug)]
pub(crate) struct NotebookDiscoveryArgs {
    /// Optional text to find in notebook names or contents
    #[arg(long, value_name = "TEXT")]
    query: Option<String>,
    /// Filter results using FIELD:VALUE; repeat for multiple filters
    ///
    /// Fields: author.handle, author (alias), type, tags,
    /// metadata.has_computational_cells, modified_from, modified_to, id,
    /// dataset_id, experience_type, deleted, deleted_at, and show_favorites.
    /// Use author.handle:USER_HANDLE for an exact author match. Supply each field
    /// once; separate multiple values with commas, as in tags:production,staging.
    #[arg(long = "filter", value_name = "FIELD:VALUE")]
    filters: Vec<String>,
    /// Sort field; prefix with '-' for descending order
    #[arg(
        long,
        default_value = "name",
        value_name = "FIELD",
        allow_hyphen_values = true
    )]
    sort: String,
    /// Maximum number of results to return
    #[arg(long, default_value_t = 20, value_name = "COUNT")]
    limit: usize,
}

#[derive(Args, Debug)]
pub(crate) struct NotebookArg {
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
}

#[derive(Args, Debug)]
pub(crate) struct DocumentCreateArgs {
    /// Reject invalid widget definitions introduced by this write
    #[arg(long)]
    strict: bool,
    /// Print only the created notebook ID (legacy compatibility)
    #[arg(long = "markdown", hide = true)]
    markdown_output: bool,
    /// Restrict the new notebook to the current user
    ///
    /// Restricts an empty notebook before writing content. Body-only input leaves
    /// its title empty; use --title or a leading H1 to name it.
    #[arg(long)]
    private: bool,
    /// Set the notebook title; an empty string explicitly leaves it untitled
    #[arg(long, value_name = "TITLE", conflicts_with = "file_json")]
    title: Option<String>,
    /// Inline Markdown document; must follow --
    #[arg(
        value_name = "MARKDOWN", last = true,
        conflicts_with_all = ["file", "file_json"]
    )]
    markdown: Option<String>,
    /// Read Markdown from PATH; use - for standard input
    #[arg(long, value_name = "PATH", conflicts_with_all = ["markdown", "file_json"])]
    file: Option<String>,
    /// Read a JSON:API resource envelope from PATH; use - for standard input
    #[arg(long, value_name = "PATH", conflicts_with_all = ["markdown", "file"])]
    file_json: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct GetArgs {
    /// Print the notebook as Markdown
    #[arg(long = "markdown", hide = true)]
    markdown_output: bool,
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Select a section by ID
    #[arg(long, value_name = "SECTION_ID", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    section: Option<String>,
    /// Include related JSON resources in the same read
    #[arg(long, value_delimiter = ',', value_parser = ["sections", "tasks", "widgets"], conflicts_with_all = ["section", "markdown_output"])]
    include: Vec<String>,
    /// Select fields on included or individually selected sections
    #[arg(long, value_delimiter = ',', value_parser = ["heading", "level", "path", "position", "markdown", "document_revision", "notebook"], conflicts_with = "markdown_output")]
    section_fields: Vec<String>,
}

#[derive(Args, Debug)]
pub(crate) struct EditorArgs {
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Edit this section and its descendants
    #[arg(long, value_name = "SECTION_ID", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    section: Option<String>,
    /// Reject invalid widget definitions introduced by this write
    #[arg(long)]
    strict: bool,
}

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("metadata").required(true).args(["title", "file"])))]
pub(crate) struct MetadataUpdateArgs {
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Set the notebook title; an empty string clears it
    #[arg(long, conflicts_with = "file")]
    title: Option<String>,
    /// JSON:API notebook metadata patch; use - for standard input
    #[arg(long, value_name = "PATH")]
    file: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct DocumentTargetArgs {
    /// Reject invalid widget definitions introduced by this write
    #[arg(long)]
    strict: bool,
    /// Print the notebook as Markdown
    #[arg(long = "markdown", hide = true)]
    markdown_output: bool,
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Select a section by ID
    #[arg(long, value_name = "SECTION_ID", conflicts_with = "file_json", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    section: Option<String>,
    /// Set the notebook title along with the replacement content; may be empty
    #[arg(long, value_name = "TITLE", conflicts_with_all = ["section", "file_json"])]
    title: Option<String>,
    /// Inline Markdown document or fragment; must follow --
    #[arg(
        value_name = "MARKDOWN", last = true,
        conflicts_with_all = ["file", "file_json"]
    )]
    markdown: Option<String>,
    /// Read Markdown from PATH; use - for standard input
    #[arg(long, value_name = "PATH", conflicts_with_all = ["markdown", "file_json"])]
    file: Option<String>,
    /// Read a JSON operations request from PATH; use - for standard input
    #[arg(long, value_name = "PATH", conflicts_with_all = ["markdown", "file"])]
    file_json: Option<String>,
}

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("edit_input").required(true).args(["replacements", "file_json"])))]
pub(crate) struct EditArgs {
    /// Reject invalid widget definitions introduced by this write
    #[arg(long)]
    strict: bool,
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Exact OLD and NEW text; must follow --
    #[arg(last = true, num_args = 2, value_names = ["OLD", "NEW"], conflicts_with = "file_json")]
    replacements: Vec<String>,
    /// JSON operations request containing edits; use - for standard input
    #[arg(long, value_name = "PATH", conflicts_with_all = ["base", "revision"])]
    file_json: Option<String>,
    /// Limit inline replacement to a section and its descendants
    #[arg(long, value_name = "SECTION_ID", requires = "replacements", conflicts_with = "file_json", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    section: Option<String>,
    /// Expected exact match count for inline replacement (default: 1)
    #[arg(long, value_name = "COUNT", requires = "replacements", conflicts_with = "file_json", value_parser = clap::value_parser!(u32).range(1..))]
    expect: Option<u32>,
    /// Read advisory revision context from exported Markdown; use - for stdin
    #[arg(long, value_name = "PATH", conflicts_with = "revision")]
    base: Option<String>,
    /// Optional advisory document revision UUID
    #[arg(long, value_name = "UUID", conflicts_with = "base")]
    revision: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct AppendArgs {
    /// Reject invalid widget definitions introduced by this write
    #[arg(long)]
    strict: bool,
    /// Print the updated notebook as Markdown
    #[arg(long = "markdown", hide = true)]
    markdown_output: bool,
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Append after a section's existing content and descendants
    #[arg(long, value_name = "SECTION_ID", conflicts_with = "file_json", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    section: Option<String>,
    /// Inline Markdown fragment; must follow --
    #[arg(value_name = "MARKDOWN", last = true, conflicts_with_all = ["file", "file_json"])]
    markdown: Option<String>,
    /// Markdown fragment file; use - for standard input
    #[arg(long, value_name = "PATH", conflicts_with_all = ["markdown", "file_json"])]
    file: Option<String>,
    /// JSON operations request with one append; use - for standard input
    #[arg(long, value_name = "PATH", conflicts_with_all = ["markdown", "file"])]
    file_json: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct RemoveArgs {
    /// Reject invalid widget definitions introduced by this write
    #[arg(long)]
    strict: bool,
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Remove this section and its descendants instead of clearing the body
    #[arg(long, value_name = "SECTION_ID", conflicts_with = "file_json", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    section: Option<String>,
    /// JSON operations request with one remove; use - for standard input
    #[arg(long, value_name = "PATH")]
    file_json: Option<String>,
}

#[derive(Args, Debug)]
pub(crate) struct DiffArgs {
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Select a section by ID
    #[arg(long, value_name = "SECTION_ID", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    section: Option<String>,
    /// Inline Markdown document or fragment; must follow --
    #[arg(value_name = "MARKDOWN", last = true, conflicts_with = "file")]
    markdown: Option<String>,
    /// Read Markdown from PATH; use - for standard input
    #[arg(long, value_name = "PATH", conflicts_with = "markdown")]
    file: Option<String>,
    /// Include volatile read-only frontmatter in the comparison
    #[arg(long)]
    exact: bool,
}

#[derive(Args, Debug)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub(crate) struct SectionsArgs {
    #[command(subcommand)]
    command: Option<SectionCommands>,
    /// Notebook ID; shorthand for `sections list NOTEBOOK_ID`
    #[arg(value_name = "NOTEBOOK_ID", required = true, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: Option<String>,
}

#[derive(Subcommand, Debug)]
enum SectionCommands {
    /// List section resources in document order
    List(NotebookArg),
    /// Get one structured section resource
    Get {
        /// Notebook ID
        #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
        notebook_id: String,
        /// Section ID
        #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
        section_id: String,
    },
}

#[derive(Args, Debug)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub(crate) struct TasksArgs {
    #[command(subcommand)]
    command: Option<TaskCommands>,
    #[command(flatten)]
    list: TaskListArgs,
}

#[derive(Subcommand, Debug)]
enum TaskCommands {
    /// List tasks in document order
    List(TaskListArgs),
    /// Get one task
    Get(TaskTarget),
    /// Mark a task checked
    Check(TaskTarget),
    /// Mark a task unchecked
    Uncheck(TaskTarget),
    /// Update task text or checked state
    ///
    /// --file requires data.type "notebook_tasks", a data.id matching TASK_ID,
    /// and data.attributes.text, checked, or both. document_revision is optional
    /// advisory context in data.attributes. Text replaces all inline content
    /// with plain text; an empty string clears it and Markdown is stored literally.
    /// Example (use the target task's ID):
    ///   {"data":{"type":"notebook_tasks","id":"task_abc",
    ///            "attributes":{"checked":true}}}
    #[command(verbatim_doc_comment)]
    Update(TaskUpdateArgs),
}

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("change").required(true).args(["text", "file"])))]
struct TaskUpdateArgs {
    #[command(flatten)]
    target: TaskTarget,
    /// Replacement plain text; an empty string clears the task text
    #[arg(long, conflicts_with = "file")]
    text: Option<String>,
    /// JSON:API task patch or fetched task resource; use - for standard input
    #[arg(long, value_name = "PATH")]
    file: Option<String>,
}

#[derive(Args, Debug)]
struct TaskTarget {
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Task ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    task_id: String,
}

#[derive(Args, Debug)]
struct TaskListArgs {
    /// Notebook ID
    #[arg(required = true, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: Option<String>,
    /// Return only checked tasks
    #[arg(long, conflicts_with = "unchecked")]
    checked: bool,
    /// Return only unchecked tasks
    #[arg(long, conflicts_with = "checked")]
    unchecked: bool,
}

#[derive(Args, Debug)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub(crate) struct WidgetsArgs {
    #[command(subcommand)]
    command: Option<WidgetCommands>,
    /// Notebook ID; shorthand for `widgets list NOTEBOOK_ID`
    #[arg(value_name = "NOTEBOOK_ID", required = true, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: Option<String>,
}

#[derive(Subcommand, Debug)]
enum WidgetCommands {
    /// List widget resources in document order
    List(NotebookArg),
    /// Get one widget
    Get(WidgetTarget),
    /// List notebook widget types with bundled definition schemas
    Types,
    /// Emit a live-cached widget reference (or bundled offline schema) and JSON starter
    Schema {
        /// Widget definition type; run `widgets types` for bundled types
        r#type: String,
        /// Use bundled offline schema without contacting Datadog
        #[arg(long, conflicts_with = "refresh")]
        offline: bool,
        /// Bypass local cache and fetch a fresh live widget reference
        #[arg(long, conflicts_with = "offline")]
        refresh: bool,
        /// Omit authoring instructions from the live widget reference
        #[arg(long)]
        no_instructions: bool,
    },
    /// Update a widget from canonical JSON or a definition
    ///
    /// Always validates widget definitions strictly.
    /// An invalid_widget projection returned by `widgets get` can be corrected
    /// in place; the server validates its original_definition and restores it.
    /// Import legacy notebook or dashboard exports inside a dd-widget Markdown
    /// fence through create, replace, or append; conversion belongs to the server.
    #[command(verbatim_doc_comment)]
    Update {
        #[command(flatten)]
        target: WidgetTarget,
        /// JSON widget payload or definition; use - for standard input
        #[arg(long, value_name = "PATH")]
        file: String,
    },
}

#[derive(Args, Debug)]
struct WidgetTarget {
    /// Notebook ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    notebook_id: String,
    /// Widget ID
    #[arg(value_parser = clap::builder::NonEmptyStringValueParser::new())]
    widget_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OutputMode {
    CreatedId,
    Markdown,
    Structured,
}

impl OutputMode {
    fn resolve(cfg: &Config, markdown: bool) -> Self {
        if markdown || cfg.output_format == OutputFormat::Markdown {
            Self::Markdown
        } else {
            Self::Structured
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    Success,
    Differences,
}

enum DocumentInput {
    Markdown(Vec<u8>),
    Json(Value),
}

impl DocumentInput {
    fn content_type(&self) -> &'static str {
        match self {
            Self::Markdown(_) => MARKDOWN_MEDIA_TYPE,
            Self::Json(_) => JSONAPI_MEDIA_TYPE,
        }
    }

    fn into_body(self, notebook_id: Option<&str>) -> Result<Vec<u8>> {
        match self {
            Self::Markdown(bytes) => Ok(bytes),
            Self::Json(mut value) => {
                if let Some(notebook_id) = notebook_id {
                    value["data"]["id"] = Value::String(notebook_id.to_string());
                }
                serde_json::to_vec(&value).context("failed to encode JSON:API document")
            }
        }
    }
}

struct App<'a> {
    cfg: &'a Config,
    output: OutputMode,
    jq_flag_passed: bool,
    strict: bool,
}

pub(crate) async fn run(
    cfg: &Config,
    command: NotebookActions,
    jq_flag_passed: bool,
) -> Result<Outcome> {
    let markdown = match &command {
        NotebookActions::Create(args) => args.markdown_output,
        NotebookActions::Get(args) => args.markdown_output,
        NotebookActions::Replace(args) => args.markdown_output,
        NotebookActions::Append(args) => args.markdown_output,
        _ => false,
    };
    let strict = match &command {
        NotebookActions::Create(args) => args.strict,
        NotebookActions::Replace(args) => args.strict,
        NotebookActions::Edit(args) => args.strict,
        NotebookActions::Editor(args) => args.strict,
        NotebookActions::Append(args) => args.strict,
        NotebookActions::Remove(args) => args.strict,
        NotebookActions::Widgets(_) => true,
        _ => false,
    };
    let app = App {
        cfg,
        strict,
        output: if matches!(&command, NotebookActions::Create(args) if args.markdown_output) {
            OutputMode::CreatedId
        } else {
            OutputMode::resolve(cfg, markdown)
        },
        jq_flag_passed,
    };
    match command {
        NotebookActions::Search(args) => app.discover(args).await,
        NotebookActions::Create(args) => app.create(args).await,
        NotebookActions::Get(args) => app.get(args).await,
        NotebookActions::Open(args) => app.open(args),
        NotebookActions::Editor(args) => {
            #[cfg(not(target_arch = "wasm32"))]
            return app.edit_in_editor(args).await;
            #[cfg(target_arch = "wasm32")]
            {
                let _ = args;
                bail!("editor sessions require the native Pup CLI");
            }
        }
        NotebookActions::Update(args) => app.update_metadata(args).await,
        NotebookActions::Replace(args) => app.replace(args).await,
        NotebookActions::Edit(args) => app.edit(args).await,
        NotebookActions::Append(args) => app.append(args).await,
        NotebookActions::Remove(args) => app.remove(args).await,
        NotebookActions::Diff(args) => app.diff(args).await,
        NotebookActions::Delete(args) => app.delete(args).await,
        NotebookActions::Annotations { action } => {
            crate::run_annotations(cfg, action).await?;
            Ok(Outcome::Success)
        }
        NotebookActions::Folders { action } => {
            crate::commands::notebook_folders::run(cfg, action).await?;
            Ok(Outcome::Success)
        }
        NotebookActions::Images { action } => {
            match action {
                NotebookImagesActions::Upload { file, format } => {
                    crate::commands::notebook_images::upload(cfg, &file, format.as_deref()).await?;
                }
                NotebookImagesActions::Download { image_ref, out } => {
                    crate::commands::notebook_images::download(cfg, &image_ref, &out).await?;
                }
            }
            Ok(Outcome::Success)
        }
        NotebookActions::Sections(args) => app.sections(args.into_command()?).await,
        NotebookActions::Tasks(args) => app.tasks(args.into_command()).await,
        NotebookActions::Widgets(args) => app.widgets(args.into_command()?).await,
    }
}

impl App<'_> {
    fn open(&self, args: NotebookArg) -> Result<Outcome> {
        self.ensure_direct_output("notebooks open")?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Browser navigation needs saved site metadata, but never tokens.
            let session_site = if self.cfg.site_explicit {
                None
            } else if let Some(org) = self.cfg.org.as_deref() {
                crate::auth::storage::find_session_site(org)
            } else {
                crate::auth::storage::find_default_session_site()
            };
            let url = notebook_browser_url(self.cfg, session_site.as_deref(), &args.notebook_id)?;
            open::that(&url).with_context(|| format!("could not open {url} in your browser"))?;
            Ok(Outcome::Success)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = args;
            bail!("opening a browser requires the native Pup CLI");
        }
    }

    async fn discover(&self, args: NotebookDiscoveryArgs) -> Result<Outcome> {
        self.ensure_structured_output()?;
        if !(1..=MAX_NOTEBOOK_RESULTS).contains(&args.limit) {
            bail!(
                "--limit must be between 1 and {MAX_NOTEBOOK_RESULTS}, got {}",
                args.limit
            );
        }

        let filters = parse_notebook_filters(&args.filters)?;
        let page_size = args.limit.to_string();
        let mut params = vec![
            ("query", args.query.as_deref().unwrap_or_default()),
            ("sort", args.sort.as_str()),
            ("page[size]", page_size.as_str()),
            ("page[number]", "0"),
        ];
        params.extend(
            filters
                .iter()
                .map(|(field, value)| (field.as_str(), value.as_str())),
        );

        let mut response = raw_client::raw_get(self.cfg, NOTEBOOKS_SEARCH, &params)
            .await
            .map_err(|error| anyhow::anyhow!("failed to search notebooks: {error}"))?;
        let mut notebooks = response
            .get_mut("data")
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .ok_or_else(|| anyhow::anyhow!("notebook search response did not contain data[]"))?;
        let mut meta = response
            .get_mut("meta")
            .map(std::mem::take)
            .unwrap_or(Value::Null);
        let total = meta
            .get("total")
            .and_then(Value::as_u64)
            .and_then(|total| usize::try_from(total).ok())
            .ok_or_else(|| {
                anyhow::anyhow!("notebook search response did not contain a valid meta.total")
            })?;
        let limited = notebooks.len() > args.limit;
        notebooks.truncate(args.limit);
        let count = notebooks.len();
        let truncated = limited || count < total;
        if let Some(meta) = meta.as_object_mut() {
            meta.insert("returned".into(), count.into());
            meta.insert("truncated".into(), truncated.into());
        }
        let payload = json!({"data": notebooks, "meta": meta});
        formatter::output_with_meta(
            self.cfg,
            &payload,
            &formatter::Metadata {
                count: Some(count),
                truncated,
                command: Some("notebooks search".into()),
                ..Default::default()
            },
        )?;
        Ok(Outcome::Success)
    }

    async fn create(&self, args: DocumentCreateArgs) -> Result<Outcome> {
        self.ensure_document_output()?;
        let has_explicit_document =
            args.markdown.is_some() || args.file.is_some() || args.file_json.is_some();
        if !util_ext::confirm_mutation(
            self.cfg,
            if args.private {
                "Create a private notebook"
            } else {
                "Create a notebook"
            },
            (args.title.is_none() || has_explicit_document)
                && document_input_uses_stdin(
                    args.markdown.as_deref(),
                    args.file.as_deref(),
                    args.file_json.as_deref(),
                ),
        )? {
            return Ok(Outcome::Success);
        }
        let mut input = if args.title.is_some() && !has_explicit_document {
            DocumentInput::Markdown(Vec::new())
        } else {
            read_document_input(
                args.markdown.as_deref(),
                args.file.as_deref(),
                args.file_json.as_deref(),
                true,
            )?
        };
        if let Some(title) = args.title.as_deref() {
            apply_document_title(&mut input, title)?;
        }
        if let DocumentInput::Json(value) = &input {
            if value["data"]["attributes"]["markdown"].as_str().is_none() {
                bail!("create JSON requires string data.attributes.markdown");
            }
        }
        if args.private {
            self.create_private_notebook(input).await?;
        } else {
            let content_type = input.content_type();
            self.write_document_response(
                "POST",
                NOTEBOOKS_BASE,
                Some(input.into_body(None)?),
                Some(content_type),
                "notebooks",
                None,
            )
            .await?;
        }
        Ok(Outcome::Success)
    }

    async fn create_private_notebook(&self, input: DocumentInput) -> Result<()> {
        let current_user = self
            .request("GET", CURRENT_USER, None, None, JSONAPI_MEDIA_TYPE)
            .await?;
        let current_user = decode_json_response(current_user, "current user")?
            .ok_or_else(|| anyhow::anyhow!("current user returned an empty response"))?;
        let user_id = current_user_uuid(&current_user)?;

        let notebook_id = self
            .jsonapi_request(
                "POST",
                NOTEBOOKS_BASE,
                Some(serde_json::to_vec(&json!({"data": {
                    "type": "notebooks",
                    "attributes": {"title": "", "markdown": ""},
                }}))?),
                Some(JSONAPI_MEDIA_TYPE),
                "notebooks",
            )
            .await
            .and_then(|response| {
                let response = response.ok_or_else(|| anyhow::anyhow!("the server returned an empty notebook response"))?;
                document_resource_id(&response)
            })
            .map_err(|error| {
                if error.downcast_ref::<raw_client::HttpError>().is_some_and(|error| {
                    matches!(error.status, 400 | 401 | 403 | 404 | 409 | 422 | 429)
                }) {
                    error
                } else {
                    error.context("an unrestricted empty notebook may have been created; inspect recent notebooks with `pup notebooks search` before retrying create")
                }
            })?;
        let resource_id = format!("notebook:{notebook_id}");
        let policy = json!({
            "data": {
                "type": "restriction_policy",
                "id": resource_id,
                "attributes": {
                    "bindings": [{
                        "relation": "editor",
                        "principals": [format!("user:{user_id}")],
                    }],
                },
            },
        });
        let policy_path = format!(
            "{RESTRICTION_POLICIES_BASE}/notebook:{}",
            util_ext::percent_encode(&notebook_id)
        );
        let policy_body = serde_json::to_vec(&policy)?;
        if let Err(error) = self
            .request(
                "POST",
                &policy_path,
                Some(policy_body),
                Some(JSON_MEDIA_TYPE),
                JSON_MEDIA_TYPE,
            )
            .await
            .and_then(|response| {
                validate_private_policy_response(response, &resource_id, &format!("user:{user_id}"))
            })
        {
            return Err(self.rollback_empty_notebook(&notebook_id, error).await);
        }

        let initialization_context = || {
            format!(
            "created private notebook {notebook_id}, but initialization could not be confirmed; \
             inspect it with `pup notebooks get {notebook_id}` before retrying. \
             Reuse this ID with `pup notebooks replace {notebook_id}` for content and \
             `pup notebooks update {notebook_id}` for metadata, or delete it with \
             `pup notebooks delete {notebook_id}`"
        )
        };
        let content_type = input.content_type();
        let update_body = input
            .into_body(Some(&notebook_id))
            .with_context(initialization_context)?;
        self.write_document_response(
            "PATCH",
            &notebook_path(&notebook_id),
            Some(update_body),
            Some(content_type),
            "notebooks",
            Some(&notebook_id),
        )
        .await
        .with_context(initialization_context)
    }

    async fn rollback_empty_notebook(
        &self,
        notebook_id: &str,
        policy_error: anyhow::Error,
    ) -> anyhow::Error {
        match self.delete_notebook_by_id(notebook_id).await {
            Ok(()) => policy_error.context(format!(
                "could not confirm restrictions for notebook {notebook_id}; the cleanup request returned a successful status. \
                 No requested content was sent. Verify deletion with `pup notebooks get {notebook_id}` before retrying create"
            )),
            Err(rollback_error) => policy_error.context(format!(
                "could not confirm restrictions or cleanup for notebook {notebook_id}; \
                 its existence and restriction state are unknown. No requested content was sent. \
                 Inspect it with `pup notebooks get {notebook_id}` or delete it with \
                 `pup notebooks delete {notebook_id}`. Cleanup error: {rollback_error:#}"
            )),
        }
    }

    async fn get(&self, args: GetArgs) -> Result<Outcome> {
        self.ensure_document_output()?;
        let (path, expected_type) = args
            .section
            .as_deref()
            .map(|section| {
                (
                    section_path(&args.notebook_id, section),
                    "notebook_sections",
                )
            })
            .unwrap_or_else(|| (notebook_path(&args.notebook_id), "notebooks"));
        let expected_id = args.section.as_deref().unwrap_or(args.notebook_id.as_str());
        if !args.include.is_empty() || !args.section_fields.is_empty() {
            self.ensure_structured_output()?;
            if !args.section_fields.is_empty()
                && args.section.is_none()
                && !args.include.iter().any(|value| value == "sections")
            {
                bail!("--section-fields requires --section or --include sections");
            }
            let includes = args.include.join(",");
            let fields = args.section_fields.join(",");
            let mut params = Vec::new();
            if !includes.is_empty() {
                params.push(("include", includes.as_str()));
            }
            if !fields.is_empty() {
                params.push(("fields[notebook_sections]", fields.as_str()));
            }
            let response = raw_client::raw_request(
                self.cfg,
                "GET",
                &path,
                &params,
                None,
                None,
                JSONAPI_MEDIA_TYPE,
                &[],
            )
            .await?;
            self.write_document_bytes(response, expected_type, Some(expected_id))?;
        } else {
            self.write_document_response(
                "GET",
                &path,
                None,
                None,
                expected_type,
                Some(expected_id),
            )
            .await?;
        }
        Ok(Outcome::Success)
    }

    async fn update_metadata(&self, args: MetadataUpdateArgs) -> Result<Outcome> {
        self.ensure_structured_output()?;
        if !util_ext::confirm_mutation(
            self.cfg,
            "Update notebook metadata",
            args.file.as_deref() == Some("-"),
        )? {
            return Ok(Outcome::Success);
        }
        let input = if let Some(title) = args.title {
            json!({"data": {"type": "notebooks", "attributes": {"title": title}}})
        } else {
            let file = args.file.as_deref().expect("clap requires metadata input");
            let value: Value = serde_json::from_slice(&document::read_file_bytes(file)?)
                .context("failed to parse JSON:API input")?;
            if value
                .pointer("/data/id")
                .is_some_and(|id| id.as_str() != Some(args.notebook_id.as_str()))
            {
                bail!(
                    "JSON:API input data.id must match notebook ID {:?}",
                    args.notebook_id
                );
            }
            normalize_notebook_json(value)?
        };
        let attributes = &input["data"]["attributes"];
        if attributes.get("markdown").is_some() {
            bail!("update changes metadata only; use `notebooks replace --file-json` to replace content");
        }
        if !attributes
            .as_object()
            .is_some_and(|attrs| attrs.keys().any(|key| key != "document_revision"))
        {
            bail!("metadata update must include at least one writable attribute");
        }
        self.print_jsonapi(
            "PATCH",
            &notebook_path(&args.notebook_id),
            Some(DocumentInput::Json(input).into_body(Some(args.notebook_id.as_str()))?),
            Some(JSONAPI_MEDIA_TYPE),
            "notebooks",
        )
        .await?;
        Ok(Outcome::Success)
    }

    async fn replace(&self, args: DocumentTargetArgs) -> Result<Outcome> {
        self.ensure_document_output()?;
        if !util_ext::confirm_mutation(
            self.cfg,
            "Replace notebook content",
            document_input_uses_stdin(
                args.markdown.as_deref(),
                args.file.as_deref(),
                args.file_json.as_deref(),
            ),
        )? {
            return Ok(Outcome::Success);
        }
        if let Some(title) = args.title.as_deref() {
            let mut input =
                read_document_input(args.markdown.as_deref(), args.file.as_deref(), None, false)?;
            apply_document_title(&mut input, title)?;
            let content_type = input.content_type();
            self.write_document_response(
                "PATCH",
                &notebook_path(&args.notebook_id),
                Some(input.into_body(Some(args.notebook_id.as_str()))?),
                Some(content_type),
                "notebooks",
                Some(&args.notebook_id),
            )
            .await?;
        } else {
            let body = read_markdown_operation(
                &args.notebook_id,
                "replace",
                args.section.as_deref(),
                args.markdown.as_deref(),
                args.file.as_deref(),
                args.file_json.as_deref(),
            )?;
            self.write_content_operations(&args.notebook_id, body)
                .await?;
        }
        Ok(Outcome::Success)
    }

    async fn edit(&self, args: EditArgs) -> Result<Outcome> {
        self.ensure_document_output()?;
        if !util_ext::confirm_mutation(
            self.cfg,
            "Edit notebook prose",
            args.file_json.as_deref() == Some("-") || args.base.as_deref() == Some("-"),
        )? {
            return Ok(Outcome::Success);
        }
        let body = if let Some(path) = args.file_json.as_deref() {
            read_content_operations(path, &args.notebook_id, "edit")?
        } else {
            let operations =
                replacement_edits(&args.replacements, args.expect, args.section.as_deref())?;
            let mut body = json!({"operations": operations});
            let revision = if let Some(revision) = args.revision.as_deref() {
                Some(document::validate_document_revision(revision)?)
            } else {
                args.base
                    .as_deref()
                    .map(document::document_revision_from_file)
                    .transpose()?
            };
            if let Some(revision) = revision {
                body["document_revision"] = Value::String(revision);
            }
            validate_content_operations(&mut body, &args.notebook_id, "edit")?;
            body
        };
        self.write_content_operations(&args.notebook_id, body)
            .await?;
        Ok(Outcome::Success)
    }

    async fn append(&self, args: AppendArgs) -> Result<Outcome> {
        self.ensure_document_output()?;
        if !util_ext::confirm_mutation(
            self.cfg,
            "Append notebook content",
            document_input_uses_stdin(
                args.markdown.as_deref(),
                args.file.as_deref(),
                args.file_json.as_deref(),
            ),
        )? {
            return Ok(Outcome::Success);
        }
        let body = read_markdown_operation(
            &args.notebook_id,
            "append",
            args.section.as_deref(),
            args.markdown.as_deref(),
            args.file.as_deref(),
            args.file_json.as_deref(),
        )?;
        self.write_content_operations(&args.notebook_id, body)
            .await?;
        Ok(Outcome::Success)
    }

    async fn remove(&self, args: RemoveArgs) -> Result<Outcome> {
        self.ensure_document_output()?;
        let action = if let Some(section) = args.section.as_deref() {
            format!(
                "Remove section {section:?} and its descendants from notebook {:?}",
                args.notebook_id
            )
        } else if args.file_json.is_some() {
            format!("Remove notebook or section content from notebook {:?} using the supplied JSON operation", args.notebook_id)
        } else {
            format!("Clear the entire body of notebook {:?}", args.notebook_id)
        };
        if !util_ext::confirm_mutation(self.cfg, &action, args.file_json.as_deref() == Some("-"))? {
            return Ok(Outcome::Success);
        }
        let body = if let Some(path) = args.file_json.as_deref() {
            read_content_operations(path, &args.notebook_id, "remove")?
        } else {
            json!({"operations": [content_operation("remove", None, args.section.as_deref())]})
        };
        self.write_content_operations(&args.notebook_id, body)
            .await?;
        Ok(Outcome::Success)
    }

    async fn write_content_operations(&self, notebook_id: &str, body: Value) -> Result<()> {
        self.write_document_response(
            "POST",
            &format!("{}/content", notebook_path(notebook_id)),
            Some(serde_json::to_vec(&body)?),
            Some(JSON_MEDIA_TYPE),
            "notebooks",
            Some(notebook_id),
        )
        .await
    }

    async fn diff(&self, args: DiffArgs) -> Result<Outcome> {
        self.ensure_direct_output("diff")?;
        let candidate =
            document::read_markdown_source(args.markdown.as_deref(), args.file.as_deref(), false)?;
        let live = self
            .get_markdown(&args.notebook_id, args.section.as_deref())
            .await?;
        let (live, candidate) = if args.exact {
            (live, candidate)
        } else {
            (
                document::without_volatile_frontmatter(&live)
                    .context("failed to compare live notebook Markdown")?,
                document::without_volatile_frontmatter(&candidate)
                    .context("failed to compare supplied Markdown")?,
            )
        };
        if live == candidate {
            return Ok(Outcome::Success);
        }
        document::write_unified_diff(
            &live,
            &candidate,
            &args.notebook_id,
            args.section.as_deref(),
        )?;
        Ok(Outcome::Differences)
    }

    async fn delete(&self, args: NotebookArg) -> Result<Outcome> {
        self.ensure_structured_output()?;
        if !util_ext::confirm_mutation(
            self.cfg,
            &format!("Delete notebook {}", args.notebook_id),
            false,
        )? {
            return Ok(Outcome::Success);
        }
        self.delete_notebook_by_id(&args.notebook_id).await?;
        formatter::output(self.cfg, &Value::Null)?;
        Ok(Outcome::Success)
    }

    async fn delete_notebook_by_id(&self, notebook_id: &str) -> Result<()> {
        self.request(
            "DELETE",
            &notebook_delete_path(notebook_id),
            None,
            None,
            JSONAPI_MEDIA_TYPE,
        )
        .await?;
        Ok(())
    }

    async fn sections(&self, command: SectionCommands) -> Result<Outcome> {
        self.ensure_structured_output()?;
        let path = match command {
            SectionCommands::List(args) => format!("{}/sections", notebook_path(&args.notebook_id)),
            SectionCommands::Get {
                notebook_id,
                section_id,
            } => section_path(&notebook_id, &section_id),
        };
        self.print_jsonapi("GET", &path, None, None, "notebook_sections")
            .await?;
        Ok(Outcome::Success)
    }

    async fn tasks(&self, command: TaskCommands) -> Result<Outcome> {
        self.ensure_structured_output()?;
        let confirmation = match &command {
            TaskCommands::Check(_) => Some(("Check notebook task", false)),
            TaskCommands::Uncheck(_) => Some(("Uncheck notebook task", false)),
            TaskCommands::Update(args) => {
                Some(("Update notebook task", args.file.as_deref() == Some("-")))
            }
            _ => None,
        };
        if let Some((confirmation, payload_from_stdin)) = confirmation {
            if !util_ext::confirm_mutation(self.cfg, confirmation, payload_from_stdin)? {
                return Ok(Outcome::Success);
            }
        }
        match command {
            TaskCommands::List(args) => {
                let notebook_id = args
                    .notebook_id
                    .as_deref()
                    .expect("clap requires a notebook ID for task lists");
                let path = format!("{}/tasks", notebook_path(notebook_id));
                let mut response = self
                    .jsonapi_request("GET", &path, None, None, "notebook_tasks")
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("task list returned an empty response"))?;
                filter_tasks(&mut response, &args)?;
                output_jsonapi(self.cfg, &response)?;
            }
            TaskCommands::Get(target) => self.print_task(&target).await?,
            TaskCommands::Check(target) => {
                self.patch_task(&target, json!({"checked": true})).await?;
            }
            TaskCommands::Uncheck(target) => {
                self.patch_task(&target, json!({"checked": false})).await?;
            }
            TaskCommands::Update(args) => {
                let attributes = if let Some(text) = args.text {
                    json!({"text": text})
                } else {
                    let file = args.file.as_deref().expect("clap requires task input");
                    task_update_attributes(&document::read_file_bytes(file)?, &args.target.task_id)?
                };
                self.patch_task(&args.target, attributes).await?;
            }
        }
        Ok(Outcome::Success)
    }

    async fn widgets(&self, command: WidgetCommands) -> Result<Outcome> {
        self.ensure_structured_output()?;
        match command {
            WidgetCommands::List(args) => {
                let path = format!("{}/widgets", notebook_path(&args.notebook_id));
                self.print_jsonapi("GET", &path, None, None, "notebook_widgets")
                    .await?;
            }
            WidgetCommands::Get(target) => {
                self.print_jsonapi("GET", &widget_path(&target), None, None, "notebook_widgets")
                    .await?;
            }
            WidgetCommands::Types => {
                print_notebook_widget_types(self.cfg)?;
            }
            WidgetCommands::Schema {
                r#type,
                offline,
                refresh,
                no_instructions,
            } => {
                print_notebook_widget_schema(
                    self.cfg,
                    &r#type,
                    crate::commands::widget_reference::SchemaOptions {
                        offline,
                        refresh,
                        no_instructions,
                    },
                )
                .await?;
            }
            WidgetCommands::Update { target, file } => {
                if !util_ext::confirm_mutation(self.cfg, "Update notebook widget", file == "-")? {
                    return Ok(Outcome::Success);
                }
                let input = document::read_file_bytes(&file)?;
                let body = normalize_widget_update(&input, &target.widget_id)?;
                let path = widget_path(&target);
                self.print_jsonapi(
                    "PATCH",
                    &path,
                    Some(body),
                    Some(JSONAPI_MEDIA_TYPE),
                    "notebook_widgets",
                )
                .await?;
            }
        }
        Ok(Outcome::Success)
    }

    fn ensure_document_output(&self) -> Result<()> {
        if self.output != OutputMode::Structured && self.jq_flag_passed {
            bail!(
                "--jq requires structured notebook output; replace the Markdown output option with --output json"
            );
        }
        Ok(())
    }

    fn ensure_structured_output(&self) -> Result<()> {
        if self.output == OutputMode::Markdown {
            bail!("--output markdown is only supported by notebook document commands");
        }
        Ok(())
    }

    fn ensure_direct_output(&self, command: &str) -> Result<()> {
        if self.jq_flag_passed {
            bail!("{command} writes its native output directly and does not support --jq");
        }
        Ok(())
    }

    async fn write_document_response(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
        expected_type: &str,
        expected_id: Option<&str>,
    ) -> Result<()> {
        let is_write = !method.eq_ignore_ascii_case("GET");
        let response = self
            .request(method, path, body, content_type, self.document_accept())
            .await?;
        self.write_document_bytes(response, expected_type, expected_id)
            .map_err(|error| {
                if is_write {
                    applied_write_context(error)
                } else {
                    error
                }
            })
    }

    fn document_accept(&self) -> &'static str {
        match self.output {
            OutputMode::Markdown => MARKDOWN_MEDIA_TYPE,
            OutputMode::Structured | OutputMode::CreatedId => JSONAPI_MEDIA_TYPE,
        }
    }

    fn write_document_bytes(
        &self,
        response: raw_client::HttpResponse,
        expected_type: &str,
        expected_id: Option<&str>,
    ) -> Result<()> {
        require_nonempty_document(&response)?;
        match self.output {
            OutputMode::Markdown => {
                require_media_type(&response, &[MARKDOWN_MEDIA_TYPE], "notebook document")?;
                let markdown = std::str::from_utf8(&response.bytes)
                    .context("notebook Markdown response was not valid UTF-8")?;
                let redacted = crate::output::redact_text_if_enabled(markdown)?;
                write_stdout(redacted.as_bytes())?;
                write_notebook_warnings(markdown);
                Ok(())
            }
            OutputMode::Structured | OutputMode::CreatedId => {
                let response =
                    decode_jsonapi_response(response, "notebook document", expected_type)?
                        .ok_or_else(|| {
                            anyhow::anyhow!("the server returned an empty notebook response")
                        })?;
                let id = document_resource_id(&response)?;
                if let Some(expected_id) = expected_id {
                    if id != expected_id {
                        bail!("document response data.id {id:?} did not match requested resource {expected_id:?}");
                    }
                }
                if self.output == OutputMode::CreatedId {
                    write_stdout(format!("{id}\n").as_bytes())?;
                    #[cfg(feature = "browser")]
                    let mut stderr = crate::browser_io::StderrWriter;
                    #[cfg(not(feature = "browser"))]
                    let mut stderr = std::io::stderr().lock();
                    for warning in notebook_warnings(&response) {
                        let _ = writeln!(stderr, "warning: {warning}");
                    }
                    Ok(())
                } else {
                    output_jsonapi(self.cfg, &response)
                }
            }
        }
    }

    async fn get_markdown(&self, notebook_id: &str, section_id: Option<&str>) -> Result<String> {
        let path = section_id
            .map(|section| section_path(notebook_id, section))
            .unwrap_or_else(|| notebook_path(notebook_id));
        let response = self
            .request("GET", &path, None, None, MARKDOWN_MEDIA_TYPE)
            .await?;
        require_nonempty_document(&response)?;
        require_media_type(&response, &[MARKDOWN_MEDIA_TYPE], "notebook Markdown")?;
        String::from_utf8(response.bytes).context("notebook Markdown response was not valid UTF-8")
    }

    async fn print_task(&self, target: &TaskTarget) -> Result<()> {
        let path = task_path(target);
        let response = self
            .jsonapi_request("GET", &path, None, None, "notebook_tasks")
            .await?
            .ok_or_else(|| anyhow::anyhow!("{path} returned an empty response"))?;
        validate_task_response(&response, &target.task_id)?;
        output_jsonapi(self.cfg, &response)
    }

    async fn patch_task(&self, target: &TaskTarget, attributes: Value) -> Result<()> {
        let body = serde_json::to_vec(&json!({
            "data": {
                "type": "notebook_tasks",
                "id": target.task_id,
                "attributes": attributes,
            },
        }))?;
        let path = task_path(target);
        let response = self
            .request(
                "PATCH",
                &path,
                Some(body),
                Some(JSONAPI_MEDIA_TYPE),
                JSONAPI_MEDIA_TYPE,
            )
            .await?;
        let response = decode_jsonapi_response(response, &path, "notebook_tasks")
            .map_err(applied_write_context)?;
        match response {
            Some(response) => {
                if !response["data"].is_null() {
                    validate_task_response(&response, &target.task_id)
                        .map_err(applied_write_context)?;
                }
                output_jsonapi(self.cfg, &response)
            }
            None => formatter::output(self.cfg, &Value::Null),
        }
    }

    async fn print_jsonapi(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
        expected_type: &str,
    ) -> Result<()> {
        let response = self
            .jsonapi_request(method, path, body, content_type, expected_type)
            .await?;
        match response {
            Some(response) => output_jsonapi(self.cfg, &response),
            None if method.eq_ignore_ascii_case("GET") => {
                bail!("{path} returned an empty response")
            }
            None => formatter::output(self.cfg, &Value::Null),
        }
    }

    async fn jsonapi_request(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
        expected_type: &str,
    ) -> Result<Option<Value>> {
        let response = self
            .request(method, path, body, content_type, JSONAPI_MEDIA_TYPE)
            .await?;
        decode_jsonapi_response(response, path, expected_type)
    }

    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        content_type: Option<&str>,
        accept: &str,
    ) -> Result<raw_client::HttpResponse> {
        // Markdown can also be wrapped in JSON:API, so apply the preference to
        // every request body. Bodyless requests do not need a preference.
        let headers: &[(&str, &str)] = match (body.is_some(), self.strict) {
            (true, true) => &[("Prefer", "handling=strict")],
            (true, false) => &[("Prefer", "handling=lenient")],
            (false, _) => &[],
        };
        raw_client::raw_request(
            self.cfg,
            method,
            path,
            &[],
            body,
            content_type,
            accept,
            headers,
        )
        .await
    }
}

impl SectionsArgs {
    fn into_command(self) -> Result<SectionCommands> {
        match self.command {
            Some(command) => Ok(command),
            None => Ok(SectionCommands::List(NotebookArg {
                notebook_id: self
                    .notebook_id
                    .ok_or_else(|| anyhow::anyhow!("notebook ID is required"))?,
            })),
        }
    }
}

impl TasksArgs {
    fn into_command(self) -> TaskCommands {
        self.command.unwrap_or(TaskCommands::List(self.list))
    }
}

impl WidgetsArgs {
    fn into_command(self) -> Result<WidgetCommands> {
        match self.command {
            Some(command) => Ok(command),
            None => Ok(WidgetCommands::List(NotebookArg {
                notebook_id: self
                    .notebook_id
                    .ok_or_else(|| anyhow::anyhow!("notebook ID is required"))?,
            })),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn notebook_browser_url(
    cfg: &Config,
    session_site: Option<&str>,
    notebook_id: &str,
) -> Result<String> {
    let session_site = session_site.map(crate::settings::normalize_site);
    let site = session_site.as_deref().unwrap_or(&cfg.site);
    crate::settings::validate_site(site)?;
    Ok(format!(
        "https://{}/notebook/{}",
        crate::settings::auth_host_for(site),
        util_ext::percent_encode(notebook_id)
    ))
}

fn notebook_path(notebook_id: &str) -> String {
    format!("{NOTEBOOKS_BASE}/{}", util_ext::percent_encode(notebook_id))
}

fn notebook_delete_path(notebook_id: &str) -> String {
    format!(
        "/api/v1/notebooks/{}",
        util_ext::percent_encode(notebook_id)
    )
}

fn section_path(notebook_id: &str, section_id: &str) -> String {
    format!(
        "{}/sections/{}",
        notebook_path(notebook_id),
        util_ext::percent_encode(section_id)
    )
}

fn task_path(target: &TaskTarget) -> String {
    format!(
        "{}/tasks/{}",
        notebook_path(&target.notebook_id),
        util_ext::percent_encode(&target.task_id)
    )
}

fn widget_path(target: &WidgetTarget) -> String {
    format!(
        "{}/widgets/{}",
        notebook_path(&target.notebook_id),
        util_ext::percent_encode(&target.widget_id)
    )
}

// Accepted filter names from the notebook search API, including its ES aliases.
const NOTEBOOK_FILTER_FIELDS: &[&str] = &[
    "author.handle",
    "author",
    "type",
    "tags",
    "metadata.has_computational_cells",
    "modified_from",
    "modified_to",
    "id",
    "dataset_id",
    "experience_type",
    "deleted",
    "deleted_at",
    "show_favorites",
    "metadata.author.handle",
    "metadata.deleted_at",
    "metadata.type",
];

fn parse_notebook_filters(filters: &[String]) -> Result<Vec<(String, String)>> {
    let mut params = Vec::new();
    for filter in filters {
        let (field, value) = filter.split_once(':').ok_or_else(|| {
            anyhow::anyhow!(
                "invalid filter {filter:?}: expected FIELD:VALUE (for example, tags:production)"
            )
        })?;
        if field.is_empty() || value.is_empty() {
            bail!("invalid filter {filter:?}: both FIELD and VALUE must be non-empty");
        }
        if !NOTEBOOK_FILTER_FIELDS.contains(&field) {
            bail!("unsupported notebook filter field {field:?}; run 'pup notebooks search --help' for supported fields");
        }
        let field = if field == "author" {
            "author.handle"
        } else {
            field
        };
        let key = format!("filter[{field}]");
        if params.iter().any(|(existing, _)| existing == &key) {
            bail!("notebook filter field {field:?} was supplied more than once; use comma-separated values in one filter");
        }
        params.push((key, value.to_string()));
    }
    Ok(params)
}

/// Dashboard widget definitions that notebooks support and Pup can describe.
/// Every entry must have a bundled schema in Pup's shared dashboard catalog.
const NOTEBOOK_WIDGET_TYPES: &[&str] = &[
    "alert_graph",
    "alert_value",
    "change",
    "check_status",
    "distribution",
    "funnel",
    "geomap",
    "heatmap",
    "hostmap",
    "iframe",
    "image",
    "list_stream",
    "log_stream",
    "manage_status",
    "query_table",
    "query_value",
    "run_workflow",
    "scatterplot",
    "slo",
    "slo_list",
    "sunburst",
    "timeseries",
    "toplist",
    "topology_map",
    "trace_service",
    "treemap",
    "wildcard",
];

pub(crate) fn notebook_widget_description(type_str: &str) -> Option<&'static str> {
    NOTEBOOK_WIDGET_TYPES
        .contains(&type_str)
        .then(|| crate::commands::dashboards::widget_definition_description(type_str))
        .flatten()
}

fn print_notebook_widget_types(cfg: &Config) -> Result<()> {
    let types: Vec<Value> = NOTEBOOK_WIDGET_TYPES
        .iter()
        .map(|type_str| {
            json!({
                "type": type_str,
                "description": notebook_widget_description(type_str)
                    .expect("notebook widget types must exist in the dashboard catalog"),
            })
        })
        .collect();
    formatter::output_with_meta(
        cfg,
        &types,
        &formatter::Metadata {
            count: Some(types.len()),
            truncated: false,
            command: Some("notebooks widgets types".into()),
            next_action: Some("pup notebooks widgets schema <type>".into()),
            ..Default::default()
        },
    )
}

async fn print_notebook_widget_schema(
    cfg: &Config,
    type_str: &str,
    opts: crate::commands::widget_reference::SchemaOptions,
) -> Result<()> {
    crate::commands::widget_reference::fetch_and_print(
        cfg,
        crate::commands::widget_reference::Resource::Notebook,
        type_str,
        opts,
    )
    .await
}

fn document_input_uses_stdin(
    inline: Option<&str>,
    file: Option<&str>,
    file_json: Option<&str>,
) -> bool {
    match file_json.or(file) {
        Some(file) => file == "-",
        None => inline.is_none(),
    }
}

fn read_document_input(
    inline_markdown: Option<&str>,
    markdown_file: Option<&str>,
    json_file: Option<&str>,
    omitted_is_empty: bool,
) -> Result<DocumentInput> {
    if let Some(path) = json_file {
        let bytes = document::read_file_bytes(path)?;
        let value = parse_notebook_json(&bytes)?;
        return Ok(DocumentInput::Json(value));
    }
    let markdown =
        document::read_markdown_source(inline_markdown, markdown_file, omitted_is_empty)?;
    Ok(DocumentInput::Markdown(markdown.into_bytes()))
}

fn content_operation(op: &str, data: Option<Value>, section_id: Option<&str>) -> Value {
    let mut operation = json!({"op": op});
    if let Some(data) = data {
        operation["data"] = data;
    }
    if let Some(section_id) = section_id {
        operation["scope"] = json!({"type": "notebook_sections", "id": section_id});
    }
    operation
}

fn read_markdown_operation(
    notebook_id: &str,
    op: &str,
    section_id: Option<&str>,
    inline_markdown: Option<&str>,
    markdown_file: Option<&str>,
    json_file: Option<&str>,
) -> Result<Value> {
    if let Some(path) = json_file {
        return read_content_operations(path, notebook_id, op);
    }
    let markdown = document::read_markdown_source(inline_markdown, markdown_file, false)?;
    Ok(
        json!({"operations": [content_operation(op, Some(json!({"markdown": markdown})), section_id)]}),
    )
}

fn read_content_operations(path: &str, notebook_id: &str, op: &str) -> Result<Value> {
    let mut body: Value = serde_json::from_slice(&document::read_file_bytes(path)?)
        .context("failed to parse content operations JSON")?;
    validate_content_operations(&mut body, notebook_id, op)?;
    Ok(body)
}

fn check_content_fields(
    object: &Map<String, Value>,
    allowed: &[&str],
    context: &str,
) -> Result<()> {
    if let Some(field) = object
        .keys()
        .find(|field| !allowed.contains(&field.as_str()))
    {
        bail!(
            "{context} contains unknown field {field:?}; expected fields: {}",
            allowed.join(", ")
        );
    }
    Ok(())
}

fn validate_content_operations(body: &mut Value, notebook_id: &str, op: &str) -> Result<()> {
    let body = body.as_object_mut().ok_or_else(|| {
        anyhow::anyhow!("content operations JSON must be an object containing operations[]")
    })?;
    if body.contains_key("data") {
        bail!("content writes require an operations array, not a resource envelope; use {{\"operations\":[{{\"op\":\"{op}\",...}}]}} with --file-json");
    }
    check_content_fields(
        body,
        &["operations", "document_revision", "reasoning"],
        "content operations JSON",
    )?;
    normalize_optional_document_revision(body, "content operations JSON")?;
    if let Some(reasoning) = body.get("reasoning") {
        let reasoning = reasoning
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("reasoning must be an object"))?;
        check_content_fields(reasoning, &["explanation"], "reasoning")?;
        if reasoning
            .get("explanation")
            .and_then(Value::as_str)
            .is_none()
        {
            bail!("reasoning.explanation must be a string");
        }
    }
    let operations = body
        .get("operations")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("content operations JSON must contain operations[]"))?;
    if operations.is_empty() || operations.len() > 100 {
        bail!("content operations must contain at least one operation and at most 100");
    }
    if op != "edit" && operations.len() != 1 {
        bail!("{op} requires exactly one operation; only edits may be batched");
    }
    for (index, operation) in operations.iter().enumerate() {
        let context = format!("operation {index}");
        let operation = operation
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("{context} must be an object"))?;
        check_content_fields(operation, &["op", "scope", "data"], &context)?;
        if operation.get("op").and_then(Value::as_str) != Some(op) {
            bail!("{context} op must be {op:?}; mixed operations are not supported");
        }
        if let Some(scope) = operation.get("scope") {
            validate_content_scope(scope, notebook_id, &context)?;
        }
        validate_content_data(operation, op, &context)?;
    }
    Ok(())
}

fn validate_content_scope(scope: &Value, notebook_id: &str, context: &str) -> Result<()> {
    let context = format!("{context} scope");
    let scope = scope
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("{context} must be an object"))?;
    check_content_fields(scope, &["type", "id"], &context)?;
    let id = scope
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| anyhow::anyhow!("{context} id must be a non-empty string"))?;
    match scope.get("type").and_then(Value::as_str) {
        Some("notebook_sections") => Ok(()),
        Some("notebooks") if id == notebook_id => Ok(()),
        Some("notebooks") => bail!("{context} notebook ID must match {notebook_id:?}"),
        _ => bail!("{context} type must be notebooks or notebook_sections"),
    }
}

fn validate_content_data(operation: &Map<String, Value>, op: &str, context: &str) -> Result<()> {
    if op == "remove" {
        if operation.contains_key("data") {
            bail!("{context} remove must omit data");
        }
        return Ok(());
    }
    let data = operation
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("{context} data must be an object"))?;
    if op == "edit" {
        check_content_fields(
            data,
            &["old_text", "new_text", "expected_match_count"],
            &format!("{context} data"),
        )?;
        if data
            .get("old_text")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            bail!("{context} data.old_text must be a non-empty string");
        }
        if data.get("new_text").and_then(Value::as_str).is_none() {
            bail!("{context} data.new_text must be a string");
        }
        if data
            .get("expected_match_count")
            .is_some_and(|count| count.as_u64().is_none_or(|count| count == 0))
        {
            bail!("{context} data.expected_match_count must be a positive integer");
        }
        return Ok(());
    }
    check_content_fields(data, &["markdown"], &format!("{context} data"))?;
    if data.get("markdown").and_then(Value::as_str).is_none() {
        bail!("{context} data.markdown must be a string");
    }
    Ok(())
}

fn parse_notebook_json(bytes: &[u8]) -> Result<Value> {
    normalize_notebook_json(
        serde_json::from_slice(bytes).context("failed to parse JSON:API input")?,
    )
}

fn normalize_notebook_json(mut value: Value) -> Result<Value> {
    let data = value
        .get_mut("data")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| anyhow::anyhow!("JSON:API input must contain a data object"))?;
    if data.get("type").and_then(Value::as_str) != Some("notebooks") {
        bail!("JSON:API input data.type must be notebooks");
    }
    let attributes = data
        .get_mut("attributes")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| anyhow::anyhow!("JSON:API input must contain a data.attributes object"))?;
    if attributes.contains_key("cells") {
        bail!("legacy cell JSON is not supported; use notebooks replace with Markdown containing canonical dd-widget fences");
    }
    if let Some(field) = attributes.keys().find(|field| {
        !matches!(
            field.as_str(),
            "title"
                | "markdown"
                | "is_template"
                | "notebook_type"
                | "time"
                | "template_variables"
                | "dropdown_templates"
                | "tags"
                | "document_revision"
                | "id"
                | "author"
                | "created_by"
                | "created_at"
                | "modified_at"
                | "deleted_at"
        )
    }) {
        bail!("unknown notebook attribute {field:?}");
    }
    for field in ["title", "markdown"] {
        if attributes
            .get(field)
            .is_some_and(|value| !value.is_string())
        {
            bail!("JSON:API input data.attributes.{field} must be a string");
        }
    }
    for field in [
        "id",
        "author",
        "created_by",
        "created_at",
        "modified_at",
        "deleted_at",
    ] {
        attributes.remove(field);
    }
    normalize_optional_document_revision(attributes, "JSON:API input")?;
    // Response links, relationships, diagnostics, and the Pup envelope are not
    // writable fields. Preserve only the requested semantic attributes.
    Ok(json!({"data": {"type": "notebooks", "attributes": attributes}}))
}

fn apply_document_title(input: &mut DocumentInput, title: &str) -> Result<()> {
    let DocumentInput::Markdown(bytes) = input else {
        bail!("--title can only be combined with Markdown input");
    };
    let markdown = std::str::from_utf8(bytes).context("notebook Markdown was not valid UTF-8")?;
    let document = document::with_title(markdown, title)?;
    *input = DocumentInput::Json(normalize_notebook_json(document)?);
    Ok(())
}

fn replacement_edits(
    values: &[String],
    expect: Option<u32>,
    section_id: Option<&str>,
) -> Result<Vec<Value>> {
    let [old_text, new_text] = values else {
        bail!("inline edit requires exactly OLD and NEW text");
    };
    if old_text.is_empty() {
        bail!("OLD text must not be empty");
    }
    let data = json!({
        "old_text": old_text, "new_text": new_text,
        "expected_match_count": expect.unwrap_or(1),
    });
    Ok(vec![content_operation("edit", Some(data), section_id)])
}

fn validate_task_response(response: &Value, task_id: &str) -> Result<()> {
    let task = response
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow::anyhow!("task response must contain a data object"))?;
    if task.get("id").and_then(Value::as_str) != Some(task_id) {
        bail!(
            "task response data.id must match requested task {task_id:?}; got {}",
            task.get("id").unwrap_or(&Value::Null)
        );
    }
    Ok(())
}

fn filter_tasks(response: &mut Value, args: &TaskListArgs) -> Result<()> {
    let tasks = response
        .get_mut("data")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| anyhow::anyhow!("task list response did not contain data[]"))?;
    if args.checked || args.unchecked {
        for (index, task) in tasks.iter().enumerate() {
            if task
                .pointer("/attributes/checked")
                .and_then(Value::as_bool)
                .is_none()
            {
                bail!("task list response data[{index}].attributes.checked must be a boolean to filter tasks");
            }
        }
    }
    tasks.retain(|task| {
        let checked = task.pointer("/attributes/checked").and_then(Value::as_bool);
        if args.checked && checked != Some(true) {
            return false;
        }
        if args.unchecked && checked != Some(false) {
            return false;
        }
        true
    });
    Ok(())
}

fn task_update_attributes(bytes: &[u8], task_id: &str) -> Result<Value> {
    let value: Value = serde_json::from_slice(bytes).context("failed to parse task JSON")?;
    let data = &value["data"];
    if data["type"].as_str() != Some("notebook_tasks") {
        bail!("task JSON data.type must be notebook_tasks");
    }
    if data["id"].as_str() != Some(task_id) {
        bail!(
            "task JSON data.id must match target task {task_id:?}; got {}",
            data["id"]
        );
    }
    let mut attributes = data["attributes"]
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("task JSON must contain data.attributes"))?;
    attributes.remove("position");
    if let Some(field) = attributes
        .keys()
        .find(|key| !matches!(key.as_str(), "text" | "checked" | "document_revision"))
    {
        bail!("unknown task attribute {field:?}");
    }
    if attributes
        .get("text")
        .is_some_and(|value| !value.is_string())
        || attributes
            .get("checked")
            .is_some_and(|value| !value.is_boolean())
    {
        bail!("task text must be a string and checked must be a boolean");
    }
    if !attributes.contains_key("text") && !attributes.contains_key("checked") {
        bail!("task update requires text or checked");
    }
    normalize_optional_document_revision(&mut attributes, "task JSON")?;
    Ok(Value::Object(attributes))
}

fn normalize_widget_update(bytes: &[u8], widget_id: &str) -> Result<Vec<u8>> {
    let value: Value =
        serde_json::from_slice(bytes).context("failed to parse widget update as JSON")?;
    let attributes = widget_update_attributes(value, widget_id)?;

    if !attributes
        .keys()
        .any(|key| key.as_str() != "document_revision")
    {
        bail!("widget update must include at least one writable attribute");
    }

    serde_json::to_vec(&json!({
        "data": {
            "type": "notebook_widgets",
            "id": widget_id,
            "attributes": attributes,
        },
    }))
    .context("failed to serialize widget update")
}

fn is_widget_type(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).is_some_and(|name| {
        !name.trim().is_empty()
            && !matches!(
                name,
                "notebook_cells"
                    | "rich_text"
                    | "markdown"
                    | "rich_text_experimental"
                    | "ddsql"
                    | "invalid_widget"
            )
    })
}

fn is_widget_definition(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_object)
        .is_some_and(is_widget_definition_object)
}

fn is_widget_definition_object(definition: &Map<String, Value>) -> bool {
    is_widget_type(definition.get("type"))
}

fn is_invalid_widget_definition(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_object)
        .is_some_and(is_invalid_widget_definition_object)
}

fn is_invalid_widget_definition_object(definition: &Map<String, Value>) -> bool {
    definition.get("type").and_then(Value::as_str) == Some("invalid_widget")
        && is_widget_definition(definition.get("original_definition"))
}

fn is_repairable_widget_definition(value: Option<&Value>) -> bool {
    is_widget_definition(value) || is_invalid_widget_definition(value)
}

fn widget_update_attributes(value: Value, widget_id: &str) -> Result<Map<String, Value>> {
    let Value::Object(mut object) = value else {
        bail!("widget update must be a JSON object");
    };

    if object.contains_key("data") {
        let Some(Value::Object(mut data)) = object.remove("data") else {
            bail!("widget update data must be an object");
        };
        if data.get("type").and_then(Value::as_str) != Some("notebook_widgets") {
            bail!("widget update data.type must be notebook_widgets");
        }
        if data.get("id").and_then(Value::as_str) != Some(widget_id) {
            bail!("widget update data.id must match widget ID {widget_id:?}");
        }
        let Some(Value::Object(attributes)) = data.remove("attributes") else {
            bail!("widget update must contain a data.attributes object");
        };
        if attributes.contains_key("title") {
            bail!("widget title must be part of data.attributes.definition");
        }
        return normalize_widget_attributes(attributes);
    }

    if object.get("type").and_then(Value::as_str) == Some("notebook_cells")
        || object.contains_key("viz")
        || object.contains_key("layout")
        || (object.contains_key("type") && object.contains_key("definition"))
    {
        bail!("legacy or editor widget JSON requires import in a dd-widget Markdown fence; use notebooks create, replace, or append. Direct widget updates accept canonical projections or definitions");
    }

    if is_repairable_widget_definition(object.get("definition")) {
        if let Some(id) = object.get("id") {
            if id.as_str() != Some(widget_id) {
                bail!("widget id must match widget ID {widget_id:?}");
            }
        }
        if object.contains_key("title") {
            bail!("widget title must be part of definition");
        }
        object.remove("id");
        return normalize_widget_attributes(object);
    }

    if is_invalid_widget_definition_object(&object) {
        let mut attributes = Map::new();
        attributes.insert("definition".into(), Value::Object(object));
        return normalize_widget_attributes(attributes);
    }

    if is_widget_type(object.get("type")) {
        if object.contains_key("id") {
            bail!("a bare widget definition cannot include an id; use a canonical widget projection to preserve identity");
        }
        let mut attributes = Map::new();
        attributes.insert("definition".into(), Value::Object(object));
        return normalize_widget_attributes(attributes);
    }

    bail!(
        "widget update must contain a canonical notebook projection, flattened widget, or visualization definition"
    )
}

fn normalize_widget_attributes(mut input: Map<String, Value>) -> Result<Map<String, Value>> {
    let mut attributes = Map::new();
    for field in [
        "definition",
        "graph_size",
        "time",
        "split_by",
        "document_revision",
    ] {
        if let Some(value) = input.remove(field) {
            attributes.insert(field.into(), value);
        }
    }

    if let Some(field) = input
        .keys()
        .find(|field| !matches!(field.as_str(), "widget_type" | "position"))
    {
        bail!("unknown widget attribute {field:?}");
    }

    if let Some(definition) = attributes.get("definition") {
        if !is_repairable_widget_definition(Some(definition)) {
            bail!("widget definition must contain a non-empty visualization type");
        }
        if is_widget_definition(Some(definition))
            && (definition.get("title_text").is_some()
                || definition
                    .get("title")
                    .is_some_and(|title| !title.is_string()))
        {
            bail!("canonical widget definition.title must be a string; import legacy title fields through a dd-widget Markdown fence");
        }
    }

    normalize_optional_document_revision(&mut attributes, "widget update")?;
    Ok(attributes)
}

fn decode_jsonapi_response(
    response: raw_client::HttpResponse,
    operation: &str,
    expected_type: &str,
) -> Result<Option<Value>> {
    let Some(value) = decode_json_response(response, operation)? else {
        return Ok(None);
    };
    require_no_api_errors(&value, operation)?;
    validate_resource_types(&value, expected_type, operation)?;
    Ok(Some(value))
}

fn decode_json_response(
    response: raw_client::HttpResponse,
    operation: &str,
) -> Result<Option<Value>> {
    if response.bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    require_media_type(&response, &[JSONAPI_MEDIA_TYPE, JSON_MEDIA_TYPE], operation)?;
    serde_json::from_slice(&response.bytes)
        .with_context(|| format!("failed to parse {operation} response"))
        .map(Some)
}

fn validate_resource_types(value: &Value, expected_type: &str, operation: &str) -> Result<()> {
    let resources = match value.get("data") {
        Some(Value::Array(values)) => values.as_slice(),
        Some(data @ Value::Object(_)) => std::slice::from_ref(data),
        Some(Value::Null) => &[],
        _ => bail!("{operation} response did not contain JSON:API data"),
    };
    for resource in resources {
        let resource_type = resource
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                anyhow::anyhow!("{operation} JSON:API resource did not contain data.type")
            })?;
        if resource_type != expected_type {
            bail!(
                "{operation} returned resource type {resource_type:?}; expected {expected_type:?}"
            );
        }
    }
    Ok(())
}

fn require_nonempty_document(response: &raw_client::HttpResponse) -> Result<()> {
    if response.bytes.iter().all(u8::is_ascii_whitespace) {
        bail!("the server returned an empty notebook response");
    }
    Ok(())
}

fn require_no_api_errors(value: &Value, operation: &str) -> Result<()> {
    if let Some(errors) = value.get("errors").and_then(Value::as_array) {
        if !errors.is_empty() {
            bail!(
                "{operation} response contained API errors: {}",
                value["errors"]
            );
        }
    }
    Ok(())
}

fn require_media_type(
    response: &raw_client::HttpResponse,
    expected: &[&str],
    operation: &str,
) -> Result<()> {
    let actual = response
        .content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if expected.iter().any(|expected| actual == *expected) {
        Ok(())
    } else {
        if matches!(actual.as_str(), JSONAPI_MEDIA_TYPE | JSON_MEDIA_TYPE) {
            // Preserve API diagnostics when a JSON error ignores the requested format.
            if let Ok(value) = serde_json::from_slice::<Value>(&response.bytes) {
                require_no_api_errors(&value, operation)?;
            }
        }
        bail!(
            "expected {operation} response content type {}, but the server returned {:?}",
            expected.join(" or "),
            response.content_type
        )
    }
}

fn applied_write_context(error: anyhow::Error) -> anyhow::Error {
    error.context(
        "the server returned a successful status, but its response could not be read; check the notebook before retrying",
    )
}

fn normalize_optional_document_revision(
    attributes: &mut serde_json::Map<String, Value>,
    input: &str,
) -> Result<()> {
    let Some(revision) = attributes.get("document_revision") else {
        return Ok(());
    };
    if revision.is_null() {
        attributes.remove("document_revision");
        return Ok(());
    }
    let revision = revision.as_str().ok_or_else(|| {
        anyhow::anyhow!("{input} document_revision must be a UUID string or null")
    })?;
    attributes.insert(
        "document_revision".into(),
        Value::String(document::validate_document_revision(revision)?),
    );
    Ok(())
}

fn document_resource_id(response: &Value) -> Result<String> {
    response
        .pointer("/data/id")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("document response did not contain a nonempty data.id"))
}

fn validate_private_policy_response(
    response: raw_client::HttpResponse,
    resource_id: &str,
    principal: &str,
) -> Result<()> {
    let response =
        decode_jsonapi_response(response, "restriction policy", "restriction_policy")?
            .ok_or_else(|| anyhow::anyhow!("restriction policy returned an empty response"))?;
    if response.pointer("/data/id").and_then(Value::as_str) != Some(resource_id) {
        bail!("restriction policy response did not match {resource_id:?}");
    }
    let bindings = response
        .pointer("/data/attributes/bindings")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow::anyhow!("restriction policy response did not contain bindings"))?;
    let mut can_edit = false;
    for binding in bindings {
        let relation = binding.get("relation").and_then(Value::as_str);
        if !matches!(relation, Some("editor" | "viewer")) {
            bail!("restriction policy response contained an unexpected relation");
        }
        let principals = binding
            .get("principals")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                anyhow::anyhow!("restriction policy response did not contain principals")
            })?;
        if principals
            .iter()
            .any(|value| value.as_str() != Some(principal))
        {
            bail!("restriction policy response granted access beyond the current user");
        }
        can_edit |= relation == Some("editor") && !principals.is_empty();
    }
    if !can_edit {
        bail!("restriction policy response did not confirm editor access for the current user");
    }
    Ok(())
}

fn current_user_uuid(response: &Value) -> Result<String> {
    response
        .pointer("/data/attributes/uuid")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            anyhow::anyhow!("current user response did not contain data.attributes.uuid")
        })
}

fn write_stdout(bytes: &[u8]) -> Result<()> {
    #[cfg(feature = "browser")]
    let mut stdout = crate::browser_io::StdoutWriter;
    #[cfg(not(feature = "browser"))]
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(bytes)
        .context("failed to write command output")
}

fn notebook_warnings(response: &Value) -> Vec<String> {
    let notebook_id =
        if response.pointer("/data/type").and_then(Value::as_str) == Some("notebooks") {
            response.pointer("/data/id")
        } else {
            response.pointer("/data/relationships/notebook/data/id")
        }
        .and_then(Value::as_str);
    response
        .pointer("/meta/warnings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|warning| {
            let widget = warning_widget(response, warning);
            let notebook_id = widget
                .and_then(|widget| widget.pointer("/relationships/notebook/data/id"))
                .and_then(Value::as_str)
                .or(notebook_id);
            format_notebook_warning(warning, notebook_id, widget)
        })
        .collect()
}

fn warning_widget<'a>(response: &'a Value, warning: &Value) -> Option<&'a Value> {
    let pointer = warning.pointer("/location/pointer")?.as_str()?;
    let (resource_pointer, _) = pointer.split_once("/attributes/definition")?;
    let resource = response.pointer(resource_pointer)?;
    (resource.get("type")?.as_str()? == "notebook_widgets").then_some(resource)
}

fn output_jsonapi(cfg: &Config, response: &Value) -> Result<()> {
    formatter::output_with_meta(
        cfg,
        response,
        &formatter::Metadata {
            warnings: notebook_warnings(response),
            ..Default::default()
        },
    )
}

fn write_notebook_warnings(markdown: &str) {
    #[cfg(feature = "browser")]
    let mut stderr = crate::browser_io::StderrWriter;
    #[cfg(not(feature = "browser"))]
    let mut stderr = std::io::stderr().lock();
    let (notebook_id, warnings) = match document::warning_context(markdown) {
        Ok(context) => context,
        Err(error) => {
            let _ = writeln!(
                stderr,
                "warning: could not read notebook warnings: {error:#}"
            );
            return;
        }
    };
    if warnings.is_empty() {
        return;
    }
    let all_widgets = warnings
        .iter()
        .all(|warning| warning.get("code").and_then(Value::as_str) == Some("invalid_widget"));
    let (kind, guidance) = if all_widgets {
        (
            "widget validation",
            "; repair the widgets in place, then re-read until warnings clear",
        )
    } else {
        ("server", "")
    };
    let noun = if warnings.len() == 1 {
        "warning"
    } else {
        "warnings"
    };
    let scope = notebook_id
        .as_deref()
        .map(|id| format!("notebook {id:?}"))
        .unwrap_or_else(|| "the notebook".into());
    if writeln!(
        stderr,
        "warning: {scope} has {} {kind} {noun}{guidance}",
        warnings.len()
    )
    .is_err()
    {
        return;
    }
    for warning in warnings {
        let message = format_notebook_warning(&warning, notebook_id.as_deref(), None);
        if writeln!(stderr, "warning: {message}").is_err() {
            return;
        }
    }
}

fn format_notebook_warning(
    warning: &Value,
    notebook_id: Option<&str>,
    widget: Option<&Value>,
) -> String {
    if warning.get("code").and_then(Value::as_str) == Some("invalid_widget") {
        if let Some(message) = format_invalid_widget_warning(warning, notebook_id, widget) {
            return message;
        }
    }
    match (
        warning.get("code").and_then(Value::as_str),
        warning.get("message").and_then(Value::as_str),
    ) {
        (Some(code), Some(message)) => format!("{code}: {message}"),
        _ => format!("server warning: {warning}"),
    }
}

fn format_invalid_widget_warning(
    warning: &Value,
    notebook_id: Option<&str>,
    widget: Option<&Value>,
) -> Option<String> {
    let detail = warning.get("message")?.as_str()?;
    let widget_id = warning
        .pointer("/meta/widget_id")
        .and_then(Value::as_str)
        .or_else(|| widget?.get("id")?.as_str())?;
    let widget_type = warning
        .pointer("/meta/definition/type")
        .or_else(|| widget?.pointer("/attributes/definition/original_definition/type"))
        .and_then(Value::as_str)
        .map(|kind| format!(" ({kind})"))
        .unwrap_or_default();
    let mut message =
        format!("notebook widget {widget_id:?}{widget_type} failed validation: {detail}");
    if let Some(pointer) = warning
        .pointer("/meta/validation_errors/0/location/pointer")
        .or_else(|| warning.pointer("/location/pointer"))
        .and_then(Value::as_str)
    {
        message.push_str(&format!("\n  source: {pointer}"));
    }
    if let Some(notebook_id) = notebook_id {
        message.push_str(&format!(
            "\n  inspect: pup notebooks widgets get {notebook_id} {widget_id}\n  update: pup notebooks widgets update {notebook_id} {widget_id} --file corrected-widget.json"
        ));
    }
    Some(message)
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use mockito::Matcher;

    use super::*;
    use crate::test_support::*;

    fn unit_config(output_format: OutputFormat) -> Config {
        Config {
            api_key: Some("test-api-key".into()),
            app_key: Some("test-app-key".into()),
            access_token: None,
            site: "datadoghq.com".into(),
            site_explicit: false,
            org: None,
            output_format,
            auto_approve: false,
            read_only: false,
            enable_pii_redaction: false,
            jq: None,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn browser_links_use_the_site_ui_host_and_encode_notebook_ids() {
        for (site, host) in [
            ("datadoghq.com", "app.datadoghq.com"),
            ("datadoghq.eu", "app.datadoghq.eu"),
            ("us3.datadoghq.com", "us3.datadoghq.com"),
            ("ddog-gov.com", "app.ddog-gov.com"),
            ("custom.datadoghq.com", "custom.datadoghq.com"),
        ] {
            assert_eq!(
                notebook_browser_url(&test_config_for_browser(site), None, "123").unwrap(),
                format!("https://{host}/notebook/123")
            );
        }
        assert_eq!(
            notebook_browser_url(
                &test_config_for_browser("datadoghq.com"),
                None,
                "123?x=y#z/other"
            )
            .unwrap(),
            "https://app.datadoghq.com/notebook/123%3Fx%3Dy%23z%2Fother"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn test_config_for_browser(site: &str) -> Config {
        Config {
            site: site.into(),
            ..crate::test_support::default_test_config()
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn browser_links_normalize_saved_sites_but_preserve_configured_hosts() {
        let cfg = test_config_for_browser(&crate::settings::normalize_site("app.api.example.com"));
        assert_eq!(
            notebook_browser_url(&cfg, None, "123").unwrap(),
            "https://api.example.com/notebook/123"
        );
        assert_eq!(
            notebook_browser_url(&cfg, Some("app.api.example.com"), "123").unwrap(),
            "https://api.example.com/notebook/123"
        );
        assert!(notebook_browser_url(&cfg, Some("https://invalid/path"), "123").is_err());
        assert!(
            notebook_browser_url(&test_config_for_browser("invalid/path"), None, "123").is_err()
        );
    }

    #[test]
    fn parses_guarded_edits_and_rejects_ambiguous_inputs() {
        for args in [
            vec!["edit", "123", "--", "old", "new"],
            vec![
                "edit",
                "123",
                "--section",
                "s",
                "--expect",
                "2",
                "--",
                "- old",
                "",
            ],
            vec!["edit", "123", "--file-json", "-"],
            vec!["edit", "123", "--file-json", "edits.json"],
        ] {
            assert!(
                crate::Cli::try_parse_from(["pup", "notebooks"].into_iter().chain(args)).is_ok()
            );
        }
        for args in [
            vec!["edit", "123"],
            vec!["edit", "123", "old", "new"],
            vec!["edit", "123", "--", "old"],
            vec!["edit", "123", "--", "old", "new", "extra"],
            vec!["edit", "123", "--dry-run"],
            vec!["edit", "123", "--expect", "0", "--", "old", "new"],
            vec!["edit", "123", "--file", "edits.json", "--", "old", "new"],
            vec!["edit", "123", "--file", "-"],
            vec![
                "edit",
                "123",
                "--base",
                "base.md",
                "--revision",
                "r",
                "--",
                "old",
                "new",
            ],
        ] {
            assert!(
                crate::Cli::try_parse_from(["pup", "notebooks"].into_iter().chain(args)).is_err()
            );
        }
        for conflicts in [
            vec!["--section", "sec"],
            vec!["--expect", "2"],
            vec!["--revision", "123e4567-e89b-12d3-a456-426614174456"],
            vec!["--base", "base.md"],
            vec!["--", "old", "new"],
        ] {
            assert!(crate::Cli::try_parse_from(
                ["pup", "notebooks", "edit", "123", "--file-json", "-"]
                    .into_iter()
                    .chain(conflicts)
            )
            .is_err());
        }
    }

    #[test]
    fn inline_edit_counts_are_explicit_and_json_counts_remain_optional() {
        assert_eq!(
            replacement_edits(&["old".into(), "new".into()], None, Some("sec")).unwrap(),
            vec![
                json!({"op":"edit","scope":{"type":"notebook_sections","id":"sec"},"data":{"old_text":"old","new_text":"new","expected_match_count":1}})
            ]
        );
        assert!(replacement_edits(&["".into(), "new".into()], None, None).is_err());
        assert!(replacement_edits(
            &["a".into(), "b".into(), "c".into(), "d".into()],
            Some(2),
            None
        )
        .is_err());
        let mut body = json!({"operations":[
            {"op":"edit","data":{"old_text":"old","new_text":""}},
            {"op":"edit","data":{"old_text":"two","new_text":"three","expected_match_count":2},
             "scope":{"type":"notebook_sections","id":"sec"}},
        ]});
        validate_content_operations(&mut body, "123", "edit").unwrap();
        assert!(body["operations"][0]["data"]
            .get("expected_match_count")
            .is_none());
        assert_eq!(body["operations"][1]["data"]["expected_match_count"], 2);
        let mut invalid =
            json!({"operations":[{"op":"edit","data":{"old":"before","new":"after"}}]});
        let message = validate_content_operations(&mut invalid, "123", "edit")
            .unwrap_err()
            .to_string();
        for field in ["old_text", "new_text", "expected_match_count"] {
            assert!(message.contains(field), "{message}");
        }
        for mut invalid in [
            json!({}),
            json!([]),
            json!([{"old_text":"old","new_text":"new"}]),
            json!({"operations":[]}),
            json!({"operations":[null]}),
            json!({"operations":[{"op":"edit","data":{"old_text":"","new_text":"new"}}]}),
            json!({"operations":[{"op":"edit","data":{"old_text":"old","new_text":42}}]}),
            json!({"operations":[{"op":"edit","data":{"old_text":"old","new_text":"new","extra":true}}]}),
            json!({"operations":[{"op":"edit","data":{"old_text":"old","new_text":"new","expected_match_count":0}}]}),
            json!({"operations":[{"op":"edit","data":{"old_text":"old","new_text":"new","expected_match_count":1.5}}]}),
            json!({"operations":[{"op":"edit","data":{"old_text":"old","new_text":"new"},"scope":null}]}),
            json!({"operations":[{"op":"edit","data":{"old_text":"old","new_text":"new"},"scope":{"type":"notebooks","id":"other"}}]}),
        ] {
            assert!(
                validate_content_operations(&mut invalid, "123", "edit").is_err(),
                "accepted {invalid}"
            );
        }
        for count in [1, 100, 101] {
            let mut body = json!({"operations":vec![json!({"op":"edit","data":{"old_text":"a","new_text":"b"}});count]});
            assert_eq!(
                validate_content_operations(&mut body, "123", "edit").is_ok(),
                count <= 100
            );
        }
        let mut mixed = json!({"operations":[{"op":"edit","data":{"old_text":"a","new_text":"b"}},{"op":"remove"}]});
        assert!(validate_content_operations(&mut mixed, "123", "edit").is_err());
    }

    #[test]
    fn document_input_reports_implicit_and_explicit_stdin() {
        for (inline, file, json, expected) in [
            (None, None, None, true),
            (Some(""), None, None, false),
            (Some("# Body"), None, None, false),
            (None, Some("-"), None, true),
            (None, Some("doc.md"), None, false),
            (None, None, Some("-"), true),
            (None, None, Some("doc.json"), false),
        ] {
            assert_eq!(document_input_uses_stdin(inline, file, json), expected);
        }
    }

    #[test]
    fn document_reads_reject_empty_section_ids() {
        for action in ["get", "diff"] {
            for (section, valid) in [("", false), ("sec_1", true)] {
                assert_eq!(
                    crate::Cli::try_parse_from([
                        "pup",
                        "notebooks",
                        action,
                        "123",
                        "--section",
                        section,
                    ])
                    .is_ok(),
                    valid,
                    "{action} --section {section:?}",
                );
            }
        }
    }

    #[test]
    fn parses_complete_command_hierarchy() {
        for args in [
            vec!["pup", "notebooks", "search"],
            vec!["pup", "notebooks", "list"],
            vec!["pup", "notebooks", "create", "--", "# Demo"],
            vec!["pup", "notebooks", "create", "--title", "Demo"],
            vec!["pup", "notebooks", "create", "--private", "--", "# Secret"],
            vec!["pup", "notebooks", "create", "--file-json", "notebook.json"],
            vec!["pup", "notebooks", "get", "123", "--section", "sec_abc"],
            vec!["pup", "notebooks", "open", "123"],
            vec!["pup", "notebooks", "editor", "123"],
            vec![
                "pup",
                "notebooks",
                "editor",
                "123",
                "--section",
                "sec_1",
                "--strict",
            ],
            vec!["pup", "notebooks", "update", "123", "--title", "Renamed"],
            vec!["pup", "notebooks", "append", "123", "--", "# More"],
            vec!["pup", "notebooks", "diff", "123", "--file", "doc.md"],
            vec!["pup", "notebooks", "sections", "123"],
            vec!["pup", "notebooks", "sections", "list", "123"],
            vec!["pup", "notebooks", "tasks", "123", "--checked"],
            vec!["pup", "notebooks", "tasks", "check", "123", "task_1"],
            vec!["pup", "notebooks", "widgets", "123"],
            vec!["pup", "notebooks", "widgets", "types"],
            vec!["pup", "notebooks", "widgets", "schema", "timeseries"],
            vec!["pup", "notebooks", "widgets", "get", "123", "widget_1"],
            vec!["pup", "notebooks", "images", "upload", "screenshot.png"],
            vec![
                "pup",
                "notebooks",
                "images",
                "download",
                "image-uuid",
                "--out",
                "screenshot.png",
            ],
        ] {
            assert!(
                crate::Cli::try_parse_from(args.clone()).is_ok(),
                "failed: {args:?}"
            );
        }
    }

    #[test]
    fn notebook_widget_catalog_reuses_dashboard_definitions() {
        assert!(!NOTEBOOK_WIDGET_TYPES.contains(&"group"));
        assert!(
            crate::commands::dashboards::widget_definition_schema("timeseries").unwrap()
                ["properties"]
                .get("title")
                .is_some(),
            "notebook filtering must not change the dashboard schema"
        );
        assert!(
            crate::commands::dashboards::widget_definition_template("timeseries")
                .unwrap()
                .get("title")
                .is_some(),
            "notebook filtering must not change the dashboard template"
        );
        for type_str in NOTEBOOK_WIDGET_TYPES {
            assert!(
                crate::commands::dashboards::widget_definition_description(type_str).is_some(),
                "missing dashboard description for {type_str}"
            );
            assert!(
                widget_definition_schema(type_str).is_some(),
                "missing schema for {type_str}"
            );
            assert!(
                widget_definition_template(type_str).is_some(),
                "missing template for {type_str}"
            );
        }
    }

    #[test]
    fn rejects_incompatible_command_inputs() {
        for args in [
            vec![
                "pup",
                "notebooks",
                "create",
                "--file",
                "doc.md",
                "--",
                "# Inline",
            ],
            vec![
                "pup",
                "notebooks",
                "create",
                "--title",
                "T",
                "--file-json",
                "doc.json",
            ],
            vec![
                "pup",
                "notebooks",
                "update",
                "123",
                "--section",
                "sec",
                "--title",
                "T",
            ],
            vec![
                "pup",
                "notebooks",
                "update",
                "123",
                "--title",
                "T",
                "--file",
                "metadata.json",
            ],
            vec![
                "pup",
                "notebooks",
                "replace",
                "123",
                "--section",
                "sec",
                "--title",
                "T",
            ],
            vec![
                "pup",
                "notebooks",
                "append",
                "123",
                "--file",
                "doc.md",
                "--file-json",
                "doc.json",
            ],
            vec![
                "pup",
                "notebooks",
                "tasks",
                "update",
                "123",
                "task_1",
                "--text",
                "T",
                "--file",
                "task.json",
            ],
        ] {
            assert!(
                crate::Cli::try_parse_from(args.clone()).is_err(),
                "accepted: {args:?}"
            );
        }
    }

    #[test]
    fn append_section_scope_accepts_markdown_and_rejects_ambiguous_inputs() {
        for input in [
            vec!["--", "More"],
            vec!["--file", "fragment.md"],
            vec!["--file", "-"],
            vec![],
        ] {
            let cli = crate::Cli::try_parse_from(
                ["pup", "notebooks", "append", "123", "--section", "sec_1"]
                    .into_iter()
                    .chain(input),
            )
            .unwrap();
            let crate::Commands::Notebooks {
                action: NotebookActions::Append(args),
            } = cli.command
            else {
                panic!("expected append");
            };
            assert_eq!(args.section.as_deref(), Some("sec_1"));
        }
        for args in [
            vec!["--section", "", "--", "More"],
            vec!["--section", "sec_1", "--file-json", "fragment.json"],
        ] {
            assert!(crate::Cli::try_parse_from(
                ["pup", "notebooks", "append", "123"]
                    .into_iter()
                    .chain(args),
            )
            .is_err());
        }
    }

    #[test]
    fn markdown_positionals_require_the_separator_for_every_inline_value() {
        for action in ["create", "replace", "append", "diff"] {
            let mut args = vec!["pup", "notebooks", action];
            if action != "create" {
                args.push("123");
            }
            for value in ["--dry-run", "--titel", "# Body", "plain text", "doc.md", ""] {
                let mut invalid = args.clone();
                invalid.push(value);
                let error = crate::Cli::try_parse_from(invalid).err().unwrap();
                assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
            }
            for markdown in [
                "# Body",
                "plain text",
                "doc.md",
                "",
                "--dry-run",
                "- list item",
                "---\ntitle: Notes\n---\n# Body",
            ] {
                let mut explicit = args.clone();
                explicit.extend(["--", markdown]);
                let cli = crate::Cli::try_parse_from(explicit).unwrap();
                let crate::Commands::Notebooks { action } = cli.command else {
                    panic!("expected notebook command");
                };
                let parsed = match action {
                    NotebookActions::Create(args) => args.markdown,
                    NotebookActions::Replace(args) => args.markdown,
                    NotebookActions::Append(args) => args.markdown,
                    NotebookActions::Diff(args) => args.markdown,
                    _ => panic!("expected Markdown input"),
                };
                assert_eq!(parsed.as_deref(), Some(markdown));
            }
        }
    }

    #[test]
    fn output_defaults_to_json_and_markdown_is_explicit() {
        let cfg = unit_config(OutputFormat::Json);
        assert_eq!(OutputMode::resolve(&cfg, false), OutputMode::Structured);
        assert_eq!(OutputMode::resolve(&cfg, true), OutputMode::Markdown);

        let cfg = unit_config(OutputFormat::Markdown);
        assert_eq!(OutputMode::resolve(&cfg, true), OutputMode::Markdown);
    }

    #[test]
    fn metadata_update_rejects_content_validation_flags() {
        assert!(crate::Cli::try_parse_from([
            "pup",
            "notebooks",
            "update",
            "123",
            "--title",
            "Renamed",
            "--strict"
        ])
        .is_err());
    }

    #[test]
    fn rejects_empty_positional_resource_ids() {
        for args in [
            vec!["get", ""],
            vec!["update", "", "--title", "Title"],
            vec!["replace", "", "--", "Body"],
            vec!["append", "", "--", "Body"],
            vec!["remove", ""],
            vec!["delete", ""],
            vec!["diff", "", "--", "Body"],
            vec!["sections", ""],
            vec!["sections", "get", "123", ""],
            vec!["sections", "get", "", "sec_1"],
            vec!["widgets", ""],
            vec!["widgets", "get", "123", ""],
            vec!["widgets", "update", "123", "", "--file", "widget.json"],
            vec!["edit", "", "--", "old", "new"],
            vec!["tasks", ""],
            vec!["tasks", "get", "123", ""],
            vec!["tasks", "check", "", "task_1"],
        ] {
            assert!(
                crate::Cli::try_parse_from(["pup", "notebooks"].into_iter().chain(args.clone()))
                    .is_err(),
                "{args:?}"
            );
        }
    }

    #[test]
    fn notebook_filters_preserve_colons_and_reject_invalid_values() {
        assert_eq!(
            parse_notebook_filters(&["tags:pup-eval:abc".into(), "deleted:false".into()]).unwrap(),
            vec![
                ("filter[tags]".into(), "pup-eval:abc".into()),
                ("filter[deleted]".into(), "false".into()),
            ]
        );
        assert!(parse_notebook_filters(&["tags".into()]).is_err());
        assert!(parse_notebook_filters(&["tags:".into()]).is_err());
        assert_eq!(
            parse_notebook_filters(&["author:alice@example.com".into()]).unwrap(),
            vec![("filter[author.handle]".into(), "alice@example.com".into())]
        );
        assert_eq!(
            parse_notebook_filters(&["tags:production,staging".into()]).unwrap(),
            vec![("filter[tags]".into(), "production,staging".into())]
        );
        assert_eq!(
            parse_notebook_filters(&["metadata.type:Threat Hunting".into()]).unwrap(),
            vec![("filter[metadata.type]".into(), "Threat Hunting".into())]
        );
        for field in NOTEBOOK_FILTER_FIELDS {
            assert!(
                parse_notebook_filters(&[format!("{field}:value")]).is_ok(),
                "{field}"
            );
        }
        for filters in [
            vec!["bogus:1".into()],
            vec!["author_handle:alice@example.com".into()],
            vec!["tags:production".into(), "tags:staging".into()],
            vec![
                "author:alice@example.com".into(),
                "author.handle:bob@example.com".into(),
            ],
        ] {
            assert!(parse_notebook_filters(&filters).is_err(), "{filters:?}");
        }
    }

    #[tokio::test]
    async fn notebook_discovery_forwards_query_filters_sort_and_limit() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let search = server
            .mock("GET", NOTEBOOKS_SEARCH)
            .match_query(Matcher::AllOf(vec![
                Matcher::UrlEncoded("query".into(), "deployment rollback".into()),
                Matcher::UrlEncoded("filter[tags]".into(), "production".into()),
                Matcher::UrlEncoded("filter[author.handle]".into(), "alice@example.com".into()),
                Matcher::UrlEncoded("sort".into(), "-modified_at".into()),
                Matcher::UrlEncoded("page[size]".into(), "50".into()),
                Matcher::UrlEncoded("page[number]".into(), "0".into()),
            ]))
            .with_status(200)
            .with_header("content-type", JSON_MEDIA_TYPE)
            .with_body(r#"{"data":[{"type":"notebooks","id":"123"}],"meta":{"total":1}}"#)
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Structured,
            jq_flag_passed: false,
            strict: false,
        };

        app.discover(NotebookDiscoveryArgs {
            query: Some("deployment rollback".into()),
            filters: vec!["tags:production".into(), "author:alice@example.com".into()],
            sort: "-modified_at".into(),
            limit: 50,
        })
        .await
        .unwrap();

        search.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn notebook_discovery_rejects_ignored_filters_before_requesting() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let request = server
            .mock("GET", NOTEBOOKS_SEARCH)
            .expect(0)
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Structured,
            jq_flag_passed: false,
            strict: false,
        };
        for (filters, expected) in [
            (vec!["bogus:1"], "unsupported notebook filter field"),
            (
                vec!["tags:production", "tags:staging"],
                "supplied more than once",
            ),
            (
                vec!["author:alice@example.com", "author.handle:bob@example.com"],
                "supplied more than once",
            ),
        ] {
            let error = app
                .discover(NotebookDiscoveryArgs {
                    query: None,
                    filters: filters.into_iter().map(String::from).collect(),
                    sort: "name".into(),
                    limit: 20,
                })
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        request.assert_async().await;
        cleanup_env();
    }

    #[test]
    fn validates_notebook_jsonapi_inputs() {
        assert!(parse_notebook_json(
            br##"{"data":{"type":"notebooks","attributes":{"markdown":"# Body"}}}"##
        )
        .is_ok());
        assert!(parse_notebook_json(
            br##"{"data":{"type":"notebooks","attributes":{"markdown":"# Body","document_revision":"not-a-uuid"}}}"##
        )
        .is_err());
        assert!(parse_notebook_json(
            br##"{"data":{"type":"notebook_content_fragments","attributes":{"markdown":"# Body"}}}"##
        )
        .is_err());
    }

    #[test]
    fn notebook_json_rejects_legacy_cells_and_unknown_attributes() {
        for attributes in [json!({"cells": []}), json!({"titel": "typo"})] {
            let bytes = serde_json::to_vec(
                &json!({"data": {"type": "notebooks", "attributes": attributes}}),
            )
            .unwrap();
            assert!(parse_notebook_json(&bytes).is_err());
        }
    }

    #[test]
    fn task_json_round_trips_writable_attributes_and_rejects_bad_updates() {
        let resource = |attributes: Value| {
            serde_json::to_vec(&json!({"data": {"type": "notebook_tasks", "id": "task_1", "attributes": attributes}})).unwrap()
        };
        assert_eq!(
            task_update_attributes(
                &resource(json!({"text": "Done", "checked": true, "position": 2})),
                "task_1"
            )
            .unwrap(),
            json!({"text": "Done", "checked": true})
        );
        assert_eq!(
            task_update_attributes(&resource(json!({"text": ""})), "task_1").unwrap(),
            json!({"text": ""})
        );
        for attributes in [
            json!({"checked": "yes"}),
            json!({"text": null}),
            json!({"position": 2}),
            json!({"text": "Hi", "assignees": []}),
            json!({"checked": true, "document_revision": "bad"}),
        ] {
            assert!(task_update_attributes(&resource(attributes), "task_1").is_err());
        }
        assert!(task_update_attributes(&resource(json!({"checked": true})), "other").is_err());
    }

    #[test]
    fn notebook_json_keeps_metadata_updates_and_strips_response_fields() {
        let input = serde_json::to_vec(&json!({
            "status": "success", "metadata": {"warnings": ["repair"]},
            "meta": {"warnings": [{"code": "invalid_widget"}]},
            "data": {
                "id": "123", "type": "notebooks", "links": {"self": "/notebooks/123"},
                "relationships": {},
                "attributes": {"title": "Renamed", "author": {"name": "Person"}, "created_at": "yesterday", "modified_at": "today", "deleted_at": null}
            }
        })).unwrap();
        assert_eq!(
            parse_notebook_json(&input).unwrap(),
            json!({"data": {"type": "notebooks", "attributes": {"title": "Renamed"}}})
        );
        assert!(parse_notebook_json(
            br#"{"data":{"type":"notebooks","attributes":{"markdown":42}}}"#
        )
        .is_err());
    }

    #[test]
    fn flattened_widget_repair_preserves_the_target_identity() {
        let definition = json!({
            "type": "invalid_widget",
            "original_definition": {"type": "timeseries", "requests": [{"q": "avg:system.cpu.user{*}"}]},
            "validation_errors": [{"code": "invalid_widget", "message": "requests must be an array", "location": {"pointer": "/definition/requests"}}],
        });
        let input =
            serde_json::to_vec(&json!({"id": "widget_1", "definition": definition})).unwrap();
        let normalized: Value =
            serde_json::from_slice(&normalize_widget_update(&input, "widget_1").unwrap()).unwrap();
        assert_eq!(normalized["data"]["attributes"]["definition"], definition);
        assert!(normalize_widget_update(&input, "widget_2").is_err());
    }

    #[test]
    fn content_operations_validate_scope_shape_and_advisory_context() {
        let revision = "123e4567-e89b-12d3-a456-426614174456";
        for op in ["append", "replace", "remove"] {
            for scope in [
                None,
                Some(json!({"type":"notebooks","id":"123"})),
                Some(json!({"type":"notebook_sections","id":"sec_1"})),
            ] {
                let mut operation = json!({"op":op});
                if op != "remove" {
                    operation["data"] = json!({"markdown":""});
                }
                if let Some(scope) = scope {
                    operation["scope"] = scope;
                }
                let body = json!({"operations":[operation], "document_revision":revision, "reasoning":{"explanation":"Requested content change"}});
                let mut validated = body.clone();
                validate_content_operations(&mut validated, "123", op).unwrap();
                assert_eq!(validated, body);
            }
        }
        let mut body = json!({"operations":[{"op":"remove"}],"document_revision":null});
        validate_content_operations(&mut body, "123", "remove").unwrap();
        assert!(body.get("document_revision").is_none());
        for body in [
            json!(null),
            json!([]),
            json!({}),
            json!({"operations":[]}),
            json!({"data":{"type":"notebook_content_fragments","attributes":{"markdown":"x"}}}),
            json!({"operations":[{"op":"append","data":{"markdown":"x"}}],"extra":true}),
            json!({"operations":[{"op":"append","data":{"markdown":"x"}}],"document_revision":"bad"}),
            json!({"operations":[{"op":"append","data":{"markdown":"x"}}],"document_revision":42}),
            json!({"operations":[{"op":"append","data":{"markdown":"x"}}],"reasoning":null}),
            json!({"operations":[{"op":"append","data":{"markdown":"x"}}],"reasoning":{"explanation":42}}),
            json!({"operations":[{"op":"append","data":{"markdown":"x"}}],"reasoning":{"explanation":"why","extra":true}}),
        ] {
            assert!(
                validate_content_operations(&mut body.clone(), "123", "append").is_err(),
                "accepted {body}"
            );
        }
        for operation in [
            json!(null),
            json!({}),
            json!({"op":"replace","data":{"markdown":"x"}}),
            json!({"op":"append"}),
            json!({"op":"append","data":null}),
            json!({"op":"append","data":{"markdown":42}}),
            json!({"op":"append","data":{"markdown":"x","title":"No"}}),
            json!({"op":"append","data":{"type":"notebook_content_fragments","attributes":{"markdown":"x"}}}),
            json!({"op":"append","data":{"markdown":"x"},"href":"/notebooks/123"}),
        ] {
            let mut body = json!({"operations":[operation]});
            assert!(
                validate_content_operations(&mut body, "123", "append").is_err(),
                "accepted {body}"
            );
        }
        for scope in [
            json!(null),
            json!([]),
            json!({}),
            json!({"type":"notebook_sections"}),
            json!({"id":"sec"}),
            json!({"type":"notebooks","id":"other"}),
            json!({"type":"notebook_sections","id":""}),
            json!({"type":"notebook_sections","id":42}),
            json!({"type":"notebook_widgets","id":"w"}),
            json!({"type":"notebook_sections","id":"sec","extra":true}),
        ] {
            let mut body = json!({"operations":[{"op":"remove","scope":scope}]});
            assert!(
                validate_content_operations(&mut body, "123", "remove").is_err(),
                "accepted {body}"
            );
        }
        for data in [json!({}), json!(null), json!({"markdown":""})] {
            let mut body = json!({"operations":[{"op":"remove","data":data}]});
            assert!(validate_content_operations(&mut body, "123", "remove").is_err());
        }
        for op in ["append", "replace", "remove"] {
            let operation =
                content_operation(op, (op != "remove").then(|| json!({"markdown":"x"})), None);
            let mut body = json!({"operations":[operation.clone(),operation]});
            assert!(validate_content_operations(&mut body, "123", op).is_err());
        }
    }

    #[test]
    fn widget_update_round_trips_writable_projection_attributes() {
        let input = br##"{
            "data": {
                "type": "notebook_widgets",
                "id": "widget_1",
                "links": {"self": "/api/v2/notebooks/123/widgets/widget_1"},
                "attributes": {
                    "widget_type": "timeseries",
                    "position": 42,
                    "document_revision": "123e4567-e89b-12d3-a456-426614174456",
                    "graph_size": "l",
                    "time": {"live_span": "4h"},
                    "split_by": {"keys": ["host"], "tags": []},
                    "definition": {"type": "timeseries", "title": "CPU", "requests": []}
                },
                "relationships": {"notebook": {"data": {"type": "notebooks", "id": "123"}}}
            }
        }"##;
        let normalized: Value =
            serde_json::from_slice(&normalize_widget_update(input, "widget_1").unwrap()).unwrap();
        let attributes = normalized["data"]["attributes"].as_object().unwrap();

        assert_eq!(normalized["data"]["type"], "notebook_widgets");
        assert_eq!(normalized["data"]["id"], "widget_1");
        assert_eq!(attributes["graph_size"], "l");
        assert_eq!(attributes["time"]["live_span"], "4h");
        assert_eq!(attributes["split_by"]["keys"][0], "host");
        assert_eq!(attributes["definition"]["type"], "timeseries");
        assert_eq!(attributes["definition"]["title"], "CPU");
        assert!(!attributes.contains_key("widget_type"));
        assert!(!attributes.contains_key("position"));
        assert!(normalized["data"].get("links").is_none());
        assert!(normalized["data"].get("relationships").is_none());
    }

    #[test]
    fn widget_update_accepts_bare_dashboard_definition() {
        let normalized: Value = serde_json::from_slice(
            &normalize_widget_update(
                br#"{"type":"query_value","title":"Latency","requests":[]}"#,
                "widget_1",
            )
            .unwrap(),
        )
        .unwrap();

        assert_eq!(
            normalized["data"]["attributes"]["definition"]["title"],
            "Latency"
        );
        assert_eq!(
            normalized["data"]["attributes"]["definition"]["type"],
            "query_value"
        );
    }

    #[test]
    fn widget_update_rejects_import_formats_without_converting_them() {
        for input in [
            json!({"viz":"toplist","requests":[]}),
            json!({"type":"notebook_cells","id":"widget_1","attributes":{"definition":{"type":"timeseries"}}}),
            json!({"definition":{"type":"timeseries"},"layout":{"width":4}}),
            json!({"type":"query_value","definition":{"type":"query_value","tile_def":{"viz":"query_value"}}}),
            json!({"type":"timeseries","title":true,"title_text":"CPU"}),
        ] {
            let error = normalize_widget_update(&serde_json::to_vec(&input).unwrap(), "widget_1")
                .unwrap_err()
                .to_string();
            assert!(error.contains("dd-widget Markdown fence"), "{error}");
        }
    }

    #[test]
    fn widget_update_defers_widget_schema_validation_to_the_api() {
        let normalized: Value = serde_json::from_slice(
            &normalize_widget_update(br#"{"type":"bar_chart","requests":[]}"#, "widget_1").unwrap(),
        )
        .unwrap();
        assert_eq!(
            normalized["data"]["attributes"]["definition"]["type"],
            "bar_chart"
        );
        for input in [
            br#"{"type":"markdown"}"#.as_slice(),
            br#"{"type":""}"#.as_slice(),
        ] {
            assert!(normalize_widget_update(input, "widget_1").is_err());
        }
    }

    #[test]
    fn widget_update_validates_advisory_revisions() {
        let invalid = br##"{
            "data": {
                "type": "notebook_widgets",
                "id": "widget_1",
                "attributes": {
                    "definition": {"type": "timeseries", "title": "CPU"},
                    "document_revision": "revision-1"
                }
            }
        }"##;
        assert!(normalize_widget_update(invalid, "widget_1").is_err());
    }

    #[test]
    fn null_revision_is_omitted_like_the_backend() {
        let normalized: Value = serde_json::from_slice(&normalize_widget_update(
            br#"{"data":{"type":"notebook_widgets","id":"widget_1","attributes":{"definition":{"type":"timeseries"},"document_revision":null}}}"#,
            "widget_1",
        ).unwrap()).unwrap();
        assert!(normalized["data"]["attributes"]
            .get("document_revision")
            .is_none());
        let notebook = parse_notebook_json(br#"{"data":{"type":"notebooks","attributes":{"markdown":"Body","document_revision":null}}}"#).unwrap();
        assert!(notebook["data"]["attributes"]
            .get("document_revision")
            .is_none());
    }

    #[test]
    fn widget_update_rejects_unknown_fields_and_non_uuid_revision_context() {
        for attributes in [
            json!({"definition": {"type": "timeseries"}, "graph_szie": "l"}),
            json!({"definition": {"type": "timeseries"}, "document_revision": 42}),
        ] {
            let input = serde_json::to_vec(&json!({"data": {"type": "notebook_widgets", "id": "widget_1", "attributes": attributes}})).unwrap();
            assert!(normalize_widget_update(&input, "widget_1").is_err());
        }
    }

    #[test]
    fn formats_actionable_notebook_warnings() {
        let warning = json!({
            "code": "invalid_widget",
            "message": "requests must not be empty",
            "meta": {
                "widget_id": "broken-widget",
                "definition": {"type": "timeseries", "requests": []},
                "validation_errors": [{
                    "code": "invalid_widget",
                    "message": "requests must not be empty",
                    "location": {"pointer": "/definition/requests"},
                }],
            },
        });
        let message = format_invalid_widget_warning(&warning, Some("123"), None).unwrap();
        assert!(message.contains("broken-widget\" (timeseries)"));
        assert!(message.contains("requests must not be empty"));
        assert!(message.contains("source: /definition/requests"));
        assert!(message.contains("widgets get 123 broken-widget"));
        assert!(message.contains("widgets update 123 broken-widget"));
        let without_notebook = format_invalid_widget_warning(&warning, None, None).unwrap();
        assert!(without_notebook.contains("requests must not be empty"));
        assert!(!without_notebook.contains("pup notebooks"));
    }

    #[test]
    fn preserves_warnings_without_actionable_widget_context() {
        for warning in [
            json!({"code": "invalid_widget", "detail": "old shape", "meta": {"cell_id": "old-cell"}}),
            json!({"code": "invalid_widget", "message": "missing ID"}),
            json!({"code": "invalid_widget", "message": "bad pointer", "location": {"pointer": "/included/9/attributes/definition"}}),
            json!({"code": "invalid_widget", "message": "not a widget", "location": {"pointer": "/data/attributes/definition"}}),
            json!({"code": "something_else", "message": "unrelated", "meta": {"widget_id": "widget"}}),
        ] {
            let response = json!({
                "data": {"type": "notebooks", "id": "123"},
                "meta": {"warnings": [warning]},
            });
            let messages = notebook_warnings(&response);
            assert_eq!(messages.len(), 1);
            assert!(messages[0].contains(warning["code"].as_str().unwrap()));
            assert!(!messages[0].contains("pup notebooks widgets"));
        }
    }

    #[test]
    fn widget_update_preserves_placeholders_and_explicit_clears() {
        for requests in [
            json!("not-an-array"),
            json!([{"q": "avg:system.cpu.user{*}"}]),
        ] {
            let attributes = json!({
                "graph_size": null,
                "time": null,
                "split_by": null,
                "definition": {
                    "type": "invalid_widget",
                    "original_definition": {"type": "timeseries", "requests": requests},
                    "validation_errors": [{"code": "invalid_widget", "message": "requests must be an array", "location": {"pointer": "/data/attributes/definition/original_definition/requests"}}],
                },
            });
            let input = serde_json::to_vec(&json!({
                "data": {"type": "notebook_widgets", "id": "widget_1", "attributes": attributes},
            }))
            .unwrap();
            let normalized: Value =
                serde_json::from_slice(&normalize_widget_update(&input, "widget_1").unwrap())
                    .unwrap();
            assert_eq!(normalized["data"]["attributes"], attributes);
        }
        for original in [Value::Null, json!({}), json!({"type": "invalid_widget"})] {
            let input = serde_json::to_vec(&json!({
                "definition": {"type": "invalid_widget", "original_definition": original},
            }))
            .unwrap();
            assert!(normalize_widget_update(&input, "widget_1").is_err());
        }
    }

    #[test]
    fn widget_update_requires_matching_identity_and_a_change() {
        let document = |id: &str, attributes: Value| {
            serde_json::to_vec(&json!({
                "data": {
                    "type": "notebook_widgets",
                    "id": id,
                    "attributes": attributes,
                },
            }))
            .unwrap()
        };

        assert!(normalize_widget_update(
            &document(
                "other",
                json!({"document_revision": "123e4567-e89b-12d3-a456-426614174456", "definition": {"type": "timeseries", "title": "CPU"}})
            ),
            "widget_1",
        )
        .is_err());
        assert!(normalize_widget_update(
            &document(
                "widget_1",
                json!({"definition": {"type": "timeseries", "title": "CPU"}}),
            ),
            "widget_1"
        )
        .is_ok());
        assert!(normalize_widget_update(
            &document("widget_1", json!({"title": "CPU", "graph_size": "l"}),),
            "widget_1"
        )
        .is_err());
        assert!(normalize_widget_update(
            &document(
                "widget_1",
                json!({"document_revision": "123e4567-e89b-12d3-a456-426614174456", "position": 42}),
            ),
            "widget_1",
        )
        .is_err());
    }

    #[test]
    fn widget_update_rejects_discarded_identity_and_legacy_attributes() {
        for input in [
            json!({"id": 123, "definition": {"type": "timeseries"}}),
            json!({"id": "widget_1", "type": "timeseries"}),
            json!({"definition": {"type": "timeseries"}, "comment_uuids": []}),
        ] {
            assert!(
                normalize_widget_update(&serde_json::to_vec(&input).unwrap(), "widget_1").is_err()
            );
        }
    }

    #[test]
    fn resource_type_validation_accepts_objects_collections_and_null() {
        for value in [
            json!({"data": {"type": "notebooks", "id": "1"}}),
            json!({"data": [{"type": "notebooks", "id": "1"}, {"type": "notebooks", "id": "2"}]}),
            json!({"data": []}),
            json!({"data": null}),
        ] {
            let response = raw_client::HttpResponse {
                content_type: JSONAPI_MEDIA_TYPE.into(),
                bytes: serde_json::to_vec(&value).unwrap(),
            };
            assert_eq!(
                decode_jsonapi_response(response, "notebook", "notebooks").unwrap(),
                Some(value),
            );
        }
    }

    #[test]
    fn resource_type_validation_rejects_invalid_envelopes_and_resources() {
        for (value, message) in [
            (json!({}), "did not contain JSON:API data"),
            (json!({"data": "invalid"}), "did not contain JSON:API data"),
            (json!({"data": {"id": "1"}}), "did not contain data.type"),
            (json!({"data": [null]}), "did not contain data.type"),
            (
                json!({"data": {"type": "notebook_sections", "id": "1"}}),
                "expected \"notebooks\"",
            ),
            (
                json!({"data": {"type": "notebook_tasks", "id": "1"}}),
                "expected \"notebooks\"",
            ),
            (
                json!({"data": [{"type": "notebooks", "id": "1"}, {"type": "notebook_tasks", "id": "2"}]}),
                "expected \"notebooks\"",
            ),
        ] {
            let response = raw_client::HttpResponse {
                content_type: JSONAPI_MEDIA_TYPE.into(),
                bytes: serde_json::to_vec(&value).unwrap(),
            };
            let error = decode_jsonapi_response(response, "notebook", "notebooks")
                .unwrap_err()
                .to_string();
            assert!(error.contains(message), "got: {error}");
        }
    }

    #[tokio::test]
    async fn markdown_document_get_negotiates_markdown() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock("GET", "/api/v2/notebooks/123")
            .match_header("prefer", Matcher::Missing)
            .match_header("accept", MARKDOWN_MEDIA_TYPE)
            .with_status(200)
            .with_header("content-type", MARKDOWN_MEDIA_TYPE)
            .with_body("---\nid: \"123\"\n---\n")
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Markdown,
            jq_flag_passed: false,
            strict: false,
        };
        app.get_markdown("123", None).await.unwrap();
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn explicit_json_document_get_negotiates_jsonapi() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let mock = server
            .mock("GET", "/api/v2/notebooks/123")
            .match_header("prefer", Matcher::Missing)
            .match_header("accept", JSONAPI_MEDIA_TYPE)
            .with_status(200)
            .with_header("content-type", JSONAPI_MEDIA_TYPE)
            .with_body(
                r##"{"data":{"type":"notebooks","id":"123","attributes":{"markdown":"# Body"}}}"##,
            )
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Structured,
            jq_flag_passed: false,
            strict: false,
        };
        app.jsonapi_request("GET", "/api/v2/notebooks/123", None, None, "notebooks")
            .await
            .unwrap();
        mock.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn title_only_update_is_a_partial_jsonapi_patch() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.auto_approve = true;
        let update = server
            .mock("PATCH", "/api/v2/notebooks/123")
            .match_header("content-type", JSONAPI_MEDIA_TYPE)
            .match_header("prefer", "handling=lenient")
            .match_header("accept", JSONAPI_MEDIA_TYPE)
            .match_body(Matcher::Json(json!({
                "data": {
                    "type": "notebooks",
                    "id": "123",
                    "attributes": {"title": "Renamed notebook"},
                },
            })))
            .with_status(200)
            .with_header("content-type", JSONAPI_MEDIA_TYPE)
            .with_body(r#"{"data":{"type":"notebooks","id":"123","attributes":{"title":"Renamed notebook"}}}"#)
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Structured,
            jq_flag_passed: false,
            strict: false,
        };
        app.update_metadata(MetadataUpdateArgs {
            notebook_id: "123".into(),
            title: Some("Renamed notebook".into()),
            file: None,
        })
        .await
        .unwrap();
        update.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn section_replacement_posts_a_content_operation() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.auto_approve = true;
        let update = server
            .mock("POST", "/api/v2/notebooks/123/content")
            .match_header("content-type", JSON_MEDIA_TYPE)
            .match_header("prefer", "handling=lenient")
            .match_header("accept", MARKDOWN_MEDIA_TYPE)
            .match_body(Matcher::Json(json!({
                "operations": [{"op":"replace","scope":{"type":"notebook_sections","id":"sec_abc"},"data":{"markdown":"## Updated\n"}}],
            })))
            .with_status(200)
            .with_header("content-type", MARKDOWN_MEDIA_TYPE)
            .with_body("---\nid: '123'\n---\n# Notebook\n## Updated\n## Other section\n")
            .create_async()
            .await;
        let get = server
            .mock("GET", Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Markdown,
            jq_flag_passed: false,
            strict: false,
        };
        app.replace(DocumentTargetArgs {
            strict: false,
            markdown_output: true,
            notebook_id: "123".into(),
            section: Some("sec_abc".into()),
            title: None,
            markdown: Some("## Updated\n".into()),
            file: None,
            file_json: None,
        })
        .await
        .unwrap();
        update.assert_async().await;
        get.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn append_without_revision_posts_directly_to_head() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let mut cfg = test_config(&server.url());
        cfg.auto_approve = true;
        let append = server
            .mock("POST", "/api/v2/notebooks/123/content")
            .match_header("content-type", JSON_MEDIA_TYPE)
            .match_header("prefer", "handling=lenient")
            .match_header("accept", MARKDOWN_MEDIA_TYPE)
            .match_body(Matcher::Json(json!({
                "operations": [{"op":"append","data":{"markdown":"# More"}}],
            })))
            .with_status(200)
            .with_header("content-type", MARKDOWN_MEDIA_TYPE)
            .with_body("---\nid: \"123\"\ndocument_revision: 123e4567-e89b-12d3-a456-426614174457\n---\n# More\n")
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Markdown,
            jq_flag_passed: false,
            strict: false,
        };
        app.append(AppendArgs {
            strict: false,
            markdown_output: true,
            notebook_id: "123".into(),
            section: None,
            markdown: Some("# More".into()),
            file: None,
            file_json: None,
        })
        .await
        .unwrap();
        append.assert_async().await;
        cleanup_env();
    }

    #[test]
    fn task_filters_keep_only_requested_states_and_require_a_collection() {
        let source = json!({"data": [
            {"id": "checked", "attributes": {"checked": true}},
            {"id": "unchecked", "attributes": {"checked": false}},
        ]});
        for (checked, unchecked, expected) in [
            (false, false, vec!["checked", "unchecked"]),
            (true, false, vec!["checked"]),
            (false, true, vec!["unchecked"]),
        ] {
            let args = TaskListArgs {
                notebook_id: Some("123".into()),
                checked,
                unchecked,
            };
            let mut response = source.clone();
            filter_tasks(&mut response, &args).unwrap();
            let ids: Vec<_> = response["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|task| task["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, expected);
        }
        for attributes in [
            json!({}),
            json!({"checked": null}),
            json!({"checked": "false"}),
        ] {
            let response = json!({"data": [{"id": "unknown", "attributes": attributes}]});
            for (checked, unchecked) in [(true, false), (false, true), (false, false)] {
                let args = TaskListArgs {
                    notebook_id: Some("123".into()),
                    checked,
                    unchecked,
                };
                let mut response = response.clone();
                let result = filter_tasks(&mut response, &args);
                if checked || unchecked {
                    assert!(result
                        .unwrap_err()
                        .to_string()
                        .contains("data[0].attributes.checked"));
                } else {
                    result.unwrap();
                    assert_eq!(response["data"].as_array().unwrap().len(), 1);
                }
            }
        }
        let args = TaskListArgs {
            notebook_id: Some("123".into()),
            checked: false,
            unchecked: false,
        };
        for mut response in [json!({}), json!({"data": null}), json!({"data": {}})] {
            assert!(filter_tasks(&mut response, &args)
                .unwrap_err()
                .to_string()
                .contains("data[]"));
        }
    }

    #[test]
    fn private_policy_acknowledgment_requires_the_target_and_only_the_current_user() {
        let policy = |id: &str, bindings: Value| {
            json!({"data": {
                "type": "restriction_policy", "id": id, "attributes": {"bindings": bindings},
            }})
        };
        let editor = json!({"relation":"editor", "principals":["user:user-42"]});
        let response = |value: Value| raw_client::HttpResponse {
            content_type: JSON_MEDIA_TYPE.into(),
            bytes: serde_json::to_vec(&value).unwrap(),
        };
        for bindings in [
            json!([editor]),
            json!([{"relation":"viewer","principals":[]}, editor]),
            json!([editor, {"relation":"viewer","principals":["user:user-42"]}]),
        ] {
            validate_private_policy_response(
                response(policy("notebook:98765", bindings)),
                "notebook:98765",
                "user:user-42",
            )
            .unwrap();
        }
        for document in [
            policy("notebook:other", json!([editor])),
            policy("notebook:98765", json!([])),
            policy(
                "notebook:98765",
                json!([{"relation":"editor","principals":[]}]),
            ),
            policy(
                "notebook:98765",
                json!([{"relation":"viewer","principals":["user:user-42"]}]),
            ),
            policy(
                "notebook:98765",
                json!([editor, {"relation":"viewer","principals":["org:all"]}]),
            ),
            policy(
                "notebook:98765",
                json!([{"relation":"editor","principals":["user:user-42","user:other"]}]),
            ),
            policy(
                "notebook:98765",
                json!([{"relation":"owner","principals":["user:user-42"]}]),
            ),
            policy(
                "notebook:98765",
                json!([{"relation":"editor","principals":null}]),
            ),
            policy(
                "notebook:98765",
                json!([{"relation":"editor","principals":[42]}]),
            ),
            json!({"data":{"type":"restriction_policy","id":"notebook:98765"}}),
            json!({"data":{"type":"notebooks","id":"notebook:98765"}}),
        ] {
            assert!(
                validate_private_policy_response(
                    response(document.clone()),
                    "notebook:98765",
                    "user:user-42"
                )
                .is_err(),
                "{document}"
            );
        }
    }

    #[tokio::test]
    async fn private_create_never_creates_without_a_current_user() {
        let _lock = lock_env().await;
        for (status, body) in [
            (503, r#"{"errors":["unavailable"]}"#),
            (204, ""),
            (200, r#"{"data":{"attributes":{}}}"#),
            (200, r#"{"data":{"attributes":{"uuid":""}}}"#),
        ] {
            let mut server = mockito::Server::new_async().await;
            let cfg = test_config(&server.url());
            let user = server
                .mock("GET", CURRENT_USER)
                .with_status(status)
                .with_header("content-type", JSON_MEDIA_TYPE)
                .with_body(body)
                .create_async()
                .await;
            let post = server
                .mock("POST", Matcher::Any)
                .expect(0)
                .create_async()
                .await;
            let patch = server
                .mock("PATCH", Matcher::Any)
                .expect(0)
                .create_async()
                .await;
            let app = App {
                cfg: &cfg,
                output: OutputMode::Structured,
                jq_flag_passed: false,
                strict: false,
            };
            let error = app
                .create_private_notebook(DocumentInput::Markdown(b"# Secret".to_vec()))
                .await
                .unwrap_err();
            if status == 503 {
                assert_eq!(
                    error
                        .downcast_ref::<raw_client::HttpError>()
                        .unwrap()
                        .status,
                    503
                );
            } else {
                assert!(error.to_string().contains("current user"), "{error:#}");
            }
            user.assert_async().await;
            post.assert_async().await;
            patch.assert_async().await;
            cleanup_env();
        }
    }

    #[tokio::test]
    async fn private_create_stops_when_the_document_resource_id_is_unknown() {
        let _lock = lock_env().await;
        for (status, body) in [
            (201, ""),
            (204, ""),
            (201, r#"{"data":{"type":"notebooks"}}"#),
            (201, r#"{"data":{"type":"notebooks","id":""}}"#),
        ] {
            let mut server = mockito::Server::new_async().await;
            let cfg = test_config(&server.url());
            let user = server
                .mock("GET", CURRENT_USER)
                .with_header("content-type", JSON_MEDIA_TYPE)
                .with_body(r#"{"data":{"attributes":{"uuid":"user-42"}}}"#)
                .create_async()
                .await;
            let create = server
                .mock("POST", NOTEBOOKS_BASE)
                .with_status(status)
                .with_header("content-type", JSONAPI_MEDIA_TYPE)
                .with_body(body)
                .create_async()
                .await;
            let policy = server
                .mock(
                    "POST",
                    Matcher::Regex("^/api/v2/restriction_policy/".into()),
                )
                .expect(0)
                .create_async()
                .await;
            let patch = server
                .mock("PATCH", Matcher::Any)
                .expect(0)
                .create_async()
                .await;
            let app = App {
                cfg: &cfg,
                output: OutputMode::Structured,
                jq_flag_passed: false,
                strict: false,
            };
            let error = app
                .create_private_notebook(DocumentInput::Markdown(b"# Secret".to_vec()))
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("an unrestricted empty notebook may have been created"),
                "{error:#}"
            );
            user.assert_async().await;
            create.assert_async().await;
            policy.assert_async().await;
            patch.assert_async().await;
            cleanup_env();
        }
    }

    #[tokio::test]
    async fn private_create_restricts_empty_notebook_before_initialization() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let steps = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record_response = |step: &'static str, body: &str| {
            let steps = steps.clone();
            let body = body.as_bytes().to_vec();
            move |_: &mockito::Request| {
                steps.lock().unwrap().push(step);
                body.clone()
            }
        };
        let current_user = server
            .mock("GET", CURRENT_USER)
            .with_status(200)
            .with_header("content-type", JSON_MEDIA_TYPE)
            .with_body_from_request(record_response(
                "current_user",
                r#"{"data":{"type":"users","attributes":{"uuid":"user-42"}}}"#,
            ))
            .create_async()
            .await;
        let create = server
            .mock("POST", NOTEBOOKS_BASE)
            .match_header("content-type", JSONAPI_MEDIA_TYPE)
            .match_header("prefer", "handling=lenient")
            .match_header("accept", JSONAPI_MEDIA_TYPE)
            .match_body(Matcher::Json(json!({"data": {
                "type": "notebooks", "attributes": {"title": "", "markdown": ""},
            }})))
            .with_status(201)
            .with_header("content-type", JSONAPI_MEDIA_TYPE)
            .with_body_from_request(record_response(
                "empty_create",
                r#"{"data":{"type":"notebooks","id":"98765","attributes":{"markdown":""}}}"#,
            ))
            .create_async()
            .await;
        let policy = server
            .mock("POST", "/api/v2/restriction_policy/notebook:98765")
            .match_body(Matcher::Json(json!({
                "data": {
                    "type": "restriction_policy",
                    "id": "notebook:98765",
                    "attributes": {"bindings": [{"relation": "editor", "principals": ["user:user-42"]}]},
                },
            })))
            .with_status(200)
            .with_header("content-type", JSON_MEDIA_TYPE)
            .with_body_from_request(record_response("restrict", r#"{"data":{"type":"restriction_policy","id":"notebook:98765","attributes":{"bindings":[{"relation":"editor","principals":["user:user-42"]}]}}}"#))
            .create_async()
            .await;
        let update = server
            .mock("PATCH", "/api/v2/notebooks/98765")
            .match_header("content-type", MARKDOWN_MEDIA_TYPE)
            .match_header("prefer", "handling=lenient")
            .match_body("# Secret")
            .with_status(200)
            .with_header("content-type", MARKDOWN_MEDIA_TYPE)
            .with_body_from_request(record_response(
                "initialize",
                "---\nid: \"98765\"\n---\n# Secret\n",
            ))
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Markdown,
            jq_flag_passed: false,
            strict: false,
        };
        app.create_private_notebook(DocumentInput::Markdown(b"# Secret".to_vec()))
            .await
            .unwrap();
        current_user.assert_async().await;
        create.assert_async().await;
        policy.assert_async().await;
        update.assert_async().await;
        assert_eq!(
            *steps.lock().unwrap(),
            ["current_user", "empty_create", "restrict", "initialize"]
        );
        cleanup_env();
    }

    #[tokio::test]
    async fn private_create_rolls_back_when_restriction_fails() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        server
            .mock("GET", CURRENT_USER)
            .with_status(200)
            .with_header("content-type", JSON_MEDIA_TYPE)
            .with_body(r#"{"data":{"attributes":{"uuid":"user-42"}}}"#)
            .create_async()
            .await;
        server
            .mock("POST", NOTEBOOKS_BASE)
            .with_status(201)
            .with_header("content-type", JSONAPI_MEDIA_TYPE)
            .with_body(r#"{"data":{"type":"notebooks","id":"98765"}}"#)
            .create_async()
            .await;
        let policy = server
            .mock("POST", "/api/v2/restriction_policy/notebook:98765")
            .with_status(403)
            .with_header("content-type", JSON_MEDIA_TYPE)
            .with_body(r#"{"errors":[{"detail":"denied"}]}"#)
            .create_async()
            .await;
        let rollback = server
            .mock("DELETE", "/api/v1/notebooks/98765")
            .with_status(204)
            .create_async()
            .await;
        let no_content = server
            .mock("PATCH", Matcher::Any)
            .expect(0)
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Markdown,
            jq_flag_passed: false,
            strict: false,
        };
        let error = app
            .create_private_notebook(DocumentInput::Markdown(b"# Secret".to_vec()))
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("cleanup request returned a successful status"),
            "got: {error}"
        );
        assert_eq!(
            error
                .downcast_ref::<raw_client::HttpError>()
                .unwrap()
                .status,
            403
        );
        policy.assert_async().await;
        rollback.assert_async().await;
        no_content.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn private_create_rollback_failure_preserves_the_policy_error() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        let rollback = server
            .mock("DELETE", "/api/v1/notebooks/98765")
            .with_status(401)
            .with_header("content-type", JSON_MEDIA_TYPE)
            .with_body(r#"{"errors":["cannot delete"]}"#)
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Markdown,
            jq_flag_passed: false,
            strict: false,
        };
        let policy_error = raw_client::http_error(
            403,
            "POST",
            "restriction_policy/notebook:98765",
            "cannot restrict",
            &reqwest::header::HeaderMap::new(),
        );
        let error = app
            .rollback_empty_notebook("98765", policy_error.into())
            .await;
        assert_eq!(
            error
                .downcast_ref::<raw_client::HttpError>()
                .unwrap()
                .status,
            403
        );
        let message = format!("{error:#}");
        assert!(
            message.contains("existence and restriction state are unknown"),
            "{message}"
        );
        assert!(message.contains("cannot delete"), "{message}");
        assert!(message.contains("cannot restrict"), "{message}");
        rollback.assert_async().await;
        cleanup_env();
    }

    #[tokio::test]
    async fn private_create_retains_the_restricted_notebook_when_initialization_fails() {
        let _lock = lock_env().await;
        let mut server = mockito::Server::new_async().await;
        let cfg = test_config(&server.url());
        server
            .mock("GET", CURRENT_USER)
            .with_status(200)
            .with_header("content-type", JSON_MEDIA_TYPE)
            .with_body(r#"{"data":{"attributes":{"uuid":"user-42"}}}"#)
            .create_async()
            .await;
        server
            .mock("POST", NOTEBOOKS_BASE)
            .with_status(201)
            .with_header("content-type", JSONAPI_MEDIA_TYPE)
            .with_body(r#"{"data":{"type":"notebooks","id":"98765"}}"#)
            .create_async()
            .await;
        server
            .mock("POST", "/api/v2/restriction_policy/notebook:98765")
            .with_status(200)
            .with_header("content-type", JSON_MEDIA_TYPE)
            .with_body(r#"{"data":{"type":"restriction_policy","id":"notebook:98765","attributes":{"bindings":[{"relation":"editor","principals":["user:user-42"]}]}}}"#)
            .create_async()
            .await;
        let update = server
            .mock("PATCH", "/api/v2/notebooks/98765")
            .with_status(400)
            .with_header("content-type", JSON_MEDIA_TYPE)
            .with_body(r#"{"errors":[{"detail":"invalid document"}]}"#)
            .create_async()
            .await;
        let unexpected_rollback = server
            .mock("DELETE", "/api/v1/notebooks/98765")
            .expect(0)
            .with_status(204)
            .create_async()
            .await;
        let app = App {
            cfg: &cfg,
            output: OutputMode::Markdown,
            jq_flag_passed: false,
            strict: false,
        };
        let error = app
            .create_private_notebook(DocumentInput::Markdown(b"# Invalid".to_vec()))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains(
                "created private notebook 98765, but initialization could not be confirmed"
            ),
            "got: {error}"
        );
        assert_eq!(
            error
                .downcast_ref::<raw_client::HttpError>()
                .unwrap()
                .status,
            400
        );
        update.assert_async().await;
        unexpected_rollback.assert_async().await;
        cleanup_env();
    }
}
