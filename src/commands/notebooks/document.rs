use std::io::IsTerminal;

use anyhow::{bail, Context, Result};
use similar::TextDiff;

pub(super) fn read_markdown_source(
    inline: Option<&str>,
    file: Option<&str>,
    omitted_is_empty: bool,
) -> Result<String> {
    let (markdown, source) = if let Some(markdown) = inline {
        (markdown.to_string(), "inline input".to_string())
    } else if let Some(file) = file {
        if file == "-" {
            (
                crate::util_ext::read_stdin_to_string(
                    "failed to read Markdown from standard input",
                )?,
                "standard input".to_string(),
            )
        } else {
            (
                crate::util_ext::read_file_to_string(file)
                    .with_context(|| format!("failed to read Markdown file {file:?}"))?,
                format!("Markdown file {file:?}"),
            )
        }
    } else if !std::io::stdin().is_terminal() {
        let markdown =
            crate::util_ext::read_stdin_to_string("failed to read Markdown from standard input")?;
        if markdown.is_empty() && !omitted_is_empty {
            bail!(
                "Markdown input is required: pass it after --, use --file, or pipe standard input"
            );
        }
        (markdown, "standard input".to_string())
    } else if omitted_is_empty {
        (String::new(), "empty document".to_string())
    } else {
        bail!("Markdown input is required: pass it after --, use --file, or pipe standard input");
    };
    reject_json_as_markdown(&markdown, &source)?;
    Ok(markdown)
}

fn reject_json_as_markdown(markdown: &str, source: &str) -> Result<()> {
    let trimmed = markdown.trim_start_matches('\u{feff}').trim();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<serde::de::IgnoredAny>(trimmed).is_ok()
    {
        bail!("{source} contains JSON; provide Markdown content");
    }
    Ok(())
}

pub(super) fn read_file_bytes(file: &str) -> Result<Vec<u8>> {
    if file == "-" {
        return crate::util_ext::read_stdin_bytes().context("failed to read standard input");
    }
    crate::util_ext::read_file_bytes(file).with_context(|| format!("failed to read {file:?}"))
}

pub(super) fn document_revision_from_file(path: &str) -> Result<String> {
    let bytes =
        read_file_bytes(path).with_context(|| format!("failed to read base Markdown {path:?}"))?;
    let markdown = std::str::from_utf8(&bytes).context("base Markdown must be valid UTF-8")?;
    document_revision(markdown)
}

fn document_revision(markdown: &str) -> Result<String> {
    let (metadata, _) = parse_frontmatter(markdown)?
        .ok_or_else(|| anyhow::anyhow!("base Markdown must contain YAML mapping frontmatter"))?;
    let revision = metadata
        .get("document_revision")
        .and_then(serde_norway::Value::as_str)
        .ok_or_else(|| {
            anyhow::anyhow!("base Markdown frontmatter must contain a document_revision string")
        })?;
    validate_document_revision(revision)
}

pub(super) fn validate_document_revision(revision: &str) -> Result<String> {
    let revision = revision.trim();
    crate::util_ext::parse_uuid(revision, "document revision")?;
    Ok(revision.to_string())
}

pub(super) fn with_title(markdown: &str, title: &str) -> Result<serde_json::Value> {
    let markdown = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let (mut metadata, body) =
        parse_frontmatter(markdown)?.unwrap_or_else(|| (serde_norway::Mapping::new(), markdown));
    if metadata.contains_key("markdown") {
        bail!("notebook frontmatter must not contain a markdown field");
    }
    // An explicit CLI title is a JSON attribute, not a legacy frontmatter
    // fallback. The API owns H1 extraction and title conflict resolution.
    // Carry frontmatter into attributes so switching media types preserves it.
    metadata.shift_remove("modified");
    metadata.shift_remove("warnings");
    metadata.insert("title".into(), title.into());
    metadata.insert("markdown".into(), body.into());
    let attributes = serde_json::to_value(metadata)
        .context("failed to encode notebook frontmatter as JSON attributes")?;
    Ok(serde_json::json!({"data": {"type": "notebooks", "attributes": attributes}}))
}

