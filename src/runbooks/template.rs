use std::collections::HashMap;

/// Render a template string replacing `{{ VAR }}` and `{{ VAR | default: "x" }}` tokens.
/// Unknown variables with no default are left as-is.
pub fn render(template: &str, vars: &HashMap<String, String>) -> String {
    let mut result = String::new();
    let mut rest = template;

    while let Some(start) = rest.find("{{") {
        result.push_str(&rest[..start]);
        rest = &rest[start + 2..];

        if let Some(end) = rest.find("}}") {
            let inner = &rest[..end];
            rest = &rest[end + 2..];
            result.push_str(&resolve_token(inner.trim(), vars));
        } else {
            // No closing braces — emit as-is
            result.push_str("{{");
            result.push_str(rest);
            return result;
        }
    }

    result.push_str(rest);
    result
}

/// Render a pup step's `run` line and split it into arguments.
///
/// Arguments are separated by whitespace. A quote at the start of an argument or
/// right after the `=` of an option (`--name=`) keeps everything up to the closing
/// quote together and is removed. In double quotes, `\"` and `\\` stand for `"`
/// and `\`.
///
/// Every other quote or backslash is kept, so `--payload={"a":1}`,
/// `--jq=map(select(.name=="a"))` and `C:\tmp` need no quoting. The same goes for all
/// quotes and backslashes in the value of a variable. A value with whitespace is
/// one argument only inside quotes.
pub fn render_args(template: &str, vars: &HashMap<String, String>) -> anyhow::Result<Vec<String>> {
    let mut args = Vec::new();
    // The argument being read. `Some("")` is an empty quoted argument.
    let mut current: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut previous: Option<char> = None;
    let mut rest = template;

    while let Some(c) = rest.chars().next() {
        if let Some((inner, after)) = rest.strip_prefix("{{").and_then(|r| r.split_once("}}")) {
            let value = resolve_token(inner.trim(), vars);
            if quote.is_some() {
                current.get_or_insert_default().push_str(&value);
            } else {
                for v in value.chars() {
                    if v.is_whitespace() {
                        args.extend(current.take());
                    } else {
                        current.get_or_insert_default().push(v);
                    }
                }
            }
            rest = after;
            previous = Some('}');
            continue;
        }

        rest = &rest[c.len_utf8()..];
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' && rest.starts_with(['"', '\\']) => {
                current.get_or_insert_default().push_str(&rest[..1]);
                rest = &rest[1..];
            }
            Some(_) => current.get_or_insert_default().push(c),
            None if c.is_whitespace() => args.extend(current.take()),
            None if matches!(c, '"' | '\'')
                && previous.is_none_or(|p| {
                    p.is_whitespace() || p == '=' && current.as_deref().is_some_and(is_option_name)
                }) =>
            {
                quote = Some(c);
                current.get_or_insert_default();
            }
            None => current.get_or_insert_default().push(c),
        }
        previous = Some(c);
    }

    if let Some(q) = quote {
        // The command is left out, because it can hold secrets.
        anyhow::bail!("'run' has a {q} without a closing {q}");
    }
    args.extend(current);
    Ok(args)
}

/// Whether `s` is an option up to and including its `=`, such as `--query=`.
fn is_option_name(s: &str) -> bool {
    s.strip_suffix('=')
        .is_some_and(|name| name.starts_with('-') && !name.contains('='))
}

/// Resolve a single `{{ ... }}` token interior.
/// Supports `VAR` and `VAR | default: "value"`.
fn resolve_token(inner: &str, vars: &HashMap<String, String>) -> String {
    if let Some(pipe_pos) = inner.find('|') {
        let var_name = inner[..pipe_pos].trim();
        let filter = inner[pipe_pos + 1..].trim();
        if let Some(val) = vars.get(var_name) {
            return val.clone();
        }
        // Try `default: "value"` or `default: value`
        if let Some(rest) = filter.strip_prefix("default:") {
            let default_val = rest.trim().trim_matches('"');
            return default_val.to_string();
        }
        // Unknown filter — return empty string
        String::new()
    } else {
        let var_name = inner.trim();
        vars.get(var_name)
            .cloned()
            .unwrap_or_else(|| format!("{{{{ {var_name} }}}}"))
    }
}

