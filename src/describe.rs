//! Shows what the catalog knows about one connector.

use crate::connectors::{CatalogEntry, CatalogOption};
use crate::types::ConnectorType;
use std::fmt::Write;

/// Text width for descriptions and lists of values.
const WIDTH: usize = 100;
const INDENT: &str = "      ";

/// Describes a connector and its options as plain text. Required options come first.
pub fn render(entry: &CatalogEntry) -> String {
    let kind = match entry.connector_type {
        ConnectorType::Source => "source",
        ConnectorType::Sink => "sink",
    };
    let mut out = format!(
        "{} ({kind})\nClass: {}\nDocumentation: {}\n",
        entry.display_name, entry.class, entry.source
    );
    for (title, required) in [("Required options", true), ("Other options", false)] {
        let mut options = entry
            .options
            .iter()
            .filter(|(_, option)| option.required == required)
            .peekable();
        if options.peek().is_some() {
            let _ = write!(out, "\n{title}:\n");
        }
        for (name, option) in options {
            out.push_str(&render_option(name, option));
        }
    }
    out
}

fn render_option(name: &str, option: &CatalogOption) -> String {
    let mut out = format!("  {name} ({})\n", option.field_type);
    out.push_str(&wrap(&option.description));
    if let Some(default) = option.default.as_deref().filter(|text| !text.is_empty()) {
        out.push_str(&wrap(&format!("Default: {default}")));
    }
    // The values of a boolean are clear from its type.
    if let Some(values) = option
        .valid_values
        .as_deref()
        .filter(|values| !values.is_empty() && option.field_type != "boolean")
    {
        out.push_str(&wrap(&format!("Valid values: {}", values.join(", "))));
    }
    out
}

/// Breaks text into indented lines. Words that are longer than a line stay whole.
fn wrap(text: &str) -> String {
    let mut out = String::new();
    let mut length = 0;
    for word in text.split_whitespace() {
        let size = word.chars().count();
        if length > 0 && length + 1 + size <= WIDTH - INDENT.len() {
            out.push(' ');
            length += 1 + size;
        } else {
            if length > 0 {
                out.push('\n');
            }
            out.push_str(INDENT);
            length = size;
        }
        out.push_str(word);
    }
    if length > 0 {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::catalog;
    use crate::types::Platform;

    fn entry(options: serde_json::Value) -> CatalogEntry {
        serde_json::from_value(serde_json::json!({
            "class": "ExampleSink",
            "display_name": "Example Sink",
            "connector_type": "Sink",
            "description": "",
            "source": "https://docs.confluent.io/example.html",
            "options": options,
        }))
        .unwrap()
    }

    #[test]
    fn shows_required_options_first_with_their_details() {
        let text = render(&entry(serde_json::json!({
            "a.mode": {"type": "string", "default": "fast", "valid_values": ["fast", "safe"],
                       "description": "How to write."},
            "b.enabled": {"type": "boolean", "default": "true", "valid_values": ["true", "false"]},
            "z.url": {"type": "string", "required": true, "description": "Where to write."},
        })));
        assert_eq!(
            text,
            "Example Sink (sink)
Class: ExampleSink
Documentation: https://docs.confluent.io/example.html

Required options:
  z.url (string)
      Where to write.

Other options:
  a.mode (string)
      How to write.
      Default: fast
      Valid values: fast, safe
  b.enabled (boolean)
      Default: true
"
        );
    }

    #[test]
    fn leaves_out_headings_without_options() {
        let text = render(&entry(serde_json::json!({"a": {"type": "int"}})));
        assert!(!text.contains("Required options"));
        assert!(text.ends_with("Other options:\n  a (int)\n"));
    }

    #[test]
    fn wraps_long_text_without_losing_words() {
        let words = "word ".repeat(60);
        let wrapped = wrap(&words);
        assert!(wrapped.lines().count() > 1);
        assert!(wrapped.lines().all(|line| line.chars().count() <= WIDTH));
        assert_eq!(wrapped.split_whitespace().count(), 60);
        assert_eq!(wrap(""), "");

        let long = "x".repeat(WIDTH * 2);
        assert_eq!(wrap(&long), format!("{INDENT}{long}\n"));
    }

    #[test]
    fn shows_every_option_of_every_connector() {
        for platform in [Platform::Cloud, Platform::Oss] {
            for entry in catalog(platform) {
                let text = render(entry);
                assert!(text.contains(&entry.source), "{}", entry.class);
                for (name, option) in &entry.options {
                    let line = format!("\n  {name} ({})\n", option.field_type);
                    assert!(text.contains(&line), "{} {name}", entry.class);
                }
            }
        }
    }
}