pub(super) fn without_volatile_frontmatter(markdown: &str) -> Result<String> {
    let markdown = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let Some((mut metadata, body)) = parse_frontmatter(markdown)? else {
        return Ok(markdown.to_string());
    };
    for key in [
        "id",
        "author",
        "created_by",
        "created_at",
        "modified_at",
        "deleted_at",
        "modified",
        "document_revision",
        "warnings",
    ] {
        metadata.shift_remove(key);
    }
    if metadata.is_empty() {
        return Ok(body.to_string());
    }
    render_frontmatter(&metadata, body)
}

fn parse_frontmatter(markdown: &str) -> Result<Option<(serde_norway::Mapping, &str)>> {
    let markdown = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let mut lines = markdown.split_inclusive('\n');
    let Some(opener) = lines.next() else {
        return Ok(None);
    };
    if opener.trim_end_matches(['\r', '\n']) != "---" {
        return Ok(None);
    }
    let mut end = opener.len();
    for line in lines {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            let mut metadata: serde_norway::Value =
                serde_norway::from_str(&markdown[opener.len()..end])
                    .context("invalid notebook Markdown YAML frontmatter")?;
            metadata
                .apply_merge()
                .context("invalid notebook Markdown YAML merge")?;
            let metadata = match metadata {
                serde_norway::Value::Mapping(metadata) => metadata,
                // Like the API, only a YAML mapping is metadata. Empty and
                // scalar fences can be authored Markdown horizontal rules.
                _ => return Ok(None),
            };
            return Ok(Some((metadata, &markdown[end + line.len()..])));
        }
        end += line.len();
    }
    Ok(None)
}

fn render_frontmatter(metadata: &serde_norway::Mapping, body: &str) -> Result<String> {
    let yaml = serde_norway::to_string(metadata)
        .context("failed to encode notebook Markdown YAML frontmatter")?;
    Ok(format!("---\n{yaml}---\n{body}"))
}

pub(super) fn warning_context(markdown: &str) -> Result<(Option<String>, Vec<serde_json::Value>)> {
    let Some((metadata, _)) = parse_frontmatter(markdown)? else {
        return Ok((None, Vec::new()));
    };
    let mut metadata =
        serde_json::to_value(metadata).context("failed to encode notebook frontmatter warnings")?;
    let notebook_id = match metadata.get_mut("id").map(serde_json::Value::take) {
        Some(serde_json::Value::String(id)) if !id.is_empty() => Some(id),
        Some(serde_json::Value::Number(id)) => Some(id.to_string()),
        _ => None,
    };
    let warnings = match metadata.get_mut("warnings").map(serde_json::Value::take) {
        Some(serde_json::Value::Array(warnings)) => warnings,
        _ => Vec::new(),
    };
    Ok((notebook_id, warnings))
}