/// Parse a duration string into a `std::time::Duration`.
///
/// Delegates to `crate::util_ext::parse_duration_to_millis` — accepts the same
/// formats (30s, 5m, 1h, 7d, 1w, "5 minutes", etc.).
pub fn parse_duration(s: &str) -> anyhow::Result<std::time::Duration> {
    let ms = crate::util_ext::parse_duration_to_millis(s)?;
    Ok(std::time::Duration::from_millis(ms as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(template: &str, vars: &[(&str, &str)]) -> Vec<String> {
        let vars = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        render_args(template, &vars).unwrap()
    }

    #[test]
    fn test_render_args_keeps_quoted_values_together() {
        assert_eq!(
            args(
                r#"logs search --query="service:{{ SERVICE }} status:error" --from={{ LOOKBACK | default: "30m" }}"#,
                &[("SERVICE", "web")]
            ),
            [
                "logs",
                "search",
                "--query=service:web status:error",
                "--from=30m"
            ]
        );
        assert_eq!(
            args(r#"logs search 'a "b" c' "it's \"d\"" --x="" "#, &[]),
            ["logs", "search", r#"a "b" c"#, r#"it's "d""#, "--x="]
        );
    }

    #[test]
    fn test_render_args_finds_the_option_name_before_a_quote() {
        for (template, value, expected) in [
            (r#"{{ V }}--q="a b""#, "x ", vec!["x", "--q=a b"]),
            (r#"--{{ V }}="a b""#, "q", vec!["--q=a b"]),
            (r#"--{{ V | default: "x=y" }}="a b""#, "q", vec!["--q=a b"]),
            (r#""--q"="a b" -q='é è'"#, "", vec!["--q=a b", "-q=é è"]),
        ] {
            assert_eq!(args(template, &[("V", value)]), expected, "{template}");
        }
    }

    #[test]
    fn test_render_args_reads_no_quotes_in_values() {
        let value = r#"{"a": "it's"} \"#;
        assert_eq!(
            args(r#"x --payload="{{ V }}""#, &[("V", value)]),
            ["x".to_string(), format!("--payload={value}")]
        );
        assert_eq!(args(r#"x "{{ V }}""#, &[("V", "")]), ["x", ""]);
        // Whether a quote opens an argument does not depend on the value before it.
        for v in ["", "a "] {
            assert!(args(r#"x {{ V }}"y""#, &[("V", v)]).contains(&r#""y""#.to_string()));
        }
    }

    /// Lines without a quoted argument are split as they were before quotes were supported.
    #[test]
    fn test_render_args_without_quoted_arguments_splits_on_whitespace() {
        let vars: HashMap<String, String> = [
            ("JSON", r#"{"team":"ops"}"#),
            ("PATH", r"C:\tmp\items.json"),
            ("FLAGS", " --from=1h  --limit=5 "),
            ("QUOTED", r#""a b""#),
            ("EMPTY", ""),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        for template in [
            "",
            "  slos   list\n",
            "workflows run id --payload={{ JSON }}",
            r#"workflows run id --payload={"team":"ops","n":[1,"2"]}"#,
            r#"monitors list --jq=map(select(.name=="a"))"#,
            r#"monitors list --jq=.name="a" --jq=.[]|select(.id=='{{ PATH }}') .x="y""#,
            "format --input {{ PATH }}",
            r"format --input C:\tmp\items.json --out=\\host\share\",
            "logs search {{ FLAGS }} --x{{ FLAGS }}y",
            "logs search {{ QUOTED }} --query={{ QUOTED }}",
            "a {{ EMPTY }} b{{ EMPTY }} {{EMPTY}}{{EMPTY}}",
            "monitors list {{ UNKNOWN }} {{{ JSON }}} {{ JSON | other }}",
            "a don't stop {{ JSON",
            "logs search #critical $HOME `x` a;b *",
        ] {
            assert_eq!(
                render_args(template, &vars).unwrap(),
                render(template, &vars)
                    .split_whitespace()
                    .collect::<Vec<_>>(),
                "{template}"
            );
        }
    }

    #[test]
    fn test_render_args_reports_an_unclosed_quote_without_the_values() {
        let vars = HashMap::from([("TOKEN".to_string(), "secret".to_string())]);
        let err = render_args(r#"api --key={{ TOKEN }} --query="x"#, &vars).unwrap_err();
        assert_eq!(err.to_string(), "'run' has a \" without a closing \"");
    }

    #[test]
    fn test_render_simple() {
        let mut vars = HashMap::new();
        vars.insert("NAME".into(), "world".into());
        assert_eq!(render("Hello, {{ NAME }}!", &vars), "Hello, world!");
    }

    #[test]
    fn test_render_default_used() {
        let vars = HashMap::new();
        assert_eq!(
            render("Hello, {{ NAME | default: \"stranger\" }}!", &vars),
            "Hello, stranger!"
        );
    }

    #[test]
    fn test_render_default_overridden() {
        let mut vars = HashMap::new();
        vars.insert("NAME".into(), "pup".into());
        assert_eq!(
            render("Hello, {{ NAME | default: \"stranger\" }}!", &vars),
            "Hello, pup!"
        );
    }

    #[test]
    fn test_render_unknown_left_as_is() {
        let vars = HashMap::new();
        assert_eq!(render("{{ MISSING }}", &vars), "{{ MISSING }}");
    }

    #[test]
    fn test_parse_duration() {
        assert_eq!(
            parse_duration("30s").unwrap(),
            std::time::Duration::from_secs(30)
        );
        assert_eq!(
            parse_duration("5m").unwrap(),
            std::time::Duration::from_secs(300)
        );
        assert_eq!(
            parse_duration("1h").unwrap(),
            std::time::Duration::from_secs(3600)
        );
        assert_eq!(
            parse_duration("7d").unwrap(),
            std::time::Duration::from_secs(7 * 86400)
        );
        assert_eq!(
            parse_duration("1w").unwrap(),
            std::time::Duration::from_secs(7 * 86400)
        );
    }

    #[test]
    fn test_parse_duration_invalid() {
        assert!(parse_duration("abc").is_err());
    }
}