pub(super) fn write_unified_diff(
    live: &str,
    candidate: &str,
    notebook_id: &str,
    section_id: Option<&str>,
) -> Result<()> {
    let scope = section_id
        .map(|section| format!("{notebook_id}/sections/{section}"))
        .unwrap_or_else(|| notebook_id.to_string());
    #[cfg(feature = "browser")]
    let mut stdout = crate::browser_io::StdoutWriter;
    #[cfg(not(feature = "browser"))]
    let mut stdout = std::io::stdout().lock();
    TextDiff::from_lines(live, candidate)
        .unified_diff()
        .context_radius(3)
        .header(&format!("notebook:{scope}"), "supplied")
        .to_writer(&mut stdout)
        .context("failed to write diff")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_revision_uses_yaml_mapping_validation() {
        let revision = "123e4567-e89b-12d3-a456-426614174456";
        for markdown in [
            format!("---\ndocument_revision: {revision}\n---\n# Body"),
            format!("\u{feff}---\n{{document_revision: '{revision}'}}\n---\n"),
        ] {
            assert_eq!(document_revision(&markdown).unwrap(), revision);
        }
        for markdown in [
            "# Body",
            "",
            "---\n[one, two]\n---\n",
            "---\ntitle: Demo\n---\n",
            "---\ndocument_revision: bad\n---\n",
            "---\ndocument_revision: 42\n---\n",
            "---\ndocument_revision: null\n---\n",
            "---\ndocument_revision: one\ndocument_revision: two\n---\n",
            "---\ndocument_revision: [unterminated\n---\n",
            "---\n{}",
        ] {
            assert!(document_revision(markdown).is_err(), "accepted {markdown}");
        }
    }

    #[test]
    fn bom_prefixed_frontmatter_is_normalized_without_changing_the_body() {
        let markdown = "\u{feff}---\nid: 123\ntitle: Old\ntags: [prod]\n---\n# Body\r\n\n";
        assert_json_document(
            &with_title(markdown, "New").unwrap(),
            serde_json::json!({"id": 123, "title": "New", "tags": ["prod"]}),
            "# Body\r\n\n",
        );
        assert_document(
            &without_volatile_frontmatter(markdown).unwrap(),
            serde_json::json!({"title": "Old", "tags": ["prod"]}),
            "# Body\r\n\n",
        );
        let malformed = "\u{feff}---\ntitle: [unterminated\n---\n# Body";
        assert!(with_title(malformed, "New").is_err());
        assert!(without_volatile_frontmatter(malformed).is_err());
    }

    #[test]
    fn bom_prefixed_plain_markdown_is_normalized_without_changing_the_body() {
        for body in ["", "# Heading\r\n\nText\u{feff}here\n", "\u{feff}# Heading"] {
            let markdown = format!("\u{feff}{body}");
            assert_json_document(
                &with_title(&markdown, "New").unwrap(),
                serde_json::json!({"title": "New"}),
                body,
            );
            assert_eq!(without_volatile_frontmatter(&markdown).unwrap(), body);
        }
    }

    fn assert_document(markdown: &str, metadata: serde_json::Value, body: &str) {
        let (actual, actual_body) = parse_frontmatter(markdown).unwrap().unwrap();
        assert_eq!(serde_json::to_value(actual).unwrap(), metadata);
        assert_eq!(actual_body, body);
    }

    fn assert_json_document(
        document: &serde_json::Value,
        mut metadata: serde_json::Value,
        body: &str,
    ) {
        metadata["markdown"] = body.into();
        assert_eq!(
            document,
            &serde_json::json!({"data": {"type": "notebooks", "attributes": metadata}})
        );
    }

    #[test]
    fn strips_volatile_lists_and_mappings_across_comments() {
        let markdown = "---\nauthor:\n  name: Person\n# author details\n  handle: person\nwarnings:\n- code: invalid_widget\n  detail: Broken\ncreated_at: yesterday\ndeleted_at: null\nmodified: today\ntitle: Keep\ntags:\n- production\n---\n# Body\n";
        assert_document(
            &without_volatile_frontmatter(markdown).unwrap(),
            serde_json::json!({"title": "Keep", "tags": ["production"]}),
            "# Body\n",
        );
        assert_json_document(
            &with_title(
                "---\ntitle: |\n  Before\n  After\n# comment\ntags: []\n---\n",
                "New",
            )
            .unwrap(),
            serde_json::json!({"title": "New", "tags": []}),
            "",
        );
    }

    #[test]
    fn strips_creator_frontmatter_from_exports() {
        for key in ["created_by", "author"] {
            let markdown = format!("---\n{key}: person@example.com\ntitle: Keep\n---\n# Body\n");
            assert_document(
                &without_volatile_frontmatter(&markdown).unwrap(),
                serde_json::json!({"title": "Keep"}),
                "# Body\n",
            );
        }
        let markdown = "---\ncustom_created_by: Keep this\n---\n# Body\n";
        assert_document(
            &without_volatile_frontmatter(markdown).unwrap(),
            serde_json::json!({"custom_created_by": "Keep this"}),
            "# Body\n",
        );
    }

    #[test]
    fn strips_only_volatile_frontmatter() {
        let markdown = "---\nid: \"123\"\ntitle: Demo\nauthor:\n  name: Person\nmodified_at: now\ndocument_revision: abc\nwarnings:\n  - code: invalid_widget\ntags:\n  - keep\n---\n# Demo\n";
        assert_document(
            &without_volatile_frontmatter(markdown).unwrap(),
            serde_json::json!({"title": "Demo", "tags": ["keep"]}),
            "# Demo\n",
        );
    }

    #[test]
    fn strips_frontmatter_that_contains_only_volatile_fields() {
        for body in ["# Notes\n", ""] {
            let markdown = format!("---\nid: '123'\nmodified_at: now\n---\n{body}");
            assert_eq!(without_volatile_frontmatter(&markdown).unwrap(), body);
        }
    }

    #[test]
    fn extracts_warnings_from_frontmatter() {
        let markdown = r#"---
id: '123'
title: Repair me
warnings:
  - code: invalid_widget
    message: requests must not be empty
    meta:
      widget_id: broken-widget
      definition:
        type: timeseries
        requests: []
      validation_errors:
        - code: invalid_widget
          message: requests must not be empty
          location:
            pointer: /definition/requests
  - code: something_else
---
# Body
"#;
        let (notebook_id, warnings) = warning_context(markdown).unwrap();
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[1]["code"], "something_else");
        assert_eq!(warnings[0]["message"], "requests must not be empty");
        assert_eq!(warnings[0]["meta"]["widget_id"], "broken-widget");
        assert_eq!(notebook_id.as_deref(), Some("123"));
        assert_eq!(
            warning_context("---\nid: 456\n---\n").unwrap().0.as_deref(),
            Some("456")
        );
    }

    #[test]
    fn explicit_title_uses_json_without_rewriting_the_h1() {
        assert_json_document(
            &with_title("# Body", "Incident review").unwrap(),
            serde_json::json!({"title": "Incident review"}),
            "# Body",
        );
        for metadata in [
            "title: |\n  Old title\ntags:\n  - keep",
            "\"title\": Old\ntags: [keep]",
            "{title: Old, tags: [keep]}",
            "? title\n: Old\n? tags\n: [keep]",
        ] {
            let markdown = format!("---\n{metadata}\n---\n# Body\n");
            assert_json_document(
                &with_title(&markdown, "New: title").unwrap(),
                serde_json::json!({"title": "New: title", "tags": ["keep"]}),
                "# Body\n",
            );
        }
    }

    #[test]
    fn explicit_title_rejects_a_markdown_frontmatter_field() {
        let error = with_title("---\nmarkdown: hidden content\n---\n# Notes", "Notes").unwrap_err();
        assert!(error
            .to_string()
            .contains("frontmatter must not contain a markdown field"));
    }

    #[test]
    fn title_override_preserves_nested_keys_and_block_scalars() {
        let markdown =
            "---\nmeta:\n  title: Nested\nnote: |\n  title: Inside block\n---\n# Body title\n";
        assert_json_document(
            &with_title(markdown, "Notebook title").unwrap(),
            serde_json::json!({
                "meta": {"title": "Nested"},
                "note": "title: Inside block\n",
                "title": "Notebook title",
            }),
            "# Body title\n",
        );
    }

    #[test]
    fn replaces_a_multiline_title_containing_blank_lines_and_delimiters() {
        let markdown =
            "---\ntitle: |\n  First line\n\n  ---\n  Last line\ntags:\n  - keep\n---\n# Body\n";
        assert_json_document(
            &with_title(markdown, "New title").unwrap(),
            serde_json::json!({"title": "New title", "tags": ["keep"]}),
            "# Body\n",
        );
    }

    #[test]
    fn strips_multiline_volatile_fields_containing_blank_lines_and_delimiters() {
        let markdown = "---\nauthor:\n  name: Person\n\n  bio: |\n    First line\n    ---\n    Last line\ntitle: Keep\n---\n# Body\n";
        assert_document(
            &without_volatile_frontmatter(markdown).unwrap(),
            serde_json::json!({"title": "Keep"}),
            "# Body\n",
        );
    }

    #[test]
    fn frontmatter_edits_preserve_aliases_and_body_bytes() {
        let markdown = "---\r\nauthor: &owner {name: Person}\r\ncustom: *owner\r\ntitle: Old\r\n---\r\n# Body\r\n\r\n---\r\n  Keep spacing  ";
        let body = "# Body\r\n\r\n---\r\n  Keep spacing  ";
        assert_json_document(
            &with_title(markdown, "New").unwrap(),
            serde_json::json!({"author": {"name": "Person"}, "custom": {"name": "Person"}, "title": "New"}),
            body,
        );
        assert_document(
            &without_volatile_frontmatter(markdown).unwrap(),
            serde_json::json!({"custom": {"name": "Person"}, "title": "Old"}),
            body,
        );
    }

    #[test]
    fn strips_volatile_fields_in_flow_mappings_and_merges() {
        for metadata in [
            "{id: 123, title: Keep, tags: [prod], warnings: [{code: invalid_widget}]}",
            "<<: {id: 123, title: Keep, tags: [prod], warnings: [{code: invalid_widget}]}",
        ] {
            assert_document(
                &without_volatile_frontmatter(&format!("---\n{metadata}\n---\n# Body")).unwrap(),
                serde_json::json!({"title": "Keep", "tags": ["prod"]}),
                "# Body",
            );
        }
    }

    #[test]
    fn frontmatter_edits_preserve_non_mapping_fences_and_plain_markdown() {
        for markdown in [
            "",
            "# Body",
            "\n---\n# Body",
            "Text\n---\n",
            "---\n---\n# Body",
            "---\n# Comment\n---\n# Body",
            "---\n42\n---\n# Body",
            "---\n[title, Old]\n---\n# Body",
            "---\nplain scalar\n---\n# Body",
            "---\ntitle: Old\n# Body\n",
            "--- \ntitle: Body text\n---\n# Body",
            "---\ntitle: Body text\n--- \n# Body",
        ] {
            assert_eq!(without_volatile_frontmatter(markdown).unwrap(), markdown);
            assert_json_document(
                &with_title(markdown, "New").unwrap(),
                serde_json::json!({"title": "New"}),
                markdown,
            );
        }
    }

    #[test]
    fn frontmatter_edits_accept_an_explicit_empty_mapping() {
        let markdown = "---\n{}\n---\n# Body";
        assert_json_document(
            &with_title(markdown, "New").unwrap(),
            serde_json::json!({"title": "New"}),
            "# Body",
        );
        assert_eq!(without_volatile_frontmatter(markdown).unwrap(), "# Body");
    }

    #[test]
    fn frontmatter_edits_reject_invalid_yaml_and_merges() {
        for metadata in [
            "{title: Old",
            "title: First\ntitle: Second",
            "<<: [not-a-mapping]",
        ] {
            let markdown = format!("---\n{metadata}\n---\n# Body");
            assert!(with_title(&markdown, "New").is_err(), "accepted {metadata}");
            assert!(
                without_volatile_frontmatter(&markdown).is_err(),
                "accepted {metadata}"
            );
        }
    }

    #[test]
    fn markdown_input_rejects_json_objects_and_arrays() {
        for input in [r#"{"data":{"type":"notebooks"}}"#, "\u{feff}  [1, 2, 3]"] {
            let error = read_markdown_source(Some(input), None, false).unwrap_err();
            assert!(error
                .to_string()
                .contains("contains JSON; provide Markdown content"));
            assert!(!error.to_string().contains("--file-json"));
        }
    }

    #[test]
    fn markdown_input_allows_json_code_fences_and_brace_prose() {
        for input in ["```json\n{}\n```", "{not actually JSON}"] {
            assert_eq!(
                read_markdown_source(Some(input), None, false).unwrap(),
                input
            );
        }
    }
}
